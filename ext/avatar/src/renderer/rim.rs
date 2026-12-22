//! Screen-space rim light: half-resolution avatar silhouette target plus the full-screen
//! additive `rim.wgsl` post-process (legacy Pattern 1 additive overlay,
//! `legacy/src/lib/avatar/engine/avatar-engine.ts` `rimTexture`/`rimSprite`).

use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};

use super::render_target;
use super::texture::{linear_sampler, sampler_layout_entry, texture_layout_entry};
use crate::types::LightConfig;

/// WGSL source of the standalone rim shader.
pub(super) const RIM_SHADER: &str = include_str!("rim.wgsl");

/// Format of the half-resolution silhouette target (`rim_texture`).
pub const RIM_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Legacy default light direction in degrees (`RimFilter.updateLight`).
pub(super) const DEFAULT_RIM_DIRECTION_DEG: f32 = 220.0;
/// Legacy default glow width in logical pixels.
pub(super) const DEFAULT_RIM_GLOW_WIDTH: f32 = 12.0;
/// Legacy default glow falloff power.
pub(super) const DEFAULT_RIM_GLOW_POWER: f32 = 2.4;
/// Legacy default rim opacity.
pub(super) const DEFAULT_RIM_OPACITY: f32 = 0.7;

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
    /// Uniforms for `light` in a viewport of `viewport` logical pixels (legacy
    /// `RimFilter.updateLight`). Missing or invalid fields fall back to the defaults.
    #[must_use]
    pub fn new(viewport: [f32; 2], light: &LightConfig) -> Self {
        let positive = |value: Option<f32>| value.filter(|v| v.is_finite() && *v > 0.0);
        let direction = light
            .direction
            .filter(|deg| deg.is_finite())
            .unwrap_or(DEFAULT_RIM_DIRECTION_DEG);
        let glow = positive(light.rim_glow_width).unwrap_or(DEFAULT_RIM_GLOW_WIDTH);
        let opacity = light
            .rim_opacity
            .filter(|o| o.is_finite() && *o >= 0.0)
            .unwrap_or(DEFAULT_RIM_OPACITY);
        let (sin, cos) = direction.to_radians().sin_cos();
        let [_, r, g, b] = light.color.unwrap_or(0).to_be_bytes();
        Self {
            u_texel: viewport.map(|side| 1.0 / side.max(1.0)),
            u_light: [cos * glow, sin * glow],
            u_rim_color: [r, g, b].map(|channel| f32::from(channel) / 255.0),
            u_rim_opacity: opacity,
            u_glow_power: positive(light.rim_glow_power).unwrap_or(DEFAULT_RIM_GLOW_POWER),
            padding: [0.0; 3],
        }
    }
}

/// Half-resolution (`0.5×`, at least 1×1) rim silhouette size for an output size.
#[must_use]
pub fn rim_target_size(output: [u32; 2]) -> [u32; 2] {
    [(output[0] / 2).max(1), (output[1] / 2).max(1)]
}

/// Additive `Src = One, Dst = One` blend used by Pass 3.
const RIM_BLEND: wgpu::BlendState = {
    let add = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    wgpu::BlendState {
        color: add,
        alpha: add,
    }
};

/// The half-resolution silhouette.
pub(super) struct RimTarget {
    size: [u32; 2],
    /// Pass 2 attachment.
    pub(super) view: wgpu::TextureView,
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
                texture_layout_entry(1),
                sampler_layout_entry(2),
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
        let sampler = linear_sampler(device);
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

    /// Uploads `uniforms` and returns the silhouette target for `output_size`, reallocating
    /// it only when the size changed.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        output_size: [u32; 2],
        uniforms: &RimUniforms,
    ) -> &RimTarget {
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(uniforms));
        let size = rim_target_size(output_size);
        // Release an outgoing silhouette before allocating its replacement.
        self.target.take_if(|target| target.size != size);
        self.target.get_or_insert_with(|| {
            let view = render_target(
                device,
                "ryza-rim-texture",
                size,
                1,
                RIM_TEXTURE_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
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
            RimTarget {
                size,
                view,
                bind_group,
            }
        })
    }

    /// Records the full-screen additive triangle (Pass 3). No-op before
    /// [`RimPass::prepare`].
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(target) = &self.target else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}
