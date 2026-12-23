//! Ambient look cycles, pointer tracking, and delayed body followers (port of
//! `legacy/src/lib/avatar/engine/gaze.ts`).
//!
//! [`GazeController::update`] advances the look curve and smoothed pointer once per frame;
//! [`GazeController::apply`] runs just before world transforms and offsets the rig's
//! `control_aim_*` / `control_roll_*` bones; [`GazeController::release`] takes those offsets
//! back before the next frame's animations.
//!
//! Deliberate fixes over legacy, all measured on the bundled rigs and gesture tables:
//!
//! - Looks repeat. Legacy only picked one per emotion change and then held it forever,
//!   ignoring `hold*` and `repeat*`.
//! - Positive pitch looks up (`見下し` is positive, `上目遣い`, sad, and crying are negative);
//!   legacy inverted it.
//! - Roll slides the `control_roll_*` bones, which tilts the head up to about 15°. Legacy
//!   rotated them, which moves nothing.
//! - `lookAtUser` looks keep the eyes on the user while the head turns.

use std::collections::VecDeque;

use glam::Vec2;

use super::{
    RandomSource, SkeletonBones, clamp, exp_smoothing, lerp, random_range, rate_smoothing,
    smoothstep, weighted,
};
use crate::types::{
    AmbientBinding, EmotionProfile, GazeReturnTiming, GestureData, LookDriverKind, LookDriverSpec,
    LookFollower, ProjectConfig, nonzero_or, positive_or,
};

/// Seconds of look history kept for delayed followers.
const LOOK_HISTORY_SECONDS: f64 = 2.8;
/// Control bone units per unit of yaw, pitch, or roll.
const AIM_UNIT: f32 = 110.0;
/// Vertical share of [`AIM_UNIT`].
const PITCH_SCALE: f32 = 0.85;
/// Aim smoothing time constant for eyes and ambient roll (seconds).
const AIM_SMOOTH_TAU: f32 = 0.12;
/// Maximum aim travel per second for eyes and ambient roll (control bone units).
const AIM_MAX_SPEED: f32 = 600.0;
/// Aim smoothing time constant for head tracking (seconds) — lags the eyes so hair physics
/// never whips on fast pointer sweeps.
const HEAD_AIM_SMOOTH_TAU: f32 = 0.15;
/// Maximum head aim travel per second (control bone units).
const HEAD_AIM_MAX_SPEED: f32 = 360.0;
/// Aim smoothing time constant for body/center tracking (seconds) — softer than head so
/// bust/thigh/accessory physics follow hover motion naturally.
const BODY_AIM_SMOOTH_TAU: f32 = 0.2;
/// Maximum body/center aim travel per second (control bone units).
const BODY_AIM_MAX_SPEED: f32 = 260.0;
/// Converts `gazeReturnToFront.exit` seconds (a settling duration) to an exponential time
/// constant so the gaze is ~95% back in that time (`1 - e^-3 ≈ 0.95`) instead of dragging out.
const EXIT_SETTLE_DIVISOR: f32 = 3.0;
/// Default pointer saturation distance (`fingerTrackMaxRange`).
const DEFAULT_FINGER_MAX_RANGE: f32 = 514.0;
/// Default bone the pointer is measured from.
const DEFAULT_CENTER_BONE: &str = "rig_face";
/// Fallback pointer centre bone.
const HEAD_BONE: &str = "head";
/// Default follower strength relative to the head.
const DEFAULT_FOLLOWER_SCALE: f32 = 0.55;

/// Rig bones driven by the gaze, in [`GazeController::targets`] order.
const CONTROL_BONES: [&str; 8] = [
    "control_aim_eye",
    "control_aim_head",
    "control_aim_body",
    "control_aim_center",
    "control_roll_head",
    "control_roll_neck",
    "control_roll_body_lower",
    "control_roll_body_upper",
];
/// Offset per [`CONTROL_BONES`] entry.
type Offsets = [Vec2; CONTROL_BONES.len()];

/// Look direction and how strongly each part follows it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LookPose {
    yaw: f32,
    pitch: f32,
    roll: f32,
    eye_gain: f32,
    head_gain: f32,
}

impl LookPose {
    /// Facing the user.
    const FRONT: Self = Self {
        yaw: 0.0,
        pitch: 0.0,
        roll: 0.0,
        eye_gain: 0.35,
        head_gain: 1.0,
    };

    fn lerp(self, to: Self, u: f32) -> Self {
        Self {
            yaw: lerp(self.yaw, to.yaw, u),
            pitch: lerp(self.pitch, to.pitch, u),
            roll: lerp(self.roll, to.roll, u),
            eye_gain: lerp(self.eye_gain, to.eye_gain, u),
            head_gain: lerp(self.head_gain, to.head_gain, u),
        }
    }

    /// Aim offset for this direction.
    fn aim(self) -> Vec2 {
        Vec2::new(self.yaw, self.pitch * PITCH_SCALE) * AIM_UNIT
    }
}

