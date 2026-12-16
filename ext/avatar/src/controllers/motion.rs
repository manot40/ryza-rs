//! Gesture-table picking and multi-track additive motion layers (port of
//! `legacy/src/lib/avatar/engine/motion.ts` plus the gesture helpers and idle reroll from
//! `avatar-engine.ts`: `profile`, `intensityBand`, `tensionBand`, `tensionRate`,
//! `sittingFromPosture`, `animTimeScale`, `oneShots`, `rerollIdle`).
//!
//! Track layout: 0 idle base pose, 1 one-shot gesture, 6 tap poke, 8/9 arm additives,
//! 11/12 torso additives, 13/14 leg additives.
//!
//! # Rust
//!
//! Layer selections are stored as indices into `GestureData::emotional_gesture.motion_groups`
//! (legacy compared object identity), so callers must [`MotionController::reset`] when the
//! gesture document changes. Legacy's explicit `mixBlend = replace` is Spine's default and is
//! not re-applied.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use rusty_spine::{AnimationState, AnimationStateData, Physics, Skeleton, SkeletonData};

use super::distance_mix::{MixContext, calc_mix_duration};
use super::{
    AnimationTracks, EntryParams, RandomSource, clamp, is_track_busy, pick_anim, weighted,
    weighted_index,
};
use crate::types::{
    DEFAULT_POSE_TYPE, DEFAULT_SITTING_ID, EmotionProfile, GestureData, IntensityProfile,
    MotionGroup, ProjectConfig, nonzero_or, positive_or,
};

/// Idle base pose track.
pub const IDLE_TRACK: usize = 0;
/// One-shot gesture track.
pub const ONE_SHOT_TRACK: usize = 1;
/// Tap reaction (poke) track.
pub const POKE_TRACK: usize = 6;
/// All additive layer tracks.
pub const ADD_TRACKS: [usize; 6] = [8, 9, 11, 12, 13, 14];
/// Idles tried when no base pose matches.
pub const FALLBACK_IDLE: [&str; 6] = [
    "motion_A_001_idle",
    "motion_A_002_idle",
    "motion_A_005_idle",
    "motion_A_006_idle",
    "motion_A_024_idle",
    "motion_A_025_idle",
];
/// Emotions accepted by `setEmotion`.
pub const EMOTIONS: [&str; 9] = [
    "neutral", "happy", "laughing", "tease", "shy", "cuddle", "sad", "crying", "angry",
];
/// Attitudes accepted by `setEmotion`.
pub const ATTITUDES: [&str; 3] = ["agree", "deny", "question"];

static DEFAULT_POSE_TYPES: LazyLock<[String; 1]> = LazyLock::new(|| [DEFAULT_POSE_TYPE.to_owned()]);

// ---------------------------------------------------------------------------
// Gesture helpers (avatar-engine.ts)
// ---------------------------------------------------------------------------

/// Tension band for a `0..1` tension (`> 0.66` high, `> 0.33` mid, else low).
#[must_use]
pub fn tension_band(tension: f32) -> &'static str {
    if tension > 0.66 {
        "high"
    } else if tension > 0.33 {
        "mid"
    } else {
        "low"
    }
}

/// Intensity band: `strong` while talking or tense, `weak` in ASMR mode, else `normal`.
#[must_use]
pub fn intensity_band(talking: bool, tension: f32, asmr: bool) -> &'static str {
    if talking || tension > 0.66 {
        "strong"
    } else if asmr {
        "weak"
    } else {
        "normal"
    }
}

/// Tension decay rate for `band` (`decayRates[band]` → `defaultDecayRate` → 0.02, clamped).
#[must_use]
pub fn tension_rate(pc: Option<&ProjectConfig>, band: &str) -> f32 {
    let tc = pc.and_then(|c| c.tension_config.as_ref());
    let by_band = tc.and_then(|t| t.decay_rates.get(band).copied());
    let rate = positive_or(
        by_band,
        positive_or(tc.and_then(|t| t.default_decay_rate), 0.02),
    );
    clamp(rate, 0.002, 0.5)
}

/// Advances tension toward `target` (legacy frame-rate-scaled `1 - e^(-rate·60·dt)`).
#[must_use]
pub fn step_tension(tension: f32, target: f32, rate: f32, dt: f32) -> f32 {
    tension + (target - tension) * (1.0 - (-rate * 60.0 * dt).exp())
}

/// Sitting id implied by a posture key.
#[must_use]
pub fn sitting_from_posture(posture: &str) -> &'static str {
    if super::contains_ignore_ascii_case(posture, "agura") {
        "sitting_agura"
    } else if super::contains_ignore_ascii_case(posture, "stand") {
        "standing"
    } else {
        DEFAULT_SITTING_ID
    }
}

/// Idle animation time scale: `baseAnimTimeScale` × non-`normal` intensity multiplier.
#[must_use]
pub fn anim_time_scale(gesture: &GestureData, emotion: &str, intensity_band: &str) -> f32 {
    let base = nonzero_or(
        gesture
            .profile(emotion)
            .and_then(|p| p.base_anim_time_scale),
        1.0,
    );
    let mul = gesture
        .emotional_gesture
        .performance_config
        .as_ref()
        .and_then(|c| c.intensity_speed_multipliers.get(intensity_band).copied())
        .filter(|m| intensity_band != "normal" && *m > 0.0);
    mul.map_or(base, |m| base * m)
}

/// Weighted one-shot gesture bound to `attitude` (legacy `oneShots`).
pub fn one_shot<'g>(
    profile: Option<&'g EmotionProfile>,
    attitude: &str,
    rng: &mut impl RandomSource,
) -> Option<&'g str> {
    let list = profile?.fixed_gesture_bindings_by_attitude.get(attitude)?;
    let picked: Vec<_> = list
        .iter()
        .filter(|b| {
            b.weight.unwrap_or(0.0) > 0.0
                && b.one_shot_animation
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
        })
        .collect();
    weighted(&picked, |b| b.weight.unwrap_or(0.0), rng)
        .and_then(|b| b.one_shot_animation.as_deref())
}

// ---------------------------------------------------------------------------
// motion.ts free functions
// ---------------------------------------------------------------------------

/// Body region an additive motion group occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccupancyKind {
    /// Arms (tracks 8/9).
    Arm,
    /// Torso/waist (tracks 11/12).
    Torso,
    /// Both legs (tracks 13/14).
    Leg,
    /// Left leg (track 13).
    LegL,
    /// Right leg (track 14).
    LegR,
}

impl OccupancyKind {
    const ALL: [Self; 5] = [Self::Arm, Self::Torso, Self::Leg, Self::LegL, Self::LegR];

    fn index(self) -> usize {
        self as usize
    }

    /// Spine tracks for this layer (legacy `getLayerTracks`).
    #[must_use]
    pub fn tracks(self) -> &'static [usize] {
        match self {
            Self::Torso => &[11, 12],
            Self::Leg => &[13, 14],
            Self::LegL => &[13],
            Self::LegR => &[14],
            Self::Arm => &[8, 9],
        }
    }
}

/// Classifies a group by its `OccupancyLetters` (legacy `getOccupancyKind`).
#[must_use]
pub fn occupancy_kind(group: &MotionGroup) -> Option<OccupancyKind> {
    let letters: String = group
        .occupancy_letters
        .as_deref()
        .unwrap_or("")
        .chars()
        .map(|c| c.to_ascii_uppercase())
        .filter(char::is_ascii_uppercase)
        .collect();
    match letters.as_str() {
        "I" => Some(OccupancyKind::LegL),
        "J" => Some(OccupancyKind::LegR),
        "C" => Some(OccupancyKind::Leg),
        s if s.contains(['B', 'F', 'G']) => Some(OccupancyKind::Arm),
        s if s.contains(['E', 'H']) => Some(OccupancyKind::Torso),
        _ => None,
    }
}

