//! Ambient look cycles, pointer tracking, and delayed body followers (port of
//! `legacy/src/lib/avatar/engine/gaze.ts`).
//!
//! [`GazeController::update`] advances the look curve and smoothed pointer once per frame;
//! [`GazeController::apply`] runs just before world transforms and adds procedural offsets
//! to the rig's `control_aim_*` / `control_roll_*` bones.

use std::collections::{HashMap, VecDeque};

use glam::Vec2;

use super::{
    RandomSource, SkeletonBones, clamp, exp_smoothing, random_range, rate_smoothing, smoothstep,
    weighted,
};
use crate::types::{
    AmbientBinding, EmotionProfile, GazeReturnTiming, GestureData, LookDriverKind, LookDriverSpec,
    LookFollower, ProjectConfig, nonzero_or, positive_or,
};

/// Seconds of look history kept for delayed followers.
pub const LOOK_HISTORY_SECONDS: f32 = 2.8;
/// World units per unit of yaw/pitch.
pub const AIM_UNIT: f32 = 110.0;
/// Aim smoothing time constant (seconds).
pub const AIM_SMOOTH_TAU: f32 = 0.12;
/// Maximum aim travel per second (world units).
pub const AIM_MAX_SPEED: f32 = 600.0;
/// Default pointer saturation distance (`fingerTrackMaxRange`).
pub const DEFAULT_FINGER_MAX_RANGE: f32 = 514.0;
/// Default bone the pointer is measured from.
pub const DEFAULT_CENTER_BONE: &str = "rig_face";
/// Fallback pointer centre bone.
pub const HEAD_BONE: &str = "head";

/// Procedural aim/roll channel and its target bone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimChannel {
    /// `control_aim_eye`.
    Eye,
    /// `control_aim_head`.
    Head,
    /// `control_aim_body`.
    Body,
    /// `control_aim_center`.
    Center,
    /// `control_roll_head`.
    RollHead,
    /// `control_roll_neck`.
    RollNeck,
    /// `control_roll_body`.
    RollBody,
    /// `control_roll_body2` (skipped when `lockSittingAxis`).
    RollBody2,
}

impl AimChannel {
    /// All channels in legacy order.
    pub const ALL: [Self; 8] = [
        Self::Eye,
        Self::Head,
        Self::Body,
        Self::Center,
        Self::RollHead,
        Self::RollNeck,
        Self::RollBody,
        Self::RollBody2,
    ];

    /// Rig bone driven by this channel.
    #[must_use]
    pub fn bone(self) -> &'static str {
        match self {
            Self::Eye => "control_aim_eye",
            Self::Head => "control_aim_head",
            Self::Body => "control_aim_body",
            Self::Center => "control_aim_center",
            Self::RollHead => "control_roll_head",
            Self::RollNeck => "control_roll_neck",
            Self::RollBody => "control_roll_body",
            Self::RollBody2 => "control_roll_body2",
        }
    }

    /// Roll channels rotate; aim channels translate.
    #[must_use]
    pub fn is_roll(self) -> bool {
        matches!(
            self,
            Self::RollHead | Self::RollNeck | Self::RollBody | Self::RollBody2
        )
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Current look curve (legacy `LookState`).
#[derive(Debug, Clone, PartialEq)]
pub struct LookState {
    /// Current yaw.
    pub yaw: f32,
    /// Current pitch.
    pub pitch: f32,
    /// Current roll.
    pub roll: f32,
    /// Yaw at transition start.
    pub from_yaw: f32,
    /// Pitch at transition start.
    pub from_pitch: f32,
    /// Roll at transition start.
    pub from_roll: f32,
    /// Target yaw.
    pub target_yaw: f32,
    /// Target pitch.
    pub target_pitch: f32,
    /// Target roll.
    pub target_roll: f32,
    /// Transition seconds.
    pub transition: f32,
    /// Hold seconds after the transition.
    pub hold: f32,
    /// Seconds since the transition started.
    pub t: f32,
    /// Delayed follower parts.
    pub followers: Vec<LookFollower>,
    /// Eyes lead (head follows weakly).
    pub eye_driver: bool,
}

impl Default for LookState {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            from_yaw: 0.0,
            from_pitch: 0.0,
            from_roll: 0.0,
            target_yaw: 0.0,
            target_pitch: 0.0,
            target_roll: 0.0,
            transition: 0.8,
            hold: 2.0,
            t: 0.0,
            followers: Vec::new(),
            eye_driver: false,
        }
    }
}