/// Current look curve (legacy `LookState`).
#[derive(Debug, Clone)]
struct Look {
    from: LookPose,
    now: LookPose,
    target: LookPose,
    /// Transition seconds.
    transition: f32,
    /// Hold seconds after the transition.
    hold: f32,
    /// Seconds since the transition started.
    t: f32,
    /// Roll smoothing rate (per second).
    roll_speed: f32,
    /// Delayed follower parts.
    followers: Vec<LookFollower>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            from: LookPose::FRONT,
            now: LookPose::FRONT,
            target: LookPose::FRONT,
            transition: 0.8,
            hold: 2.0,
            t: 0.0,
            roll_speed: 5.0,
            followers: Vec::new(),
        }
    }
}

impl Look {
    /// Eases from the current pose to `target`, then holds it.
    fn start(&mut self, target: LookPose, transition: f32, hold: f32) {
        self.from = self.now;
        self.target = target;
        self.transition = transition;
        self.hold = hold;
        self.t = 0.0;
        self.roll_speed = 5.0;
    }
}

/// Pointer-driven aim offsets for the eye, head, and body chains.
#[derive(Debug, Clone, Copy, Default)]
struct PointerOffsets {
    eye: Vec2,
    head: Vec2,
    body: Vec2,
}

/// Look driver being repeated.
#[derive(Debug, Clone)]
struct LookCycle {
    driver_id: String,
    /// Repeats left after the current look.
    left: u32,
}

/// Gaze state machine.
#[derive(Debug, Clone)]
pub struct GazeController {
    look: Look,
    cycle: Option<LookCycle>,
    /// Seconds since reset; `f64` so frame steps still register after days of uptime.
    clock: f64,
    /// Timestamped poses with smoothed roll, oldest first.
    history: VecDeque<(f64, LookPose)>,
    roll_smoothed: f32,
    /// Strength of the whole gaze, reduced during one-shots.
    look_mul: f32,
    /// Pointer in CSS pixels while engaged (hover or touch).
    pointer: Option<Vec2>,
    /// Smoothed pointer in world space.
    pointer_smoothed: Option<Vec2>,
    /// Pointer distance from the face as a fraction of its range.
    pointer_norm: f32,
    /// Pointer engagement (`0..=1`).
    pointer_weight: f32,
    /// Face position the pointer is measured from, frozen during one-shots.
    face_ref: Option<Vec2>,
    /// Smoothed offsets, once applied.
    offsets: Option<Offsets>,
}

impl Default for GazeController {
    fn default() -> Self {
        Self {
            look: Look::default(),
            cycle: None,
            clock: 0.0,
            history: VecDeque::new(),
            roll_smoothed: 0.0,
            look_mul: 1.0,
            pointer: None,
            pointer_smoothed: None,
            pointer_norm: 0.0,
            pointer_weight: 0.0,
            face_ref: None,
            offsets: None,
        }
    }
}

fn pointer_ramp(n: f32, threshold: f32, scale: f32) -> f32 {
    let (lo, hi) = (threshold * 0.6, threshold * 1.4);
    if hi <= lo {
        return 0.0;
    }
    scale * smoothstep(clamp((n - lo) / (hi - lo), 0.0, 1.0))
}

/// Seconds to cover `distance` with the configured return-to-front timing.
fn return_seconds(timing: Option<&GazeReturnTiming>, distance: f32) -> f32 {
    let min = positive_or(timing.and_then(|t| t.min_seconds), 0.4);
    let max = timing
        .and_then(|t| t.max_seconds)
        .filter(|max| *max >= min)
        .unwrap_or(min.max(0.8));
    let per_distance = positive_or(timing.and_then(|t| t.seconds_per_distance), 0.8);
    clamp(per_distance * distance.max(0.25), min, max)
}

fn center_bone_world<S: SkeletonBones + ?Sized>(
    skeleton: &S,
    pc: Option<&ProjectConfig>,
) -> Option<Vec2> {
    let center = pc
        .and_then(|c| c.finger_track_center_bone.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CENTER_BONE);
    skeleton
        .bone_world(center)
        .or_else(|| skeleton.bone_world(HEAD_BONE))
}

fn driver_spec(gesture: &GestureData, id: &str) -> Option<LookDriverSpec> {
    let defs = &gesture.emotional_gesture.driver_defs;
    let def = defs.iter().find(|d| d.id == id)?;
    serde_json::from_str(&def.spec).ok()
}

/// Rolls a look driver and how often it repeats.
fn start_cycle(bindings: &[AmbientBinding], rng: &mut impl RandomSource) -> Option<LookCycle> {
    let live: Vec<_> = bindings
        .iter()
        .filter(|b| b.weight.is_some_and(|w| w > 0.0))
        .collect();
    let pick = weighted(&live, |b| b.weight.unwrap_or(0.0), rng)?;
    let min = nonzero_or(pick.repeat_min, 1.0).round().max(1.0);
    let max = nonzero_or(pick.repeat_max, min).round().max(min);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "repeat counts are small positive integers"
    )]
    let count = random_range(min, max + 1.0, rng) as u32;
    Some(LookCycle {
        driver_id: pick.driver_def_id.clone(),
        left: count - 1,
    })
}

