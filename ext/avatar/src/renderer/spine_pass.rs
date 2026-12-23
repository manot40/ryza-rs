//! Spine 4.2 mesh batching and the premultiplied two-color `wgpu` pipelines.
//!
//! [`SpineBatcher`] turns per-frame drawables (positions, UVs, light/dark tint, `u16`
//! indices, blend mode) into one interleaved vertex stream plus `u32` index
//! stream, merging contiguous drawables that share rig layer and blend mode.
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
use rusty_spine::draw::CombinedRenderable;
use thiserror::Error;

use super::rim::RIM_TEXTURE_FORMAT;
use super::{FrameSnapshot, RendererConfig};
use crate::controllers::camera::Placement;

/// WGSL source of the Spine two-color tint shader.
///
/// `group(0)` holds [`SpineUniforms`]; `group(1)` is the atlas layout from
/// [`super::texture::AtlasTextureUploader::layout`].
pub(super) const SPINE_SHADER: &str = include_str!("spine_pass.wgsl");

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

/// Every Spine blend mode, in pipeline-table order (`mode as usize`).
pub(super) const BLEND_MODES: [BlendMode; 4] = [
    BlendMode::Normal,
    BlendMode::Additive,
    BlendMode::Multiply,
    BlendMode::Screen,
];

/// Premultiplied-alpha blend state for `mode`.
///
/// Mirrors spine-webgl's PMA table (`srcRgbPma`, `dstRgb`, `srcAlpha = ONE`,
/// `dstAlpha = dstRgb`).
pub(super) const fn blend_state(mode: BlendMode) -> wgpu::BlendState {
    use wgpu::BlendFactor as F;
    let (src_color, dst_color, dst_alpha) = match mode {
        BlendMode::Normal => (F::One, F::OneMinusSrcAlpha, F::OneMinusSrcAlpha),
        BlendMode::Additive => (F::One, F::One, F::One),
        BlendMode::Multiply => (F::Dst, F::OneMinusSrcAlpha, F::OneMinusSrcAlpha),
        BlendMode::Screen => (F::One, F::OneMinusSrc, F::OneMinusSrcAlpha),
    };
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: src_color,
            dst_factor: dst_color,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: F::One,
            dst_factor: dst_alpha,
            operation: wgpu::BlendOperation::Add,
        },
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

/// A contiguous index range sharing rig layer and blend mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpineBatch {
    /// Owning rig.
    pub layer: RigLayer,
    /// Blend mode for the whole range.
    pub blend: BlendMode,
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

    /// Appends one drawable, merging it into the previous batch when layer and
    /// blend mode match.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError`] when attribute lengths disagree, an index is out of range,
    /// or the frame exceeds `u32` vertex addressing. The batcher is unchanged on error.
    pub fn push_mesh(
        &mut self,
        layer: RigLayer,
        blend: BlendMode,
        mesh: MeshInput<'_>,
    ) -> Result<(), BatchError> {
        self.push_mesh_at(layer, blend, mesh, Placement::IDENTITY)
    }

    /// Like [`Self::push_mesh`], drawn at `placement`.
    ///
    /// # Errors
    ///
    /// Returns [`BatchError`] when attribute lengths disagree, an index is out of range,
    /// or the frame exceeds `u32` vertex addressing. The batcher is unchanged on error.
    pub fn push_mesh_at(
        &mut self,
        layer: RigLayer,
        blend: BlendMode,
        mesh: MeshInput<'_>,
        placement: Placement,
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
                    position: [
                        position[0] * placement.scale + placement.x,
                        position[1] * placement.scale + placement.y,
                    ],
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
                    && last.blend == blend
                    && last.indices.end == index_start =>
            {
                last.indices.end = index_end;
            }
            _ => self.batches.push(SpineBatch {
                layer,
                blend,
                indices: index_start..index_end,
            }),
        }
        Ok(())
    }

    /// Appends `rusty_spine` combined renderables for one rig.
    ///
    /// Malformed renderables are skipped (and logged) rather than aborting the frame.
    /// ponytail: one atlas per rig (every bundled atlas has one page and `.crf` import
    /// rejects more); key batches by `attachment_renderer_object` if that ever changes.
    pub fn push_combined(
        &mut self,
        layer: RigLayer,
        renderables: &[CombinedRenderable],
        placement: Placement,
    ) {
        for renderable in renderables {
            let mesh = MeshInput {
                positions: &renderable.vertices,
                uvs: &renderable.uvs,
                colors: &renderable.colors,
                dark_colors: &renderable.dark_colors,
                indices: &renderable.indices,
            };
            if let Err(err) = self.push_mesh_at(layer, renderable.blend_mode, mesh, placement) {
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

/// One pipeline per [`BLEND_MODES`] entry for a `(format, sample_count)` target.
fn blend_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    config: RendererConfig,
    label: &str,
) -> [wgpu::RenderPipeline; 4] {
    BLEND_MODES.map(|blend| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(SpineVertex::layout())],
            },
            // The default never culls: Spine meshes may be mirrored by negative bone scale.
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: config.sample_count,
                ..wgpu::MultisampleState::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.target_format,
                    blend: Some(blend_state(blend)),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    })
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
    main: [wgpu::RenderPipeline; 4],
    silhouette: [wgpu::RenderPipeline; 4],
}

impl SpinePass {
    /// Builds pipelines for the `main_config` target and the single-sample rim silhouette.
    ///
    /// `atlas_layout` must be the layout atlas bind groups were created with
    /// (`AtlasTextureUploader::layout`).
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        atlas_layout: &wgpu::BindGroupLayout,
        main_config: RendererConfig,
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
            bind_group_layouts: &[Some(&uniform_layout), Some(atlas_layout)],
            immediate_size: 0,
        });
        let silhouette_config = RendererConfig {
            target_format: RIM_TEXTURE_FORMAT,
            sample_count: 1,
        };
        let pipelines =
            |config, label| blend_pipelines(device, &pipeline_layout, &shader, config, label);
        let main = pipelines(main_config, "ryza-spine-main");
        let silhouette = pipelines(silhouette_config, "ryza-spine-silhouette");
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

    /// Records `frame`'s uploaded batches for `target` into `pass`.
    ///
    /// Batches whose atlas is missing (evicted or not yet uploaded) are skipped.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: SpineTarget,
        frame: &FrameSnapshot,
    ) {
        let pipelines = match target {
            SpineTarget::Main => &self.main,
            SpineTarget::Silhouette => &self.silhouette,
        };
        pass.set_bind_group(0, &self.uniform_bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        for batch in frame.batcher.batches() {
            if target == SpineTarget::Silhouette && batch.layer != RigLayer::Avatar {
                continue;
            }
            let Some(atlas) = frame.atlas(batch.layer) else {
                continue;
            };
            pass.set_pipeline(&pipelines[batch.blend as usize]);
            pass.set_bind_group(1, atlas, &[]);
            pass.draw_indexed(batch.indices.clone(), 0, 0..1);
        }
    }
}

fn grown_capacity(required: u64) -> u64 {
    required.next_power_of_two()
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
