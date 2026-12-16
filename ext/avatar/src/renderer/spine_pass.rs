//! Spine 4.2 mesh batching and the premultiplied two-color `wgpu` pipelines.
//!
//! [`SpineBatcher`] turns per-frame drawables (positions, UVs, light/dark tint, `u16`
//! indices, blend mode, atlas page) into one interleaved vertex stream plus `u32` index
//! stream, merging contiguous drawables that share rig layer, atlas page, and blend mode.
//! [`SpinePass`] uploads that stream into grow-only GPU buffers and records the draws.
//!
//! Every Spine blend mode uses premultiplied-alpha blend factors because
//! [`super::texture`] premultiplies RGB by A on the CPU (legacy `PixiJS` premultiplies on
//! upload, and the `.atlas` files omit `pma:true`).

use std::num::NonZeroU64;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use glam::Mat4;
use rusty_spine::BlendMode;
use rusty_spine::controller::SkeletonCombinedRenderable;
use thiserror::Error;

use crate::types::CamParams;

/// WGSL source of the Spine two-color tint shader.
///
/// `group(0)` holds [`SpineUniforms`]; `group(1)` is the atlas layout from
/// [`super::texture::atlas_bind_group_layout`].
pub const SPINE_SHADER: &str = r"
struct SpineUniforms {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> spine: SpineUniforms;
@group(1) @binding(0) var atlas_texture: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct VsIn {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) light: vec4<f32>,
    @location(3) dark: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) light: vec4<f32>,
    @location(2) dark: vec4<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = spine.view_proj * vec4<f32>(v.position, 0.0, 1.0);
    out.uv = v.uv;
    out.light = v.light;
    out.dark = v.dark;
    return out;
}

// Spine premultiplied two-color tint (spine-webgl `Shader.newTwoColoredTextured`):
// `light` is premultiplied, `dark.rgb` is pre-scaled by `light.a`, and `dark.a == 1`.
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let tex = textureSample(atlas_texture, atlas_sampler, in.uv);
    let alpha = tex.a * in.light.a;
    let rgb = ((tex.a - 1.0) * in.dark.a + 1.0 - tex.rgb) * in.dark.rgb + tex.rgb * in.light.rgb;
    return vec4<f32>(rgb, alpha);
}
";

/// Initial GPU vertex buffer capacity (vertices) before the first grow.
const INITIAL_VERTEX_CAPACITY: u64 = 4096;
/// Initial GPU index buffer capacity (indices) before the first grow.
const INITIAL_INDEX_CAPACITY: u64 = 8192;

/// Errors raised while batching a drawable.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BatchError {
    /// Per-vertex attribute slices disagree in length.
    #[error(
        "spine drawable attribute lengths differ: positions={positions} uvs={uvs} colors={colors} dark_colors={dark_colors}"
    )]
    AttributeLengthMismatch {
        /// Position count.
        positions: usize,
        /// UV count.
        uvs: usize,
        /// Light tint count.
        colors: usize,
        /// Dark tint count.
        dark_colors: usize,
    },
    /// An index references a vertex outside the drawable.
    #[error("spine drawable index {index} is out of range for {vertex_count} vertices")]
    IndexOutOfRange {
        /// The offending index.
        index: u16,
        /// Vertex count of the drawable.
        vertex_count: usize,
    },
    /// The frame's combined vertex count no longer fits a `u32` index.
    #[error("spine frame exceeds u32 vertex capacity")]
    VertexOverflow,
}

/// Spine slot blend mode, mapped to premultiplied-alpha `wgpu` blend factors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpineBlendMode {
    /// Source-over.
    Normal,
    /// Additive.
    Additive,
    /// Multiply.
    Multiply,
    /// Screen.
    Screen,
}

impl SpineBlendMode {
    /// All four modes in pipeline-table order.
    pub const ALL: [Self; 4] = [Self::Normal, Self::Additive, Self::Multiply, Self::Screen];

