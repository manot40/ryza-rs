//! Android `"ryza.avatarStage"`: a `SurfaceView` (`setZOrderOnTop(false)`) presenting a
//! direct `wgpu::Surface` ([`SurfacePresenter`], `PresentMode::Fifo`) behind NSH's views.
//!
//! - `surfaceCreated`: acquire the `ANativeWindow`, make the `wgpu::Surface` on the UI
//!   thread, hand both to the render thread, and apply `ANativeWindow_setFrameRate`
//!   (API 30+, looked up at run time) for `maxFps`.
//! - `surfaceChanged(w, h)`: report the new size (dp).
//! - `surfaceDestroyed`: drop the surface *before returning* (the render thread
//!   acknowledges), pausing frames; the device, queue, atlas textures, and Spine state live
//!   on for the next `surfaceCreated`.
//!
//! Java callbacks are `java.lang.reflect.Proxy` objects from `nsh::proxy`, so the crate
//! ships no Java code.

use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ndk::native_window::NativeWindow;
use nsh::jni::JNIEnv;
use nsh::jni::errors::Result as JniResult;
use nsh::jni::objects::{GlobalRef, JObject, JObjectArray, JString, JValue};
use nsh::proxy::{self, Proxy};
use nsh::{ComponentContext, Components, NativeComponent};
use serde_json::Value;
use wgpu::rwh::{AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle};

use super::surface::{SurfaceMsg, SurfacePresenter};
use super::{EventSink, PointerInput, StageEvent, StageHandle, StageMsg, StageProps, StageSize};
use crate::AVATAR_STAGE_NAME;
use crate::renderer::shared_instance;
use crate::types::MaxFps;

/// Longest `surfaceDestroyed` waits for the render thread to drop the surface.
const DETACH_TIMEOUT: Duration = Duration::from_secs(2);
/// Devices below this much RAM cap atlas pages at 2048 px.
const LOW_RAM_BYTES: u64 = 6 * 1024 * 1024 * 1024;
/// The atlas cap on low-RAM devices.
const LOW_RAM_MAX_DIM: u32 = 2048;

/// Registers `"ryza.avatarStage"` on an NSH Android view.
pub fn register(components: &Components) {
    components.register(
        AVATAR_STAGE_NAME,
        Rc::new(|cx: ComponentContext| -> Box<dyn NativeComponent> {
            match AndroidStage::new(&cx) {
                Ok(stage) => Box::new(stage),
                Err(err) => {
                    ContextSink(cx.clone()).emit(&StageEvent::Error {
                        message: format!("avatar stage view: {err}"),
                    });
                    Box::new(EmptyStage::new(&cx))
                }
            }
        }),
    );
}

struct ContextSink(ComponentContext);

impl EventSink for ContextSink {
    fn emit(&self, event: &StageEvent) {
        self.0.emit(event.name(), event.data());
    }
}

/// State the Java callbacks share with the component (callbacks run on Java's threads).
struct Shared {
    instance: wgpu::Instance,
    tx: Mutex<Option<Sender<StageMsg<SurfaceMsg>>>>,
    window: Mutex<Option<NativeWindow>>,
    max_fps: Mutex<MaxFps>,
    takes_pointer: AtomicBool,
    density: f32,
}

