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
//! Passes 2 and 3 are skipped when the rim is disabled, the scene has no light block,
//! or no avatar geometry was batched (legacy `rimOn` in
//! `legacy/src/lib/avatar/engine/avatar-engine.ts`).

pub mod rim;
pub mod spine_pass;
pub mod texture;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll, Wake, Waker};

use glam::Mat4;
use rusty_spine::draw::CombinedDrawBuffer;
use thiserror::Error;

use crate::spine_rig::DualRigStage;
use crate::types::LightConfig;
use rim::{RIM_TEXTURE_FORMAT, RimPass, RimUniforms};
use spine_pass::{RigLayer, SpineBatcher, SpinePass, SpineTarget};
use texture::ATLAS_TEXTURE_FORMAT;

/// Scene background colour as `0xRRGGBB` (legacy `Application.init({ background })`).
pub const SCENE_BACKGROUND_RGB: u32 = 0x0029_1c12;

/// Pass 1 clear colour: `rgb(41, 28, 18)`, opaque.
pub const SCENE_CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 41.0 / 255.0,
    g: 28.0 / 255.0,
    b: 18.0 / 255.0,
    a: 1.0,
};

/// Default output format; matches [`ATLAS_TEXTURE_FORMAT`] so CPU-premultiplied sRGB
/// atlases blend without an extra sRGB decode/encode.
pub const DEFAULT_TARGET_FORMAT: wgpu::TextureFormat = ATLAS_TEXTURE_FORMAT;

/// Desktop Pass 1 MSAA sample count.
pub const DESKTOP_SAMPLE_COUNT: u32 = 4;
/// Android Pass 1 MSAA sample count.
///
/// `1`: high-DPI (~3x DPR) mobile screens hide edge aliasing, and skipping MSAA avoids the
/// tile-based (TBDR) resolve and bandwidth cost. The production `AvatarGpuRenderer` and
/// [`RendererConfig::default`] both read this constant.
pub const ANDROID_SAMPLE_COUNT: u32 = 1;

/// Native backends the stage renders with (no GL, no WebGPU).
pub const RENDER_BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN
    .union(wgpu::Backends::METAL)
    .union(wgpu::Backends::DX12);