    /// Index into a four-entry pipeline table.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Normal => 0,
            Self::Additive => 1,
            Self::Multiply => 2,
            Self::Screen => 3,
        }
    }

    /// Premultiplied-alpha blend state for this mode.
    ///
    /// Mirrors spine-webgl's PMA table (`srcRgbPma`, `dstRgb`, `srcAlpha = ONE`,
    /// `dstAlpha = dstRgb`).
    #[must_use]
    pub const fn blend_state(self) -> wgpu::BlendState {
        use wgpu::BlendFactor as F;
        let (src_color, dst) = match self {
            Self::Normal => (F::One, F::OneMinusSrcAlpha),
            Self::Additive => (F::One, F::One),
            Self::Multiply => (F::Dst, F::OneMinusSrcAlpha),
            Self::Screen => (F::One, F::OneMinusSrc),
        };
        wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: src_color,
                dst_factor: dst,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: F::One,
                dst_factor: dst,
                operation: wgpu::BlendOperation::Add,
            },
        }
    }
}

impl From<BlendMode> for SpineBlendMode {
    fn from(mode: BlendMode) -> Self {
        match mode {
            BlendMode::Normal => Self::Normal,
            BlendMode::Additive => Self::Additive,
            BlendMode::Multiply => Self::Multiply,
            BlendMode::Screen => Self::Screen,
        }
    }
}

/// Which skeleton a batch belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RigLayer {
    /// Background stage rig (drawn first, Pass 1 only).
    Scene,
    /// Character rig (Pass 1 and the Pass 2 rim silhouette).
    Avatar,
}

/// One interleaved Spine vertex (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct SpineVertex {
    /// World position (Spine units, Y-up).
    pub position: [f32; 2],
    /// Atlas UV (Y-down texture space).
    pub uv: [f32; 2],
    /// Premultiplied light tint, `Unorm8x4`.
    pub light: [u8; 4],
    /// Dark tint (`rgb` pre-scaled by light alpha, `a = 1`), `Unorm8x4`.
    pub dark: [u8; 4],
}

impl SpineVertex {
    /// Vertex attribute layout matching [`SPINE_SHADER`] locations 0..=3.
    pub const ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
        0 => Float32x2,
        1 => Float32x2,
        2 => Unorm8x4,
        3 => Unorm8x4,
    ];

    /// Vertex buffer layout for [`SpineVertex`].
    #[must_use]
    pub const fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

/// Spine view uniforms (`mat4x4<f32>`, 64 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct SpineUniforms {
    /// Column-major orthographic view-projection.
    pub view_proj: [[f32; 4]; 4],
}

impl SpineUniforms {
    /// Wraps a view-projection matrix.
    #[must_use]
    pub fn new(view_proj: Mat4) -> Self {
        Self {
            view_proj: view_proj.to_cols_array_2d(),
        }
    }
}

/// Orthographic Y-up projection mapping the world rectangle
/// `[left, left + world_w] × [bottom, bottom + world_h]` onto clip space.
#[must_use]
pub fn view_projection(left: f32, bottom: f32, world_w: f32, world_h: f32) -> Mat4 {
    // Degenerate framing (zero-size viewport before layout) must not produce NaN/inf.
    let w = if world_w.abs() > f32::EPSILON {
        world_w
    } else {
        1.0
    };
    let h = if world_h.abs() > f32::EPSILON {
        world_h
    } else {
        1.0
    };
    Mat4::orthographic_rh(left, left + w, bottom, bottom + h, -1.0, 1.0)
}

/// [`view_projection`] for a posture's [`CamParams`] framing.
#[must_use]
pub fn view_projection_for(cam: &CamParams) -> Mat4 {
    view_projection(cam.left, cam.bottom, cam.world_w, cam.world_h)
}

/// A contiguous index range sharing rig layer, atlas page, and blend mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpineBatch {
    /// Owning rig.
    pub layer: RigLayer,
    /// Atlas page index within the rig.
    pub page: u32,
    /// Blend mode for the whole range.
    pub blend: SpineBlendMode,
    /// Range into [`SpineBatcher::indices`].
    pub indices: Range<u32>,
}

