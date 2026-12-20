//! Screen-space rim light: half-resolution avatar silhouette target plus the full-screen
//! additive `rim.wgsl` post-process (legacy Pattern 1 additive overlay,
//! `legacy/src/lib/avatar/engine/avatar-engine.ts` `rimTexture`/`rimSprite`).

use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};

use crate::types::LightConfig;

/// WGSL source of the standalone rim shader.
pub const RIM_SHADER: &str = include_str!("rim.wgsl");

/// Format of the half-resolution silhouette target (`rim_texture`).
pub const RIM_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Legacy default light direction in degrees (`RimFilter.updateLight`).
pub const DEFAULT_RIM_DIRECTION_DEG: f32 = 220.0;
/// Legacy default glow width in logical pixels.
pub const DEFAULT_RIM_GLOW_WIDTH: f32 = 12.0;
/// Legacy default glow falloff power.
pub const DEFAULT_RIM_GLOW_POWER: f32 = 2.4;
/// Legacy default rim opacity.
pub const DEFAULT_RIM_OPACITY: f32 = 0.7;

/// Rim shader uniforms (48 bytes, WGSL uniform layout).
///
/// WGSL places `u_rim_color: vec3<f32>` at offset 16 (16-byte alignment), packs
/// `u_rim_opacity` into its fourth lane, and rounds the struct to 48 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct RimUniforms {
    /// `1 / viewport` in logical pixels.
    pub u_texel: [f32; 2],
    /// Light direction × glow width, logical pixels, UV Y-down.
    pub u_light: [f32; 2],
    /// Normalized rim RGB.
    pub u_rim_color: [f32; 3],
    /// Rim opacity.
    pub u_rim_opacity: f32,
    /// Glow falloff exponent.
    pub u_glow_power: f32,
    /// Explicit tail padding to the 16-byte struct alignment.
    pub padding: [f32; 3],
}

impl RimUniforms {
    /// Builds uniforms exactly like legacy `RimFilter.updateLight` for a viewport of
    /// `viewport_w × viewport_h` logical pixels.
    ///
    /// Missing or invalid fields fall back to legacy defaults (direction 220°, glow 12,
    /// power 2.4, opacity 0.7); `rimEnabled == false` forces opacity 0.
    #[must_use]
    pub fn from_light(viewport_w: f32, viewport_h: f32, light: Option<&LightConfig>) -> Self {
        let direction = light
            .and_then(|l| l.direction)
            .filter(|deg| deg.is_finite())
            .unwrap_or(DEFAULT_RIM_DIRECTION_DEG);
        let glow = light
            .and_then(|l| l.rim_glow_width)
            .filter(|&w| w.is_finite() && w > 0.0)
            .unwrap_or(DEFAULT_RIM_GLOW_WIDTH);
        let power = light
            .and_then(|l| l.rim_glow_power)
            .filter(|&p| p.is_finite() && p > 0.0)
            .unwrap_or(DEFAULT_RIM_GLOW_POWER);
        let mut opacity = light
            .and_then(|l| l.rim_opacity)
            .filter(|&o| o.is_finite() && o >= 0.0)
            .unwrap_or(DEFAULT_RIM_OPACITY);
        if light.is_some_and(|l| !l.rim_on()) {
            opacity = 0.0;
        }
        let rad = direction.to_radians();
        Self {
            u_texel: [1.0 / viewport_w.max(1.0), 1.0 / viewport_h.max(1.0)],
            u_light: [rad.cos() * glow, rad.sin() * glow],
            u_rim_color: rim_color_rgb(light.and_then(|l| l.color)),
            u_rim_opacity: opacity,
            u_glow_power: power,
            padding: [0.0; 3],
        }
    }
}

/// Converts a `0xRRGGBB` number to normalized RGB with JavaScript `Number(x) >>> 0`
/// semantics (missing, NaN, or infinite → black; negatives wrap modulo 2³²).
#[must_use]
pub fn rim_color_rgb(color: Option<f32>) -> [f32; 3] {
    let [_, r, g, b] = color.map_or(0, js_to_uint32).to_be_bytes();
    [r, g, b].map(|channel| f32::from(channel) / 255.0)
}

/// ECMAScript `ToUint32`.
fn js_to_uint32(value: f32) -> u32 {
    if !value.is_finite() {
        return 0;
    }
    let wrapped = f64::from(value).trunc().rem_euclid(4_294_967_296.0);
    // `rem_euclid` keeps the value in [0, 2^32), so the cast is exact.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value is reduced into 0..2^32 before the cast"
    )]
    let out = wrapped as u32;
    out
}

/// Half-resolution (`0.5×`, at least 1×1) rim silhouette size for an output size.
#[must_use]
pub fn rim_target_size(output: [u32; 2]) -> [u32; 2] {
    [(output[0] / 2).max(1), (output[1] / 2).max(1)]
}

/// Additive `Src = One, Dst = One` blend used by Pass 3.
pub const RIM_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

struct RimTarget {
    size: [u32; 2],
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

/// GPU resources for Pass 2 (silhouette target) and Pass 3 (additive composite).
pub struct RimPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    target: Option<RimTarget>,
}

impl std::fmt::Debug for RimPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RimPass")
            .field("target_size", &self.target_size())
            .finish_non_exhaustive()
    }
}

impl RimPass {
    /// Builds the Pass 3 pipeline compositing onto an `output_format` target.
    #[must_use]
    pub fn new(device: &wgpu::Device, output_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ryza-rim-shader"),
            source: wgpu::ShaderSource::Wgsl(RIM_SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ryza-rim-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(size_of::<RimUniforms>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ryza-rim-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ryza-rim-composite"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: output_format,
                    blend: Some(RIM_BLEND),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ryza-rim-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ryza-rim-uniforms"),
            size: size_of::<RimUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            layout,
            sampler,
            uniform_buffer,
            target: None,
        }
    }

    /// (Re)creates the silhouette texture when the half-resolution size changes.
    pub fn ensure_target(&mut self, device: &wgpu::Device, output_size: [u32; 2]) {
        let size = rim_target_size(output_size);
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        // Release the outgoing silhouette before allocating its replacement.
        self.target = None;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ryza-rim-texture"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: RIM_TEXTURE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ryza-rim-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.target = Some(RimTarget {
            size,
            view,
            bind_group,
        });
    }

    /// Current silhouette size, if allocated.
    #[must_use]
    pub fn target_size(&self) -> Option<[u32; 2]> {
        self.target.as_ref().map(|t| t.size)
    }

    /// The silhouette render view (Pass 2 attachment), if allocated.
    #[must_use]
    pub fn silhouette_view(&self) -> Option<&wgpu::TextureView> {
        self.target.as_ref().map(|t| &t.view)
    }

    /// Uploads this frame's rim uniforms.
    pub fn write_uniforms(&self, queue: &wgpu::Queue, uniforms: &RimUniforms) {
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(uniforms));
    }

    /// Records the full-screen additive triangle (Pass 3). No-op before
    /// [`RimPass::ensure_target`].
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(target) = &self.target else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}