/// Errors raised while acquiring GPU resources.
#[derive(Debug, Error)]
pub enum RendererError {
    /// No Vulkan/Metal/DX12 adapter (including a software fallback) is available.
    #[error("no compatible GPU adapter (Vulkan, Metal, or DX12) was found")]
    NoAdapter,
    /// The adapter refused to create a device.
    #[error("failed to create GPU device: {0}")]
    RequestDevice(#[from] wgpu::RequestDeviceError),
}

/// Drives a future to completion on the current thread.
///
/// `wgpu` native futures (adapter/device requests, error scopes) resolve without an
/// external executor, so a park/unpark waker is sufficient.
pub fn block_on<F: Future>(future: F) -> F::Output {
    struct ThreadWaker(std::thread::Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// The process-wide `wgpu` instance, restricted to [`RENDER_BACKENDS`].
///
/// Every stage (and every GPU test) clones this one instance instead of creating its
/// own. The Vulkan loader is not safe against one thread creating or destroying a
/// `VkInstance` while another calls `vkSetDebugUtilsObjectNameEXT` (which `wgpu-hal`
/// does for every labelled object in debug builds): parallel `renderer::tests`
/// segfaulted inside `libvulkan.so` (loader 1.4.341) that way. One instance that lives
/// for the whole process removes the race and the per-stage instance setup.
#[must_use]
pub fn shared_instance() -> wgpu::Instance {
    static INSTANCE: LazyLock<wgpu::Instance> = LazyLock::new(|| {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: RENDER_BACKENDS,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            backend_options: wgpu::BackendOptions::default(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    });
    INSTANCE.clone()
}

/// Chooses the Pass 1 sample count for a format.
///
/// `1` and `4` follow WebGPU guarantees; other counts (e.g. `2`) need the
/// adapter-specific format feature. Unsupported requests fall back to `4`, then `1`.
#[must_use]
pub fn pick_sample_count(
    flags: wgpu::TextureFormatFeatureFlags,
    adapter_specific_formats: bool,
    requested: u32,
) -> u32 {
    let allowed = |count: u32| {
        count == 1
            || (flags.sample_count_supported(count) && (count == 4 || adapter_specific_formats))
    };
    if allowed(requested) {
        requested
    } else if allowed(4) {
        4
    } else {
        1
    }
}

/// Instance, adapter, device, and queue for the avatar stage.
#[derive(Debug)]
pub struct GpuContext {
    /// The `wgpu` instance (needed to create presentation surfaces).
    pub instance: wgpu::Instance,
    /// The selected adapter.
    pub adapter: wgpu::Adapter,
    /// The logical device.
    pub device: wgpu::Device,
    /// The submission queue.
    pub queue: wgpu::Queue,
}

impl GpuContext {
    /// Selects an adapter (hardware first, then the software fallback) compatible with
    /// `compatible_surface`, and creates a device.
    ///
    /// # Errors
    ///
    /// [`RendererError::NoAdapter`] when no adapter exists, or
    /// [`RendererError::RequestDevice`] when device creation fails.
    pub fn new_blocking(
        instance: wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self, RendererError> {
        let request = |force_fallback_adapter: bool| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter,
                compatible_surface,
                ..Default::default()
            }))
            .ok()
        };
        let adapter = request(false)
            .or_else(|| request(true))
            .ok_or(RendererError::NoAdapter)?;
        let required_features =
            adapter.features() & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ryza-avatar-device"),
            required_features,
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        }))?;
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }

    /// [`GpuContext::new_blocking`] without a surface (offscreen rendering and tests).
    ///
    /// # Errors
    ///
    /// See [`GpuContext::new_blocking`].
    pub fn new_headless() -> Result<Self, RendererError> {
        Self::new_blocking(shared_instance(), None)
    }

    /// The Pass 1 sample count this device supports for `format`, honouring `requested`
    /// when possible (see [`pick_sample_count`]).
    #[must_use]
    pub fn resolve_sample_count(&self, format: wgpu::TextureFormat, requested: u32) -> u32 {
        pick_sample_count(
            self.adapter.get_texture_format_features(format).flags,
            self.device
                .features()
                .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES),
            requested,
        )
    }
}

/// Output format and Pass 1 MSAA sample count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererConfig {
    /// Format of the caller-supplied output view (`Rgba8Unorm`, or `Bgra8Unorm` for
    /// surfaces that require it).
    pub target_format: wgpu::TextureFormat,
    /// Pass 1 MSAA sample count (resolve with [`GpuContext::resolve_sample_count`]).
    pub sample_count: u32,
}

impl Default for RendererConfig {
    fn default() -> Self {
        Self {
            target_format: DEFAULT_TARGET_FORMAT,
            sample_count: if cfg!(target_os = "android") {
                ANDROID_SAMPLE_COUNT
            } else {
                DESKTOP_SAMPLE_COUNT
            },
        }
    }
}

/// Per-frame camera and lighting inputs.
#[derive(Debug, Clone, Copy)]
pub struct FrameParams<'a> {
    /// World → clip transform (see [`spine_pass::view_projection_for`]).
    pub view_proj: Mat4,
    /// Viewport size in logical (CSS) pixels; rim glow widths are in these units.
    pub logical_size: [f32; 2],
    /// Scene light block (`config.light`); `None` disables the rim like legacy.
    pub light: Option<&'a LightConfig>,
    /// App-level rim toggle (legacy `config.app.rim`, `hideChara`).
    pub rim_enabled: bool,
}

impl FrameParams<'_> {
    /// True when Passes 2 and 3 should run given whether avatar geometry exists.
    #[must_use]
    pub fn rim_active(&self, has_avatar: bool) -> bool {
        self.rim_enabled && has_avatar && self.light.is_some_and(LightConfig::rim_on)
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
    /// Scene light block (`config.light`); `None` disables the rim.
    pub light: Option<LightConfig>,
    /// App-level rim toggle (`rimEnabled && !hidden`).
    pub rim_enabled: bool,
    /// Resident scene atlas page bind groups, indexed by page.
    pub scene_pages: Vec<Option<wgpu::BindGroup>>,
    /// Resident avatar atlas page bind groups, indexed by page.
    pub avatar_pages: Vec<Option<wgpu::BindGroup>>,
}