impl GazeController {
    /// Creates a centred gaze.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets all state (legacy `reset`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Points the gaze at a CSS position; `None` releases it (legacy `setPointer`).
    pub fn set_pointer(&mut self, pointer: Option<Vec2>) {
        self.pointer = pointer;
    }

    /// The pointer last set with [`Self::set_pointer`].
    #[must_use]
    pub fn pointer(&self) -> Option<Vec2> {
        self.pointer
    }

    /// The current look has been reached and held; time to [`Self::pick_look`] again.
    #[must_use]
    pub fn look_finished(&self) -> bool {
        self.look.t >= self.look.transition + self.look.hold
    }

    /// Drops the active repeat cycle so the next [`Self::pick_look`] rolls fresh.
    pub fn clear_cycle(&mut self) {
        self.cycle = None;
    }

    /// Starts the next ambient look for tension `band` (legacy `pickLook`).
    ///
    /// Repeats the current driver until its count runs out, unless the emotion or band no
    /// longer binds it.
    pub fn pick_look(
        &mut self,
        profile: Option<&EmotionProfile>,
        band: &str,
        gesture: &GestureData,
        rng: &mut impl RandomSource,
    ) {
        let bindings = profile
            .and_then(|p| p.tension(band))
            .map_or(&[][..], |t| t.ambient_bindings.as_slice());
        let repeat = self.cycle.take().filter(|cycle| {
            cycle.left > 0
                && bindings.iter().any(|b| {
                    b.driver_def_id == cycle.driver_id && b.weight.is_some_and(|w| w > 0.0)
                })
        });
        self.cycle = match repeat {
            Some(cycle) => Some(LookCycle {
                left: cycle.left - 1,
                ..cycle
            }),
            None => start_cycle(bindings, rng),
        };
        let spec = self
            .cycle
            .as_ref()
            .and_then(|cycle| driver_spec(gesture, &cycle.driver_id));
        let Some(spec) = spec else {
            self.look.start(LookPose::FRONT, 0.8, 2.0);
            self.look.followers.clear();
            return;
        };

        let mut roll_range = |min: Option<f32>, max: Option<f32>| {
            random_range(min.unwrap_or(0.0), max.unwrap_or(0.0), rng)
        };
        let (eye_gain, head_gain) = if spec.driver == Some(LookDriverKind::Eye) {
            (0.18, 0.18)
        } else if spec.look_at_user {
            // The rigs already turn the eyes back against the head, so no offset is needed.
            (0.0, 1.0)
        } else {
            (LookPose::FRONT.eye_gain, LookPose::FRONT.head_gain)
        };
        let target = LookPose {
            yaw: roll_range(spec.yaw_min, spec.yaw_max),
            pitch: roll_range(spec.pitch_min, spec.pitch_max),
            roll: roll_range(spec.roll_min, spec.roll_max),
            eye_gain,
            head_gain,
        };
        let transition = roll_range(spec.transition_min, spec.transition_max).max(0.05);
        let hold = roll_range(spec.hold_min, spec.hold_max).max(0.2);
        self.look.start(target, transition, hold);
        self.look.roll_speed = positive_or(spec.roll_follow_speed, 5.0);
        self.look.followers = spec.followers;
    }

    /// Returns the look to the user (legacy `lookAtUserNow`).
    pub fn look_at_user_now(
        &mut self,
        profile: Option<&EmotionProfile>,
        band: &str,
        pc: Option<&ProjectConfig>,
    ) {
        let hold = profile.and_then(|p| p.tension(band)).and_then(|tension| {
            tension
                .gaze_entries()
                .iter()
                .find(|e| e.direction == "lookAtUser" && e.weight.is_some_and(|w| w > 0.0))?
                .hold_seconds
        });
        let timing = pc
            .and_then(|c| c.gaze_return_to_front.as_ref())
            .and_then(|g| g.entry.as_ref());
        let now = self.look.now;
        let distance = now.yaw.abs() + now.pitch.abs() + now.roll.abs();
        let target = LookPose {
            eye_gain: now.eye_gain,
            ..LookPose::FRONT
        };
        self.look.start(
            target,
            return_seconds(timing, distance),
            positive_or(hold, 3.0),
        );
        self.cycle = None;
    }