/// Borrowed per-vertex attributes of one drawable.
#[derive(Debug, Clone, Copy)]
pub struct MeshInput<'a> {
    /// World positions.
    pub positions: &'a [[f32; 2]],
    /// Atlas UVs.
    pub uvs: &'a [[f32; 2]],
    /// Premultiplied light tint per vertex.
    pub colors: &'a [[f32; 4]],
    /// Dark tint per vertex.
    pub dark_colors: &'a [[f32; 4]],
    /// Triangle list indices local to this drawable.
    pub indices: &'a [u16],
}

/// CPU-side per-frame vertex/index staging with reusable allocations.
///
/// [`SpineBatcher::begin`] clears without freeing, so steady-state frames do not allocate.
#[derive(Debug, Default)]
pub struct SpineBatcher {
    vertices: Vec<SpineVertex>,
    indices: Vec<u32>,
    batches: Vec<SpineBatch>,
}

impl SpineBatcher {
    /// Creates an empty batcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears the previous frame while keeping allocated capacity.
    pub fn begin(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.batches.clear();
    }

    /// Interleaved vertices of the current frame.
    #[must_use]
    pub fn vertices(&self) -> &[SpineVertex] {
        &self.vertices
    }

    /// Absolute `u32` indices of the current frame.
    #[must_use]
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// Draw batches in submission order.
    #[must_use]
    pub fn batches(&self) -> &[SpineBatch] {
        &self.batches
    }

    /// True when any batch belongs to `layer`.
    #[must_use]
    pub fn has_layer(&self, layer: RigLayer) -> bool {
        self.batches.iter().any(|batch| batch.layer == layer)
    }

    /// Current `(vertex, index, batch)` capacities, for allocation-reuse checks.
    #[must_use]
    pub fn capacities(&self) -> (usize, usize, usize) {
        (
            self.vertices.capacity(),
            self.indices.capacity(),
            self.batches.capacity(),
        )
    }

    /// Appends one drawable, merging it into the previous batch when layer, page, and
    /// blend mode match.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError`] when attribute lengths disagree, an index is out of range,
    /// or the frame exceeds `u32` vertex addressing. The batcher is unchanged on error.
    pub fn push_mesh(
        &mut self,
        layer: RigLayer,
        page: u32,
        blend: SpineBlendMode,
        mesh: MeshInput<'_>,
    ) -> Result<(), BatchError> {
        let vertex_count = mesh.positions.len();
        if mesh.uvs.len() != vertex_count
            || mesh.colors.len() != vertex_count
            || mesh.dark_colors.len() != vertex_count
        {
            return Err(BatchError::AttributeLengthMismatch {
                positions: vertex_count,
                uvs: mesh.uvs.len(),
                colors: mesh.colors.len(),
                dark_colors: mesh.dark_colors.len(),
            });
        }
        if let Some(&index) = mesh
            .indices
            .iter()
            .find(|&&index| usize::from(index) >= vertex_count)
        {
            return Err(BatchError::IndexOutOfRange {
                index,
                vertex_count,
            });
        }
        if mesh.indices.is_empty() {
            return Ok(());
        }
        let base = u32::try_from(self.vertices.len()).map_err(|_| BatchError::VertexOverflow)?;
        // Every rebased index (`base + local`) must stay addressable as `u32`.
        u32::try_from(vertex_count)
            .ok()
            .and_then(|count| base.checked_add(count))
            .ok_or(BatchError::VertexOverflow)?;
        let index_start =
            u32::try_from(self.indices.len()).map_err(|_| BatchError::VertexOverflow)?;
        let index_end = u32::try_from(mesh.indices.len())
            .ok()
            .and_then(|count| index_start.checked_add(count))
            .ok_or(BatchError::VertexOverflow)?;

        self.vertices.extend(
            mesh.positions
                .iter()
                .zip(mesh.uvs)
                .zip(mesh.colors.iter().zip(mesh.dark_colors))
                .map(|((&position, &uv), (light, dark))| SpineVertex {
                    position,
                    uv,
                    light: pack_unorm8x4(light),
                    dark: pack_unorm8x4(dark),
                }),
        );
        self.indices
            .extend(mesh.indices.iter().map(|&index| base + u32::from(index)));

        match self.batches.last_mut() {
            Some(last)
                if last.layer == layer
                    && last.page == page
                    && last.blend == blend
                    && last.indices.end == index_start =>
            {
                last.indices.end = index_end;
            }
            _ => self.batches.push(SpineBatch {
                layer,
                page,
                blend,
                indices: index_start..index_end,
            }),
        }
        Ok(())
    }