fn csv_contains(list: &str, value: &str) -> Option<bool> {
    let mut items = list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    items.peek()?;
    Some(items.any(|s| s == value))
}

/// Group applies to this sitting id and idle (legacy `_groupApplies`).
#[must_use]
pub fn group_applies(group: &MotionGroup, idle_name: &str, sitting_id: &str) -> bool {
    let sit = if sitting_id.is_empty() {
        DEFAULT_SITTING_ID
    } else {
        sitting_id
    };
    if let Some(sits) = group.applicable_sitting_ids.as_deref()
        && csv_contains(sits, sit) == Some(false)
    {
        return false;
    }
    match group.applicable_pose_ids.as_deref() {
        Some(ids) => csv_contains(ids, idle_name) != Some(false),
        None => true,
    }
}

fn same_anims(a: Option<&MotionGroup>, b: Option<&MotionGroup>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.anim_name_1.as_deref().unwrap_or("") == b.anim_name_1.as_deref().unwrap_or("")
                && a.anim_name_2.as_deref().unwrap_or("") == b.anim_name_2.as_deref().unwrap_or("")
        }
        _ => false,
    }
}

/// Weighted next pose type from `PoseTypeSets` (legacy `pickPoseType`).
pub fn pick_pose_type<'a>(
    prev: &'a str,
    gesture: &'a GestureData,
    rng: &mut impl RandomSource,
) -> &'a str {
    let fallback = if prev.is_empty() {
        DEFAULT_POSE_TYPE
    } else {
        prev
    };
    let candidates: Vec<_> = gesture
        .emotional_gesture
        .pose_type_sets
        .iter()
        .filter(|s| s.previous_id == prev)
        .collect();
    if candidates.is_empty() {
        return fallback;
    }
    weighted(&candidates, |s| s.weight.unwrap_or(0.0), rng)
        .map(|s| s.new_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

/// Crossfade between two arm groups from their rank distance (legacy `_rankBlend`).
#[must_use]
pub fn rank_blend(
    prev: Option<&MotionGroup>,
    next: Option<&MotionGroup>,
    pc: Option<&ProjectConfig>,
) -> f32 {
    let fallback = positive_or(next.and_then(|g| g.blend_time), 0.6);
    let Some(cfg) = pc.and_then(|c| c.arm_in_out_part_config.as_ref()) else {
        return fallback;
    };
    let rank_pos = |gid: Option<&str>, left: bool| -> f32 {
        let rank = gid
            .and_then(|g| cfg.by_group_id.get(g))
            .and_then(|r| if left { r.left } else { r.right });
        rank.and_then(|r| cfg.rank_positions.get(&r.to_string()).copied())
            .unwrap_or(0.0)
    };
    let Some(nid) = next
        .map(|g| g.group_id.as_str())
        .filter(|id| !id.is_empty())
    else {
        return fallback;
    };
    if !cfg.by_group_id.contains_key(nid) {
        return fallback;
    }
    let pid = prev.map(|g| g.group_id.as_str());
    let dist = (rank_pos(Some(nid), true) - rank_pos(pid, true))
        .abs()
        .max((rank_pos(Some(nid), false) - rank_pos(pid, false)).abs());
    let lo = positive_or(cfg.min_seconds, 0.4);
    let hi = match cfg.max_seconds {
        Some(v) if v > lo => v,
        _ => 1.0,
    };
    let reference = positive_or(cfg.pair_start_delay_reference_distance, 0.35);
    lo + (dist / reference).min(1.0) * (hi - lo)
}

/// Random start delay for a layer's secondary track (legacy `_pairDelay`).
pub fn pair_delay(pc: Option<&ProjectConfig>, rng: &mut impl RandomSource) -> f32 {
    let cfg = pc.and_then(|c| c.arm_in_out_part_config.as_ref());
    let lo = positive_or(cfg.and_then(|c| c.pair_start_delay_min_seconds), 0.2);
    let hi = match cfg.and_then(|c| c.pair_start_delay_max_seconds) {
        Some(v) if v > lo => v,
        _ => lo + 0.15,
    };
    lo + rng.next_f32() * (hi - lo)
}

/// `_in_`/`_out_` routing clip for an additive (legacy `_ioClip`).
pub fn io_clip<T: AnimationTracks + ?Sized>(
    tracks: &T,
    active_name: Option<&str>,
    phase: &str,
    pc: Option<&ProjectConfig>,
) -> Option<String> {
    let active = active_name.filter(|s| !s.is_empty())?;
    let dir = pc
        .and_then(|c| c.arm_in_out_part_config.as_ref())
        .and_then(|c| c.same_part_detour_direction.as_deref())
        .or_else(|| pc.and_then(|c| c.same_part_detour_direction.as_deref()))
        .filter(|s| !s.is_empty())
        .unwrap_or("up");
    let base = active.strip_suffix("_active").unwrap_or(active);
    [dir, "up", "down"].into_iter().find_map(|d| {
        let candidate = format!("{base}_{phase}_{d}");
        pick_anim(tracks, Some(&candidate)).map(std::borrow::Cow::into_owned)
    })
}

/// Additive track queue request (legacy `_queueAddTrack` arguments).
#[derive(Debug, Clone, Copy)]
pub struct AddTrackRequest<'a> {
    /// Spine track.
    pub track: usize,
    /// Looping additive to settle on.
    pub active: Option<&'a str>,
    /// Entry alpha (`<= 0`/missing → 1).
    pub alpha: Option<f32>,
    /// Entry speed (`<= 0`/missing → 1).
    pub speed: Option<f32>,
    /// Crossfade seconds (`<= 0` → 0.6).
    pub blend: f32,
    /// Additive being replaced (routes through its `_out_` clip).
    pub leaving: Option<&'a str>,
    /// Seconds to let the current entry keep playing first.
    pub start_delay: f32,
}

/// Queues an additive layer change with `_out_` → `_in_` → active routing (legacy
/// `_queueAddTrack`).
pub fn queue_add_track<T: AnimationTracks + ?Sized>(
    tracks: &mut T,
    req: &AddTrackRequest<'_>,
    pc: Option<&ProjectConfig>,
) {
    let track = req.track;
    let active = pick_anim(tracks, req.active).map(std::borrow::Cow::into_owned);
    let route = pc.and_then(|c| c.enable_arm_in_out_routing) != Some(false);
    let inn = if route {
        io_clip(tracks, req.active, "in", pc)
    } else {
        None
    };
    let out = if route && req.leaving.is_some() {
        io_clip(tracks, req.leaving, "out", pc)
    } else {
        None
    };
    let mix = if req.blend > 0.0 { req.blend } else { 0.6 };
    let params = EntryParams {
        mix_duration: Some(mix),
        alpha: Some(positive_or(req.alpha, 1.0)),
        time_scale: Some(positive_or(req.speed, 1.0)),
    };
    let delay = req.start_delay.max(0.0);
    let hold = delay > 0.0 && tracks.current(track).is_some_and(|s| s.is_live());

    let mut first = true;
    let mut enqueue = |tracks: &mut T, name: &str, looping: bool| {
        if first && hold {
            tracks.end_current_after(track, delay);
            tracks.add_animation(track, name, looping, 0.0, params);
        } else if first {
            tracks.set_animation(track, name, looping, params);
        } else {
            tracks.add_animation(track, name, looping, 0.0, params);
        }
        first = false;
    };

    if let Some(out) = out {
        enqueue(tracks, &out, false);
        if let Some(inn) = &inn {
            enqueue(tracks, inn, false);
        }
        match &active {
            Some(act) => enqueue(tracks, act, true),
            None => tracks.add_empty_animation(track, mix, 0.0),
        }
        return;
    }
    if let Some(inn) = inn {
        enqueue(tracks, &inn, false);
        if let Some(act) = &active {
            enqueue(tracks, act, true);
        }
        return;
    }
    if let Some(act) = active {
        enqueue(tracks, &act, true);
        return;
    }
    if hold {
        tracks.end_current_after(track, delay);
        tracks.add_empty_animation(track, mix, 0.0);
    } else {
        tracks.set_empty_animation(track, mix);
    }
}