impl LookState {
    fn begin_transition(&mut self) {
        self.from_yaw = self.yaw;
        self.from_pitch = self.pitch;
        self.from_roll = self.roll;
        self.t = 0.0;
    }

    /// The transition and hold have both elapsed.
    #[must_use]
    pub fn finished(&self) -> bool {
        self.t >= self.transition + self.hold
    }
}

/// One look-history sample (yaw, pitch, smoothed roll at clock `t`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookHistoryItem {
    /// Look clock seconds.
    pub t: f32,
    /// Yaw.
    pub y: f32,
    /// Pitch.
    pub p: f32,
    /// Smoothed roll.
    pub r: f32,
}

/// Pointer in CSS pixels plus engagement flag.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pointer {
    /// CSS X.
    pub x: f32,
    /// CSS Y.
    pub y: f32,
    /// Pointer is engaged (hover/touch).
    pub on: bool,
}

/// Pointer-driven aim offsets for the eye, head, and body chains.
#[derive(Debug, Clone, Copy, Default)]
struct PointerOffsets {
    eye: Vec2,
    head: Vec2,
    body: Vec2,
}

#[derive(Debug, Clone)]
struct LookCycle {
    band: Option<String>,
    driver_id: Option<String>,
    roll_follow_speed: Option<f32>,
    left: u32,
}

/// Gaze state machine.
#[derive(Debug, Clone)]
pub struct GazeController {
    look: LookState,
    pointer: Pointer,
    pointer_smoothed: Vec2,
    pointer_init: bool,
    pointer_norm: f32,
    pointer_weight: f32,
    roll_smoothed: f32,
    look_clock: f32,
    history: VecDeque<LookHistoryItem>,
    look_mul: f32,
    face_ref: Option<Vec2>,
    cycle: Option<LookCycle>,
    drivers: Option<HashMap<String, LookDriverSpec>>,
    aim_smoothed: [Option<Vec2>; 8],
}

impl Default for GazeController {
    fn default() -> Self {
        Self {
            look: LookState::default(),
            pointer: Pointer::default(),
            pointer_smoothed: Vec2::ZERO,
            pointer_init: false,
            pointer_norm: 0.0,
            pointer_weight: 0.0,
            roll_smoothed: 0.0,
            look_clock: 0.0,
            history: VecDeque::new(),
            look_mul: 1.0,
            face_ref: None,
            cycle: None,
            drivers: None,
            aim_smoothed: [None; 8],
        }
    }
}

fn pointer_ramp(n: f32, threshold: f32, scale: f32) -> f32 {
    let lo = threshold * 0.6;
    let hi = threshold * 1.4;
    // Legacy `!(hi > lo)`: also bails on NaN thresholds.
    if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) || n <= lo {
        return 0.0;
    }
    if n >= hi {
        return scale;
    }
    scale * smoothstep((n - lo) / (hi - lo))
}