    /// Advances the look curve, history, busy multiplier, and smoothed pointer.
    ///
    /// `screen_to_world` maps the CSS pointer into Spine world space (Y-up).
    pub fn update<S: SkeletonBones + ?Sized>(
        &mut self,
        dt: f32,
        skeleton: &S,
        pc: Option<&ProjectConfig>,
        screen_to_world: impl Fn(Vec2) -> Vec2,
        one_shot_busy: bool,
        poke_unmute_ready: bool,
    ) {
        let look = &mut self.look;
        look.t += dt;
        let u = smoothstep((look.t / look.transition).min(1.0));
        look.now = look.from.lerp(look.target, u);
        self.roll_smoothed +=
            (look.now.roll - self.roll_smoothed) * rate_smoothing(dt, look.roll_speed);

        self.clock += f64::from(dt);
        let sample = LookPose {
            roll: self.roll_smoothed,
            ..look.now
        };
        self.history.push_back((self.clock, sample));
        let cutoff = self.clock - LOOK_HISTORY_SECONDS;
        while self.history.front().is_some_and(|(t, _)| *t < cutoff) {
            self.history.pop_front();
        }

        let want_mul = if one_shot_busy && !poke_unmute_ready {
            0.15
        } else {
            1.0
        };
        let mul_tau = if want_mul > self.look_mul { 0.3 } else { 0.18 };
        self.look_mul += (want_mul - self.look_mul) * exp_smoothing(dt, mul_tau);

        let delay = nonzero_or(pc.and_then(|c| c.finger_track_delay), 0.1).max(0.02);
        if let Some(css) = self.pointer {
            let world = screen_to_world(css);
            self.pointer_smoothed = Some(match self.pointer_smoothed {
                Some(smoothed) => smoothed + (world - smoothed) * exp_smoothing(dt, delay),
                // A new pointer pulls the gaze away from the face, never from a stale spot.
                None => center_bone_world(skeleton, pc).unwrap_or(world),
            });
        } else if self.pointer_weight == 0.0 {
            self.pointer_smoothed = None;
        }
    }

    /// The look `delay` seconds ago, or the oldest one known.
    fn look_at(&self, delay: f32) -> LookPose {
        let want = self.clock - f64::from(delay);
        self.history
            .iter()
            .rev()
            .find(|(t, _)| *t <= want)
            .or_else(|| self.history.front())
            .map_or(self.look.now, |(_, pose)| *pose)
    }

    /// Takes back the offsets of the last [`Self::apply`]; run before animations are applied.
    ///
    /// Animations only overwrite the bones they key, so offsets would pile up on the others.
    pub fn release<S: SkeletonBones + ?Sized>(&self, skeleton: &mut S) {
        self.offset_bones(skeleton, -1.0);
    }

    /// Adds procedural aim/roll offsets to the rig (legacy `apply`, run before world
    /// transforms each frame).
    pub fn apply<S: SkeletonBones + ?Sized>(
        &mut self,
        skeleton: &mut S,
        pc: Option<&ProjectConfig>,
        dt: f32,
        one_shot_busy: bool,
    ) {
        let pointer = self.pointer_offsets(&*skeleton, pc, one_shot_busy);
        self.update_pointer_weight(dt, pc);
        let lock_sitting = pc.and_then(|c| c.lock_sitting_axis).unwrap_or(false);
        let targets = self.targets(&pointer, lock_sitting);
        if targets.iter().all(|t| t.is_finite()) {
            self.smooth_offsets(&targets, dt);
        }
        self.offset_bones(skeleton, 1.0);
    }

    fn offset_bones<S: SkeletonBones + ?Sized>(&self, skeleton: &mut S, sign: f32) {
        for (bone, offset) in CONTROL_BONES.into_iter().zip(self.offsets.iter().flatten()) {
            skeleton.offset_bone(bone, offset.x * sign, offset.y * sign);
        }
    }

    /// Raw (unweighted) pointer offsets for eye/head/body; updates the normalized pointer
    /// distance and the frozen face reference used during one-shots.
    fn pointer_offsets<S: SkeletonBones + ?Sized>(
        &mut self,
        skeleton: &S,
        pc: Option<&ProjectConfig>,
        one_shot_busy: bool,
    ) -> PointerOffsets {
        let (Some(pointer), Some(face)) = (self.pointer_smoothed, center_bone_world(skeleton, pc))
        else {
            return PointerOffsets::default();
        };
        if !one_shot_busy {
            self.face_ref = None;
        }
        let reference = *self.face_ref.get_or_insert(face);
        let config = |field: fn(&ProjectConfig) -> Option<f32>, default| {
            nonzero_or(pc.and_then(field), default)
        };
        let max_range = config(|c| c.finger_track_max_range, DEFAULT_FINGER_MAX_RANGE);
        let eye = (pointer - reference).clamp_length_max(max_range);
        let n = eye.length() / max_range;
        self.pointer_norm = n;
        PointerOffsets {
            eye,
            head: eye
                * pointer_ramp(
                    n,
                    config(|c| c.finger_track_head_threshold, 0.11),
                    config(|c| c.finger_track_head_scale, 0.7),
                ),
            body: eye
                * pointer_ramp(
                    n,
                    config(|c| c.finger_track_body_threshold, 0.3),
                    config(|c| c.finger_track_body_scale, 0.55),
                ),
        }
    }