    /// Appends `rusty_spine` combined renderables for one rig.
    ///
    /// `page_of` maps a renderable's atlas renderer object to the rig's page index.
    /// Malformed renderables are skipped (and logged) rather than aborting the frame.
    pub fn push_combined<F>(
        &mut self,
        layer: RigLayer,
        renderables: &[SkeletonCombinedRenderable],
        mut page_of: F,
    ) where
        F: FnMut(&SkeletonCombinedRenderable) -> u32,
    {
        for renderable in renderables {
            let mesh = MeshInput {
                positions: &renderable.vertices,
                uvs: &renderable.uvs,
                colors: &renderable.colors,
                dark_colors: &renderable.dark_colors,
                indices: &renderable.indices,
            };
            let page = page_of(renderable);
            if let Err(err) = self.push_mesh(layer, page, renderable.blend_mode.into(), mesh) {
                tracing::warn!(?layer, %err, "skipping malformed spine renderable");
            }
        }
    }
}

/// Converts a normalized RGBA float tint to `Unorm8x4`, clamping and rounding.
#[must_use]
pub fn pack_unorm8x4(color: &[f32; 4]) -> [u8; 4] {
    color.map(|channel| {
        let scaled = (channel.clamp(0.0, 1.0) * 255.0).round();
        // Clamped to [0, 255] above, so the cast neither truncates nor wraps.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "value is clamped to 0..=255 before the cast"
        )]
        let byte = scaled as u8;
        byte
    })
}

/// The four blend-mode pipelines for one `(format, sample_count)` target.
#[derive(Debug)]
pub struct SpinePipelines {
    pipelines: [wgpu::RenderPipeline; 4],
}

impl SpinePipelines {
    /// The pipeline for `blend`.
    #[must_use]
    pub fn get(&self, blend: SpineBlendMode) -> &wgpu::RenderPipeline {
        &self.pipelines[blend.index()]
    }

    fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        sample_count: u32,
        label: &str,
    ) -> Self {
        let pipelines = SpineBlendMode::ALL.map(|blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[SpineVertex::layout()],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // Spine meshes may be mirrored by negative bone scale; never cull.
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: sample_count,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend.blend_state()),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            })
        });
        Self { pipelines }
    }
}

/// Which target a Spine draw is recorded into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpineTarget {
    /// Pass 1 main (MSAA) color target.
    Main,
    /// Pass 2 single-sample half-resolution rim silhouette target.
    Silhouette,
}

/// GPU resources for Spine drawing: shader, pipelines, uniforms, grow-only buffers.
#[derive(Debug)]
pub struct SpinePass {
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: u64,
    index_buffer: wgpu::Buffer,
    index_capacity: u64,
    main: SpinePipelines,
    silhouette: SpinePipelines,
}

