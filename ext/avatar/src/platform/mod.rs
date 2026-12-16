//! Cross-platform plumbing for the `"ryza.avatarStage"` native component.
//!
//! Every OS registers the same component name. The OS glue in this module's children only
//! makes a view, forwards props, commands, and input to a dedicated render thread as
//! [`StageMsg`]s, and presents finished frames; everything else (the [`AvatarEngine`], Spine,
//! `wgpu`) is shared:
//!
//! | OS | View | [`FramePresenter`] |
//! |---|---|---|
//! | Windows | `NativeComponent::draw` into NSH's Direct2D context (never a child `HWND`, which would sit above NSH UI) | [`offscreen::OffscreenPresenter`] → `ID2D1Bitmap` |
//! | Linux | `gtk4::Picture` | [`offscreen::OffscreenPresenter`] → `GdkMemoryTexture` |
//! | macOS | `NSView` + `CAMetalLayer` | [`surface::SurfacePresenter`] |
//! | Android | `SurfaceView` (`setZOrderOnTop(false)`) | [`surface::SurfacePresenter`] |
//!
//! Frames are always `VSync`-paced (`PresentMode::Fifo`, or the compositor frame clock for
//! offscreen readback) and additionally capped by [`FramePacer`] (`maxFps`); the stage never
//! renders uncapped.

pub mod offscreen;
pub mod surface;

#[cfg(target_os = "android")]
pub mod android;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shared::{AtlasVariant, Attitude, Emotion, TimeOfDay};
use thiserror::Error;

use crate::engine::{AvatarEngine, RigSource};
use crate::renderer::{GpuContext, RendererConfig};
use crate::types::{HitZone, MaxFps};

/// The `"ryza.avatarStage"` props, as TSX last set them.
///
/// TSX sends one prop at a time ([`StageProps::set`]); the engine diffs the whole struct so
/// unchanged values never reload rigs or textures.
#[derive(Debug, Clone, PartialEq)]
pub struct StageProps {
    /// Skin id (`skinId`), e.g. `crf_skn_002_0001_99` or an imported `.crf` id.
    pub skin_id: Option<String>,
    /// Stage id (`sceneKey`), e.g. `stage_01_001_04`; mapped to its background stage.
    pub scene_key: Option<String>,
    /// Costume texture variant (`atlasVariant`: `"default" | "nsfw"`).
    pub atlas_variant: AtlasVariant,
    /// Expression (`emotion`).
    pub emotion: Emotion,
    /// Gesture attitude (`attitude`).
    pub attitude: Attitude,
    /// Forced idle pose type (`poseType`), e.g. `posetype_01_freehand`.
    pub pose_type: Option<String>,
    /// Scene lighting bucket (`timeOfDay`).
    pub time_of_day: TimeOfDay,
    /// Rim light toggle (`rimEnabled`, default `true`).
    pub rim_enabled: bool,
    /// Frame-rate cap (`maxFps`: `"60" | "120" | "native"`).
    pub max_fps: MaxFps,
    /// Pointer input reaches the stage (`interactive`, default `true`).
    pub interactive: bool,
    /// Character hidden (`hidden`): no avatar draw, rim, or taps.
    pub hidden: bool,
}

impl Default for StageProps {
    fn default() -> Self {
        Self {
            skin_id: None,
            scene_key: None,
            atlas_variant: AtlasVariant::Default,
            emotion: Emotion::default(),
            attitude: Attitude::default(),
            pose_type: None,
            time_of_day: TimeOfDay::default(),
            rim_enabled: true,
            max_fps: MaxFps::platform_default(),
            interactive: true,
            hidden: false,
        }
    }
}

impl StageProps {
    /// TSX prop names this component reads.
    pub const NAMES: [&'static str; 11] = [
        "skinId",
        "sceneKey",
        "atlasVariant",
        "emotion",
        "attitude",
        "poseType",
        "timeOfDay",
        "rimEnabled",
        "maxFps",
        "interactive",
        "hidden",
    ];