    /// Eases the pointer engagement weight with the return-to-front timing.
    fn update_pointer_weight(&mut self, dt: f32, pc: Option<&ProjectConfig>) {
        let engaged = self.pointer.is_some();
        let returns = pc.and_then(|c| c.gaze_return_to_front.as_ref());
        let (want, timing, tau_div) = if engaged {
            (1.0, returns.and_then(|r| r.entry.as_ref()), 1.0)
        } else {
            (
                0.0,
                returns.and_then(|r| r.exit.as_ref()),
                EXIT_SETTLE_DIVISOR,
            )
        };
        let tau = return_seconds(timing, self.pointer_norm) / tau_div;
        self.pointer_weight += (want - self.pointer_weight) * exp_smoothing(dt, tau);
        if !engaged && self.pointer_weight < 0.004 {
            self.pointer_weight = 0.0;
            self.pointer_smoothed = None;
        }
    }

    /// Offsets per [`CONTROL_BONES`] entry from the look curve, delayed followers, and the
    /// weighted pointer.
    fn targets(&self, pointer: &PointerOffsets, lock_sitting: bool) -> Offsets {
        let follower = |part: &str| {
            let follower = self.look.followers.iter().rfind(|f| f.part == part);
            let scale = follower.and_then(|f| f.scale);
            let delay = follower.and_then(|f| f.delay);
            (
                scale.unwrap_or(DEFAULT_FOLLOWER_SCALE),
                self.look_at(delay.unwrap_or(0.0)),
            )
        };
        let now = self.look.now;
        let (_, head) = follower("head");
        let (neck_scale, neck) = follower("neck");
        let (body_scale, body) = follower("body");

        let pointer_gain = self.pointer_weight * self.look_mul;
        let head_gain = head.head_gain * self.look_mul;
        let neck_gain = neck.head_gain * self.look_mul;
        let body_gain = body.head_gain * self.look_mul;
        let center_gain = now.head_gain * self.look_mul;
        let roll = |amount: f32, gain: f32| Vec2::new(amount * gain * AIM_UNIT, 0.0);
        let upper_body = if lock_sitting { 0.0 } else { body.roll * 0.04 };
        [
            now.aim() * now.eye_gain * self.look_mul + pointer.eye * pointer_gain,
            head.aim() * head_gain + pointer.head * pointer_gain,
            body.aim() * Vec2::new(1.0, 0.8) * body_scale * body_gain + pointer.body * pointer_gain,
            now.aim() * 0.4 * center_gain + pointer.head * 0.5 * pointer_gain,
            roll(head.roll, head_gain),
            roll(neck.roll * neck_scale * neck_scale, neck_gain),
            roll(body.roll * body_scale * body_scale * 0.6, body_gain),
            roll(upper_body, body_gain),
        ]
    }

    /// Eases every offset toward its target (exponential, speed-capped); snaps at first.
    ///
    /// Eyes lead (`AIM_*`), while head and body/center follow more softly so fast pointer
    /// sweeps never whip Spine physics constraints.
    fn smooth_offsets(&mut self, targets: &Offsets, dt: f32) {
        let offsets = self.offsets.get_or_insert(*targets);
        for (i, (offset, target)) in offsets.iter_mut().zip(targets).enumerate() {
            let (tau, max_speed) = match i {
                1 => (HEAD_AIM_SMOOTH_TAU, HEAD_AIM_MAX_SPEED),
                2 | 3 => (BODY_AIM_SMOOTH_TAU, BODY_AIM_MAX_SPEED),
                _ => (AIM_SMOOTH_TAU, AIM_MAX_SPEED),
            };
            let k = exp_smoothing(dt, tau);
            *offset += ((*target - *offset) * k).clamp_length_max(max_speed * dt);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::controllers::test_support::{FakeBones, SeqRandom};
    use crate::types::{DriverDef, GazeEntry, TensionGaze, TensionProfile};

    const FRAME: f32 = 1.0 / 60.0;
    const EYE: &str = CONTROL_BONES[0];
    const HEAD: &str = CONTROL_BONES[1];
    const BODY: &str = CONTROL_BONES[2];

    /// Fixed 0.6 s transition and 2 s hold.
    fn driver(id: &str, extra: &str) -> DriverDef {
        DriverDef {
            id: id.into(),
            spec: format!(
                r#"{{"yawMin":0.5,"yawMax":0.5,"pitchMin":-0.2,"pitchMax":-0.2,"rollMin":0.3,
                "rollMax":0.3,"transitionMin":0.6,"transitionMax":0.6,"holdMin":2,"holdMax":2,
                "followers":[{{"part":"body","scale":0.8,"delay":0.6}}]{extra}}}"#
            ),
        }
    }

    fn gesture(drivers: impl IntoIterator<Item = DriverDef>) -> GestureData {
        let mut gesture = GestureData::default();
        gesture.emotional_gesture.driver_defs.extend(drivers);
        gesture
    }

    fn profile(tension: TensionProfile) -> EmotionProfile {
        EmotionProfile {
            tension_profiles: HashMap::from([("low".to_owned(), tension)]),
            ..EmotionProfile::default()
        }
    }

