//! Linux `"ryza.avatarStage"`: a `gtk4::Picture` showing offscreen frames.
//!
//! GTK 4 widgets have no window handle of their own for a `wgpu::Surface`, so the stage
//! renders offscreen ([`OffscreenPresenter`]) and a tick callback on the widget's frame
//! clock (`VSync`) wraps each new frame in a `GdkMemoryTexture`. Taking the frame lets the
//! render thread start the next one, so frames follow the frame clock, capped by `maxFps`.
//! Public API only; a `GdkDmabufTexture` zero-copy path can replace this behind
//! [`super::FramePresenter`] later.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use nsh_platform_linux::gtk4 as gtk;
use nsh_platform_linux::{ComponentContext, Components, NativeComponent};
use serde_json::Value;

use super::offscreen::{FrameExchange, OffscreenPresenter};
use super::{EventSink, PointerInput, StageEvent, StageHandle, StageMsg, StageProps, StageSize};
use crate::AVATAR_STAGE_NAME;
use crate::renderer::create_instance;

/// Registers `"ryza.avatarStage"` on an NSH Linux view.
pub fn register(components: &Components) {
    components.register(
        AVATAR_STAGE_NAME,
        Rc::new(|cx: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(LinuxStage::new(cx))
        }),
    );
}

struct ContextSink(ComponentContext);

impl EventSink for ContextSink {
    fn emit(&self, event: &StageEvent) {
        self.0.emit(event.name(), event.data());
    }
}

/// The render thread, shared with the widget's controllers; emptied when the component
/// drops so the thread stops then, not whenever GTK frees the widget.
type SharedHandle = Rc<RefCell<Option<StageHandle<Infallible>>>>;

fn send(handle: &SharedHandle, msg: StageMsg<Infallible>) {
    if let Some(handle) = handle.borrow().as_ref() {
        handle.send(msg);
    }
}

struct LinuxStage {
    picture: gtk::Picture,
    handle: SharedHandle,
    takes_pointer: Rc<Cell<bool>>,
    props: StageProps,
    tick: Option<gtk::TickCallbackId>,
}

impl LinuxStage {
    fn new(cx: ComponentContext) -> Self {
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Fill);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);

        let exchange = FrameExchange::new();
        let presenter_exchange = Arc::clone(&exchange);
        let spawned = StageHandle::spawn(
            create_instance(),
            move || {
                // GTK polls on its frame clock; nothing to wake.
                let presenter = OffscreenPresenter::new(presenter_exchange, || {});
                (presenter, crate::default_rig_source())
            },
            ContextSink(cx.clone()),
        );
        let handle: SharedHandle = Rc::new(RefCell::new(match spawned {
            Ok(handle) => Some(handle),
            Err(err) => {
                ContextSink(cx).emit(&StageEvent::Error {
                    message: format!("avatar stage thread: {err}"),
                });
                None
            }
        }));
        let takes_pointer = Rc::new(Cell::new(true));
        Self::add_input(&picture, &handle, &takes_pointer);
        let tick = Some(Self::add_tick(&picture, &handle, exchange));
        Self {
            picture,
            handle,
            takes_pointer,
            props: StageProps::default(),
            tick,
        }
    }

    fn add_tick(
        picture: &gtk::Picture,
        handle: &SharedHandle,
        exchange: Arc<FrameExchange>,
    ) -> gtk::TickCallbackId {
        let handle = Rc::clone(handle);
        let last_size = Cell::new(None::<StageSize>);
        picture.add_tick_callback(move |widget, _clock| {
            #[expect(clippy::cast_precision_loss, reason = "widget sizes are small")]
            let size = StageSize {
                width: widget.width() as f32,
                height: widget.height() as f32,
                scale: widget.scale_factor().max(1) as f32,
            };
            if last_size.get() != Some(size) {
                last_size.set(Some(size));
                send(&handle, StageMsg::Resize(size));
            }
            if let Some(frame) = exchange.take()
                && let (Ok(width), Ok(height)) =
                    (i32::try_from(frame.width), i32::try_from(frame.height))
                && width > 0
                && height > 0
                && let stride = frame.stride() as usize
                && frame.pixels.len() >= (frame.height as usize).saturating_mul(stride)
            {
                // GDK textures own immutable bytes; the frame's buffer moves into one.
                let bytes = glib::Bytes::from_owned(frame.pixels);
                let texture = gdk::MemoryTexture::new(
                    width,
                    height,
                    gdk::MemoryFormat::R8g8b8a8Premultiplied,
                    &bytes,
                    stride,
                );
                if let Some(picture) = widget.downcast_ref::<gtk::Picture>() {
                    picture.set_paintable(Some(&texture));
                }
            }
            glib::ControlFlow::Continue
        })
    }

    fn add_input(picture: &gtk::Picture, handle: &SharedHandle, takes_pointer: &Rc<Cell<bool>>) {
        let to_f32 = |v: f64| {
            #[expect(clippy::cast_possible_truncation, reason = "widget coordinates")]
            let v = v as f32;
            v
        };

        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        {
            let (handle, takes) = (Rc::clone(handle), Rc::clone(takes_pointer));
            click.connect_pressed(move |_, _, x, y| {
                if takes.get() {
                    send(
                        &handle,
                        StageMsg::Pointer(PointerInput::Down(to_f32(x), to_f32(y))),
                    );
                }
            });
        }
        {
            let (handle, takes) = (Rc::clone(handle), Rc::clone(takes_pointer));
            click.connect_released(move |_, _, x, y| {
                if takes.get() {
                    send(
                        &handle,
                        StageMsg::Pointer(PointerInput::Up(to_f32(x), to_f32(y))),
                    );
                }
            });
        }
        picture.add_controller(click);

        let motion = gtk::EventControllerMotion::new();
        {
            let (handle, takes) = (Rc::clone(handle), Rc::clone(takes_pointer));
            motion.connect_motion(move |_, x, y| {
                if takes.get() {
                    send(
                        &handle,
                        StageMsg::Pointer(PointerInput::Move(to_f32(x), to_f32(y))),
                    );
                }
            });
        }
        {
            let handle = Rc::clone(handle);
            motion.connect_leave(move |_| send(&handle, StageMsg::Pointer(PointerInput::Leave)));
        }
        picture.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        {
            let (handle, takes) = (Rc::clone(handle), Rc::clone(takes_pointer));
            scroll.connect_scroll(move |_, _dx, dy| {
                if !takes.get() || dy == 0.0 {
                    return glib::Propagation::Proceed;
                }
                send(&handle, StageMsg::Wheel(to_f32(dy)));
                glib::Propagation::Stop
            });
        }
        picture.add_controller(scroll);
    }
}

impl Drop for LinuxStage {
    fn drop(&mut self) {
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
        // Joins the render thread now; controllers keep only the emptied cell.
        self.handle.borrow_mut().take();
    }
}

impl NativeComponent for LinuxStage {
    fn widget(&self) -> gtk::Widget {
        self.picture.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if self.props.set(name, value) {
            self.takes_pointer.set(self.props.takes_pointer());
            self.picture.set_can_target(self.props.takes_pointer());
        }
        send(
            &self.handle,
            StageMsg::Prop(name.to_owned(), value.cloned()),
        );
    }

    fn command(&mut self, name: &str, args: &Value) {
        send(
            &self.handle,
            StageMsg::Command(name.to_owned(), args.clone()),
        );
    }
}