impl SpinePass {
    /// Builds pipelines for the main target (`main_format`, `sample_count`) and the
    /// single-sample `silhouette_format` rim target.
    ///
    /// `atlas_layout` must be the layout atlas bind groups were created with
    /// (`AtlasTextureUploader::layout`).
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        atlas_layout: &wgpu::BindGroupLayout,
        main_format: wgpu::TextureFormat,
        sample_count: u32,
        silhouette_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ryza-spine-shader"),
            source: wgpu::ShaderSource::Wgsl(SPINE_SHADER.into()),
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ryza-spine-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(size_of::<SpineUniforms>() as u64),
                },
                count: None,
            }],
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ryza-spine-uniforms"),
            size: size_of::<SpineUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ryza-spine-uniforms"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ryza-spine-pipeline-layout"),
            bind_group_layouts: &[&uniform_layout, atlas_layout],
            push_constant_ranges: &[],
        });
        let main = SpinePipelines::new(
            device,
            &pipeline_layout,
            &shader,
            main_format,
            sample_count,
            "ryza-spine-main",
        );
        let silhouette = SpinePipelines::new(
            device,
            &pipeline_layout,
            &shader,
            silhouette_format,
            1,
            "ryza-spine-silhouette",
        );
        let vertex_capacity = INITIAL_VERTEX_CAPACITY;
        let index_capacity = INITIAL_INDEX_CAPACITY;
        Self {
            uniform_buffer,
            uniform_bind_group,
            vertex_buffer: create_vertex_buffer(device, vertex_capacity),
            vertex_capacity,
            index_buffer: create_index_buffer(device, index_capacity),
            index_capacity,
            main,
            silhouette,
        }
    }

    /// Pipelines for `target`.
    #[must_use]
    pub fn pipelines(&self, target: SpineTarget) -> &SpinePipelines {
        match target {
            SpineTarget::Main => &self.main,
            SpineTarget::Silhouette => &self.silhouette,
        }
    }

    /// Current GPU `(vertex, index)` buffer capacities in elements.
    #[must_use]
    pub fn buffer_capacities(&self) -> (u64, u64) {
        (self.vertex_capacity, self.index_capacity)
    }

    /// Writes the view-projection uniform and uploads the batcher's vertex/index streams,
    /// growing the GPU buffers (power-of-two) only when the frame exceeds capacity.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batcher: &SpineBatcher,
        view_proj: Mat4,
    ) {
        queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::bytes_of(&SpineUniforms::new(view_proj)),
        );
        let vertex_count = batcher.vertices().len() as u64;
        if vertex_count > self.vertex_capacity {
            self.vertex_capacity = grown_capacity(vertex_count);
            self.vertex_buffer = create_vertex_buffer(device, self.vertex_capacity);
        }
        let index_count = batcher.indices().len() as u64;
        if index_count > self.index_capacity {
            self.index_capacity = grown_capacity(index_count);
            self.index_buffer = create_index_buffer(device, self.index_capacity);
        }
        if vertex_count > 0 {
            queue.write_buffer(
                &self.vertex_buffer,
                0,
                bytemuck::cast_slice(batcher.vertices()),
            );
        }
        if index_count > 0 {
            queue.write_buffer(
                &self.index_buffer,
                0,
                bytemuck::cast_slice(batcher.indices()),
            );
        }
    }

    /// Records every uploaded batch whose layer passes `include` into `pass`.
    ///
    /// Batches whose atlas bind group is missing (textures evicted or not yet uploaded)
    /// are skipped.
    pub fn draw<'g, B, I>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batcher: &SpineBatcher,
        target: SpineTarget,
        mut include: I,
        mut bind_group_for: B,
    ) where
        I: FnMut(RigLayer) -> bool,
        B: FnMut(RigLayer, u32) -> Option<&'g wgpu::BindGroup>,
    {
        if batcher.indices().is_empty() {
            return;
        }
        let pipelines = self.pipelines(target);
        pass.set_bind_group(0, &self.uniform_bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        let mut bound: Option<SpineBlendMode> = None;
        for batch in batcher.batches() {
            if !include(batch.layer) {
                continue;
            }
            let Some(bind_group) = bind_group_for(batch.layer, batch.page) else {
                continue;
            };
            if bound != Some(batch.blend) {
                pass.set_pipeline(pipelines.get(batch.blend));
                bound = Some(batch.blend);
            }
            pass.set_bind_group(1, bind_group, &[]);
            pass.draw_indexed(batch.indices.start..batch.indices.end, 0, 0..1);
        }
    }
}

fn grown_capacity(required: u64) -> u64 {
    required.checked_next_power_of_two().unwrap_or(required)
}

fn create_vertex_buffer(device: &wgpu::Device, capacity: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ryza-spine-vertices"),
        size: capacity * size_of::<SpineVertex>() as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_index_buffer(device: &wgpu::Device, capacity: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ryza-spine-indices"),
        size: capacity * size_of::<u32>() as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
