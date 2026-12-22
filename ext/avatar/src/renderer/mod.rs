//! Avatar stage renderer: premultiplied atlas upload, Spine mesh batching, and the
//! 3-pass Pattern 1 additive rim render graph.
//!
//! - **Pass 1** (main target, `sample_count` MSAA): clear to the scene background
//!   `#291c12`, draw the `scene` rig, then the `avatar` rig, resolving into the
//!   caller's output view.
//! - **Pass 2** (`0.5×` single-sample [`rim::RIM_TEXTURE_FORMAT`] silhouette): clear to
//!   transparent black and draw only the `avatar` rig.
//! - **Pass 3** (resolved output, `LoadOp::Load`): full-screen `rim.wgsl` triangle with
//!   additive `Src = One, Dst = One` blending.
//!
//! Passes 2 and 3 are skipped when the frame has no rim light or no avatar geometry.

pub mod rim;
pub mod spine_pass;
pub mod texture;

#[cfg(test)]
pub(crate) mod test_gpu;
#[cfg(test)]
mod tests;

use glam::Mat4;

use crate::types::LightConfig;
use rim::{RimPass, RimUniforms};
use spine_pass::{RigLayer, SpineBatcher, SpinePass, SpineTarget};

/// Pass 1 clear colour: `#291c12`, opaque (legacy `Application.init({ background })`).
pub const SCENE_CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 41.0 / 255.0,
    g: 28.0 / 255.0,
    b: 18.0 / 255.0,
    a: 1.0,
};

/// Preferred Pass 1 MSAA sample count.
///
/// Android renders without MSAA: high-DPI (~3x DPR) screens hide edge aliasing, and it
/// avoids the tile-based (TBDR) resolve and bandwidth cost.
const SAMPLE_COUNT: u32 = if cfg!(target_os = "android") { 1 } else { 4 };

/// Output format and Pass 1 MSAA sample count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererConfig {
    /// Format of the caller-supplied output view (`Rgba8Unorm` or `Bgra8Unorm`).
    pub target_format: wgpu::TextureFormat,
    /// Pass 1 MSAA sample count.
    pub sample_count: u32,
}

impl RendererConfig {
    /// The platform's config for `target_format` views, without MSAA where unsupported.
    #[must_use]
    pub fn for_target(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let supported = target_format
            .guaranteed_format_features(device.features())
            .flags
            .sample_count_supported(SAMPLE_COUNT);
        Self {
            target_format,
            sample_count: if supported { SAMPLE_COUNT } else { 1 },
        }
    }
}

/// CPU-side snapshot of one stepped frame, `Send` so the `!Send` Spine engine thread can
/// hand batched geometry and atlas bind groups to the `nsh-gpu` render thread.
#[derive(Debug, Default)]
pub struct FrameSnapshot {
    /// Monotonic frame sequence number (`0` = empty/unrendered).
    pub seq: u64,
    /// Batched Spine vertices, indices, and draw ranges (reused across frames).
    pub batcher: SpineBatcher,
    /// World → clip transform.
    pub view_proj: Mat4,
    /// Viewport size in logical (CSS) pixels; rim glow widths are in these units.
    pub logical_size: [f32; 2],
    /// The scene's rim light; `None` when it has none or the rim is turned off.
    pub rim: Option<LightConfig>,
    /// Scene atlas, if resident.
    pub scene_atlas: Option<wgpu::BindGroup>,
    /// Avatar atlas, if resident.
    pub avatar_atlas: Option<wgpu::BindGroup>,
}

impl FrameSnapshot {
    /// The atlas `layer`'s batches sample.
    fn atlas(&self, layer: RigLayer) -> Option<&wgpu::BindGroup> {
        match layer {
            RigLayer::Scene => self.scene_atlas.as_ref(),
            RigLayer::Avatar => self.avatar_atlas.as_ref(),
        }
    }

    /// Drops the atlas handles, so a recycled snapshot never keeps a replaced atlas in VRAM.
    pub fn release_atlases(&mut self) {
        self.scene_atlas = None;
        self.avatar_atlas = None;
    }
}

struct MsaaTarget {
    size: [u32; 2],
    view: wgpu::TextureView,
}

