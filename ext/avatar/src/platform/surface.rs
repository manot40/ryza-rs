//! Direct swapchain presentation for hosts that place a GPU surface under their UI:
//! macOS (`NSView` + `CAMetalLayer`, composited below NSH's `AppKit` views) and Android
//! (`SurfaceView` with `setZOrderOnTop(false)`).
//!
//! The OS glue creates the `wgpu::Surface` on its UI thread (`AppKit` layer setup must happen
//! there) and sends it here as [`SurfaceMsg::Attach`]. On Android, `surfaceDestroyed` sends
//! [`SurfaceMsg::Detach`] and waits for the acknowledgement: the surface is dropped at once
//! while the device, queue, atlas textures, and Spine state stay alive for the next
//! `surfaceCreated`. Presentation is always `PresentMode::Fifo` (`VSync`).

use std::any::Any;
use std::sync::mpsc::SyncSender;

use super::FramePresenter;
use crate::renderer::GpuContext;

/// Surface formats the renderer can target, in preference order (linear, like legacy's
/// `PixiJS` canvas; the atlas pipeline is premultiplied, not sRGB-encoded).
pub const PREFERRED_FORMATS: [wgpu::TextureFormat; 2] = [
    wgpu::TextureFormat::Bgra8Unorm,
    wgpu::TextureFormat::Rgba8Unorm,
];

/// Surface lifecycle messages from the OS UI thread.
pub enum SurfaceMsg {
    /// Present into `surface`; `owner` (the native window it was made from) is dropped
    /// right after the surface.
    Attach {
        /// The new surface, made from the stage's `wgpu::Instance`.
        surface: wgpu::Surface<'static>,
        /// Keeps the native window alive while the surface uses it.
        owner: Option<Box<dyn Any + Send>>,
    },
    /// Drop the surface now; `done` is signalled once it is gone.
    Detach {
        /// Acknowledgement the UI thread waits on.
        done: SyncSender<()>,
    },
}

impl std::fmt::Debug for SurfaceMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attach { .. } => f.write_str("SurfaceMsg::Attach"),
            Self::Detach { .. } => f.write_str("SurfaceMsg::Detach"),
        }
    }
}

/// Picks the surface format: the first of [`PREFERRED_FORMATS`] the surface supports, else
/// its first format.
#[must_use]
pub fn pick_surface_format(supported: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    PREFERRED_FORMATS
        .iter()
        .copied()
        .find(|f| supported.contains(f))
        .or_else(|| supported.first().copied())
}

/// [`FramePresenter`] over a `wgpu::Surface` that can come and go.
pub struct SurfacePresenter {
    // Field order matters: the surface drops before the window that owns it.
    surface: Option<wgpu::Surface<'static>>,
    owner: Option<Box<dyn Any + Send>>,
    format: Option<wgpu::TextureFormat>,
    configured: Option<[u32; 2]>,
}

impl std::fmt::Debug for SurfacePresenter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurfacePresenter")
            .field("attached", &self.surface.is_some())
            .field("owned", &self.owner.is_some())
            .field("format", &self.format)
            .field("configured", &self.configured)
            .finish()
    }
}

impl SurfacePresenter {
    /// A presenter with `surface` already attached (macOS), or none yet (Android).
    #[must_use]
    pub fn new(surface: Option<wgpu::Surface<'static>>) -> Self {
        Self {
            surface,
            owner: None,
            format: None,
            configured: None,
        }
    }

    fn detach(&mut self) {
        self.surface = None;
        self.owner = None;
        self.configured = None;
    }

    fn configure(&mut self, gpu: &GpuContext, size: [u32; 2]) {
        let (Some(surface), Some(format)) = (self.surface.as_ref(), self.format) else {
            return;
        };
        let caps = surface.get_capabilities(&gpu.adapter);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        surface.configure(
            &gpu.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width: size[0],
                height: size[1],
                // Never `Immediate`: the stage is always VSync-paced.
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode,
                view_formats: vec![],
            },
        );
        self.configured = Some(size);
    }
}

/// A swapchain image and its view.
#[derive(Debug)]
pub struct SurfaceFrame {
    texture: wgpu::SurfaceTexture,
    view: wgpu::TextureView,
}

impl FramePresenter for SurfacePresenter {
    type Frame = SurfaceFrame;
    type Platform = SurfaceMsg;

    fn target_format(&mut self, gpu: &GpuContext) -> wgpu::TextureFormat {
        let format = self
            .surface
            .as_ref()
            .and_then(|s| pick_surface_format(&s.get_capabilities(&gpu.adapter).formats))
            .unwrap_or(PREFERRED_FORMATS[0]);
        // Fixed for the renderer's lifetime; a recreated surface reuses it.
        *self.format.get_or_insert(format)
    }

    fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>> {
        self.surface.as_ref()
    }

    fn ready(&self) -> bool {
        self.surface.is_some()
    }

    fn on_platform(
        &mut self,
        _gpu: Option<&GpuContext>,
        _instance: &wgpu::Instance,
        msg: Self::Platform,
    ) {
        match msg {
            SurfaceMsg::Attach { surface, owner } => {
                self.detach();
                self.surface = Some(surface);
                self.owner = owner;
            }
            SurfaceMsg::Detach { done } => {
                self.detach();
                // The UI thread may have stopped waiting; nothing else to do.
                let _ = done.send(());
            }
        }
    }

    fn acquire(&mut self, gpu: &GpuContext, size: [u32; 2]) -> Option<Self::Frame> {
        if self.format.is_none() {
            self.target_format(gpu);
        }
        if self.configured != Some(size) {
            self.configure(gpu, size);
        }
        let surface = self.surface.as_ref()?;
        let texture = match surface.get_current_texture() {
            Ok(texture) => texture,
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.configure(gpu, size);
                self.surface.as_ref()?.get_current_texture().ok()?
            }
            Err(err) => {
                tracing::debug!(%err, "avatar stage surface frame skipped");
                return None;
            }
        };
        let view = texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        Some(SurfaceFrame { texture, view })
    }

    fn view(frame: &Self::Frame) -> &wgpu::TextureView {
        &frame.view
    }

    fn present(&mut self, gpu: &GpuContext, encoder: wgpu::CommandEncoder, frame: Self::Frame) {
        gpu.queue.submit([encoder.finish()]);
        frame.texture.present();
    }
}
