//! Offscreen `wgpu` frames read back to CPU memory, for hosts that cannot place a GPU
//! surface under their UI: Windows (NSH draws with Direct2D, and a child `HWND` would sit
//! above it) and Linux (GTK 4 widgets have no per-widget window handle).
//!
//! Only public `wgpu` API is used (no `wgpu_hal` interop), so a zero-copy path
//! (`D3D11On12`, `dmabuf`) can later replace this behind [`FramePresenter`] alone.
//!
//! Each frame is copied into one of two staging buffers and mapped; the *previous* frame's
//! buffer is read while the GPU works on the current one, so the render thread never stalls
//! on its own submission. Finished frames go through a [`FrameExchange`] to the UI thread,
//! and a new frame starts only once the UI took the last one: production follows the
//! compositor's frame clock (`VSync`), never faster.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use super::FramePresenter;
use crate::renderer::GpuContext;

/// Bytes per `Rgba8Unorm` pixel.
pub const BYTES_PER_PIXEL: u32 = 4;

/// Format of offscreen frames (premultiplied RGBA, matching the atlas pipeline).
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Longest a frame waits for the UI to take the previous one before it is skipped (the
/// window is hidden or minimized and its frame clock stopped).
pub const CONSUME_TIMEOUT: Duration = Duration::from_millis(100);

/// Row layout of a texture copied into a buffer: `wgpu` pads each row to
/// [`wgpu::COPY_BYTES_PER_ROW_ALIGNMENT`] (256 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadbackLayout {
    /// Pixels per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Bytes per row in the staging buffer (aligned).
    pub padded_bytes_per_row: u32,
}

impl ReadbackLayout {
    /// The layout for a `width × height` RGBA8 copy.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        let unpadded = width * BYTES_PER_PIXEL;
        Self {
            width,
            height,
            padded_bytes_per_row: unpadded.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
        }
    }

    /// Bytes of pixels per row (`width * 4`).
    #[must_use]
    pub fn unpadded_bytes_per_row(&self) -> u32 {
        self.width * BYTES_PER_PIXEL
    }

    /// Staging buffer size.
    #[must_use]
    pub fn buffer_size(&self) -> u64 {
        u64::from(self.padded_bytes_per_row) * u64::from(self.height)
    }

    /// Size of the tightly packed pixels.
    #[must_use]
    pub fn tight_len(&self) -> usize {
        self.unpadded_bytes_per_row() as usize * self.height as usize
    }

    /// Copies the rows of `padded` (a mapped staging buffer) into `out` without their
    /// padding, reusing `out`'s allocation. A `padded` shorter than [`Self::buffer_size`]
    /// copies only its complete rows.
    pub fn unpack_rows(&self, padded: &[u8], out: &mut Vec<u8>) {
        let row = self.unpadded_bytes_per_row() as usize;
        let stride = self.padded_bytes_per_row as usize;
        out.clear();
        if row == stride {
            let len = self.tight_len().min(padded.len() / row.max(1) * row);
            out.extend_from_slice(&padded[..len]);
            return;
        }
        out.reserve(self.tight_len());
        for chunk in padded.chunks(stride).take(self.height as usize) {
            if chunk.len() < row {
                break;
            }
            out.extend_from_slice(&chunk[..row]);
        }
    }
}

/// A finished frame in CPU memory: tightly packed premultiplied RGBA8, top row first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

impl CpuFrame {
    /// Bytes per row.
    #[must_use]
    pub fn stride(&self) -> u32 {
        self.width * BYTES_PER_PIXEL
    }
}

#[derive(Debug, Default)]
struct ExchangeSlot {
    ready: Option<CpuFrame>,
    spare: Vec<CpuFrame>,
}

/// Hands frames from the render thread to the UI thread, recycling their buffers.
///
/// At most two frame buffers circulate in steady state: one the UI is drawing from and one
/// being filled.
#[derive(Debug, Default)]
pub struct FrameExchange {
    slot: Mutex<ExchangeSlot>,
    taken: Condvar,
}

impl FrameExchange {
    /// Spare buffers kept for reuse.
    const MAX_SPARE: usize = 2;

    /// An empty exchange.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ExchangeSlot> {
        // A panicking holder left plain data behind; keep using it.
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Render thread: a recycled buffer to fill (empty when none is spare).
    pub fn take_spare(&self) -> CpuFrame {
        self.lock().spare.pop().unwrap_or_default()
    }

    /// Render thread: publishes `frame`; an unconsumed older frame is recycled.
    pub fn publish(&self, frame: CpuFrame) {
        let mut slot = self.lock();
        if let Some(old) = slot.ready.replace(frame)
            && slot.spare.len() < Self::MAX_SPARE
        {
            slot.spare.push(old);
        }
    }

    /// Render thread: waits up to `timeout` for the UI to take the published frame.
    /// Returns `true` when nothing is waiting to be taken.
    pub fn wait_taken(&self, timeout: Duration) -> bool {
        let slot = self.lock();
        let (slot, _) = self
            .taken
            .wait_timeout_while(slot, timeout, |slot| slot.ready.is_some())
            .unwrap_or_else(PoisonError::into_inner);
        slot.ready.is_none()
    }

    /// UI thread: takes the newest frame, if one is waiting.
    pub fn take(&self) -> Option<CpuFrame> {
        let frame = self.lock().ready.take();
        if frame.is_some() {
            self.taken.notify_one();
        }
        frame
    }