    fn bound_to(driver_id: &str, repeats: f32) -> EmotionProfile {
        profile(TensionProfile {
            ambient_bindings: vec![AmbientBinding {
                driver_def_id: driver_id.into(),
                weight: Some(1.0),
                repeat_min: Some(repeats),
                repeat_max: Some(repeats),
            }],
            ..TensionProfile::default()
        })
    }

    fn all_bones() -> FakeBones {
        let mut names = CONTROL_BONES.to_vec();
        names.push(DEFAULT_CENTER_BONE);
        FakeBones::with_bones(&names)
    }

    /// Gaze that just picked the only driver, with `extra` spec fields.
    fn looking(extra: &str) -> GazeController {
        let mut gaze = GazeController::new();
        gaze.pick_look(
            Some(&bound_to("drv", 1.0)),
            "low",
            &gesture([driver("drv", extra)]),
            &mut SeqRandom::constant(0.5),
        );
        gaze
    }

    fn frame(
        gaze: &mut GazeController,
        bones: &mut FakeBones,
        pc: Option<&ProjectConfig>,
        dt: f32,
    ) {
        gaze.update(dt, &*bones, pc, |p| p, false, false);
        gaze.release(bones);
        gaze.apply(bones, pc, dt, false);
    }

    /// Runs whole frames of length `dt` and returns the offset bones.
    fn run(gaze: &mut GazeController, frames: usize, dt: f32) -> FakeBones {
        let mut bones = all_bones();
        gaze.offsets = None;
        for _ in 0..frames {
            frame(gaze, &mut bones, None, dt);
        }
        bones
    }

    #[test]
    fn pick_look_reads_the_driver_spec() {
        let look = looking("").look;

        assert_eq!(
            (look.target.yaw, look.target.pitch, look.target.roll),
            (0.5, -0.2, 0.3)
        );
        assert_eq!((look.transition, look.hold), (0.6, 2.0));
        assert_eq!(look.followers.len(), 1);
    }

    #[test]
    fn pick_look_without_a_usable_driver_faces_the_user() {
        let broken = DriverDef {
            id: "drv".into(),
            spec: "not json".into(),
        };
        let mut gaze = looking("");

        gaze.pick_look(
            Some(&bound_to("drv", 1.0)),
            "low",
            &gesture([broken]),
            &mut SeqRandom::constant(0.5),
        );

        assert_eq!(gaze.look.target, LookPose::FRONT);
        assert_eq!((gaze.look.transition, gaze.look.hold), (0.8, 2.0));
    }

    #[test]
    fn pick_look_falls_back_to_the_low_band() {
        let mut gaze = GazeController::new();

        gaze.pick_look(
            Some(&bound_to("drv", 1.0)),
            "high",
            &gesture([driver("drv", "")]),
            &mut SeqRandom::constant(0.5),
        );

        assert_eq!(gaze.look.target.yaw, 0.5);
    }

    #[test]
    fn pick_look_repeats_the_driver_until_its_count_runs_out() {
        let gesture = gesture([driver("drv", "")]);
        let profile = bound_to("drv", 3.0);
        let mut gaze = GazeController::new();

        let left: Vec<_> = (0..4)
            .map(|_| {
                gaze.pick_look(
                    Some(&profile),
                    "low",
                    &gesture,
                    &mut SeqRandom::constant(0.0),
                );
                gaze.cycle.as_ref().map(|c| c.left)
            })
            .collect();

        assert_eq!(left, [Some(2), Some(1), Some(0), Some(2)]);
    }

    #[test]
    fn a_new_emotion_drops_the_previous_driver_mid_cycle() {
        let gesture = gesture([driver("calm", ""), driver("sad", "")]);
        let mut rng = SeqRandom::constant(0.0);
        let mut gaze = GazeController::new();
        gaze.pick_look(Some(&bound_to("calm", 3.0)), "low", &gesture, &mut rng);

        gaze.pick_look(Some(&bound_to("sad", 3.0)), "low", &gesture, &mut rng);

        assert_eq!(gaze.cycle.map(|c| c.driver_id).as_deref(), Some("sad"));
    }

    #[test]
    fn look_finishes_after_its_transition_and_hold() {
        let mut gaze = looking("");

        run(&mut gaze, 25, 0.1);
        assert!(!gaze.look_finished(), "t = {}", gaze.look.t);
        assert_eq!(gaze.look.now, gaze.look.target);

        run(&mut gaze, 2, 0.1);
        assert!(gaze.look_finished(), "t = {}", gaze.look.t);
    }

    #[test]
    fn negative_pitch_looks_down() {
        let bones = run(&mut looking(""), 60, FRAME);

        for bone in [EYE, HEAD, BODY] {
            let offset = bones.offsets[bone];
            assert!(offset.x > 0.0 && offset.y < 0.0, "{bone} = {offset}");
        }
    }