    /// Applies TSX prop `name` (`None`: removed, back to its default). Returns `true` when
    /// the stored value changed; unknown names are ignored.
    pub fn set(&mut self, name: &str, value: Option<&Value>) -> bool {
        match name {
            "skinId" => replace(&mut self.skin_id, non_empty_string(value)),
            "sceneKey" => replace(&mut self.scene_key, non_empty_string(value)),
            "atlasVariant" => replace(
                &mut self.atlas_variant,
                match value.and_then(Value::as_str).map(str::trim) {
                    Some(v) if v.eq_ignore_ascii_case("nsfw") => AtlasVariant::Nsfw,
                    _ => AtlasVariant::Default,
                },
            ),
            "emotion" => replace(
                &mut self.emotion,
                Emotion::parse(value.and_then(Value::as_str).unwrap_or_default()),
            ),
            "attitude" => replace(
                &mut self.attitude,
                Attitude::parse(value.and_then(Value::as_str).unwrap_or_default()),
            ),
            "poseType" => replace(&mut self.pose_type, non_empty_string(value)),
            "timeOfDay" => replace(
                &mut self.time_of_day,
                TimeOfDay::parse(value.and_then(Value::as_str).unwrap_or_default()),
            ),
            "rimEnabled" => replace(
                &mut self.rim_enabled,
                value.and_then(Value::as_bool).unwrap_or(true),
            ),
            "maxFps" => replace(
                &mut self.max_fps,
                value.map_or_else(MaxFps::platform_default, |v| match v {
                    Value::Number(n) => MaxFps::parse(&n.to_string()),
                    Value::String(s) => MaxFps::parse(s),
                    _ => MaxFps::platform_default(),
                }),
            ),
            "interactive" => replace(
                &mut self.interactive,
                value.and_then(Value::as_bool).unwrap_or(true),
            ),
            "hidden" => replace(
                &mut self.hidden,
                value.and_then(Value::as_bool).unwrap_or_default(),
            ),
            _ => false,
        }
    }

    /// Whether pointer input should reach the stage (`interactive && !hidden`).
    #[must_use]
    pub fn takes_pointer(&self) -> bool {
        self.interactive && !self.hidden
    }
}

fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        return false;
    }
    *slot = value;
    true
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// A malformed `ref.command(name, args)` call.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommandError {
    /// The name is not a stage command.
    #[error("unknown avatarStage command {0:?}")]
    Unknown(String),
    /// The arguments did not match the command.
    #[error("avatarStage command {name:?}: {reason}")]
    BadArgs {
        /// Command name.
        name: String,
        /// What was wrong.
        reason: &'static str,
    },
}

/// An imperative `ref.command(name, args)` call.
#[derive(Debug, Clone, PartialEq)]
pub enum StageCommand {
    /// `triggerMotion(name)`: play a one-shot animation now.
    TriggerMotion(String),
    /// `zoomBy(delta)`: add to the player zoom (`1.0..=2.5`).
    ZoomBy(f32),
    /// `zoomReset()`: zoom 1, pan 0.
    ZoomReset,
    /// `panBy(dx, dy)`: drag the camera by CSS pixels.
    PanBy {
        /// Horizontal drag.
        dx: f32,
        /// Vertical drag (Y-down).
        dy: f32,
    },
    /// `setGazeTarget(x, y)` (`null` releases): look at a CSS point.
    SetGazeTarget(Option<(f32, f32)>),
    /// `tapAt(x, y)`: hit-test a CSS point as a tap (for hosts without native input).
    TapAt {
        /// CSS X.
        x: f32,
        /// CSS Y.
        y: f32,
    },
}

impl StageCommand {
    /// Parses `ref.command(name, args)`. Scalar commands take the bare value or an object
    /// (`zoomBy(0.25)` or `zoomBy({ delta: 0.25 })`).
    ///
    /// # Errors
    ///
    /// [`CommandError::Unknown`] for other names, [`CommandError::BadArgs`] for arguments of
    /// the wrong shape.
    pub fn parse(name: &str, args: &Value) -> Result<Self, CommandError> {
        let bad = |reason| CommandError::BadArgs {
            name: name.to_owned(),
            reason,
        };
        match name {
            "triggerMotion" => args
                .as_str()
                .or_else(|| args.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Self::TriggerMotion(s.to_owned()))
                .ok_or_else(|| bad("expected a motion name")),
            "zoomBy" => number(args, "delta")
                .map(Self::ZoomBy)
                .ok_or_else(|| bad("expected a number")),
            "zoomReset" => Ok(Self::ZoomReset),
            "panBy" => match (number_field(args, "dx"), number_field(args, "dy")) {
                (Some(dx), Some(dy)) => Ok(Self::PanBy { dx, dy }),
                _ => Err(bad("expected { dx, dy }")),
            },
            "setGazeTarget" => {
                if args.is_null() {
                    return Ok(Self::SetGazeTarget(None));
                }
                point(args)
                    .map(|p| Self::SetGazeTarget(Some(p)))
                    .ok_or_else(|| bad("expected { x, y } or null"))
            }
            "tapAt" => point(args)
                .map(|(x, y)| Self::TapAt { x, y })
                .ok_or_else(|| bad("expected { x, y }")),
            _ => Err(CommandError::Unknown(name.to_owned())),
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "CSS pixel and zoom values are far inside f32 range"
)]
fn number_field(args: &Value, key: &str) -> Option<f32> {
    args.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v as f32)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "CSS pixel and zoom values are far inside f32 range"
)]
fn number(args: &Value, key: &str) -> Option<f32> {
    args.as_f64()
        .filter(|v| v.is_finite())
        .map(|v| v as f32)
        .or_else(|| number_field(args, key))
}