/// Applies (or clears) a motion group on its layer tracks (legacy `applyLayer`).
pub fn apply_layer<T: AnimationTracks + ?Sized>(
    layer_tracks: &[usize],
    group: Option<&MotionGroup>,
    prev: Option<&MotionGroup>,
    immediate: bool,
    tracks: &mut T,
    pc: Option<&ProjectConfig>,
    rng: &mut impl RandomSource,
) {
    let Some(&t0) = layer_tracks.first() else {
        return;
    };
    let t1 = layer_tracks.get(1).copied();
    let Some(group) = group else {
        let mix = if immediate { 0.0 } else { 0.45 };
        tracks.set_empty_animation(t0, mix);
        if let Some(t1) = t1 {
            tracks.set_empty_animation(t1, mix);
        }
        return;
    };
    if !immediate && same_anims(prev, Some(group)) {
        return;
    }
    let (leaving_1, leaving_2) = match prev {
        Some(p) if p.group_id != group.group_id => (
            p.anim_name_1.as_deref().filter(|s| !s.is_empty()),
            p.anim_name_2.as_deref().filter(|s| !s.is_empty()),
        ),
        _ => (None, None),
    };
    let blend = if immediate {
        0.0
    } else {
        rank_blend(prev, Some(group), pc)
    };
    queue_add_track(
        tracks,
        &AddTrackRequest {
            track: t0,
            active: group.anim_name_1.as_deref(),
            alpha: group.alpha_1,
            speed: group.speed_1,
            blend,
            leaving: leaving_1,
            start_delay: 0.0,
        },
        pc,
    );
    let Some(t1) = t1 else {
        return;
    };
    match group.anim_name_2.as_deref().filter(|s| !s.is_empty()) {
        Some(anim_2) => {
            let start_delay = if immediate { 0.0 } else { pair_delay(pc, rng) };
            queue_add_track(
                tracks,
                &AddTrackRequest {
                    track: t1,
                    active: Some(anim_2),
                    alpha: group.alpha_2.filter(|a| *a != 0.0).or(group.alpha_1),
                    speed: group.speed_2.filter(|s| *s != 0.0).or(group.speed_1),
                    blend,
                    leaving: leaving_2,
                    start_delay,
                },
                pc,
            );
        }
        None => tracks.set_empty_animation(t1, if immediate { 0.0 } else { blend }),
    }
}

/// Legacy `pokeUnmuteReady`: additives may return once no one-shot/poke is busy, or once
/// the poke's fade to `<empty>` is 60% complete.
pub fn poke_unmute_ready<T: AnimationTracks + ?Sized>(tracks: &T) -> bool {
    if !is_track_busy(tracks, ONE_SHOT_TRACK) && !is_track_busy(tracks, POKE_TRACK) {
        return true;
    }
    let Some(poke) = tracks.current(POKE_TRACK) else {
        return false;
    };
    if !poke.mixing_from_live || !poke.is_empty {
        return false;
    }
    let duration = nonzero_or(Some(poke.mix_duration), 0.3).max(1e-6);
    poke.mix_time / duration >= 0.6
}

/// Exit crossfade from a tap pose's peak displacement (`base + maxD / 1400`, capped).
#[must_use]
pub fn exit_mix_from_displacement(base: f32, max_displacement: f32) -> f32 {
    clamp(base + max_displacement / 1400.0, base, 0.65)
}

/// Largest bone world displacement between the reference idle and the end pose of
/// `anim_name` layered on track 1 (simulated on a scratch skeleton).
#[must_use]
pub fn max_bone_displacement(
    data: &Arc<SkeletonData>,
    anim_name: &str,
    anim_duration: f32,
) -> Option<f32> {
    let idle = data
        .find_animation("motion_A_001_idle")
        .or_else(|| data.find_animation("motion_A_001"))
        .map(|a| a.name().to_owned())
        .or_else(|| data.animations().next().map(|a| a.name().to_owned()))?;
    let mut skeleton = Skeleton::new(Arc::clone(data));
    let mut state_data = AnimationStateData::new(Arc::clone(data));
    state_data.set_default_mix(0.0);
    let mut state = AnimationState::new(Arc::new(state_data));

    state.set_animation_by_name(0, &idle, false).ok()?;
    state.update(0.0);
    state.apply(&mut skeleton);
    skeleton.update_world_transform(Physics::Pose);
    let reference: Vec<(f32, f32)> = skeleton
        .bones()
        .map(|b| (b.world_x(), b.world_y()))
        .collect();

    state.set_animation_by_name(1, anim_name, false).ok()?;
    state.update(anim_duration);
    state.apply(&mut skeleton);
    skeleton.update_world_transform(Physics::Pose);
    Some(
        skeleton
            .bones()
            .zip(&reference)
            .map(|(b, (x, y))| (b.world_x() - x).hypot(b.world_y() - y))
            .fold(0.0_f32, f32::max),
    )
}

// ---------------------------------------------------------------------------
// MotionController
// ---------------------------------------------------------------------------

/// Gesture inputs shared by layer picking and idle rerolls.
#[derive(Debug, Clone, Copy)]
pub struct MotionContext<'a> {
    /// Parsed `_gesture.json`.
    pub gesture: &'a GestureData,
    /// Current sitting id.
    pub sitting_id: &'a str,
    /// Active intensity tables.
    pub intensity: Option<&'a IntensityProfile>,
}

impl MotionContext<'_> {
    fn project(&self) -> &ProjectConfig {
        &self.gesture.project_config
    }

    fn groups(&self) -> &[MotionGroup] {
        &self.gesture.emotional_gesture.motion_groups
    }
}

/// Flags for [`MotionController::sync_additives`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SyncFlags {
    /// Snap without crossfades.
    pub immediate: bool,
    /// Prefer the posture's rest arm group.
    pub prefer_rest: bool,
    /// Keep a current group that still applies.
    pub keep_if_ok: bool,
}

/// Idle base-pose candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct IdleCandidate {
    /// Resolved animation name.
    pub name: String,
    /// Selection weight.
    pub weight: f32,
}

/// Emotion/timing inputs for [`MotionController::reroll_idle`].
#[derive(Debug, Clone, Copy)]
pub struct IdleContext<'a> {
    /// Layer/gesture inputs.
    pub motion: MotionContext<'a>,
    /// Active emotion profile.
    pub profile: Option<&'a EmotionProfile>,
    /// Live skeleton hash.
    pub skel_hash: &'a str,
    /// Idle time scale ([`anim_time_scale`]).
    pub time_scale: f32,
}

/// Result of an idle reroll.
#[derive(Debug, Clone, PartialEq)]
pub enum IdleReroll {
    /// Track 0 is mid-crossfade or a one-shot/poke is busy; nothing changed.
    Skipped,
    /// No idle candidate resolved; the timer restarted.
    NoCandidates,
    /// The same idle continues (additives may have resynced).
    Kept {
        /// Idle name.
        name: String,
    },
    /// Crossfaded to a new idle.
    Switched {
        /// New idle name.
        name: String,
        /// Crossfade seconds.
        mix: f32,
    },
}

