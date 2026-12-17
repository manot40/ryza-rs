//! Windows `"ryza.avatarStage"`: drawn into NSH's Direct2D context.
//!
//! NSH draws every view with Direct2D, and a component's own child `HWND`
//! (`NativeComponent::window`) would sit above all of it — chat, sheets, and dialogs would
//! disappear behind the stage. So the stage renders offscreen on its render thread
//! ([`OffscreenPresenter`]) and [`NativeComponent::draw`] copies the newest frame into an
//! `ID2D1Bitmap1` drawn in the view's bounds, covered and clipped like any other view.
//! Each published frame asks the window to redraw, and the next frame starts once `draw`
//! took it, so frames follow the window's (`VSync`) frame clock, capped by `maxFps`.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::rc::Rc;
use std::sync::Arc;

use nsh_platform_windows::windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use nsh_platform_windows::windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
    ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext,
};
use nsh_platform_windows::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
use nsh_platform_windows::{
    ComponentContext, Components, NativeComponent, Pointer, PointerKind, Wheel,
};
use serde_json::Value;

use super::offscreen::{CpuFrame, FrameExchange, OffscreenPresenter};
use super::{EventSink, PointerInput, StageEvent, StageHandle, StageMsg, StageProps, StageSize};
use crate::AVATAR_STAGE_NAME;
use crate::renderer::{SCENE_CLEAR_COLOR, shared_instance};

/// Registers `"ryza.avatarStage"` on an NSH Windows view.
pub fn register(components: &Components) {
    components.register(
        AVATAR_STAGE_NAME,
        Rc::new(|cx: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(WindowsStage::new(cx))
        }),
    );
}

struct ContextSink(ComponentContext);

impl EventSink for ContextSink {
    fn emit(&self, event: &StageEvent) {
        self.0.emit(event.name(), event.data());
    }
}

struct StageBitmap {
    bitmap: ID2D1Bitmap1,
    device: ID2D1Device,
    size: [u32; 2],
}

struct WindowsStage {
    handle: Option<StageHandle<Infallible>>,
    exchange: Arc<FrameExchange>,
    bitmap: RefCell<Option<StageBitmap>>,
    sent_size: Cell<Option<StageSize>>,
    props: StageProps,
}

impl WindowsStage {
    fn new(cx: ComponentContext) -> Self {
        let exchange = FrameExchange::new();
        let presenter_exchange = Arc::clone(&exchange);
        let redraw = cx.clone();
        let handle = StageHandle::spawn(
            shared_instance(),
            move || {
                let presenter =
                    OffscreenPresenter::new(presenter_exchange, move || redraw.redraw());
                (presenter, crate::default_rig_source())
            },
            ContextSink(cx.clone()),
        );
        let handle = match handle {
            Ok(handle) => Some(handle),
            Err(err) => {
                ContextSink(cx).emit(&StageEvent::Error {
                    message: format!("avatar stage thread: {err}"),
                });
                None
            }
        };
        Self {
            handle,
            exchange,
            bitmap: RefCell::new(None),
            sent_size: Cell::new(None),
            props: StageProps::default(),
        }
    }

    fn send(&self, msg: StageMsg<Infallible>) {
        if let Some(handle) = &self.handle {
            handle.send(msg);
        }
    }