fn point(args: &Value) -> Option<(f32, f32)> {
    Some((number_field(args, "x")?, number_field(args, "y")?))
}

/// An event the stage emits to TSX (`on<Name>` handlers).
#[derive(Debug, Clone, PartialEq)]
pub enum StageEvent {
    /// `ready`: the requested scene and skin finished loading and are drawn.
    Ready,
    /// `tapZone({ zone, x, y, overlay })`: a tap hit a body zone.
    TapZone {
        /// Zone hit.
        zone: HitZone,
        /// CSS X of the tap.
        x: f32,
        /// CSS Y of the tap.
        y: f32,
        /// Tap-reaction overlay that played (legacy `poke` result), if any.
        overlay: Option<String>,
    },
    /// `variantMiss({ skin, variant })`: the outfit has no texture for the variant.
    VariantMiss {
        /// Skin id.
        skin: String,
        /// Requested variant (`nsfw`).
        variant: String,
    },
    /// `error({ message })`: loading or a command failed.
    Error {
        /// Human-readable cause.
        message: String,
    },
}

impl StageEvent {
    /// TSX event names, in declaration order.
    pub const NAMES: [&'static str; 4] = ["ready", "tapZone", "variantMiss", "error"];

    /// Event name (`onTapZone` handles `tapZone`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::TapZone { .. } => "tapZone",
            Self::VariantMiss { .. } => "variantMiss",
            Self::Error { .. } => "error",
        }
    }

    /// JSON payload handed to the TSX handler.
    #[must_use]
    pub fn data(&self) -> Value {
        match self {
            Self::Ready => json!({}),
            Self::TapZone {
                zone,
                x,
                y,
                overlay,
            } => json!({ "zone": zone.part_name(), "x": x, "y": y, "overlay": overlay }),
            Self::VariantMiss { skin, variant } => json!({ "skin": skin, "variant": variant }),
            Self::Error { message } => json!({ "message": message }),
        }
    }
}

/// Delivers stage events to TSX (an OS `ComponentContext`). Called from the render thread.
pub trait EventSink: Send + 'static {
    /// Emits `event`.
    fn emit(&self, event: &StageEvent);
}

/// Caps the frame rate at `maxFps` on top of `VSync`.
///
/// `native` never waits (`VSync` alone paces); `60`/`120` wait until the minimum interval
/// has passed, minus [`FramePacer::SLACK`] so a frame landing a hair early on a matching
/// display is not pushed a whole `VSync` later (which would halve the rate).
#[derive(Debug, Clone)]
pub struct FramePacer {
    max_fps: MaxFps,
    last: Option<Instant>,
}

impl FramePacer {
    /// Fraction of the interval a frame may start early.
    pub const SLACK: f32 = 0.1;

    /// A pacer for `max_fps`.
    #[must_use]
    pub fn new(max_fps: MaxFps) -> Self {
        Self {
            max_fps,
            last: None,
        }
    }

    /// The active cap.
    #[must_use]
    pub fn max_fps(&self) -> MaxFps {
        self.max_fps
    }

    /// Changes the cap; the next frame is not delayed by the old one.
    pub fn set_max_fps(&mut self, max_fps: MaxFps) {
        self.max_fps = max_fps;
    }

    /// Minimum time between frame starts (`None` for `native`).
    #[must_use]
    pub fn interval(&self) -> Option<Duration> {
        self.max_fps
            .min_frame_interval()
            .map(|s| Duration::from_secs_f32(s * (1.0 - Self::SLACK)))
    }

    /// How long to wait at `now` before the next frame may start.
    #[must_use]
    pub fn wait_time(&self, now: Instant) -> Duration {
        match (self.interval(), self.last) {
            (Some(interval), Some(last)) => (last + interval).saturating_duration_since(now),
            _ => Duration::ZERO,
        }
    }