    /// UI thread: returns a drawn frame's buffer for reuse.
    pub fn recycle(&self, frame: CpuFrame) {
        let mut slot = self.lock();
        if slot.spare.len() < Self::MAX_SPARE {
            slot.spare.push(frame);
        }
    }
}

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

struct Staging {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    submission: Option<wgpu::SubmissionIndex>,
}

struct OffscreenTarget {
    layout: ReadbackLayout,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    staging: [Staging; 2],
}

impl OffscreenTarget {
    fn new(device: &wgpu::Device, layout: ReadbackLayout) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ryza-offscreen-frame"),
            size: wgpu::Extent3d {
                width: layout.width,
                height: layout.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let staging = || Staging {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ryza-offscreen-staging"),
                size: layout.buffer_size(),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            state: Arc::new(AtomicU8::new(MAP_PENDING)),
            submission: None,
        };
        Self {
            layout,
            texture,
            view,
            staging: [staging(), staging()],
        }
    }
}

/// [`FramePresenter`] rendering into an offscreen texture and publishing CPU frames to a
/// [`FrameExchange`]; `notify` runs after each publish (Windows asks its window to redraw).
pub struct OffscreenPresenter<N: Fn() + Send> {
    exchange: Arc<FrameExchange>,
    notify: N,
    target: Option<OffscreenTarget>,
    next: usize,
    pending: Option<usize>,
}

impl<N: Fn() + Send> std::fmt::Debug for OffscreenPresenter<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OffscreenPresenter")
            .field("layout", &self.target.as_ref().map(|t| t.layout))
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl<N: Fn() + Send> OffscreenPresenter<N> {
    /// A presenter publishing to `exchange`.
    pub fn new(exchange: Arc<FrameExchange>, notify: N) -> Self {
        Self {
            exchange,
            notify,
            target: None,
            next: 0,
            pending: None,
        }
    }

    /// Reads the pending staging buffer (submitted last frame) and publishes it.
    fn deliver_pending(&mut self, gpu: &GpuContext) {
        let (Some(index), Some(target)) = (self.pending.take(), self.target.as_mut()) else {
            return;
        };
        let staging = &mut target.staging[index];
        if let Some(submission) = staging.submission.take() {
            gpu.device.poll(wgpu::Maintain::wait_for(submission));
        }
        let state = staging.state.swap(MAP_PENDING, Ordering::AcqRel);
        if state != MAP_OK {
            if state == MAP_FAILED {
                tracing::warn!("avatar stage staging buffer failed to map");
            }
            // A still-pending map is cancelled by unmapping.
            staging.buffer.unmap();
            return;
        }
        let mut frame = self.exchange.take_spare();
        {
            let mapped = staging.buffer.slice(..).get_mapped_range();
            target.layout.unpack_rows(&mapped, &mut frame.pixels);
        }
        staging.buffer.unmap();
        frame.width = target.layout.width;
        frame.height = target.layout.height;
        self.exchange.publish(frame);
        (self.notify)();
    }
}

/// An offscreen frame target.
#[derive(Debug)]
pub struct OffscreenFrame {
    view: wgpu::TextureView,
}

impl<N: Fn() + Send> FramePresenter for OffscreenPresenter<N> {
    type Frame = OffscreenFrame;
    type Platform = std::convert::Infallible;

    fn target_format(&mut self, _gpu: &GpuContext) -> wgpu::TextureFormat {
        OFFSCREEN_FORMAT
    }

    fn on_platform(
        &mut self,
        _gpu: Option<&GpuContext>,
        _instance: &wgpu::Instance,
        msg: Self::Platform,
    ) {
        match msg {}
    }

    fn acquire(&mut self, gpu: &GpuContext, size: [u32; 2]) -> Option<Self::Frame> {
        // Deliver last frame before waiting, so the UI has something to take.
        self.deliver_pending(gpu);
        if !self.exchange.wait_taken(CONSUME_TIMEOUT) {
            return None;
        }
        let layout = ReadbackLayout::new(size[0], size[1]);
        if self.target.as_ref().is_none_or(|t| t.layout != layout) {
            // Drop the outgoing texture and staging buffers before allocating new ones.
            self.target = None;
            self.pending = None;
            self.target = Some(OffscreenTarget::new(&gpu.device, layout));
        }
        self.target.as_ref().map(|t| OffscreenFrame {
            view: t.view.clone(),
        })
    }

    fn view(frame: &Self::Frame) -> &wgpu::TextureView {
        &frame.view
    }

    fn present(
        &mut self,
        gpu: &GpuContext,
        mut encoder: wgpu::CommandEncoder,
        _frame: Self::Frame,
    ) {
        let Some(target) = self.target.as_mut() else {
            gpu.queue.submit([encoder.finish()]);
            return;
        };
        let index = self.next;
        let layout = target.layout;
        let staging = &mut target.staging[index];
        encoder.copy_texture_to_buffer(
            target.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(layout.padded_bytes_per_row),
                    rows_per_image: Some(layout.height),
                },
            },
            wgpu::Extent3d {
                width: layout.width,
                height: layout.height,
                depth_or_array_layers: 1,
            },
        );
        staging.submission = Some(gpu.queue.submit([encoder.finish()]));
        let state = Arc::clone(&staging.state);
        staging
            .buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let value = if result.is_ok() { MAP_OK } else { MAP_FAILED };
                state.store(value, Ordering::Release);
            });
        self.pending = Some(index);
        self.next = 1 - index;
    }
}