    #[test]
    fn roll_slides_the_head_tilt_bone_sideways() {
        let bones = run(&mut looking(""), 180, FRAME);

        let tilt = bones.offsets["control_roll_head"];
        assert!((tilt - Vec2::new(33.0, 0.0)).length() < 0.1, "{tilt}");
    }

    #[test]
    fn offsets_do_not_pile_up_on_bones_the_animation_leaves_alone() {
        let mut gaze = looking("");

        let bones = run(&mut gaze, 600, FRAME);

        let applied = gaze.offsets.expect("applied");
        for (bone, offset) in CONTROL_BONES.into_iter().zip(applied) {
            let drift = (bones.offsets[bone] - offset).length();
            assert!(drift < 1e-2, "{bone} drifted by {drift}");
        }
    }

    #[test]
    fn offsets_match_at_60_and_120_hz() {
        let slow = run(&mut looking(""), 90, FRAME);
        let fast = run(&mut looking(""), 180, FRAME / 2.0);

        for bone in CONTROL_BONES {
            let (a, b) = (slow.offsets[bone], fast.offsets[bone]);
            let tolerance = 0.02 * a.length().max(1.0);
            assert!((a - b).length() < tolerance, "{bone}: {a} vs {b}");
        }
    }

    #[test]
    fn history_keeps_only_its_window() {
        let mut gaze = looking("");

        run(&mut gaze, 720, 1.0 / 144.0);

        let len = gaze.history.len();
        assert!((400..=405).contains(&len), "len = {len}");
    }

    #[test]
    fn delayed_follower_reads_an_older_pose() {
        let mut gaze = looking("");
        run(&mut gaze, 24, FRAME);

        let (now, delayed) = (gaze.look_at(0.0), gaze.look_at(0.3));

        assert!(delayed.yaw < now.yaw, "{} !< {}", delayed.yaw, now.yaw);
        assert_eq!(gaze.look_at(10.0), gaze.history[0].1);
    }

    #[test]
    fn look_at_user_now_uses_the_configured_hold_and_clamps_the_return() {
        let profile = profile(TensionProfile {
            gaze: Some(TensionGaze {
                gaze_entries: vec![GazeEntry {
                    direction: "lookAtUser".into(),
                    hold_seconds: Some(4.5),
                    weight: Some(1.0),
                }],
                ..TensionGaze::default()
            }),
            ..TensionProfile::default()
        });
        let mut gaze = looking("");
        run(&mut gaze, 60, FRAME);

        gaze.look_at_user_now(Some(&profile), "low", None);

        assert_eq!(gaze.look.target, LookPose::FRONT);
        assert_eq!((gaze.look.transition, gaze.look.hold), (0.8, 4.5));
        assert!(gaze.cycle.is_none());
    }

    #[test]
    fn locked_sitting_axis_keeps_the_upper_body_from_rolling() {
        let pc = ProjectConfig {
            lock_sitting_axis: Some(true),
            ..ProjectConfig::default()
        };
        let mut gaze = looking("");
        let mut bones = all_bones();

        for _ in 0..180 {
            frame(&mut gaze, &mut bones, Some(&pc), FRAME);
        }

        assert_eq!(bones.offsets["control_roll_body_upper"], Vec2::ZERO);
        assert!(bones.offsets["control_roll_body_lower"].x > 0.0);
    }

    #[test]
    fn pointer_pulls_the_eyes_further_than_the_head() {
        let mut gaze = GazeController::new();
        gaze.set_pointer(Some(Vec2::new(300.0, 0.0)));

        let bones = run(&mut gaze, 120, FRAME);

        let (eye, head) = (bones.offsets[EYE].x, bones.offsets[HEAD].x);
        assert!(eye > 200.0 && head > 0.0 && head < eye, "{eye} / {head}");
    }

    #[test]
    fn hover_head_and_body_follow_more_softly_than_eyes() {
        let mut gaze = GazeController::new();
        let mut bones = all_bones();
        gaze.set_pointer(Some(Vec2::new(500.0, 0.0)));
        // Establish engaged baseline at far right.
        for _ in 0..180 {
            frame(&mut gaze, &mut bones, None, FRAME);
        }
        let prev = gaze.offsets.expect("offsets initialized");

        // Sudden sweep to the opposite side.
        gaze.set_pointer(Some(Vec2::new(-500.0, 0.0)));
        let mut max_step = [0.0_f32; 4];
        let mut last = prev;
        for _ in 0..30 {
            frame(&mut gaze, &mut bones, None, FRAME);
            let now = gaze.offsets.expect("offsets");
            for (i, step) in max_step.iter_mut().enumerate() {
                *step = step.max((now[i] - last[i]).length());
            }
            last = now;
        }
        let head_cap = HEAD_AIM_MAX_SPEED * FRAME + 1e-3;
        let body_cap = BODY_AIM_MAX_SPEED * FRAME + 1e-3;
        assert!(
            max_step[1] <= head_cap,
            "head step {} exceeded cap {head_cap}",
            max_step[1]
        );
        assert!(
            max_step[2] <= body_cap && max_step[3] <= body_cap,
            "body/center steps {}/{} exceeded cap {body_cap}",
            max_step[2],
            max_step[3]
        );
        assert!(
            max_step[0] > max_step[1] && max_step[1] > max_step[2],
            "expected eye > head > body step, got {max_step:?}"
        );
    }