impl Shared {
    fn send(&self, msg: StageMsg<SurfaceMsg>) {
        if let Some(tx) = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let _ = tx.send(msg);
        }
    }

    fn max_fps(&self) -> MaxFps {
        *self.max_fps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn attach(&self, env: &mut JNIEnv<'_>, holder: &JObject<'_>) -> JniResult<()> {
        let surface = env
            .call_method(holder, "getSurface", "()Landroid/view/Surface;", &[])?
            .l()?;
        #[expect(unsafe_code, reason = "ANativeWindow from a Java Surface")]
        // SAFETY: a live env on this thread and a live `Surface` local reference;
        // `from_surface` acquires its own reference to the window.
        let window =
            unsafe { NativeWindow::from_surface(env.get_raw().cast(), surface.as_raw().cast()) };
        let Some(window) = window else {
            tracing::warn!("avatar stage: Surface without an ANativeWindow");
            return Ok(());
        };
        let handle = AndroidNdkWindowHandle::new(window.ptr().cast::<c_void>());
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::Android(AndroidDisplayHandle::new()),
            raw_window_handle: RawWindowHandle::AndroidNdk(handle),
        };
        #[expect(unsafe_code, reason = "wgpu surface from a raw ANativeWindow")]
        // SAFETY: the window stays acquired by `owner` (sent with the surface and dropped
        // after it) until `surfaceDestroyed` has made the render thread drop both.
        let surface = unsafe { self.instance.create_surface_unsafe(target) };
        match surface {
            Ok(surface) => {
                set_frame_rate(&window, self.max_fps());
                *self.window.lock().unwrap_or_else(PoisonError::into_inner) = Some(window.clone());
                self.send(StageMsg::Platform(SurfaceMsg::Attach {
                    surface,
                    owner: Some(Box::new(window)),
                }));
            }
            Err(err) => tracing::warn!(%err, "avatar stage: wgpu surface creation failed"),
        }
        Ok(())
    }

    fn detach(&self) {
        let (done, acked) = mpsc::sync_channel(1);
        self.send(StageMsg::Platform(SurfaceMsg::Detach { done }));
        // The surface must be gone before `surfaceDestroyed` returns.
        if acked.recv_timeout(DETACH_TIMEOUT).is_err() {
            tracing::warn!("avatar stage: surface release timed out");
        }
        self.window
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    #[expect(clippy::cast_precision_loss, reason = "surface sizes are small")]
    fn resize(&self, width_px: i32, height_px: i32) {
        let density = self.density.max(0.1);
        self.send(StageMsg::Resize(StageSize {
            width: width_px.max(0) as f32 / density,
            height: height_px.max(0) as f32 / density,
            scale: density,
        }));
    }
}

/// `ANativeWindow_setFrameRate` (API 30), resolved once at run time.
fn set_frame_rate(window: &NativeWindow, max_fps: MaxFps) {
    type SetFrameRate = unsafe extern "C" fn(*mut c_void, f32, i8) -> i32;
    static SET_FRAME_RATE: OnceLock<Option<SetFrameRate>> = OnceLock::new();
    let set = SET_FRAME_RATE.get_or_init(|| {
        #[expect(unsafe_code, reason = "dlsym of an optional NDK symbol")]
        // SAFETY: `dlsym` with a NUL-terminated name; a non-null result is the libandroid
        // function with the documented `ANativeWindow_setFrameRate` signature.
        unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"ANativeWindow_setFrameRate".as_ptr());
            (!symbol.is_null()).then(|| std::mem::transmute::<*mut c_void, SetFrameRate>(symbol))
        }
    });
    let Some(set) = set else {
        return;
    };
    // 0 = no preference: the display's native rate (still VSync-paced).
    let rate = max_fps.min_frame_interval().map_or(0.0, |s| 1.0 / s);
    #[expect(unsafe_code, reason = "NDK call through a resolved function pointer")]
    // SAFETY: `window` is an acquired ANativeWindow; compatibility 0 is
    // `ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_DEFAULT`.
    unsafe {
        set(window.ptr().as_ptr().cast(), rate, 0);
    }
}

/// Total RAM below [`LOW_RAM_BYTES`] (`/proc/meminfo`).
fn low_ram() -> bool {
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else {
        return false;
    };
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .is_some_and(|kib| kib.saturating_mul(1024) < LOW_RAM_BYTES)
}

fn int_arg(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>, index: i32) -> JniResult<i32> {
    let boxed = env.get_object_array_element(args, index)?;
    env.call_method(&boxed, "intValue", "()I", &[])?.i()
}

