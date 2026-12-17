//! macOS `"ryza.avatarStage"`: an `NSView` whose `CAMetalLayer` backs a direct
//! `wgpu::Surface` ([`SurfacePresenter`], `PresentMode::Fifo`). `AppKit` composites NSH's
//! views above it natively, so there is no copy and no airspace problem.
//!
//! The view subclass reports its size (`setFrameSize:`) and the left-button press, drag,
//! release, and scroll wheel to the render thread; it is flipped so its coordinates are
//! CSS-like (origin top-left).

use std::cell::{Cell, OnceCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use nsh_platform_macos::objc2::rc::Retained;
use nsh_platform_macos::objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, msg_send};
use nsh_platform_macos::objc2_app_kit::{NSEvent, NSResponder, NSView};
use nsh_platform_macos::objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};
use nsh_platform_macos::{ComponentContext, Components, NativeComponent};
use serde_json::Value;
use wgpu::rwh::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};

use super::surface::{SurfaceMsg, SurfacePresenter};
use super::{EventSink, PointerInput, StageEvent, StageHandle, StageMsg, StageProps, StageSize};
use crate::AVATAR_STAGE_NAME;
use crate::renderer::shared_instance;

/// Registers `"ryza.avatarStage"` on an NSH macOS view.
pub fn register(components: &Components) {
    components.register(
        AVATAR_STAGE_NAME,
        Rc::new(|cx: ComponentContext| -> Box<dyn NativeComponent> { Box::new(MacStage::new(cx)) }),
    );
}

struct ContextSink(ComponentContext);

impl EventSink for ContextSink {
    fn emit(&self, event: &StageEvent) {
        self.0.emit(event.name(), event.data());
    }
}

type Tx = Sender<StageMsg<SurfaceMsg>>;

/// What the view needs from the component: where to send input, and whether to take it.
#[derive(Default)]
struct ViewIvars {
    tx: OnceCell<Tx>,
    takes_pointer: Cell<bool>,
}

impl ViewIvars {
    fn send(&self, msg: StageMsg<SurfaceMsg>) {
        if let Some(tx) = self.tx.get() {
            let _ = tx.send(msg);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "Objective-C class definition and AppKit overrides"
)]
mod view {
    use super::{
        DefinedClass, MainThreadOnly, NSEvent, NSObject, NSObjectProtocol, NSPoint, NSResponder,
        NSSize, NSView, PointerInput, Retained, StageMsg, StageSize, ViewIvars, msg_send,
    };
    use nsh_platform_macos::objc2::define_class;

    define_class!(
        /// The stage's view: a layer-backed `NSView` reporting size and input.
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = ViewIvars]
        #[name = "RyzaAvatarStageView"]
        pub(super) struct StageView;

        unsafe impl NSObjectProtocol for StageView {}

        impl StageView {
            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                true
            }

            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
                true
            }

            /// Passes the pointer through when the stage is not interactive.
            #[unsafe(method_id(hitTest:))]
            fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
                if self.ivars().takes_pointer.get() {
                    // SAFETY: NSView's own hit test.
                    unsafe { msg_send![super(self), hitTest: point] }
                } else {
                    None
                }
            }

            #[unsafe(method(setFrameSize:))]
            fn set_frame_size(&self, size: NSSize) {
                // SAFETY: NSView's own resize.
                unsafe { msg_send![super(self), setFrameSize: size] }
                self.report_size(size);
            }

            #[unsafe(method(viewDidMoveToWindow))]
            fn did_move_to_window(&self) {
                self.report_size(self.frame().size);
            }

            #[unsafe(method(viewDidChangeBackingProperties))]
            fn did_change_backing_properties(&self) {
                // SAFETY: NSView's own backing-property notification.
                unsafe { msg_send![super(self), viewDidChangeBackingProperties] }
                self.report_size(self.frame().size);
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, event: &NSEvent) {
                let (x, y) = self.location(event);
                self.ivars().send(StageMsg::Pointer(PointerInput::Down(x, y)));
            }

            #[unsafe(method(mouseDragged:))]
            fn mouse_dragged(&self, event: &NSEvent) {
                let (x, y) = self.location(event);
                self.ivars().send(StageMsg::Pointer(PointerInput::Move(x, y)));
            }

            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, event: &NSEvent) {
                let (x, y) = self.location(event);
                self.ivars().send(StageMsg::Pointer(PointerInput::Up(x, y)));
            }

            #[unsafe(method(scrollWheel:))]
            fn scroll_wheel(&self, event: &NSEvent) {
                // AppKit's delta is positive scrolling up; the stage takes "toward the user".
                #[expect(clippy::cast_possible_truncation, reason = "wheel deltas")]
                let notches = -event.scrollingDeltaY() as f32;
                if notches != 0.0 {
                    self.ivars().send(StageMsg::Wheel(notches));
                }
            }
        }
    );

    impl StageView {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "view coordinates in points"
        )]
        fn location(&self, event: &NSEvent) -> (f32, f32) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            (point.x as f32, point.y as f32)
        }

        #[expect(clippy::cast_possible_truncation, reason = "view sizes in points")]
        fn report_size(&self, size: NSSize) {
            let scale = self.window().map_or(2.0, |w| w.backingScaleFactor());
            self.ivars().send(StageMsg::Resize(StageSize {
                width: size.width as f32,
                height: size.height as f32,
                scale: scale as f32,
            }));
        }
    }
}