/// Multi-pass avatar renderer writing into a caller-supplied output view.
pub struct AvatarRenderer {
    config: RendererConfig,
    spine: SpinePass,
    rim: RimPass,
    msaa: Option<MsaaTarget>,
}

impl std::fmt::Debug for AvatarRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarRenderer")
            .field("config", &self.config)
            .field("msaa_size", &self.msaa.as_ref().map(|m| m.size))
            .finish_non_exhaustive()
    }
}

impl AvatarRenderer {
    /// Builds pipelines for `config`.
    ///
    /// `atlas_layout` must be the layout rig textures were uploaded with
    /// (`AtlasTextureUploader::layout`).
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        atlas_layout: &wgpu::BindGroupLayout,
        config: RendererConfig,
    ) -> Self {
        Self {
            spine: SpinePass::new(device, atlas_layout, config),
            rim: RimPass::new(device, config.target_format),
            msaa: None,
            config,
        }
    }

    /// Active configuration.
    #[must_use]
    pub fn config(&self) -> RendererConfig {
        self.config
    }

    /// Clears `output` to [`SCENE_CLEAR_COLOR`] without drawing geometry (used before the
    /// first stepped frame arrives).
    pub fn clear_only(encoder: &mut wgpu::CommandEncoder, output: &wgpu::TextureView) {
        let load = wgpu::LoadOp::Clear(SCENE_CLEAR_COLOR);
        begin_pass(encoder, "ryza-pass1-clear", output, None, load);
    }

    /// Uploads `frame` and records Passes 1–3 into `encoder`, targeting `output`
    /// (`output_size` physical pixels, format `config.target_format`). A zero-sized output
    /// records nothing.
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        output_size: [u32; 2],
        frame: &FrameSnapshot,
    ) {
        if output_size.contains(&0) {
            return;
        }
        self.spine
            .upload(device, queue, &frame.batcher, frame.view_proj);
        self.ensure_msaa_target(device, output_size);

        // Pass 1: background, scene rig, avatar rig (MSAA → resolve into `output`).
        {
            let (view, resolve_target) = match &self.msaa {
                Some(msaa) => (&msaa.view, Some(output)),
                None => (output, None),
            };
            let load = wgpu::LoadOp::Clear(SCENE_CLEAR_COLOR);
            let mut pass = begin_pass(encoder, "ryza-pass1-main", view, resolve_target, load);
            self.spine.draw(&mut pass, SpineTarget::Main, frame);
        }

        let Some(light) = &frame.rim else {
            return;
        };
        if !frame.batcher.has_layer(RigLayer::Avatar) {
            return;
        }
        let uniforms = RimUniforms::new(frame.logical_size, light);
        let rim = self.rim.prepare(device, queue, output_size, &uniforms);

        // Pass 2: avatar-only silhouette into the half-resolution rim texture.
        {
            let load = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            let mut pass = begin_pass(encoder, "ryza-pass2-rim-silhouette", &rim.view, None, load);
            self.spine.draw(&mut pass, SpineTarget::Silhouette, frame);
        }

        // Pass 3: additive full-screen rim over the resolved output.
        let load = wgpu::LoadOp::Load;
        let mut pass = begin_pass(encoder, "ryza-pass3-rim-composite", output, None, load);
        self.rim.draw(&mut pass);
    }

    fn ensure_msaa_target(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if self.config.sample_count <= 1 || self.msaa.as_ref().is_some_and(|m| m.size == size) {
            return;
        }
        // Drop the outgoing MSAA target before allocating the resized one.
        self.msaa = None;
        let view = render_target(
            device,
            "ryza-pass1-msaa",
            size,
            self.config.sample_count,
            self.config.target_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        self.msaa = Some(MsaaTarget { size, view });
    }
}

/// Begins a render pass with one colour attachment; a resolved (MSAA) one is not kept.
fn begin_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    resolve_target: Option<&wgpu::TextureView>,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'e> {
    let store = if resolve_target.is_some() {
        wgpu::StoreOp::Discard
    } else {
        wgpu::StoreOp::Store
    };
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target,
            ops: wgpu::Operations { load, store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Creates a 2D colour target and returns its view.
fn render_target(
    device: &wgpu::Device,
    label: &str,
    [width, height]: [u32; 2],
    sample_count: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}