/// What a frame recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameReport {
    /// Batches recorded in Pass 1.
    pub main_batches: usize,
    /// Whether Passes 2 and 3 ran.
    pub rim_drawn: bool,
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
    batcher: SpineBatcher,
    msaa: Option<MsaaTarget>,
}

impl std::fmt::Debug for AvatarRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarRenderer")
            .field("config", &self.config)
            .field("msaa_size", &self.msaa.as_ref().map(|m| m.size))
            .field("rim", &self.rim)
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
        let config = RendererConfig {
            sample_count: config.sample_count.max(1),
            ..config
        };
        Self {
            spine: SpinePass::new(
                device,
                atlas_layout,
                config.target_format,
                config.sample_count,
                RIM_TEXTURE_FORMAT,
            ),
            rim: RimPass::new(device, config.target_format),
            batcher: SpineBatcher::new(),
            msaa: None,
            config,
        }
    }

    /// Active configuration.
    #[must_use]
    pub fn config(&self) -> RendererConfig {
        self.config
    }

    /// Clears last frame's geometry and returns the batcher to fill.
    pub fn begin_frame(&mut self) -> &mut SpineBatcher {
        self.batcher.begin();
        &mut self.batcher
    }

    /// The current frame's batched geometry.
    #[must_use]
    pub fn batcher(&self) -> &SpineBatcher {
        &self.batcher
    }

    /// The Spine GPU pass (buffer capacities, pipelines).
    #[must_use]
    pub fn spine_pass(&self) -> &SpinePass {
        &self.spine
    }

    /// The rim GPU pass (silhouette target).
    #[must_use]
    pub fn rim_pass(&self) -> &RimPass {
        &self.rim
    }

    /// Clears `output` to [`SCENE_CLEAR_COLOR`] without drawing geometry (used before the
    /// first stepped frame arrives).
    pub fn clear_only(encoder: &mut wgpu::CommandEncoder, output: &wgpu::TextureView) {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ryza-pass1-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(SCENE_CLEAR_COLOR),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    /// Uploads `snapshot` and records Passes 1–3 into `encoder`, targeting `output`
    /// (`output_size` physical pixels, format `config.target_format`).
    pub fn encode_snapshot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        output_size: [u32; 2],
        snapshot: &FrameSnapshot,
    ) -> FrameReport {
        let frame = FrameParams {
            view_proj: snapshot.view_proj,
            logical_size: snapshot.logical_size,
            light: snapshot.light.as_ref(),
            rim_enabled: snapshot.rim_enabled,
        };
        Self::encode_passes(
            &mut self.spine,
            &mut self.rim,
            &mut self.msaa,
            self.config,
            &snapshot.batcher,
            device,
            queue,
            encoder,
            output,
            output_size,
            &frame,
            |layer, page| {
                let pages = match layer {
                    RigLayer::Scene => &snapshot.scene_pages,
                    RigLayer::Avatar => &snapshot.avatar_pages,
                };
                pages
                    .get(usize::try_from(page).ok()?)
                    .and_then(Option::as_ref)
            },
        )
    }

    /// Uploads the batched geometry and records Passes 1–3 into `encoder`, targeting
    /// `output` (`output_size` physical pixels, format `config.target_format`).
    ///
    /// `bind_group_for(layer, page)` resolves atlas bind groups; batches without one are
    /// skipped. A zero-sized output records nothing.
    #[expect(
        clippy::too_many_arguments,
        reason = "GPU handles, output target, frame inputs, and texture lookup are all distinct"
    )]
    pub fn encode<'g, B>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        output_size: [u32; 2],
        frame: &FrameParams<'_>,
        bind_group_for: B,
    ) -> FrameReport
    where
        B: FnMut(RigLayer, u32) -> Option<&'g wgpu::BindGroup>,
    {
        Self::encode_passes(
            &mut self.spine,
            &mut self.rim,
            &mut self.msaa,
            self.config,
            &self.batcher,
            device,
            queue,
            encoder,
            output,
            output_size,
            frame,
            bind_group_for,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared render-graph helper separating internal batcher from snapshot batcher"
    )]
    fn encode_passes<'g, B>(
        spine: &mut SpinePass,
        rim: &mut RimPass,
        msaa: &mut Option<MsaaTarget>,
        config: RendererConfig,
        batcher: &SpineBatcher,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        output_size: [u32; 2],
        frame: &FrameParams<'_>,
        mut bind_group_for: B,
    ) -> FrameReport
    where
        B: FnMut(RigLayer, u32) -> Option<&'g wgpu::BindGroup>,
    {
        if output_size[0] == 0 || output_size[1] == 0 {
            return FrameReport::default();
        }
        spine.upload(device, queue, batcher, frame.view_proj);
        ensure_msaa_target(msaa, config, device, output_size);

        // Pass 1: background, scene rig, avatar rig (MSAA → resolve into `output`).
        {
            let (view, resolve_target, store) = match msaa {
                Some(msaa) => (&msaa.view, Some(output), wgpu::StoreOp::Discard),
                None => (output, None, wgpu::StoreOp::Store),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ryza-pass1-main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(SCENE_CLEAR_COLOR),
                        store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            spine.draw(
                &mut pass,
                batcher,
                SpineTarget::Main,
                |_| true,
                &mut bind_group_for,
            );
        }
        let main_batches = batcher.batches().len();

        if !frame.rim_active(batcher.has_layer(RigLayer::Avatar)) {
            return FrameReport {
                main_batches,
                rim_drawn: false,
            };
        }

        rim.ensure_target(device, output_size);
        rim.write_uniforms(
            queue,
            &RimUniforms::from_light(frame.logical_size[0], frame.logical_size[1], frame.light),
        );
        let Some(silhouette) = rim.silhouette_view() else {
            return FrameReport {
                main_batches,
                rim_drawn: false,
            };
        };

        // Pass 2: avatar-only silhouette into the half-resolution rim texture.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ryza-pass2-rim-silhouette"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: silhouette,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            spine.draw(
                &mut pass,
                batcher,
                SpineTarget::Silhouette,
                |layer| layer == RigLayer::Avatar,
                &mut bind_group_for,
            );
        }

        // Pass 3: additive full-screen rim over the resolved output.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ryza-pass3-rim-composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rim.draw(&mut pass);
        }

        FrameReport {
            main_batches,
            rim_drawn: true,
        }
    }

    /// Batches the stage's `scene` and `avatar` rigs (current world transforms) and
    /// records Passes 1–3 via [`AvatarRenderer::encode`].
    ///
    /// Atlas page 0 is used for every renderable: rigs leave the atlas renderer object
    /// unset and every bundled `.atlas` and `.crf` costume is single-page.
    #[expect(
        clippy::too_many_arguments,
        reason = "GPU handles, stage rigs, frame inputs, and reusable draw buffer are all distinct"
    )]
    pub fn encode_stage(
        &mut self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        output_size: [u32; 2],
        frame: &FrameParams<'_>,
        stage: &mut DualRigStage,
        combined: &mut CombinedDrawBuffer,
    ) -> FrameReport {
        self.batcher.begin();
        for (layer, rig) in [
            (RigLayer::Scene, stage.scene.as_mut()),
            (RigLayer::Avatar, stage.avatar.as_mut()),
        ] {
            if let Some(rig) = rig {
                let renderables = rig.controller_mut().combined_renderables_into(combined);
                self.batcher.push_combined(layer, renderables, |_| 0);
            }
        }
        let stage = &*stage;
        self.encode(
            &gpu.device,
            &gpu.queue,
            encoder,
            output,
            output_size,
            frame,
            |layer, page| {
                let rig = match layer {
                    RigLayer::Scene => stage.scene.as_ref(),
                    RigLayer::Avatar => stage.avatar.as_ref(),
                }?;
                rig.pages()
                    .get(usize::try_from(page).ok()?)
                    .and_then(|page| page.bind_group())
            },
        )
    }
}

fn ensure_msaa_target(
    msaa: &mut Option<MsaaTarget>,
    config: RendererConfig,
    device: &wgpu::Device,
    size: [u32; 2],
) {
    if config.sample_count <= 1 {
        *msaa = None;
        return;
    }
    if msaa.as_ref().is_some_and(|m| m.size == size) {
        return;
    }
    // Drop the outgoing MSAA target before allocating the resized one.
    *msaa = None;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ryza-pass1-msaa"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: config.sample_count,
        dimension: wgpu::TextureDimension::D2,
        format: config.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    *msaa = Some(MsaaTarget {
        size,
        view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
    });
}