    /// Starts a frame at `now`; returns the raw seconds since the previous one (`0` first).
    pub fn begin_frame(&mut self, now: Instant) -> f32 {
        let dt = self.last.map_or(0.0, |last| {
            now.saturating_duration_since(last).as_secs_f32()
        });
        self.last = Some(now);
        dt
    }

    /// Forgets the previous frame (after a pause), so the next `dt` is `0`.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Presents rendered frames for one OS view.
///
/// The render thread acquires a frame target, records the stage into it, and hands the
/// encoder back. Offscreen presenters read back into CPU memory; surface presenters
/// present a swapchain image with `PresentMode::Fifo`.
pub trait FramePresenter {
    /// What [`FramePresenter::acquire`] hands out.
    type Frame;
    /// OS-specific messages from the UI thread (surface lifecycle on Android).
    type Platform: Send + 'static;

    /// Format the renderer must target; asked once, when the device exists.
    fn target_format(&mut self, gpu: &GpuContext) -> wgpu::TextureFormat;

    /// A surface the GPU device must be compatible with, once one exists. Until the
    /// presenter is [`FramePresenter::ready`], no device is created.
    fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>> {
        None
    }

    /// Whether frames can be produced now (a surface exists).
    fn ready(&self) -> bool {
        true
    }

    /// Handles a platform message (on the render thread, in order with props).
    fn on_platform(
        &mut self,
        gpu: Option<&GpuContext>,
        instance: &wgpu::Instance,
        msg: Self::Platform,
    );

    /// A target for a frame of `size` physical pixels; `None` skips this frame.
    fn acquire(&mut self, gpu: &GpuContext, size: [u32; 2]) -> Option<Self::Frame>;

    /// The color view of `frame`.
    fn view(frame: &Self::Frame) -> &wgpu::TextureView;

    /// Submits `encoder` and presents `frame`.
    fn present(&mut self, gpu: &GpuContext, encoder: wgpu::CommandEncoder, frame: Self::Frame);
}

/// One pointer event in the stage's CSS (point/dp) coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerInput {
    /// Pressed at `(x, y)`.
    Down(f32, f32),
    /// Moved to `(x, y)` (pressed or hovering).
    Move(f32, f32),
    /// Released at `(x, y)`.
    Up(f32, f32),
    /// The press was cancelled or the pointer left.
    Leave,
}

/// What a pointer event asks the engine to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerAction {
    /// Track the pointer with the gaze (`on = false` releases it).
    Gaze {
        /// CSS X.
        x: f32,
        /// CSS Y.
        y: f32,
        /// Pointer engaged.
        on: bool,
    },
    /// Drag the camera.
    Pan {
        /// CSS dx.
        dx: f32,
        /// CSS dy.
        dy: f32,
    },
    /// A tap (press and release without a drag).
    Tap {
        /// CSS X.
        x: f32,
        /// CSS Y.
        y: f32,
    },
}

/// Legacy `Avatar.svelte` press/drag/tap rules: a press that moves `>= 6` CSS px (L1) pans,
/// anything else is a tap on release; every move also steers the gaze.
#[derive(Debug, Clone, Default)]
pub struct PointerTracker {
    press: Option<(f32, f32)>,
    dragged: bool,
}

impl PointerTracker {
    /// L1 distance a press must travel before it becomes a pan.
    pub const DRAG_THRESHOLD: f32 = 6.0;

    /// Feeds one event; appends the resulting actions to `out` (at most two).
    pub fn feed(&mut self, input: PointerInput, out: &mut Vec<PointerAction>) {
        match input {
            PointerInput::Down(x, y) => {
                self.press = Some((x, y));
                self.dragged = false;
                out.push(PointerAction::Gaze { x, y, on: true });
            }
            PointerInput::Move(x, y) => {
                out.push(PointerAction::Gaze { x, y, on: true });
                if let Some((px, py)) = self.press {
                    let (dx, dy) = (x - px, y - py);
                    if dx.abs() + dy.abs() >= Self::DRAG_THRESHOLD {
                        self.press = Some((x, y));
                        self.dragged = true;
                        out.push(PointerAction::Pan { dx, dy });
                    }
                }
            }
            PointerInput::Up(x, y) => {
                let was_press = self.press.take().is_some();
                let dragged = std::mem::take(&mut self.dragged);
                if was_press && !dragged {
                    out.push(PointerAction::Tap { x, y });
                }
            }
            PointerInput::Leave => {
                self.press = None;
                self.dragged = false;
                out.push(PointerAction::Gaze {
                    x: 0.0,
                    y: 0.0,
                    on: false,
                });
            }
        }
    }
}