fn boxed_bool(env: &mut JNIEnv<'_>, value: bool) -> JniResult<Option<GlobalRef>> {
    let boxed = env
        .call_static_method(
            "java/lang/Boolean",
            "valueOf",
            "(Z)Ljava/lang/Boolean;",
            &[JValue::Bool(u8::from(value))],
        )?
        .l()?;
    Ok(Some(env.new_global_ref(boxed)?))
}

/// `SurfaceHolder.Callback`: surface lifecycle to the render thread.
fn surface_callback(env: &mut JNIEnv<'_>, shared: Arc<Shared>) -> JniResult<Proxy> {
    proxy::implement(
        env,
        &["android.view.SurfaceHolder$Callback"],
        move |env, method, args| {
            match method {
                "surfaceCreated" => {
                    let holder = env.get_object_array_element(args, 0)?;
                    shared.attach(env, &holder)?;
                }
                "surfaceChanged" => {
                    let (w, h) = (int_arg(env, args, 2)?, int_arg(env, args, 3)?);
                    shared.resize(w, h);
                }
                "surfaceDestroyed" => shared.detach(),
                _ => {}
            }
            Ok(None)
        },
    )
}

/// `View.OnTouchListener`: touches (in dp) to the render thread while interactive.
fn touch_callback(env: &mut JNIEnv<'_>, shared: Arc<Shared>) -> JniResult<Proxy> {
    proxy::implement(
        env,
        &["android.view.View$OnTouchListener"],
        move |env, method, args| {
            if method != "onTouch" || !shared.takes_pointer.load(Ordering::Relaxed) {
                return boxed_bool(env, false);
            }
            let event = env.get_object_array_element(args, 1)?;
            let action = env
                .call_method(&event, "getActionMasked", "()I", &[])?
                .i()?;
            let density = shared.density.max(0.1);
            let x = env.call_method(&event, "getX", "()F", &[])?.f()? / density;
            let y = env.call_method(&event, "getY", "()F", &[])?.f()? / density;
            let input = match action {
                0 => PointerInput::Down(x, y),
                1 => PointerInput::Up(x, y),
                2 => PointerInput::Move(x, y),
                3 => PointerInput::Leave,
                _ => return boxed_bool(env, false),
            };
            shared.send(StageMsg::Pointer(input));
            boxed_bool(env, true)
        },
    )
}

struct AndroidStage {
    // Dropped first: the render thread stops before the callbacks and view go.
    handle: Option<StageHandle<SurfaceMsg>>,
    shared: Arc<Shared>,
    props: StageProps,
    _callbacks: [Proxy; 2],
    view: GlobalRef,
}