    /// Copies `frame` into the cached bitmap, recreating it for a new size or device.
    fn upload(&self, dc: &ID2D1DeviceContext, frame: &CpuFrame, dpi: (f32, f32)) {
        if frame.pixels.len() < frame.stride() as usize * frame.height as usize {
            return;
        }
        #[expect(unsafe_code, reason = "Direct2D COM calls")]
        // SAFETY: `dc` is the live context NSH draws this view with, on its UI thread;
        // `frame.pixels` holds `height` rows of `stride` bytes (checked above) and outlives
        // the calls, which copy it.
        unsafe {
            let Ok(device) = dc.GetDevice() else {
                return;
            };
            let size = [frame.width, frame.height];
            let mut cached = self.bitmap.borrow_mut();
            if let Some(cached) = cached.as_ref()
                && cached.size == size
                && cached.device == device
            {
                if cached
                    .bitmap
                    .CopyFromMemory(None, frame.pixels.as_ptr().cast(), frame.stride())
                    .is_err()
                {
                    tracing::warn!("avatar stage bitmap copy failed");
                }
                return;
            }
            // Drop the outgoing bitmap before creating the resized one.
            *cached = None;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi.0,
                dpiY: dpi.1,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            match dc.CreateBitmap(
                D2D_SIZE_U {
                    width: frame.width,
                    height: frame.height,
                },
                Some(frame.pixels.as_ptr().cast()),
                frame.stride(),
                &raw const props,
            ) {
                Ok(bitmap) => {
                    *cached = Some(StageBitmap {
                        bitmap,
                        device,
                        size,
                    });
                }
                Err(err) => tracing::warn!(%err, "avatar stage bitmap creation failed"),
            }
        }
    }
}

impl NativeComponent for WindowsStage {
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let (mut dpi_x, mut dpi_y) = (96.0_f32, 96.0_f32);
        #[expect(unsafe_code, reason = "Direct2D COM call")]
        // SAFETY: live context on the UI thread; both pointers are to locals.
        unsafe {
            dc.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
        }
        let stage_size = StageSize {
            width: size.0,
            height: size.1,
            scale: (dpi_x / 96.0).max(0.25),
        };
        if self.sent_size.get() != Some(stage_size) {
            self.sent_size.set(Some(stage_size));
            self.send(StageMsg::Resize(stage_size));
        }
        if let Some(frame) = self.exchange.take() {
            self.upload(dc, &frame, (dpi_x, dpi_y));
            self.exchange.recycle(frame);
        }
        let rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: size.0,
            bottom: size.1,
        };
        {
            let mut slot = self.bitmap.borrow_mut();
            if let Some(cached) = slot.as_ref() {
                #[expect(unsafe_code, reason = "Direct2D GetDevice COM call")]
                // SAFETY: `dc` is a live Direct2D device context on the UI thread.
                let same_device =
                    unsafe { dc.GetDevice() }.is_ok_and(|device| cached.device == device);
                if !same_device {
                    *slot = None;
                }
            }
        }
        let bitmap = self.bitmap.borrow();
        #[expect(unsafe_code, reason = "Direct2D COM calls")]
        // SAFETY: live context on the UI thread; `rect` is a local and `bitmap` was created
        // on this context's device.
        unsafe {
            if let Some(cached) = bitmap.as_ref() {
                dc.DrawBitmap(
                    &cached.bitmap,
                    Some(&raw const rect),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            } else {
                // Until the first frame: the scene background, so layout never flashes.
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "color channels are in 0..=1"
                )]
                let color = D2D1_COLOR_F {
                    r: SCENE_CLEAR_COLOR.r as f32,
                    g: SCENE_CLEAR_COLOR.g as f32,
                    b: SCENE_CLEAR_COLOR.b as f32,
                    a: 1.0,
                };
                if let Ok(brush) = dc.CreateSolidColorBrush(&raw const color, None) {
                    dc.FillRectangle(&raw const rect, &brush);
                }
            }
        }
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        self.props.set(name, value);
        self.send(StageMsg::Prop(name.to_owned(), value.cloned()));
    }

    fn command(&mut self, name: &str, args: &Value) {
        self.send(StageMsg::Command(name.to_owned(), args.clone()));
    }

    fn wheel(&mut self, event: &Wheel) -> bool {
        if !self.props.takes_pointer() || event.notches_y == 0.0 {
            return false;
        }
        self.send(StageMsg::Wheel(event.notches_y));
        true
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        self.props.takes_pointer()
    }

    fn pointer(&mut self, event: &Pointer) -> bool {
        let input = match event.kind {
            PointerKind::Down => PointerInput::Down(event.x, event.y),
            PointerKind::Move => PointerInput::Move(event.x, event.y),
            PointerKind::Up => PointerInput::Up(event.x, event.y),
            _ => PointerInput::Leave,
        };
        self.send(StageMsg::Pointer(input));
        true
    }
}