/// Return-to-front timing `(min, max, seconds_per_distance)` with legacy defaults.
fn return_timing(timing: Option<&GazeReturnTiming>) -> (f32, f32, f32) {
    let min = positive_or(timing.and_then(|t| t.min_seconds), 0.4);
    let max = match timing.and_then(|t| t.max_seconds) {
        Some(v) if v >= min => v,
        _ => min.max(0.8),
    };
    let per = positive_or(timing.and_then(|t| t.seconds_per_distance), 0.8);
    (min, max, per)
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

impl GazeController {
    /// Creates a centred gaze.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets all state, including the parsed driver cache (legacy `reset`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Current look curve.
    #[must_use]
    pub fn look(&self) -> &LookState {
        &self.look
    }

    /// Look-history samples (oldest first).
    #[must_use]
    pub fn history(&self) -> &VecDeque<LookHistoryItem> {
        &self.history
    }

    /// Current pointer engagement weight (`0..=1`).
    #[must_use]
    pub fn pointer_weight(&self) -> f32 {
        self.pointer_weight
    }

    /// Smoothed pointer position in world space.
    #[must_use]
    pub fn pointer_smoothed(&self) -> Vec2 {
        self.pointer_smoothed
    }

    /// Smoothed aim/roll value of a channel after the last [`Self::apply`].
    #[must_use]
    pub fn aim(&self, channel: AimChannel) -> Option<Vec2> {
        self.aim_smoothed[channel.index()]
    }

    /// Sets the pointer in CSS pixels (legacy `setPointer`).
    pub fn set_pointer(&mut self, x: f32, y: f32, on: bool) {
        self.pointer = Pointer { x, y, on };
    }

    /// The pointer last set with [`Self::set_pointer`].
    #[must_use]
    pub fn pointer(&self) -> Pointer {
        self.pointer
    }

    /// Parsed look-driver spec by id; parses `DriverDefs` once (legacy `driverSpec`).
    pub fn driver_spec(
        &mut self,
        id: &str,
        gesture: Option<&GestureData>,
    ) -> Option<&LookDriverSpec> {
        let drivers = self.drivers.get_or_insert_with(|| {
            gesture.map_or_else(HashMap::new, |g| {
                g.emotional_gesture
                    .driver_defs
                    .iter()
                    .filter_map(|d| {
                        serde_json::from_str::<LookDriverSpec>(&d.spec)
                            .ok()
                            .map(|spec| (d.id.clone(), spec))
                    })
                    .collect()
            })
        });
        if id.is_empty() { None } else { drivers.get(id) }
    }

    /// Starts the next ambient look for `band` (legacy `pickLook`).
    pub fn pick_look(
        &mut self,
        profile: Option<&EmotionProfile>,
        band: &str,
        gesture: Option<&GestureData>,
        rng: &mut impl RandomSource,
    ) {
        let tps = profile
            .map(|p| &p.tension_profiles)
            .filter(|tps| !tps.is_empty());
        let target_band: Option<&str> = tps.map(|tps| {
            if tps.contains_key(band) {
                band
            } else if tps.contains_key("low") {
                "low"
            } else {
                "high"
            }
        });
        let bindings: &[AmbientBinding] = match (tps, target_band) {
            (Some(tps), Some(b)) => tps.get(b).map_or(&[], |tp| tp.ambient_bindings.as_slice()),
            _ => &[],
        };

        let continue_cycle = self.cycle.as_ref().is_some_and(|c| {
            c.band.as_deref() == target_band && c.left > 0 && c.driver_id.is_some()
        });
        let mut driver_id: Option<String> = None;
        if continue_cycle {
            if let Some(cycle) = self.cycle.as_mut() {
                cycle.left -= 1;
                driver_id.clone_from(&cycle.driver_id);
            }
        } else {
            let positive: Vec<&AmbientBinding> = bindings
                .iter()
                .filter(|b| b.weight.unwrap_or(0.0) > 0.0)
                .collect();
            let all: Vec<&AmbientBinding> = bindings.iter().collect();
            let pool = if positive.is_empty() { &all } else { &positive };
            let hit = weighted(pool, |b| b.weight.unwrap_or(0.0), rng).copied();
            let resolved = hit.and_then(|h| {
                self.driver_spec(&h.driver_def_id, gesture)
                    .map(|spec| (h.driver_def_id.clone(), spec.roll_follow_speed))
            });
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "repeat counts are small positive config integers"
            )]
            let (lo, hi) = {
                let lo = nonzero_or(hit.and_then(|h| h.repeat_min), 1.0).round();
                let hi = nonzero_or(hit.and_then(|h| h.repeat_max), lo).round();
                let lo = if lo > 0.0 { lo as u32 } else { 1 };
                let hi = if hi > 0.0 { (hi as u32).max(lo) } else { lo };
                (lo, hi)
            };
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "random repeat count in a small integer range"
            )]
            let extra = (rng.next_f32() * (hi - lo + 1) as f32).floor() as u32;
            let (id, roll_speed) = resolved.map_or((None, None), |(id, s)| (Some(id), s));
            driver_id.clone_from(&id);
            self.cycle = Some(LookCycle {
                band: target_band.map(str::to_owned),
                driver_id: id,
                roll_follow_speed: roll_speed,
                left: (lo + extra).saturating_sub(1),
            });
        }

        let spec = match driver_id {
            Some(id) => self.driver_spec(&id, gesture).cloned(),
            None => match bindings.first() {
                Some(first) => self.driver_spec(&first.driver_def_id, gesture).cloned(),
                None => None,
            },
        };

        self.look.begin_transition();
        let Some(spec) = spec else {
            self.look.target_yaw = 0.0;
            self.look.target_pitch = 0.0;
            self.look.target_roll = 0.0;
            self.look.transition = 0.8;
            self.look.hold = 2.0;
            return;
        };

        let mut rnd =
            |a: Option<f32>, b: Option<f32>| random_range(a.unwrap_or(0.0), b.unwrap_or(0.0), rng);
        self.look.target_yaw = rnd(spec.yaw_min, spec.yaw_max);
        self.look.target_pitch = rnd(spec.pitch_min, spec.pitch_max);
        self.look.target_roll = rnd(spec.roll_min, spec.roll_max);
        self.look.transition = rnd(spec.transition_min, spec.transition_max).max(0.05);
        self.look.hold = rnd(spec.hold_min, spec.hold_max).max(0.2);
        self.look.eye_driver = spec.driver == Some(LookDriverKind::Eye);
        self.look.followers = spec.followers;
    }

    /// Returns the look to the user (legacy `lookAtUserNow`).
    pub fn look_at_user_now(
        &mut self,
        profile: Option<&EmotionProfile>,
        band: &str,
        pc: Option<&ProjectConfig>,
    ) {
        let at_user = profile.and_then(|p| p.tension(band)).and_then(|tp| {
            tp.gaze_entries()
                .iter()
                .find(|e| e.direction == "lookAtUser" && e.weight.unwrap_or(0.0) > 0.0)
        });
        let entry = pc
            .and_then(|c| c.gaze_return_to_front.as_ref())
            .and_then(|g| g.entry.as_ref());
        let (min, max, per) = return_timing(entry);

        let look = &mut self.look;
        let dist = look.yaw.abs() + look.pitch.abs() + look.roll.abs();
        look.begin_transition();
        look.target_yaw = 0.0;
        look.target_pitch = 0.0;
        look.target_roll = 0.0;
        look.transition = clamp(per * dist.max(0.25), min, max);
        look.hold = positive_or(at_user.and_then(|e| e.hold_seconds), 3.0);
        look.eye_driver = false;
        self.cycle = None;
    }

    /// Advances the look curve, history, busy multiplier, and smoothed pointer.
    ///
    /// `screen_to_world` maps the CSS pointer into Spine world space (Y-up).
    pub fn update<S: SkeletonBones + ?Sized>(
        &mut self,
        dt: f32,
        skeleton: Option<&S>,
        pc: Option<&ProjectConfig>,
        screen_to_world: impl Fn(Vec2) -> Vec2,
        one_shot_busy: bool,
        poke_unmute_ready: bool,
    ) {
        let look = &mut self.look;
        look.t += dt;
        let u_raw = if look.transition > 0.0 {
            (look.t / look.transition).min(1.0)
        } else {
            1.0
        };
        let u = smoothstep(u_raw);
        look.yaw = look.from_yaw + (look.target_yaw - look.from_yaw) * u;
        look.pitch = look.from_pitch + (look.target_pitch - look.from_pitch) * u;
        look.roll = look.from_roll + (look.target_roll - look.from_roll) * u;

        let roll_speed = positive_or(self.cycle.as_ref().and_then(|c| c.roll_follow_speed), 5.0);
        self.roll_smoothed += (look.roll - self.roll_smoothed) * rate_smoothing(dt, roll_speed);

        self.look_clock += dt;
        self.history.push_back(LookHistoryItem {
            t: self.look_clock,
            y: look.yaw,
            p: look.pitch,
            r: self.roll_smoothed,
        });
        let cutoff = self.look_clock - LOOK_HISTORY_SECONDS;
        while self.history.len() > 1 && self.history.front().is_some_and(|h| h.t < cutoff) {
            self.history.pop_front();
        }

        let want_mul = if one_shot_busy && !poke_unmute_ready {
            0.15
        } else {
            1.0
        };
        let mul_tau = if want_mul > self.look_mul { 0.3 } else { 0.18 };
        self.look_mul += (want_mul - self.look_mul) * exp_smoothing(dt, mul_tau);

        let world = screen_to_world(Vec2::new(self.pointer.x, self.pointer.y));
        let delay = nonzero_or(pc.and_then(|c| c.finger_track_delay), 0.1).max(0.02);
        let k = exp_smoothing(dt, delay);

        match skeleton {
            Some(skeleton) if self.pointer.on => {
                if self.pointer_init {
                    self.pointer_smoothed += (world - self.pointer_smoothed) * k;
                } else {
                    if let Some(face) = center_bone_world(skeleton, pc) {
                        self.pointer_smoothed = face;
                        self.pointer_norm = 0.0;
                    } else {
                        self.pointer_smoothed = world;
                    }
                    self.pointer_init = true;
                }
            }
            _ => self.pointer_init = false,
        }
    }

    fn look_at(&self, delay: f32) -> LookHistoryItem {
        let want = self.look_clock - delay;
        let Some(first) = self.history.front() else {
            return LookHistoryItem {
                t: self.look_clock,
                y: self.look.yaw,
                p: self.look.pitch,
                r: self.look.roll,
            };
        };
        self.history
            .iter()
            .rev()
            .find(|h| h.t <= want)
            .copied()
            .unwrap_or(*first)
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
        let dt_l = if dt > 0.0 { dt } else { 0.016 };
        let pointer = self.pointer_offsets(&*skeleton, pc, one_shot_busy);
        self.update_pointer_weight(dt_l, pc);
        let ptr = self.pointer_weight * self.look_mul;
        let pointer = PointerOffsets {
            eye: pointer.eye * ptr,
            head: pointer.head * ptr,
            body: pointer.body * ptr,
        };
        let lock_sitting = pc.and_then(|c| c.lock_sitting_axis).unwrap_or(false);
        let targets = self.aim_targets(&pointer, lock_sitting);
        self.smooth_and_drive(skeleton, &targets, dt_l);
    }

    /// Raw (unweighted) pointer offsets for eye/head/body; updates the normalized pointer
    /// distance and the frozen face reference used during one-shots.
    fn pointer_offsets<S: SkeletonBones + ?Sized>(
        &mut self,
        skeleton: &S,
        pc: Option<&ProjectConfig>,
        one_shot_busy: bool,
    ) -> PointerOffsets {
        let none = PointerOffsets::default();
        if !self.pointer.on {
            return none;
        }
        let Some(face) = center_bone_world(skeleton, pc) else {
            return none;
        };
        let reference = if one_shot_busy {
            *self.face_ref.get_or_insert(face)
        } else {
            self.face_ref = Some(face);
            face
        };
        let max_range = nonzero_or(
            pc.and_then(|c| c.finger_track_max_range),
            DEFAULT_FINGER_MAX_RANGE,
        );
        let mut d = self.pointer_smoothed - reference;
        let mut n = if max_range > 0.0 {
            d.length() / max_range
        } else {
            0.0
        };
        if n > 1.0 {
            d /= n;
            n = 1.0;
        }
        self.pointer_norm = n;
        let head_ramp = pointer_ramp(
            n,
            nonzero_or(pc.and_then(|c| c.finger_track_head_threshold), 0.11),
            nonzero_or(pc.and_then(|c| c.finger_track_head_scale), 0.7),
        );
        let body_ramp = pointer_ramp(
            n,
            nonzero_or(pc.and_then(|c| c.finger_track_body_threshold), 0.3),
            nonzero_or(pc.and_then(|c| c.finger_track_body_scale), 0.55),
        );
        PointerOffsets {
            eye: d,
            head: d * head_ramp,
            body: d * body_ramp,
        }
    }

    /// Eases the pointer engagement weight with the return-to-front timing.
    fn update_pointer_weight(&mut self, dt: f32, pc: Option<&ProjectConfig>) {
        let on = self.pointer.on;
        let returns = pc.and_then(|c| c.gaze_return_to_front.as_ref());
        let timing = returns.and_then(|g| {
            if on {
                g.entry.as_ref()
            } else {
                g.exit.as_ref()
            }
        });
        let (g_min, g_max, g_per) = return_timing(timing);
        let want = if on { 1.0 } else { 0.0 };
        let sec = clamp(g_per * self.pointer_norm.max(0.25), g_min, g_max);
        self.pointer_weight += (want - self.pointer_weight) * exp_smoothing(dt, sec);
        if !on && self.pointer_weight < 0.004 {
            self.pointer_weight = 0.0;
        }
    }

    /// Per-channel aim/roll targets from the look curve, delayed followers, and the
    /// weighted pointer offsets.
    fn aim_targets(&self, pointer: &PointerOffsets, lock_sitting: bool) -> [Option<Vec2>; 8] {
        let mul = self.look_mul;
        let yaw = self.look.yaw * mul;
        let pitch = self.look.pitch * mul;

        let (mut body_scale, mut neck_scale) = (0.55_f32, 0.55_f32);
        let (mut body_delay, mut neck_delay, mut head_delay) = (0.0_f32, 0.0_f32, 0.0_f32);
        for f in &self.look.followers {
            match f.part.as_str() {
                "body" => {
                    body_scale = f.scale.unwrap_or(0.55);
                    body_delay = f.delay.unwrap_or(0.0);
                }
                "neck" => {
                    neck_scale = f.scale.unwrap_or(0.55);
                    neck_delay = f.delay.unwrap_or(0.0);
                }
                "head" => head_delay = f.delay.unwrap_or(0.0),
                _ => {}
            }
        }
        let head_l = self.look_at(head_delay);
        let body_l = self.look_at(body_delay);
        let neck_r = self.look_at(neck_delay).r * mul;
        let (hy, hp, hr) = (head_l.y * mul, head_l.p * mul, head_l.r * mul);
        let (by, bp, br) = (body_l.y * mul, body_l.p * mul, body_l.r * mul);

        let eye_k = if self.look.eye_driver { 0.18 } else { 0.35 };
        let head_k = if self.look.eye_driver { 0.18 } else { 1.0 };
        let PointerOffsets { eye, head, body } = *pointer;

        [
            Some(Vec2::new(
                yaw * eye_k * AIM_UNIT + eye.x,
                -pitch * eye_k * AIM_UNIT * 0.85 + eye.y,
            )),
            Some(Vec2::new(
                hy * head_k * AIM_UNIT + head.x,
                -hp * head_k * AIM_UNIT * 0.85 + head.y,
            )),
            Some(Vec2::new(
                by * body_scale * head_k * AIM_UNIT + body.x,
                -bp * body_scale * 0.8 * head_k * AIM_UNIT * 0.85 + body.y,
            )),
            Some(Vec2::new(
                yaw * 0.4 * head_k * AIM_UNIT + head.x * 0.5,
                -pitch * 0.4 * head_k * AIM_UNIT * 0.85 + head.y * 0.5,
            )),
            Some(Vec2::new(hr * head_k * 16.0, 0.0)),
            Some(Vec2::new(
                neck_r * neck_scale * head_k * 16.0 * neck_scale,
                0.0,
            )),
            Some(Vec2::new(
                br * body_scale * head_k * 16.0 * body_scale * 0.6,
                0.0,
            )),
            (!lock_sitting).then(|| Vec2::new(br * 0.2 * head_k * 16.0 * 0.2, 0.0)),
        ]
    }

    /// Smooths each target (exponential, speed-capped) and drives its rig bone.
    fn smooth_and_drive<S: SkeletonBones + ?Sized>(
        &mut self,
        skeleton: &mut S,
        targets: &[Option<Vec2>; 8],
        dt: f32,
    ) {
        let a_k = exp_smoothing(dt, AIM_SMOOTH_TAU);
        let cap = AIM_MAX_SPEED * dt;
        for channel in AimChannel::ALL {
            let Some(target) = targets[channel.index()] else {
                continue;
            };
            if !target.is_finite() {
                continue;
            }
            let slot = &mut self.aim_smoothed[channel.index()];
            let sm = match slot {
                Some(sm) if sm.is_finite() => {
                    let mut step = (target - *sm) * a_k;
                    let mag = step.length();
                    if mag > cap {
                        step *= cap / mag;
                    }
                    *sm += step;
                    *sm
                }
                _ => *slot.insert(target),
            };
            if channel.is_roll() {
                skeleton.rotate_bone(channel.bone(), sm.x);
            } else {
                skeleton.offset_bone(channel.bone(), sm.x, sm.y);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::controllers::test_support::{FakeBones, SeqRandom};
    use crate::types::{DriverDef, GazeEntry, TensionGaze, TensionProfile};

    fn all_bones() -> FakeBones {
        let mut names: Vec<&str> = AimChannel::ALL.iter().map(|c| c.bone()).collect();
        names.push("rig_face");
        FakeBones::with_bones(&names)
    }

    fn gesture_with_driver(spec: &str) -> GestureData {
        let mut g = GestureData::default();
        g.emotional_gesture.driver_defs.push(DriverDef {
            id: "drv".into(),
            spec: spec.into(),
        });
        g
    }

    fn profile_with_binding(band: &str, repeat_min: f32, repeat_max: f32) -> EmotionProfile {
        let mut tps = HashMap::new();
        tps.insert(
            band.to_owned(),
            TensionProfile {
                ambient_bindings: vec![AmbientBinding {
                    driver_def_id: "drv".into(),
                    weight: Some(1.0),
                    repeat_min: Some(repeat_min),
                    repeat_max: Some(repeat_max),
                }],
                ..TensionProfile::default()
            },
        );
        EmotionProfile {
            tension_profiles: tps,
            ..EmotionProfile::default()
        }
    }

    const SPEC: &str = r#"{"driver":"head","yawMin":0.5,"yawMax":0.5,"pitchMin":-0.2,"pitchMax":-0.2,
        "rollMin":0.3,"rollMax":0.3,"transitionMin":0.6,"transitionMax":0.6,"holdMin":2,"holdMax":2,
        "followers":[{"part":"body","scale":0.8,"delay":0.6}]}"#;

    fn run_frames(hz: f32, seconds: f32) -> GazeController {
        let gesture = gesture_with_driver(SPEC);
        let profile = profile_with_binding("low", 1.0, 1.0);
        let mut gaze = GazeController::new();
        gaze.pick_look(
            Some(&profile),
            "low",
            Some(&gesture),
            &mut SeqRandom::constant(0.5),
        );
        let mut bones = all_bones();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "test frames"
        )]
        let frames = (seconds * hz).round() as usize;
        for _ in 0..frames {
            let dt = 1.0 / hz;
            gaze.update(dt, Some(&bones), None, |p| p, false, false);
            gaze.apply(&mut bones, None, dt, false);
        }
        gaze
    }

    #[test]
    fn pick_look_reads_driver_spec_targets() {
        let gaze = run_frames(60.0, 0.0);
        let look = gaze.look();
        assert_eq!(look.target_yaw, 0.5);
        assert_eq!(look.target_pitch, -0.2);
        assert_eq!(look.transition, 0.6);
        assert_eq!(look.hold, 2.0);
        assert_eq!(look.followers.len(), 1);
        assert!(!look.eye_driver);
    }

    #[test]
    fn pick_look_without_spec_recentres() {
        let mut gaze = GazeController::new();
        gaze.pick_look(None, "low", None, &mut SeqRandom::constant(0.5));
        assert_eq!(gaze.look().target_yaw, 0.0);
        assert_eq!(gaze.look().transition, 0.8);
        assert_eq!(gaze.look().hold, 2.0);
    }

    #[test]
    fn pick_look_repeats_cycle_until_count_exhausted() {
        let gesture = gesture_with_driver(SPEC);
        let profile = profile_with_binding("low", 3.0, 3.0);
        let mut gaze = GazeController::new();
        let mut rng = SeqRandom::constant(0.0);
        gaze.pick_look(Some(&profile), "low", Some(&gesture), &mut rng);
        assert_eq!(gaze.cycle.as_ref().map(|c| c.left), Some(2));
        gaze.pick_look(Some(&profile), "low", Some(&gesture), &mut rng);
        assert_eq!(gaze.cycle.as_ref().map(|c| c.left), Some(1));
    }

    #[test]
    fn pick_look_falls_back_to_low_band() {
        let gesture = gesture_with_driver(SPEC);
        let profile = profile_with_binding("low", 1.0, 1.0);
        let mut gaze = GazeController::new();
        gaze.pick_look(
            Some(&profile),
            "high",
            Some(&gesture),
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(gaze.look().target_yaw, 0.5);
    }

    #[test]
    fn look_curve_reaches_target_after_transition() {
        let gaze = run_frames(60.0, 1.0);
        assert!(
            (gaze.look().yaw - 0.5).abs() < 1e-6,
            "yaw {}",
            gaze.look().yaw
        );
    }

    #[test]
    fn aim_smoothing_matches_at_60_and_120_hz() {
        let a = run_frames(60.0, 1.5);
        let b = run_frames(120.0, 1.5);
        for channel in AimChannel::ALL {
            let (Some(va), Some(vb)) = (a.aim(channel), b.aim(channel)) else {
                continue;
            };
            let tol = 0.02 * va.length().max(1.0);
            assert!(
                (va - vb).length() < tol,
                "{channel:?}: 60 Hz {va} vs 120 Hz {vb}"
            );
        }
        assert!((a.look().yaw - b.look().yaw).abs() < 1e-6);
    }

    #[test]
    fn history_is_pruned_to_window_at_high_refresh() {
        let gaze = run_frames(144.0, 5.0);
        let history = gaze.history();
        let newest = history.back().unwrap().t;
        let oldest = history.front().unwrap().t;
        assert!(
            newest - oldest <= LOOK_HISTORY_SECONDS + 1e-3,
            "span {}",
            newest - oldest
        );
        assert!(history.len() <= 405, "len {}", history.len());
        assert!(history.len() >= 400, "len {}", history.len());
    }

    #[test]
    fn delayed_follower_reads_older_history_sample() {
        let gaze = run_frames(60.0, 0.4);
        let now = gaze.look_at(0.0);
        let delayed = gaze.look_at(0.3);
        assert!(delayed.y < now.y, "delayed {} !< now {}", delayed.y, now.y);
        assert!(delayed.t <= gaze.look_clock - 0.3 + 1e-6);
    }

    #[test]
    fn look_at_before_history_start_returns_oldest() {
        let gaze = run_frames(60.0, 0.1);
        assert_eq!(gaze.look_at(10.0), *gaze.history().front().unwrap());
    }

    #[test]
    fn look_at_user_now_clamps_return_time_and_uses_hold() {
        let mut gaze = run_frames(60.0, 1.0);
        let mut tps = HashMap::new();
        tps.insert(
            "low".to_owned(),
            TensionProfile {
                gaze: Some(TensionGaze {
                    gaze_entries: vec![GazeEntry {
                        direction: "lookAtUser".into(),
                        hold_seconds: Some(4.5),
                        weight: Some(1.0),
                    }],
                    ..TensionGaze::default()
                }),
                ..TensionProfile::default()
            },
        );
        let profile = EmotionProfile {
            tension_profiles: tps,
            ..EmotionProfile::default()
        };
        gaze.look_at_user_now(Some(&profile), "low", None);
        let look = gaze.look();
        // dist = 0.5 + 0.2 + 0.3 = 1.0 → 0.8 * 1.0 clamped to [0.4, 0.8].
        assert!((look.transition - 0.8).abs() < 1e-6, "{}", look.transition);
        assert_eq!(look.hold, 4.5);
        assert_eq!(look.target_yaw, 0.0);
        assert!(gaze.cycle.is_none());
    }

    #[test]
    fn lock_sitting_axis_skips_secondary_body_roll() {
        let pc = ProjectConfig {
            lock_sitting_axis: Some(true),
            ..ProjectConfig::default()
        };
        let mut gaze = GazeController::new();
        let mut bones = all_bones();
        gaze.update(0.016, Some(&bones), Some(&pc), |p| p, false, false);
        gaze.apply(&mut bones, Some(&pc), 0.016, false);
        assert!(gaze.aim(AimChannel::RollBody2).is_none());
        assert!(gaze.aim(AimChannel::RollBody).is_some());
    }

    #[test]
    fn pointer_pulls_eye_aim_towards_pointer() {
        let mut gaze = GazeController::new();
        let mut bones = all_bones();
        gaze.set_pointer(300.0, 0.0, true);
        for _ in 0..120 {
            gaze.update(1.0 / 60.0, Some(&bones), None, |p| p, false, false);
            gaze.apply(&mut bones, None, 1.0 / 60.0, false);
        }
        let eye = gaze.aim(AimChannel::Eye).unwrap();
        assert!(eye.x > 200.0, "eye {eye}");
        assert!(gaze.pointer_weight() > 0.9);
        let head = gaze.aim(AimChannel::Head).unwrap();
        assert!(head.x > 0.0 && head.x < eye.x, "head {head} eye {eye}");
    }

    #[test]
    fn pointer_weight_decays_to_zero_after_release() {
        let mut gaze = GazeController::new();
        let mut bones = all_bones();
        gaze.set_pointer(300.0, 0.0, true);
        for _ in 0..60 {
            gaze.update(1.0 / 60.0, Some(&bones), None, |p| p, false, false);
            gaze.apply(&mut bones, None, 1.0 / 60.0, false);
        }
        gaze.set_pointer(300.0, 0.0, false);
        for _ in 0..600 {
            gaze.update(1.0 / 60.0, Some(&bones), None, |p| p, false, false);
            gaze.apply(&mut bones, None, 1.0 / 60.0, false);
        }
        assert_eq!(gaze.pointer_weight(), 0.0);
    }

    #[test]
    fn pointer_ramp_is_smooth_between_thresholds() {
        assert_eq!(pointer_ramp(0.05, 0.11, 0.7), 0.0);
        assert_eq!(pointer_ramp(0.2, 0.11, 0.7), 0.7);
        let mid = pointer_ramp(0.11, 0.11, 0.7);
        assert!((mid - 0.35).abs() < 1e-6, "mid {mid}");
    }

    #[test]
    fn one_shot_busy_damps_look_multiplier() {
        let mut gaze = GazeController::new();
        let bones = all_bones();
        for _ in 0..120 {
            gaze.update(1.0 / 60.0, Some(&bones), None, |p| p, true, false);
        }
        assert!((gaze.look_mul - 0.15).abs() < 0.01, "mul {}", gaze.look_mul);
    }

    #[test]
    fn invalid_driver_spec_json_is_ignored() {
        let gesture = gesture_with_driver("not json");
        let mut gaze = GazeController::new();
        assert!(gaze.driver_spec("drv", Some(&gesture)).is_none());
    }
}