/// Additive layer selections, mute state, idle cycling, and caches.
#[derive(Debug, Clone)]
pub struct MotionController {
    layers: [Option<usize>; 5],
    add_muted: bool,
    muted_snapshot: Option<[Option<usize>; 5]>,
    type_map: Option<HashMap<String, Vec<String>>>,
    exit_mix_cache: HashMap<String, f32>,
    pose_type: String,
    idle_timer: f32,
    idle_gap: f32,
}

impl Default for MotionController {
    fn default() -> Self {
        Self {
            layers: [None; 5],
            add_muted: false,
            muted_snapshot: None,
            type_map: None,
            exit_mix_cache: HashMap::new(),
            pose_type: String::new(),
            idle_timer: 0.0,
            idle_gap: 6.0,
        }
    }
}

impl MotionController {
    /// Creates an empty controller.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears selections and caches (call when the gesture document changes).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Additives are muted for a one-shot/poke.
    #[must_use]
    pub fn add_muted(&self) -> bool {
        self.add_muted
    }

    /// Current pose type.
    #[must_use]
    pub fn pose_type(&self) -> &str {
        &self.pose_type
    }

    /// Sets the pose type (e.g. from `setEmotion`).
    pub fn set_pose_type(&mut self, pose_type: &str) {
        pose_type.clone_into(&mut self.pose_type);
    }

    /// Index of the group on a layer.
    #[must_use]
    pub fn layer(&self, kind: OccupancyKind) -> Option<usize> {
        self.layers[kind.index()]
    }

    /// Advances the idle reroll timer; `true` when a reroll is due.
    pub fn tick_idle(&mut self, dt: f32) -> bool {
        self.idle_timer += dt;
        self.idle_timer > self.idle_gap
    }

    fn ensure_type_map(&mut self, gesture: &GestureData) {
        if self.type_map.is_some() {
            return;
        }
        let mut map = HashMap::new();
        for profile in gesture.emotional_gesture.emotion_profiles.values() {
            for ip in profile.intensity_profiles.values() {
                for pose in &ip.base_poses {
                    if !pose.id.is_empty() && !pose.pose_type_ids.is_empty() {
                        map.insert(pose.id.clone(), pose.pose_type_ids.clone());
                    }
                }
            }
        }
        self.type_map = Some(map);
    }