use view::StageView;

struct MacStage {
    // Dropped first: the render thread (and its surface) stops before the view goes.
    handle: Option<StageHandle<SurfaceMsg>>,
    view: Retained<StageView>,
    props: StageProps,
}

impl MacStage {
    #[expect(
        clippy::expect_used,
        reason = "NSH makes native components on the AppKit main thread"
    )]
    fn new(cx: ComponentContext) -> Self {
        let mtm = MainThreadMarker::new().expect("native components are made on the main thread");
        let view = StageView::alloc(mtm).set_ivars(ViewIvars {
            tx: OnceCell::new(),
            takes_pointer: Cell::new(true),
        });
        #[expect(unsafe_code, reason = "NSView designated initializer")]
        // SAFETY: NSView's designated initializer on a freshly allocated instance.
        let view: Retained<StageView> =
            unsafe { msg_send![super(view), initWithFrame: NSRect::ZERO] };

        let instance = shared_instance();
        let surface = Self::surface(&instance, &view);
        if let Err(err) = &surface {
            ContextSink(cx.clone()).emit(&StageEvent::Error {
                message: format!("avatar stage surface: {err}"),
            });
        }
        let surface = surface.ok();
        let handle = StageHandle::spawn(
            instance,
            move || (SurfacePresenter::new(surface), crate::default_rig_source()),
            ContextSink(cx.clone()),
        );
        let handle = match handle {
            Ok(handle) => {
                let _ = view.ivars().tx.set(handle.sender());
                // The frame NSH gave the view before the thread existed.
                let size = view.frame().size;
                #[expect(clippy::cast_possible_truncation, reason = "view sizes in points")]
                let size = StageSize {
                    width: size.width as f32,
                    height: size.height as f32,
                    scale: view.window().map_or(2.0, |w| w.backingScaleFactor()) as f32,
                };
                handle.send(StageMsg::Resize(size));
                Some(handle)
            }
            Err(err) => {
                ContextSink(cx).emit(&StageEvent::Error {
                    message: format!("avatar stage thread: {err}"),
                });
                None
            }
        };
        Self {
            handle,
            view,
            props: StageProps::default(),
        }
    }

    /// A `CAMetalLayer` surface on `view` (wgpu makes the view layer-backed and adds a
    /// Metal sublayer that tracks its bounds and scale).
    fn surface(
        instance: &wgpu::Instance,
        view: &StageView,
    ) -> Result<wgpu::Surface<'static>, wgpu::CreateSurfaceError> {
        let ptr = NonNull::from(view).cast::<c_void>();
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::AppKit(AppKitDisplayHandle::new()),
            raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(ptr)),
        };
        #[expect(unsafe_code, reason = "wgpu surface from a raw NSView handle")]
        // SAFETY: `view` is a live NSView on the main thread (wgpu sets up its layer here),
        // and `MacStage` keeps it alive until its `StageHandle` (which owns the surface on
        // the render thread) has been dropped and joined.
        unsafe {
            instance.create_surface_unsafe(target)
        }
    }

    fn send(&self, msg: StageMsg<SurfaceMsg>) {
        if let Some(handle) = &self.handle {
            handle.send(msg);
        }
    }
}

impl NativeComponent for MacStage {
    fn view(&self) -> Retained<NSView> {
        Retained::into_super(self.view.clone())
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if self.props.set(name, value) {
            self.view
                .ivars()
                .takes_pointer
                .set(self.props.takes_pointer());
        }
        self.send(StageMsg::Prop(name.to_owned(), value.cloned()));
    }

    fn command(&mut self, name: &str, args: &Value) {
        self.send(StageMsg::Command(name.to_owned(), args.clone()));
    }
}