    #[test]
    fn released_pointer_returns_along_exit_curve_and_lets_go_completely() {
        let pc = ProjectConfig {
            gaze_return_to_front: Some(crate::types::GazeReturnToFront {
                entry: None,
                exit: Some(GazeReturnTiming {
                    min_seconds: Some(1.0),
                    max_seconds: Some(1.0),
                    seconds_per_distance: Some(1.0),
                }),
            }),
            ..ProjectConfig::default()
        };
        let mut gaze = GazeController::new();
        let mut bones = all_bones();
        gaze.set_pointer(Some(Vec2::new(300.0, 0.0)));
        for _ in 0..120 {
            frame(&mut gaze, &mut bones, Some(&pc), FRAME);
        }
        let engaged_eye = bones.offsets[EYE].x;

        gaze.set_pointer(None);
        // After 0.5 s of a 1.0 s exit curve, the gaze is mostly back without snapping.
        for _ in 0..30 {
            frame(&mut gaze, &mut bones, Some(&pc), FRAME);
        }
        let mid_eye = bones.offsets[EYE].x;
        assert!(
            mid_eye > engaged_eye * 0.15 && mid_eye < engaged_eye * 0.5,
            "mid_eye = {mid_eye}, engaged = {engaged_eye}"
        );
        // After the full 1.0 s exit duration, the gaze has nearly settled.
        for _ in 0..30 {
            frame(&mut gaze, &mut bones, Some(&pc), FRAME);
        }
        let settled_eye = bones.offsets[EYE].x;
        assert!(
            settled_eye < engaged_eye * 0.15,
            "settled_eye = {settled_eye}, engaged = {engaged_eye}"
        );

        for _ in 0..300 {
            frame(&mut gaze, &mut bones, Some(&pc), FRAME);
        }
        assert_eq!(gaze.pointer_weight, 0.0);
        assert_eq!(gaze.pointer_smoothed, None);
        assert!(bones.offsets[EYE].length() < 0.5, "{}", bones.offsets[EYE]);
    }

    #[test]
    fn zero_weight_binding_and_fallback_drop_the_previous_cycle_and_followers() {
        let gesture = gesture([driver("drv", "")]);
        let mut gaze = looking("");
        assert_eq!(gaze.look.followers.len(), 1);

        let zero_weight = profile(TensionProfile {
            ambient_bindings: vec![AmbientBinding {
                driver_def_id: "drv".into(),
                weight: Some(0.0),
                repeat_min: Some(3.0),
                repeat_max: Some(3.0),
            }],
            ..TensionProfile::default()
        });
        gaze.pick_look(
            Some(&zero_weight),
            "low",
            &gesture,
            &mut SeqRandom::constant(0.0),
        );

        assert!(gaze.cycle.is_none());
        assert_eq!(gaze.look.followers.len(), 0);
        assert_eq!(gaze.look.target, LookPose::FRONT);
    }

    #[test]
    fn look_at_user_now_keeps_eyes_centred_when_returning_from_a_look_at_user_pose() {
        let mut gaze = looking(r#","driver":"head","lookAtUser":true"#);
        let mut bones = all_bones();
        for _ in 0..60 {
            frame(&mut gaze, &mut bones, None, FRAME);
        }

        gaze.look_at_user_now(None, "low", None);
        for _ in 0..60 {
            frame(&mut gaze, &mut bones, None, FRAME);
            assert!(
                bones.offsets[EYE].length() < 0.1,
                "eye drifted to {}",
                bones.offsets[EYE]
            );
        }
    }

    #[test]
    fn pointer_ramp_is_smooth_between_thresholds() {
        assert_eq!(pointer_ramp(0.05, 0.11, 0.7), 0.0);
        assert_eq!(pointer_ramp(0.2, 0.11, 0.7), 0.7);
        let mid = pointer_ramp(0.11, 0.11, 0.7);
        assert!((mid - 0.35).abs() < 1e-6, "mid = {mid}");
    }

    #[test]
    fn one_shots_damp_the_look() {
        let mut gaze = GazeController::new();

        for _ in 0..120 {
            gaze.update(FRAME, &all_bones(), None, |p| p, true, false);
        }

        assert!((gaze.look_mul - 0.15).abs() < 0.01, "{}", gaze.look_mul);
    }

    #[test]
    fn look_at_user_drivers_leave_the_eyes_centred_while_the_head_turns() {
        let bones = run(
            &mut looking(r#","driver":"head","lookAtUser":true"#),
            60,
            FRAME,
        );

        let eye = bones.offsets[EYE];
        assert!(eye.length() < 0.1, "eye = {eye}");
        assert!(bones.offsets[HEAD].x > 0.0);
    }
}