    fn lookup_pose_types<'a>(
        &'a self,
        anim_id: &str,
        intensity: Option<&'a IntensityProfile>,
    ) -> &'a [String] {
        if let Some(mapped) = self.type_map.as_ref().and_then(|m| m.get(anim_id))
            && !mapped.is_empty()
        {
            return mapped;
        }
        intensity
            .and_then(|ip| {
                ip.base_poses
                    .iter()
                    .find(|p| p.id == anim_id && !p.pose_type_ids.is_empty())
            })
            .map_or(&DEFAULT_POSE_TYPES[..], |p| p.pose_type_ids.as_slice())
    }

    /// Pose types of an idle (legacy `poseTypesOf`).
    pub fn pose_types_of<'a>(
        &'a mut self,
        anim_id: &str,
        gesture: &GestureData,
        intensity: Option<&'a IntensityProfile>,
    ) -> &'a [String] {
        self.ensure_type_map(gesture);
        self.lookup_pose_types(anim_id, intensity)
    }

    /// Two idles share at least one pose type.
    pub fn shares_pose_type(
        &mut self,
        a: &str,
        b: &str,
        gesture: &GestureData,
        intensity: Option<&IntensityProfile>,
    ) -> bool {
        self.ensure_type_map(gesture);
        let ta = self.lookup_pose_types(a, intensity);
        let tb = self.lookup_pose_types(b, intensity);
        ta.iter().any(|t| tb.contains(t))
    }

    /// Idle candidates for a pose type, falling back to freehand then [`FALLBACK_IDLE`]
    /// (legacy `idlesForType`).
    pub fn idles_for_type<T: AnimationTracks + ?Sized>(
        &mut self,
        tracks: &T,
        pose_type: &str,
        ctx: &MotionContext<'_>,
    ) -> Vec<IdleCandidate> {
        self.ensure_type_map(ctx.gesture);
        let sit = if ctx.sitting_id.is_empty() {
            DEFAULT_SITTING_ID
        } else {
            ctx.sitting_id
        };
        let poses = ctx.intensity.map_or(&[][..], |ip| ip.base_poses.as_slice());
        let type_map = self.type_map.as_ref();
        let typed: Vec<IdleCandidate> = poses
            .iter()
            .filter(|p| {
                p.applicable_sitting_ids.is_empty()
                    || p.applicable_sitting_ids.iter().any(|s| s == sit)
            })
            .filter(|p| {
                if pose_type.is_empty() {
                    return true;
                }
                let ids = if p.pose_type_ids.is_empty() {
                    type_map
                        .and_then(|m| m.get(&p.id))
                        .map_or(&[][..], Vec::as_slice)
                } else {
                    p.pose_type_ids.as_slice()
                };
                ids.iter().any(|t| t == pose_type)
            })
            .filter_map(|p| {
                let name = pick_anim(tracks, Some(p.id.as_str()))?.into_owned();
                Some(IdleCandidate {
                    name,
                    weight: positive_or(p.weight, 1.0),
                })
            })
            .collect();
        if !typed.is_empty() {
            return typed;
        }
        if !pose_type.is_empty() && pose_type != DEFAULT_POSE_TYPE {
            return self.idles_for_type(tracks, DEFAULT_POSE_TYPE, ctx);
        }
        FALLBACK_IDLE
            .into_iter()
            .filter_map(|n| pick_anim(tracks, Some(n)))
            .map(|name| IdleCandidate {
                name: name.into_owned(),
                weight: 1.0,
            })
            .collect()
    }

    /// Picks a motion group for a layer (legacy `pickLayerGroup`); returns its index.
    pub fn pick_layer_group<T: AnimationTracks + ?Sized>(
        kind: OccupancyKind,
        idle_name: &str,
        pose_type: &str,
        prefer_rest: bool,
        ctx: &MotionContext<'_>,
        tracks: Option<&T>,
        rng: &mut impl RandomSource,
    ) -> Option<usize> {
        let cfg = ctx.project().arm_in_out_part_config.as_ref();
        let idle_ids = cfg.and_then(|c| c.idle_group_ids.as_ref());
        let rest_id = if kind == OccupancyKind::Arm {
            idle_ids
                .and_then(|ids| ids.by_posture.get(ctx.sitting_id).filter(|s| !s.is_empty()))
                .or_else(|| idle_ids.and_then(|ids| ids.default.as_ref()))
                .map_or("", String::as_str)
        } else {
            ""
        };
        let resolvable = |g: &MotionGroup| {
            tracks.is_none_or(|t| {
                pick_anim(t, g.anim_name_1.as_deref()).is_some()
                    || pick_anim(t, g.anim_name_2.as_deref()).is_some()
            })
        };
        let groups = ctx.groups();

        if prefer_rest && !rest_id.is_empty() {
            let rest: Vec<usize> = groups
                .iter()
                .enumerate()
                .filter(|(_, g)| {
                    g.group_id == rest_id
                        && occupancy_kind(g) == Some(kind)
                        && group_applies(g, idle_name, ctx.sitting_id)
                        && resolvable(g)
                })
                .map(|(i, _)| i)
                .collect();
            if let Some(i) = weighted(&rest, |&i| nonzero_or(groups[i].variant_weight, 1.0), rng) {
                return Some(*i);
            }
        }

        let by_pose_type = ctx
            .intensity
            .and_then(|ip| ip.arm_group_weights_by_pose_type.get(pose_type));
        let weights: Option<&HashMap<String, f32>> = match kind {
            OccupancyKind::Leg => None,
            OccupancyKind::Torso => Some(by_pose_type.unwrap_or(&*EMPTY_WEIGHTS)),
            _ => Some(
                by_pose_type
                    .or_else(|| ctx.intensity.map(|ip| &ip.arm_group_weights))
                    .unwrap_or(&*EMPTY_WEIGHTS),
            ),
        };
        let weight_of = |g: &MotionGroup| match weights {
            Some(w) => w.get(&g.group_id).copied().unwrap_or(0.0),
            None => g.group_weight.unwrap_or(0.0),
        };
        let candidates: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                occupancy_kind(g) == Some(kind)
                    && group_applies(g, idle_name, ctx.sitting_id)
                    && resolvable(g)
                    && weight_of(g) > 0.0
            })
            .map(|(i, _)| i)
            .collect();
        if let Some(i) = weighted_index(
            &candidates,
            |&i| weight_of(&groups[i]) * nonzero_or(groups[i].variant_weight, 1.0),
            rng,
        ) {
            return Some(candidates[i]);
        }

        if rest_id.is_empty() {
            return None;
        }
        groups
            .iter()
            .position(|g| g.group_id == rest_id && occupancy_kind(g) == Some(kind) && resolvable(g))
    }

    /// Fades all additive tracks out (`on`) or restores the snapshot (legacy
    /// `muteAdditives`).
    pub fn mute_additives<T: AnimationTracks + ?Sized>(
        &mut self,
        on: bool,
        tracks: &mut T,
        gesture: &GestureData,
        rng: &mut impl RandomSource,
    ) {
        if on == self.add_muted {
            return;
        }
        self.add_muted = on;
        if on {
            self.muted_snapshot = Some(self.layers);
            for track in ADD_TRACKS {
                tracks.set_empty_animation(track, 0.18);
            }
            return;
        }
        let snapshot = self.muted_snapshot.take().unwrap_or([None; 5]);
        let groups = &gesture.emotional_gesture.motion_groups;
        let pc = Some(&gesture.project_config);
        let mut restore = |this: &mut Self, kind: OccupancyKind| -> bool {
            let group = snapshot[kind.index()].and_then(|i| groups.get(i).map(|g| (i, g)));
            if let Some((i, g)) = group {
                apply_layer(kind.tracks(), Some(g), None, false, tracks, pc, rng);
                this.layers[kind.index()] = Some(i);
                true
            } else {
                this.layers[kind.index()] = None;
                false
            }
        };
        restore(self, OccupancyKind::Arm);
        restore(self, OccupancyKind::Torso);
        if restore(self, OccupancyKind::Leg) {
            self.layers[OccupancyKind::LegL.index()] = None;
            self.layers[OccupancyKind::LegR.index()] = None;
        } else {
            restore(self, OccupancyKind::LegL);
            restore(self, OccupancyKind::LegR);
        }
    }

    /// Re-picks every additive layer for an idle (legacy `syncAdditives`).
    pub fn sync_additives<T: AnimationTracks + ?Sized>(
        &mut self,
        idle_name: &str,
        pose_type: &str,
        flags: SyncFlags,
        tracks: &mut T,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        if self.add_muted {
            return;
        }
        let groups = ctx.groups();
        let pc = Some(ctx.project());
        let mut sync_kind = |this: &mut Self, kind: OccupancyKind, rest: bool| -> Option<usize> {
            let cur = this.layers[kind.index()];
            let cur_group = cur.and_then(|i| groups.get(i));
            let keep = flags.keep_if_ok
                && cur_group.is_some_and(|g| {
                    occupancy_kind(g) == Some(kind) && group_applies(g, idle_name, ctx.sitting_id)
                });
            let pick = if keep {
                cur
            } else {
                Self::pick_layer_group(kind, idle_name, pose_type, rest, ctx, Some(&*tracks), rng)
            };
            if pick != cur || flags.immediate {
                let pick_group = pick.and_then(|i| groups.get(i));
                apply_layer(
                    kind.tracks(),
                    pick_group,
                    cur_group,
                    flags.immediate,
                    tracks,
                    pc,
                    rng,
                );
                this.layers[kind.index()] = pick;
            }
            pick
        };
        sync_kind(self, OccupancyKind::Arm, flags.prefer_rest);
        sync_kind(self, OccupancyKind::Torso, false);
        if sync_kind(self, OccupancyKind::Leg, false).is_some() {
            self.layers[OccupancyKind::LegL.index()] = None;
            self.layers[OccupancyKind::LegR.index()] = None;
        } else {
            sync_kind(self, OccupancyKind::LegL, false);
            sync_kind(self, OccupancyKind::LegR, false);
        }
    }

    /// Exit crossfade for a tap reaction, cached per animation (legacy `pokeExitMix`).
    ///
    /// `data` enables the displacement simulation; without it the base mix is returned.
    pub fn poke_exit_mix(
        &mut self,
        anim_name: &str,
        anim_duration: f32,
        pc: Option<&ProjectConfig>,
        data: Option<&Arc<SkeletonData>>,
    ) -> f32 {
        let base = positive_or(pc.and_then(|c| c.tap_reaction_exit_mix), 0.3);
        if anim_duration == 0.0 || anim_name.is_empty() {
            return base;
        }
        if let Some(cached) = self.exit_mix_cache.get(anim_name) {
            return *cached;
        }
        let mix = data
            .and_then(|d| max_bone_displacement(d, anim_name, anim_duration))
            .map_or(base, |max_d| exit_mix_from_displacement(base, max_d));
        self.exit_mix_cache.insert(anim_name.to_owned(), mix);
        mix
    }

    /// Picks and crossfades to the next idle base pose (legacy `rerollIdle`).
    ///
    /// The caller re-applies the face when the result is `Kept`/`Switched` and the avatar
    /// is not talking.
    pub fn reroll_idle<T: AnimationTracks + ?Sized>(
        &mut self,
        tracks: &mut T,
        current_idle: &str,
        ctx: &IdleContext<'_>,
        rng: &mut impl RandomSource,
    ) -> IdleReroll {
        let current = tracks.current(IDLE_TRACK);
        if current.is_some_and(|s| s.mixing_from)
            || is_track_busy(tracks, ONE_SHOT_TRACK)
            || is_track_busy(tracks, POKE_TRACK)
        {
            return IdleReroll::Skipped;
        }
        let motion = ctx.motion;
        let gesture = motion.gesture;
        let prev_type = if self.pose_type.is_empty() {
            self.pose_types_of(current_idle, gesture, motion.intensity)
                .first()
                .map_or_else(|| DEFAULT_POSE_TYPE.to_owned(), Clone::clone)
        } else {
            self.pose_type.clone()
        };
        let next_type = pick_pose_type(&prev_type, gesture, rng).to_owned();
        let mut idles = self.idles_for_type(&*tracks, &next_type, &motion);
        let mut final_type = next_type;
        if idles.is_empty() {
            idles = self.idles_for_type(&*tracks, DEFAULT_POSE_TYPE, &motion);
            DEFAULT_POSE_TYPE.clone_into(&mut final_type);
        }
        let Some(pick) = weighted(&idles, |c| c.weight, rng) else {
            self.idle_timer = 0.0;
            return IdleReroll::NoCandidates;
        };
        let name = pick.name.clone();

        let ip = motion.intensity;
        let a = nonzero_or(ip.and_then(|i| i.pose_reroll_interval_min), 5.0);
        let b = nonzero_or(ip.and_then(|i| i.pose_reroll_interval_max), 8.0);
        self.idle_gap = a + rng.next_f32() * (b - a).max(0.0);
        self.idle_timer = 0.0;
        let keep = final_type == prev_type;
        self.pose_type.clone_from(&final_type);

        if current_idle == name {
            if !keep {
                let flags = SyncFlags::default();
                self.sync_additives(&name, &final_type, flags, tracks, &motion, rng);
            }
            return IdleReroll::Kept { name };
        }

        let shares = self.shares_pose_type(current_idle, &name, gesture, ip);
        let mix_ctx = MixContext {
            profile: ctx.profile,
            poses: gesture.mix_poses(),
            live_skel_hash: ctx.skel_hash,
            project: Some(&gesture.project_config),
        };
        let mix = calc_mix_duration(current_idle, &name, &mix_ctx, |_, _| shares, rng);
        tracks.set_animation(
            IDLE_TRACK,
            &name,
            true,
            EntryParams {
                mix_duration: Some(mix),
                time_scale: Some(ctx.time_scale),
                alpha: None,
            },
        );
        let flags = SyncFlags {
            keep_if_ok: keep,
            ..SyncFlags::default()
        };
        self.sync_additives(&name, &final_type, flags, tracks, &motion, rng);
        IdleReroll::Switched { name, mix }
    }

    /// Layer kinds in sync order.
    #[must_use]
    pub fn kinds() -> [OccupancyKind; 5] {
        OccupancyKind::ALL
    }
}