impl AndroidStage {
    fn new(cx: &ComponentContext) -> JniResult<Self> {
        let instance = shared_instance();
        let context = cx.android_context().clone();
        let (view, shared, callbacks, assets) = cx.with_env(|env| {
            let density = env
                .call_method(
                    context.as_obj(),
                    "getResources",
                    "()Landroid/content/res/Resources;",
                    &[],
                )?
                .l()?;
            let metrics = env
                .call_method(
                    &density,
                    "getDisplayMetrics",
                    "()Landroid/util/DisplayMetrics;",
                    &[],
                )?
                .l()?;
            let density = env.get_field(&metrics, "density", "F")?.f()?;
            let files = env
                .call_method(context.as_obj(), "getFilesDir", "()Ljava/io/File;", &[])?
                .l()?;
            let path = env
                .call_method(&files, "getAbsolutePath", "()Ljava/lang/String;", &[])?
                .l()?;
            let path: String = env.get_string(&JString::from(path))?.into();

            let view = env.new_object(
                "android/view/SurfaceView",
                "(Landroid/content/Context;)V",
                &[JValue::Object(context.as_obj())],
            )?;
            // Behind the window: NSH's views draw over the stage.
            env.call_method(&view, "setZOrderOnTop", "(Z)V", &[JValue::Bool(0)])?;
            let shared = Arc::new(Shared {
                instance: instance.clone(),
                tx: Mutex::new(None),
                window: Mutex::new(None),
                max_fps: Mutex::new(MaxFps::platform_default()),
                takes_pointer: AtomicBool::new(true),
                density,
            });
            let holder = env
                .call_method(&view, "getHolder", "()Landroid/view/SurfaceHolder;", &[])?
                .l()?;
            let surface_callback = surface_callback(env, Arc::clone(&shared))?;
            env.call_method(
                &holder,
                "addCallback",
                "(Landroid/view/SurfaceHolder$Callback;)V",
                &[JValue::Object(surface_callback.as_obj())],
            )?;
            let touch_callback = touch_callback(env, Arc::clone(&shared))?;
            env.call_method(
                &view,
                "setOnTouchListener",
                "(Landroid/view/View$OnTouchListener;)V",
                &[JValue::Object(touch_callback.as_obj())],
            )?;
            let view = env.new_global_ref(view)?;
            Ok((
                view,
                shared,
                [surface_callback, touch_callback],
                PathBuf::from(path).join("assets"),
            ))
        })?;

        let max_dim = low_ram().then_some(LOW_RAM_MAX_DIM);
        let spawned = StageHandle::spawn(
            instance,
            move || {
                (
                    SurfacePresenter::new(None),
                    crate::rig_source_at(Some(&assets), max_dim),
                )
            },
            ContextSink(cx.clone()),
        );
        let handle = match spawned {
            Ok(handle) => {
                *shared.tx.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle.sender());
                Some(handle)
            }
            Err(err) => {
                ContextSink(cx.clone()).emit(&StageEvent::Error {
                    message: format!("avatar stage thread: {err}"),
                });
                None
            }
        };
        Ok(Self {
            handle,
            shared,
            props: StageProps::default(),
            _callbacks: callbacks,
            view,
        })
    }

    fn send(&self, msg: StageMsg<SurfaceMsg>) {
        if let Some(handle) = &self.handle {
            handle.send(msg);
        }
    }
}

impl NativeComponent for AndroidStage {
    fn view(&self) -> &GlobalRef {
        &self.view
    }

    fn set_prop(&mut self, _env: &mut JNIEnv<'_>, name: &str, value: Option<&Value>) {
        if self.props.set(name, value) {
            self.shared
                .takes_pointer
                .store(self.props.takes_pointer(), Ordering::Relaxed);
            if name == "maxFps" {
                *self
                    .shared
                    .max_fps
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = self.props.max_fps;
                if let Some(window) = self
                    .shared
                    .window
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                {
                    set_frame_rate(window, self.props.max_fps);
                }
            }
        }
        self.send(StageMsg::Prop(name.to_owned(), value.cloned()));
    }

    fn command(&mut self, _env: &mut JNIEnv<'_>, name: &str, args: &Value) {
        self.send(StageMsg::Command(name.to_owned(), args.clone()));
    }

    fn destroy(&mut self, _env: &mut JNIEnv<'_>) {
        // Joins the render thread (dropping its surface) while the window is still held.
        self.handle.take();
        self.shared
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.shared
            .window
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// A plain `View` standing in when the stage's `SurfaceView` could not be made.
struct EmptyStage {
    view: GlobalRef,
}

impl EmptyStage {
    #[expect(
        clippy::expect_used,
        reason = "a JVM that cannot make an android.view.View cannot show NSH either"
    )]
    fn new(cx: &ComponentContext) -> Self {
        let context = cx.android_context().clone();
        let view = cx
            .with_env(|env| {
                let view = env.new_object(
                    "android/view/View",
                    "(Landroid/content/Context;)V",
                    &[JValue::Object(context.as_obj())],
                )?;
                env.new_global_ref(view)
            })
            .expect("android.view.View");
        Self { view }
    }
}

impl NativeComponent for EmptyStage {
    fn view(&self) -> &GlobalRef {
        &self.view
    }

    fn set_prop(&mut self, _env: &mut JNIEnv<'_>, _name: &str, _value: Option<&Value>) {}
}