/// The stage's size: CSS (points/dp) and the device scale factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageSize {
    /// Logical width.
    pub width: f32,
    /// Logical height.
    pub height: f32,
    /// Physical pixels per logical pixel.
    pub scale: f32,
}

impl StageSize {
    /// Physical pixel size (`0` while not laid out).
    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded, clamped, non-negative view sizes"
    )]
    pub fn physical(&self) -> [u32; 2] {
        let px = |v: f32| (v * self.scale.max(0.0)).round().clamp(0.0, 16_384.0) as u32;
        [px(self.width), px(self.height)]
    }
}

/// A message from the UI thread to the stage's render thread.
#[derive(Debug)]
pub enum StageMsg<X> {
    /// Prop `name` changed (`None`: removed).
    Prop(String, Option<Value>),
    /// `ref.command(name, args)`.
    Command(String, Value),
    /// The view was laid out at a new size.
    Resize(StageSize),
    /// Pointer input over the stage.
    Pointer(PointerInput),
    /// Wheel notches (positive toward the user / down, as scroll views move content).
    Wheel(f32),
    /// An OS-specific presenter message.
    Platform(X),
    /// The view is gone; release everything.
    Shutdown,
}

/// UI-side handle to a running stage render thread. Dropping it stops the thread.
#[derive(Debug)]
pub struct StageHandle<X> {
    tx: Sender<StageMsg<X>>,
    thread: Option<JoinHandle<()>>,
}

