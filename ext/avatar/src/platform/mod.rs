//! Cross-platform plumbing for the `"ryza.avatarStage"` GPU view (`nsh-gpu`).
//!
//! NSH's `nsh-gpu` hosts the stage on every platform (D3D12→D3D11 shared textures on Windows,
//! `IOSurface` on macOS, `TextureView` on Android, `GdkMemoryTexture` on Linux). This module
//! holds the shared prop/command/event schemas, [`FramePacer`], [`PointerTracker`], and the
//! [`gpu::AvatarGpuRenderer`] + engine-thread bridge.

pub mod gpu;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shared::{AtlasVariant, Attitude, Emotion, TimeOfDay};
use thiserror::Error;

pub use gpu::{AvatarGpuRenderer, FrameMailbox, StageMsg, send_to_stage};

use crate::types::{HitZone, MaxFps};

/// The `"ryza.avatarStage"` props, as TSX last set them.
///
/// TSX sends one prop at a time ([`StageProps::set`]); the engine diffs the whole struct so
/// unchanged values never reload rigs or textures.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent TSX boolean stage props (rimEnabled, interactive, hidden, asmr, lowRamTextureCap)"
)]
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
    /// Requested posture id (`posture`), e.g. `posture_sitting`, `posture_sitting_agura`,
    /// or `posture_standing`.
    pub posture: Option<String>,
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
    /// ASMR mode (`asmr`): softer expressions and a close-up camera.
    pub asmr: bool,
    /// Downscale atlas pages to 2048 px (`lowRamTextureCap`, default `false`; low-RAM
    /// Android `< 6 GiB` also auto-enables the 2048 px cap natively).
    pub low_ram_texture_cap: bool,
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
            posture: None,
            time_of_day: TimeOfDay::default(),
            rim_enabled: true,
            max_fps: MaxFps::platform_default(),
            interactive: true,
            hidden: false,
            asmr: false,
            low_ram_texture_cap: false,
        }
    }
}

impl StageProps {
    /// TSX prop names this component reads.
    pub const NAMES: [&'static str; 14] = [
        "skinId",
        "sceneKey",
        "atlasVariant",
        "emotion",
        "attitude",
        "poseType",
        "posture",
        "timeOfDay",
        "rimEnabled",
        "maxFps",
        "interactive",
        "hidden",
        "asmr",
        "lowRamTextureCap",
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
            "posture" => replace(&mut self.posture, non_empty_string(value)),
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
            "asmr" => replace(
                &mut self.asmr,
                value.and_then(Value::as_bool).unwrap_or_default(),
            ),
            "lowRamTextureCap" => replace(
                &mut self.low_ram_texture_cap,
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
    /// `setPose(name)` (`null` returns to automatic idle cycling): pin a base idle pose.
    SetPose(Option<String>),
    /// `setGesture(groupId)` (`null` returns to automatic additives): pin an additive gesture group.
    SetGesture(Option<String>),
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
            "setPose" => {
                if args.is_null() {
                    return Ok(Self::SetPose(None));
                }
                args.as_str()
                    .or_else(|| args.get("name").and_then(Value::as_str))
                    .map(str::trim)
                    .map(|s| {
                        if s.is_empty() {
                            Self::SetPose(None)
                        } else {
                            Self::SetPose(Some(s.to_owned()))
                        }
                    })
                    .ok_or_else(|| bad("expected a pose name or null"))
            }
            "setGesture" => {
                if args.is_null() {
                    return Ok(Self::SetGesture(None));
                }
                args.as_str()
                    .or_else(|| {
                        args.get("id")
                            .or_else(|| args.get("groupId"))
                            .and_then(Value::as_str)
                    })
                    .map(str::trim)
                    .map(|s| {
                        if s.is_empty() {
                            Self::SetGesture(None)
                        } else {
                            Self::SetGesture(Some(s.to_owned()))
                        }
                    })
                    .ok_or_else(|| bad("expected a gesture group id or null"))
            }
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
    /// Fraction of the interval a frame may start early so Spine CPU stepping and the
    /// `GpuWaker`→`VSync` handoff finish before the next display tick (`0.25`: 12.5 ms for
    /// 60 fps, staying above one 120 Hz tick while leaving 4.2 ms of headroom).
    pub const SLACK: f32 = 0.25;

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

#[cfg(test)]
mod tests;