static EMPTY_WEIGHTS: LazyLock<HashMap<String, f32>> = LazyLock::new(HashMap::new);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controllers::TrackStatus;
    use crate::controllers::test_support::{FakeTracks, SeqRandom, TrackOp};
    use crate::types::{BasePose, FixedGestureBinding, PoseTypeSet};

    fn group(id: &str, letters: &str, anim_1: &str, weight: f32) -> MotionGroup {
        MotionGroup {
            group_id: id.into(),
            occupancy_letters: Some(letters.into()),
            anim_name_1: Some(anim_1.into()),
            group_weight: Some(weight),
            ..MotionGroup::default()
        }
    }

    fn gesture_with_groups(groups: Vec<MotionGroup>) -> GestureData {
        let mut g = GestureData::default();
        g.emotional_gesture.motion_groups = groups;
        g
    }

    #[test]
    fn occupancy_kind_classifies_letters() {
        let kind = |l: &str| occupancy_kind(&group("g", l, "a", 1.0));
        assert_eq!(kind("I"), Some(OccupancyKind::LegL));
        assert_eq!(kind("j"), Some(OccupancyKind::LegR));
        assert_eq!(kind("C"), Some(OccupancyKind::Leg));
        assert_eq!(kind("FG"), Some(OccupancyKind::Arm));
        assert_eq!(kind("B"), Some(OccupancyKind::Arm));
        assert_eq!(kind("EH"), Some(OccupancyKind::Torso));
        assert_eq!(kind("A"), None);
        assert_eq!(kind(""), None);
    }

    #[test]
    fn layer_tracks_match_legacy_layout() {
        assert_eq!(OccupancyKind::Arm.tracks(), &[8, 9]);
        assert_eq!(OccupancyKind::Torso.tracks(), &[11, 12]);
        assert_eq!(OccupancyKind::Leg.tracks(), &[13, 14]);
        assert_eq!(OccupancyKind::LegL.tracks(), &[13]);
        assert_eq!(OccupancyKind::LegR.tracks(), &[14]);
    }

    #[test]
    fn group_applies_checks_sitting_and_pose_lists() {
        let mut g = group("g", "B", "a", 1.0);
        assert!(group_applies(&g, "idle_1", ""));
        g.applicable_sitting_ids = Some("sitting_agura, standing".into());
        assert!(!group_applies(&g, "idle_1", ""));
        assert!(group_applies(&g, "idle_1", "standing"));
        g.applicable_sitting_ids = Some(String::new());
        g.applicable_pose_ids = Some("idle_1,idle_2".into());
        assert!(group_applies(&g, "idle_2", ""));
        assert!(!group_applies(&g, "idle_3", ""));
    }

    #[test]
    fn tension_and_intensity_bands_match_thresholds() {
        assert_eq!(tension_band(0.7), "high");
        assert_eq!(tension_band(0.5), "mid");
        assert_eq!(tension_band(0.1), "low");
        assert_eq!(intensity_band(true, 0.0, true), "strong");
        assert_eq!(intensity_band(false, 0.0, true), "weak");
        assert_eq!(intensity_band(false, 0.0, false), "normal");
    }

    #[test]
    fn tension_rate_prefers_band_then_default_and_clamps() {
        let mut pc = ProjectConfig::default();
        assert_eq!(tension_rate(Some(&pc), "low"), 0.02);
        pc.tension_config = Some(crate::types::TensionConfig {
            default_decay_rate: Some(0.03),
            decay_rates: [("high".to_owned(), 0.9)].into_iter().collect(),
        });
        assert_eq!(tension_rate(Some(&pc), "low"), 0.03);
        assert_eq!(tension_rate(Some(&pc), "high"), 0.5);
    }

    #[test]
    fn tension_step_is_rate_independent_of_refresh() {
        let run = |hz: f32, frames: usize| {
            let mut t = 0.0;
            for _ in 0..frames {
                t = step_tension(t, 1.0, 0.02, 1.0 / hz);
            }
            t
        };
        assert!((run(60.0, 60) - run(144.0, 144)).abs() < 1e-4);
    }

    #[test]
    fn sitting_from_posture_maps_keys() {
        assert_eq!(sitting_from_posture("posture_agura"), "sitting_agura");
        assert_eq!(sitting_from_posture("posture_standing"), "standing");
        assert_eq!(sitting_from_posture("posture_sitting"), "sitting_normal");
    }

    #[test]
    fn anim_time_scale_applies_non_normal_multiplier() {
        let mut g = GestureData::default();
        g.emotional_gesture.emotion_profiles.insert(
            "neutral".into(),
            EmotionProfile {
                base_anim_time_scale: Some(1.1),
                ..EmotionProfile::default()
            },
        );
        g.emotional_gesture.performance_config = Some(crate::types::PerformanceConfig {
            intensity_speed_multipliers: [("strong".to_owned(), 1.5), ("normal".to_owned(), 9.0)]
                .into_iter()
                .collect(),
        });
        assert!((anim_time_scale(&g, "happy", "strong") - 1.65).abs() < 1e-6);
        assert!((anim_time_scale(&g, "happy", "normal") - 1.1).abs() < 1e-6);
    }

    #[test]
    fn one_shot_picks_weighted_binding_for_attitude() {
        let profile = EmotionProfile {
            fixed_gesture_bindings_by_attitude: [(
                "agree".to_owned(),
                vec![
                    FixedGestureBinding {
                        one_shot_animation: Some("nod".into()),
                        weight: Some(0.0),
                        ..FixedGestureBinding::default()
                    },
                    FixedGestureBinding {
                        one_shot_animation: Some("nod_big".into()),
                        weight: Some(1.0),
                        ..FixedGestureBinding::default()
                    },
                ],
            )]
            .into_iter()
            .collect(),
            ..EmotionProfile::default()
        };
        let mut rng = SeqRandom::constant(0.1);
        assert_eq!(one_shot(Some(&profile), "agree", &mut rng), Some("nod_big"));
        assert_eq!(one_shot(Some(&profile), "deny", &mut rng), None);
    }

    #[test]
    fn pick_pose_type_follows_transition_table() {
        let mut g = GestureData::default();
        g.emotional_gesture.pose_type_sets = vec![PoseTypeSet {
            previous_id: "a".into(),
            new_id: "b".into(),
            weight: Some(1.0),
        }];
        let mut rng = SeqRandom::constant(0.5);
        assert_eq!(pick_pose_type("a", &g, &mut rng), "b");
        assert_eq!(pick_pose_type("z", &g, &mut rng), "z");
        assert_eq!(pick_pose_type("", &g, &mut rng), DEFAULT_POSE_TYPE);
    }

    #[test]
    fn rank_blend_scales_with_rank_distance() {
        let mut pc = ProjectConfig::default();
        let mut cfg = crate::types::ArmInOutPartConfig::default();
        cfg.by_group_id.insert(
            "g1".into(),
            crate::types::ArmRank {
                left: Some(0.0),
                right: Some(0.0),
            },
        );
        cfg.by_group_id.insert(
            "g2".into(),
            crate::types::ArmRank {
                left: Some(1.0),
                right: Some(0.0),
            },
        );
        cfg.rank_positions.insert("0".into(), 0.0);
        cfg.rank_positions.insert("1".into(), 0.35);
        pc.arm_in_out_part_config = Some(cfg);
        let g1 = group("g1", "B", "a", 1.0);
        let g2 = group("g2", "B", "b", 1.0);
        assert!((rank_blend(Some(&g1), Some(&g2), Some(&pc)) - 1.0).abs() < 1e-6);
        assert!((rank_blend(Some(&g1), Some(&g1), Some(&pc)) - 0.4).abs() < 1e-6);
        let unknown = group("gx", "B", "c", 1.0);
        assert!((rank_blend(Some(&g1), Some(&unknown), Some(&pc)) - 0.6).abs() < 1e-6);
    }

    #[test]
    fn queue_add_track_routes_through_out_and_in_clips() {
        let mut tracks = FakeTracks::with_animations(&["new_active", "new_in_up", "old_out_up"]);
        queue_add_track(
            &mut tracks,
            &AddTrackRequest {
                track: 8,
                active: Some("new_active"),
                alpha: None,
                speed: None,
                blend: 0.5,
                leaving: Some("old_active"),
                start_delay: 0.0,
            },
            None,
        );
        let names: Vec<(bool, &str)> = tracks
            .ops
            .iter()
            .map(|op| match op {
                TrackOp::Set { name, .. } => (true, name.as_str()),
                TrackOp::Add { name, .. } => (false, name.as_str()),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                (true, "old_out_up"),
                (false, "new_in_up"),
                (false, "new_active")
            ]
        );
    }

    #[test]
    fn queue_add_track_holds_live_entry_for_start_delay() {
        let mut tracks = FakeTracks::with_animations(&["act"]);
        tracks.status.insert(
            9,
            TrackStatus {
                duration: 2.0,
                ..TrackStatus::default()
            },
        );
        queue_add_track(
            &mut tracks,
            &AddTrackRequest {
                track: 9,
                active: Some("act"),
                alpha: Some(0.5),
                speed: None,
                blend: 0.0,
                leaving: None,
                start_delay: 0.3,
            },
            None,
        );
        assert_eq!(
            tracks.ops[0],
            TrackOp::EndAfter {
                track: 9,
                delay: 0.3
            }
        );
        assert_eq!(
            tracks.ops[1],
            TrackOp::Add {
                track: 9,
                name: "act".into(),
                looping: true,
                delay: 0.0,
                params: EntryParams {
                    mix_duration: Some(0.6),
                    alpha: Some(0.5),
                    time_scale: Some(1.0),
                },
            }
        );
    }

    #[test]
    fn queue_add_track_without_clips_fades_to_empty() {
        let mut tracks = FakeTracks::default();
        queue_add_track(
            &mut tracks,
            &AddTrackRequest {
                track: 11,
                active: Some("missing"),
                alpha: None,
                speed: None,
                blend: 0.4,
                leaving: None,
                start_delay: 0.0,
            },
            None,
        );
        assert_eq!(
            tracks.ops,
            vec![TrackOp::SetEmpty {
                track: 11,
                mix: 0.4
            }]
        );
    }

    #[test]
    fn apply_layer_clears_tracks_without_group() {
        let mut tracks = FakeTracks::default();
        apply_layer(
            &[8, 9],
            None,
            None,
            false,
            &mut tracks,
            None,
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(
            tracks.ops,
            vec![
                TrackOp::SetEmpty {
                    track: 8,
                    mix: 0.45
                },
                TrackOp::SetEmpty {
                    track: 9,
                    mix: 0.45
                }
            ]
        );
    }

    #[test]
    fn apply_layer_skips_same_animations_unless_immediate() {
        let g = group("g", "B", "a", 1.0);
        let mut tracks = FakeTracks::with_animations(&["a"]);
        apply_layer(
            &[8, 9],
            Some(&g),
            Some(&g),
            false,
            &mut tracks,
            None,
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(tracks.ops, Vec::new());
        apply_layer(
            &[8, 9],
            Some(&g),
            Some(&g),
            true,
            &mut tracks,
            None,
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(tracks.ops.len(), 2, "{:?}", tracks.ops);
    }

    #[test]
    fn pick_layer_group_uses_arm_weights_and_resolvable_clips() {
        let g = gesture_with_groups(vec![
            group("g1", "B", "a1", 0.0),
            group("g2", "B", "a2", 0.0),
            group("g3", "E", "t1", 1.0),
        ]);
        let ip = IntensityProfile {
            arm_group_weights: [("g1".to_owned(), 0.0), ("g2".to_owned(), 2.0)]
                .into_iter()
                .collect(),
            ..IntensityProfile::default()
        };
        let ctx = MotionContext {
            gesture: &g,
            sitting_id: "sitting_normal",
            intensity: Some(&ip),
        };
        let tracks = FakeTracks::with_animations(&["a1", "a2", "t1"]);
        let mut rng = SeqRandom::constant(0.5);
        let arm = MotionController::pick_layer_group(
            OccupancyKind::Arm,
            "idle",
            "",
            false,
            &ctx,
            Some(&tracks),
            &mut rng,
        );
        assert_eq!(arm, Some(1));
        let torso = MotionController::pick_layer_group(
            OccupancyKind::Torso,
            "idle",
            "",
            false,
            &ctx,
            Some(&tracks),
            &mut rng,
        );
        assert_eq!(torso, None, "torso uses by-pose-type weights only");
        let unresolvable = FakeTracks::with_animations(&["a1"]);
        let arm = MotionController::pick_layer_group(
            OccupancyKind::Arm,
            "idle",
            "",
            false,
            &ctx,
            Some(&unresolvable),
            &mut rng,
        );
        assert_eq!(arm, None);
    }

    #[test]
    fn pick_layer_group_prefers_rest_group() {
        let mut g = gesture_with_groups(vec![
            group("rest", "FG", "r", 0.0),
            group("g2", "B", "a2", 0.0),
        ]);
        let cfg = crate::types::ArmInOutPartConfig {
            idle_group_ids: Some(crate::types::IdleGroupIds {
                by_posture: [("sitting_normal".to_owned(), "rest".to_owned())]
                    .into_iter()
                    .collect(),
                default: None,
            }),
            ..crate::types::ArmInOutPartConfig::default()
        };
        g.project_config.arm_in_out_part_config = Some(cfg);
        let ctx = MotionContext {
            gesture: &g,
            sitting_id: "sitting_normal",
            intensity: None,
        };
        let mut rng = SeqRandom::constant(0.5);
        let pick = MotionController::pick_layer_group::<FakeTracks>(
            OccupancyKind::Arm,
            "idle",
            "",
            true,
            &ctx,
            None,
            &mut rng,
        );
        assert_eq!(pick, Some(0));
        // Without preferRest and with no weights, it still falls back to the rest group.
        let pick = MotionController::pick_layer_group::<FakeTracks>(
            OccupancyKind::Arm,
            "idle",
            "",
            false,
            &ctx,
            None,
            &mut rng,
        );
        assert_eq!(pick, Some(0));
    }

    #[test]
    fn mute_and_restore_additives_round_trip() {
        let g = gesture_with_groups(vec![group("g1", "B", "a1", 1.0)]);
        let ctx = MotionContext {
            gesture: &g,
            sitting_id: "",
            intensity: None,
        };
        let mut tracks = FakeTracks::with_animations(&["a1"]);
        let mut motion = MotionController::new();
        let mut rng = SeqRandom::constant(0.5);
        let flags = SyncFlags {
            immediate: true,
            ..SyncFlags::default()
        };
        // Leg uses GroupWeight; arm uses (empty) arm weights → no pick.
        motion.sync_additives("idle", "", flags, &mut tracks, &ctx, &mut rng);
        assert_eq!(motion.layer(OccupancyKind::Arm), None);

        motion.layers[OccupancyKind::Arm.index()] = Some(0);
        tracks.ops.clear();
        motion.mute_additives(true, &mut tracks, &g, &mut rng);
        assert!(motion.add_muted());
        assert_eq!(tracks.ops.len(), ADD_TRACKS.len());
        tracks.ops.clear();
        motion.mute_additives(false, &mut tracks, &g, &mut rng);
        assert!(!motion.add_muted());
        assert_eq!(motion.layer(OccupancyKind::Arm), Some(0));
        assert!(matches!(&tracks.ops[0], TrackOp::Set { track: 8, name, .. } if name == "a1"));
    }

    #[test]
    fn poke_unmute_ready_waits_for_sixty_percent_of_exit_fade() {
        let mut tracks = FakeTracks::default();
        assert!(poke_unmute_ready(&tracks));
        let fading = |mix_time| TrackStatus {
            is_empty: true,
            mixing_from: true,
            mixing_from_live: true,
            mix_time,
            mix_duration: 0.5,
            ..TrackStatus::default()
        };
        tracks.status.insert(POKE_TRACK, fading(0.2));
        assert!(!poke_unmute_ready(&tracks));
        tracks.status.insert(POKE_TRACK, fading(0.3));
        assert!(poke_unmute_ready(&tracks));
        tracks.status.insert(
            POKE_TRACK,
            TrackStatus {
                duration: 1.0,
                ..TrackStatus::default()
            },
        );
        assert!(!poke_unmute_ready(&tracks));
    }

    #[test]
    fn exit_mix_scales_with_displacement_and_caps() {
        assert!((exit_mix_from_displacement(0.3, 140.0) - 0.4).abs() < 1e-6);
        assert_eq!(exit_mix_from_displacement(0.3, 10_000.0), 0.65);
        let mut motion = MotionController::new();
        assert_eq!(motion.poke_exit_mix("tap", 1.0, None, None), 0.3);
        assert_eq!(motion.poke_exit_mix("tap", 0.0, None, None), 0.3);
    }

    fn idle_gesture() -> (GestureData, IntensityProfile) {
        let mut g = GestureData::default();
        g.emotional_gesture.pose_type_sets = vec![PoseTypeSet {
            previous_id: DEFAULT_POSE_TYPE.into(),
            new_id: DEFAULT_POSE_TYPE.into(),
            weight: Some(1.0),
        }];
        let ip = IntensityProfile {
            base_poses: vec![
                BasePose {
                    id: "motion_A_001_idle".into(),
                    pose_type_ids: vec![DEFAULT_POSE_TYPE.into()],
                    ..BasePose::default()
                },
                BasePose {
                    id: "motion_A_002".into(),
                    weight: Some(3.0),
                    applicable_sitting_ids: vec!["standing".into()],
                    pose_type_ids: vec![DEFAULT_POSE_TYPE.into()],
                },
            ],
            pose_reroll_interval_min: Some(4.0),
            pose_reroll_interval_max: Some(6.0),
            ..IntensityProfile::default()
        };
        (g, ip)
    }

    #[test]
    fn idles_for_type_filters_sitting_and_resolves_names() {
        let (g, ip) = idle_gesture();
        let tracks = FakeTracks::with_animations(&["motion_A_001_idle", "motion_A_002_idle"]);
        let mut motion = MotionController::new();
        let sitting = MotionContext {
            gesture: &g,
            sitting_id: "sitting_normal",
            intensity: Some(&ip),
        };
        let idles = motion.idles_for_type(&tracks, DEFAULT_POSE_TYPE, &sitting);
        assert_eq!(
            idles.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["motion_A_001_idle"]
        );
        let standing = MotionContext {
            sitting_id: "standing",
            ..sitting
        };
        let idles = motion.idles_for_type(&tracks, DEFAULT_POSE_TYPE, &standing);
        assert_eq!(
            idles[1],
            IdleCandidate {
                name: "motion_A_002_idle".into(),
                weight: 3.0
            }
        );
    }

    #[test]
    fn idles_for_type_falls_back_to_builtin_idles() {
        let g = GestureData::default();
        let tracks = FakeTracks::with_animations(&["motion_A_005_idle"]);
        let ctx = MotionContext {
            gesture: &g,
            sitting_id: "",
            intensity: None,
        };
        let idles = MotionController::new().idles_for_type(&tracks, "posetype_99", &ctx);
        assert_eq!(idles.len(), 1);
        assert_eq!(idles[0].name, "motion_A_005_idle");
    }

    #[test]
    fn reroll_idle_switches_idle_and_schedules_next_gap() {
        let (g, ip) = idle_gesture();
        let mut tracks = FakeTracks::with_animations(&["motion_A_001_idle", "motion_A_002_idle"]);
        let ctx = IdleContext {
            motion: MotionContext {
                gesture: &g,
                sitting_id: "standing",
                intensity: Some(&ip),
            },
            profile: None,
            skel_hash: "",
            time_scale: 1.2,
        };
        let mut motion = MotionController::new();
        let mut rng = SeqRandom::constant(0.9);
        let out = motion.reroll_idle(&mut tracks, "motion_A_001_idle", &ctx, &mut rng);
        let IdleReroll::Switched { name, mix } = out else {
            panic!("expected switch, got {out:?}");
        };
        assert_eq!(name, "motion_A_002_idle");
        assert!(mix > 0.0);
        assert!(matches!(
            &tracks.ops[0],
            TrackOp::Set { track: IDLE_TRACK, params, .. } if params.time_scale == Some(1.2)
        ));
        assert_eq!(motion.pose_type(), DEFAULT_POSE_TYPE);
        assert!((motion.idle_gap - (4.0 + 0.9 * 2.0)).abs() < 1e-6);
        assert!(!motion.tick_idle(5.0));
        assert!(motion.tick_idle(1.0));
    }

    #[test]
    fn reroll_idle_skips_while_one_shot_busy() {
        let (g, ip) = idle_gesture();
        let mut tracks = FakeTracks::with_animations(&["motion_A_001_idle"]);
        tracks.status.insert(
            ONE_SHOT_TRACK,
            TrackStatus {
                duration: 1.0,
                ..TrackStatus::default()
            },
        );
        let ctx = IdleContext {
            motion: MotionContext {
                gesture: &g,
                sitting_id: "",
                intensity: Some(&ip),
            },
            profile: None,
            skel_hash: "",
            time_scale: 1.0,
        };
        let out = MotionController::new().reroll_idle(
            &mut tracks,
            "x",
            &ctx,
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(out, IdleReroll::Skipped);
        assert_eq!(tracks.ops, Vec::new());
    }

    #[test]
    fn pose_types_fall_back_to_freehand() {
        let g = GestureData::default();
        let mut motion = MotionController::new();
        assert_eq!(
            motion.pose_types_of("unknown", &g, None),
            [DEFAULT_POSE_TYPE.to_owned()]
        );
        assert!(motion.shares_pose_type("a", "b", &g, None));
    }
}