impl<X: Send + 'static> StageHandle<X> {
    /// Starts a render thread. `make` builds the presenter and rig source on that thread
    /// (Spine state is not `Send`, so the engine never crosses threads). `instance` is the
    /// one any presenter surface was (or will be) created from.
    ///
    /// # Errors
    ///
    /// The OS error when the thread cannot be spawned.
    pub fn spawn<P, S, Mk, E>(instance: wgpu::Instance, make: Mk, sink: E) -> std::io::Result<Self>
    where
        P: FramePresenter<Platform = X>,
        S: RigSource,
        Mk: FnOnce() -> (P, S) + Send + 'static,
        E: EventSink,
    {
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("ryza-avatar-stage".to_owned())
            .spawn(move || {
                let (presenter, source) = make();
                StageLoop::new(instance, presenter, source, sink).run(&rx);
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    /// A sender for input sources that outlive a borrow of the handle (OS views).
    #[must_use]
    pub fn sender(&self) -> Sender<StageMsg<X>> {
        self.tx.clone()
    }

    /// Sends `msg` (ignored once the thread has stopped).
    pub fn send(&self, msg: StageMsg<X>) {
        // A stopped thread drops its receiver; there is nothing left to tell it.
        let _ = self.tx.send(msg);
    }
}

impl<X> Drop for StageHandle<X> {
    fn drop(&mut self) {
        let _ = self.tx.send(StageMsg::Shutdown);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("avatar stage render thread panicked");
        }
    }
}

/// How long an idle render thread sleeps between checks while nothing is drawn.
const IDLE_WAIT: Duration = Duration::from_millis(250);

struct StageLoop<P: FramePresenter, S: RigSource, E: EventSink> {
    presenter: P,
    source: Option<S>,
    sink: E,
    instance: wgpu::Instance,
    gpu: Option<GpuContext>,
    engine: Option<AvatarEngine<S>>,
    props: StageProps,
    props_dirty: bool,
    size: Option<StageSize>,
    pacer: FramePacer,
    pointer: PointerTracker,
    actions: Vec<PointerAction>,
    gpu_failed: bool,
}

impl<P: FramePresenter, S: RigSource, E: EventSink> StageLoop<P, S, E> {
    fn new(instance: wgpu::Instance, presenter: P, source: S, sink: E) -> Self {
        let props = StageProps::default();
        Self {
            presenter,
            source: Some(source),
            sink,
            instance,
            gpu: None,
            engine: None,
            pacer: FramePacer::new(props.max_fps),
            props,
            props_dirty: true,
            size: None,
            pointer: PointerTracker::default(),
            actions: Vec::with_capacity(4),
            gpu_failed: false,
        }
    }

    fn run(mut self, rx: &Receiver<StageMsg<P::Platform>>) {
        loop {
            let drawing = self.can_draw();
            // Block while nothing is drawn; otherwise only drain what already arrived.
            let first = if drawing {
                match rx.try_recv() {
                    Ok(msg) => Some(msg),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            } else {
                match rx.recv_timeout(IDLE_WAIT) {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            let mut next = first;
            while let Some(msg) = next {
                if !self.handle(msg) {
                    return;
                }
                next = rx.try_recv().ok();
            }
            self.ensure_engine();
            self.sync_props();
            self.flush_events();
            if !self.can_draw() {
                self.pacer.reset();
                continue;
            }
            let wait = self.pacer.wait_time(Instant::now());
            if !wait.is_zero() {
                thread::sleep(wait);
            }
            self.frame();
            self.flush_events();
        }
    }

    fn can_draw(&self) -> bool {
        self.engine.is_some()
            && self.presenter.ready()
            && self
                .size
                .is_some_and(|s| s.physical().iter().all(|&px| px > 0))
    }

    /// Returns `false` on shutdown.
    fn handle(&mut self, msg: StageMsg<P::Platform>) -> bool {
        match msg {
            StageMsg::Shutdown => return false,
            StageMsg::Prop(name, value) => {
                self.props_dirty |= self.props.set(&name, value.as_ref());
            }
            StageMsg::Command(name, args) => match StageCommand::parse(&name, &args) {
                Ok(command) => {
                    if let Some(engine) = self.engine.as_mut() {
                        engine.command(&command);
                    } else {
                        tracing::debug!(?command, "avatar stage command before GPU init");
                    }
                }
                Err(err) => self.sink.emit(&StageEvent::Error {
                    message: err.to_string(),
                }),
            },
            StageMsg::Resize(size) => {
                self.size = Some(size);
                if let Some(engine) = self.engine.as_mut() {
                    engine.resize(size.width, size.height);
                }
            }
            StageMsg::Pointer(input) => {
                if !self.props.takes_pointer() {
                    return true;
                }
                self.actions.clear();
                self.pointer.feed(input, &mut self.actions);
                if let Some(engine) = self.engine.as_mut() {
                    for action in &self.actions {
                        engine.pointer(*action);
                    }
                }
            }
            StageMsg::Wheel(notches) => {
                if self.props.takes_pointer()
                    && let Some(engine) = self.engine.as_mut()
                {
                    engine.wheel(notches);
                }
            }
            StageMsg::Platform(msg) => {
                self.presenter
                    .on_platform(self.gpu.as_ref(), &self.instance, msg);
            }
        }
        true
    }

    fn ensure_engine(&mut self) {
        if self.engine.is_some() || self.gpu_failed || !self.presenter.ready() {
            return;
        }
        let Some(source) = self.source.take() else {
            return;
        };
        let gpu = match GpuContext::new_blocking(
            self.instance.clone(),
            self.presenter.compatible_surface(),
        ) {
            Ok(gpu) => gpu,
            Err(err) => {
                self.gpu_failed = true;
                self.sink.emit(&StageEvent::Error {
                    message: err.to_string(),
                });
                return;
            }
        };
        let config = RendererConfig {
            target_format: self.presenter.target_format(&gpu),
            ..RendererConfig::default()
        };
        let config = RendererConfig {
            sample_count: gpu.resolve_sample_count(config.target_format, config.sample_count),
            ..config
        };
        let mut engine = AvatarEngine::new(source, &gpu, config);
        if let Some(size) = self.size {
            engine.resize(size.width, size.height);
        }
        self.engine = Some(engine);
        self.gpu = Some(gpu);
        self.props_dirty = true;
    }

    fn sync_props(&mut self) {
        if !self.props_dirty {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        self.props_dirty = false;
        self.pacer.set_max_fps(self.props.max_fps);
        engine.apply_props(&self.props);
    }

    fn frame(&mut self) {
        let (Some(engine), Some(gpu), Some(size)) =
            (self.engine.as_mut(), self.gpu.as_ref(), self.size)
        else {
            return;
        };
        let raw_dt = self.pacer.begin_frame(Instant::now());
        engine.step(raw_dt);
        let physical = size.physical();
        let Some(frame) = self.presenter.acquire(gpu, physical) else {
            return;
        };
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ryza-avatar-stage-frame"),
            });
        engine.render(gpu, &mut encoder, P::view(&frame), physical);
        self.presenter.present(gpu, encoder, frame);
    }

    fn flush_events(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            for event in engine.drain_events() {
                self.sink.emit(&event);
            }
        }
    }
}

#[cfg(test)]
mod tests;
