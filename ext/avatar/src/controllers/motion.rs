//! Gesture-table picking and multi-track additive motion layers (port of
//! `legacy/src/lib/avatar/engine/motion.ts` plus the gesture helpers and idle picking from
//! `avatar-engine.ts`: `intensityBand`, `tensionBand`, `tensionRate`, `sittingFromPosture`,
//! `animTimeScale`, `oneShots`, `rerollIdle`, and the first idle of `setEmotion`).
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

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use rusty_spine::{AnimationState, AnimationStateData, Physics, Skeleton, SkeletonData};

use super::distance_mix::{calc_mix_duration, calc_overlay_mix};
use super::{
    AnimationTracks, EntryParams, RandomSource, clamp, contains_ignore_ascii_case, is_track_busy,
    pick_anim, random_range, rate_smoothing, weighted,
};
use crate::types::{
    ArmInOutPartConfig, BasePose, DEFAULT_POSE_TYPE, DEFAULT_SITTING_ID, EmotionProfile,
    GestureData, IntensityProfile, MotionGroup, ProjectConfig, TensionProfile, nonzero_or,
    positive_or,
};

/// Idle base pose track.
pub const IDLE_TRACK: usize = 0;
/// One-shot gesture track.
pub const ONE_SHOT_TRACK: usize = 1;
/// Tap reaction (poke) track — sits above [`ADD_TRACKS`] so the initial jump/flinch impulse
/// is never overwritten by fading-out idle additives.
pub const POKE_TRACK: usize = 17;
/// All additive layer tracks.
pub const ADD_TRACKS: [usize; 6] = [8, 9, 11, 12, 13, 14];
/// Idles tried when no base pose matches.
const FALLBACK_IDLE: [&str; 6] = [
    "motion_A_001_idle",
    "motion_A_002_idle",
    "motion_A_005_idle",
    "motion_A_006_idle",
    "motion_A_024_idle",
    "motion_A_025_idle",
];
/// Standard standing base idles (`#1`–`#6`); `#7` (lean toward camera) is weighted by emotion.
const STANDING_STANDARD_IDLES: [&str; 6] = [
    "motion_A_001_idle",
    "motion_A_002_idle",
    "motion_A_003_idle",
    "motion_A_004_idle",
    "motion_A_005_idle",
    "motion_A_006_idle",
];

/// Emotion-specific weight for standing pose `#7` (`motion_A_007_idle`, leaning toward the
/// camera) relative to `1.0` each for `#1`–`#6` (total base weight `6.0`).
fn standing_lean_weight(emotion: &str) -> f32 {
    match emotion {
        "tease" | "cuddle" => 4.0,
        "happy" | "laughing" => 1.5,
        "neutral" | "shy" => 0.3,
        _ => 0.0,
    }
}

/// Standard sitting subtle head-shift idles (`#1`–`#7`).
const SITTING_SUBTLE_IDLES: [&str; 7] = [
    "motion_A_001_idle",
    "motion_A_002_idle",
    "motion_A_003_idle",
    "motion_A_004_idle",
    "motion_A_005_idle",
    "motion_A_006_idle",
    "motion_A_007_idle",
];

/// Curated emotion-weighted sitting base-pose pool (`_01` rigs): `(subtle_weight, expressive)`.
///
/// `subtle_weight` applies to each of [`SITTING_SUBTLE_IDLES`] (`#1`–`#7`). Leg-tilting poses
/// (`#29`, `#32`) are filtered out by the caller when `sitting_agura` is active.
fn sitting_emotion_weights(emotion: &str) -> (f32, &'static [(&'static str, f32)]) {
    match emotion {
        "happy" => (
            0.4,
            &[
                ("motion_A_008_idle", 3.0),
                ("motion_A_025_idle", 3.0),
                ("motion_A_022_idle", 2.0),
                ("motion_A_024_idle", 2.0),
                ("motion_A_009_idle", 1.0),
                ("motion_A_026_idle", 1.0),
            ],
        ),
        "laughing" => (
            0.0,
            &[
                ("motion_A_008_idle", 3.0),
                ("motion_A_025_idle", 3.0),
                ("motion_A_010_idle", 3.0),
                ("motion_A_009_idle", 1.0),
                ("motion_A_022_idle", 1.0),
                ("motion_A_024_idle", 1.0),
            ],
        ),
        "tease" => (
            0.0,
            &[
                ("motion_A_009_idle", 2.5),
                ("motion_A_022_idle", 2.5),
                ("motion_A_024_idle", 2.5),
                ("motion_A_026_idle", 2.5),
                ("motion_A_010_idle", 2.5),
                ("motion_A_029_idle", 1.0),
                ("motion_A_032_idle", 1.0),
            ],
        ),
        "cuddle" => (
            0.4,
            &[
                ("motion_A_009_idle", 3.0),
                ("motion_A_022_idle", 3.0),
                ("motion_A_024_idle", 3.0),
                ("motion_A_029_idle", 2.0),
                ("motion_A_032_idle", 2.0),
                ("motion_A_018_idle", 0.4),
            ],
        ),
        "shy" => (
            1.0,
            &[
                ("motion_A_018_idle", 2.5),
                ("motion_A_029_idle", 2.5),
                ("motion_A_032_idle", 2.5),
                ("motion_A_026_idle", 0.6),
            ],
        ),
        "sad" => (
            1.0,
            &[
                ("motion_A_018_idle", 2.0),
                ("motion_A_029_idle", 2.0),
                ("motion_A_032_idle", 2.0),
            ],
        ),
        "crying" => (
            1.5,
            &[
                ("motion_A_018_idle", 1.5),
                ("motion_A_029_idle", 0.6),
                ("motion_A_032_idle", 0.6),
            ],
        ),
        "angry" => (
            0.8,
            &[("motion_A_010_idle", 3.5), ("motion_A_018_idle", 1.5)],
        ),
        _ => (
            1.0,
            &[
                ("motion_A_018_idle", 1.2),
                ("motion_A_026_idle", 1.2),
                ("motion_A_025_idle", 0.5),
                ("motion_A_029_idle", 0.5),
                ("motion_A_032_idle", 0.5),
            ],
        ),
    }
}
/// Emotions accepted by `setEmotion`.
pub const EMOTIONS: [&str; 9] = [
    "neutral", "happy", "laughing", "tease", "shy", "cuddle", "sad", "crying", "angry",
];
/// Attitudes accepted by `setEmotion`.
pub const ATTITUDES: [&str; 3] = ["agree", "deny", "question"];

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
    let config = pc.and_then(|c| c.tension_config.as_ref());
    let default = positive_or(config.and_then(|t| t.default_decay_rate), 0.02);
    let rate = positive_or(
        config.and_then(|t| t.decay_rates.get(band).copied()),
        default,
    );
    clamp(rate, 0.002, 0.5)
}

/// Advances tension toward `target`; `rate` is per 60 Hz frame, as in legacy.
#[must_use]
pub fn step_tension(tension: f32, target: f32, rate: f32, dt: f32) -> f32 {
    tension + (target - tension) * rate_smoothing(dt, rate * 60.0)
}

/// Sitting id implied by a posture key.
#[must_use]
pub fn sitting_from_posture(posture: &str) -> &'static str {
    if contains_ignore_ascii_case(posture, "agura") {
        "sitting_agura"
    } else if contains_ignore_ascii_case(posture, "stand") {
        "standing"
    } else {
        DEFAULT_SITTING_ID
    }
}

/// Idle animation time scale: `baseAnimTimeScale` × non-`normal` intensity multiplier.
fn anim_time_scale(gesture: &GestureData, profile: Option<&EmotionProfile>, band: &str) -> f32 {
    let base = nonzero_or(profile.and_then(|p| p.base_anim_time_scale), 1.0);
    if band == "normal" {
        return base;
    }
    let multiplier = gesture
        .emotional_gesture
        .performance_config
        .as_ref()
        .and_then(|c| c.intensity_speed_multipliers.get(band).copied());
    base * positive_or(multiplier, 1.0)
}

/// Weighted one-shot gesture bound to `attitude` (legacy `oneShots`).
pub fn one_shot<'g>(
    profile: Option<&'g EmotionProfile>,
    attitude: &str,
    rng: &mut impl RandomSource,
) -> Option<&'g str> {
    let bindings = profile?.fixed_gesture_bindings_by_attitude.get(attitude)?;
    let candidates: Vec<_> = bindings
        .iter()
        .filter_map(|b| Some((non_empty(b.one_shot_animation.as_deref())?, b.weight?)))
        .filter(|(_, weight)| *weight > 0.0)
        .collect();
    weighted(&candidates, |(_, weight)| *weight, rng).map(|(name, _)| *name)
}

/// Plays `anim` once on [`ONE_SHOT_TRACK`], then fades back to the idle.
pub fn play_one_shot<T: AnimationTracks + ?Sized>(
    tracks: &mut T,
    anim: &str,
    profile: Option<&EmotionProfile>,
    pc: Option<&ProjectConfig>,
) {
    let enter = EntryParams::mix(calc_overlay_mix(profile));
    let exit = positive_or(pc.and_then(|c| c.tap_reaction_exit_mix), 0.3);
    tracks.set_animation(ONE_SHOT_TRACK, anim, false, enter);
    tracks.add_empty_animation(ONE_SHOT_TRACK, exit, 0.0);
}

// ---------------------------------------------------------------------------
// motion.ts free functions
// ---------------------------------------------------------------------------

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

/// Body region an additive motion group occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OccupancyKind {
    Arm,
    Torso,
    /// Both legs; excludes `LegL` and `LegR`.
    Leg,
    LegL,
    LegR,
}

impl OccupancyKind {
    /// Every layer in sync order (`Leg` before the single legs it excludes).
    const ALL: [Self; 5] = [Self::Arm, Self::Torso, Self::Leg, Self::LegL, Self::LegR];

    /// Primary and secondary Spine tracks (legacy `getLayerTracks`).
    fn tracks(self) -> (usize, Option<usize>) {
        match self {
            Self::Arm => (8, Some(9)),
            Self::Torso => (11, Some(12)),
            Self::Leg => (13, Some(14)),
            Self::LegL => (13, None),
            Self::LegR => (14, None),
        }
    }

    fn is_single_leg(self) -> bool {
        matches!(self, Self::LegL | Self::LegR)
    }

    fn is_leg(self) -> bool {
        self == Self::Leg || self.is_single_leg()
    }
}

/// Classifies a group by its `OccupancyLetters` (legacy `getOccupancyKind`).
fn occupancy_kind(group: &MotionGroup) -> Option<OccupancyKind> {
    let letters: String = group
        .occupancy_letters
        .as_deref()?
        .chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_uppercase())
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

/// `value` is in the comma-separated `list`, or the list is missing or blank.
fn csv_allows(list: Option<&str>, value: &str) -> bool {
    let mut items = list
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    items.peek().is_none() || items.any(|s| s == value)
}

/// Group applies to this sitting id and idle (legacy `_groupApplies`).
fn group_applies(group: &MotionGroup, idle_name: &str, sitting_id: &str) -> bool {
    csv_allows(group.applicable_sitting_ids.as_deref(), sitting_id)
        && csv_allows(group.applicable_pose_ids.as_deref(), idle_name)
}

/// Group weights for `pose_type`, else the untyped (`""`) entry; `None` when empty.
fn pose_type_weights<'a>(
    by_type: &'a HashMap<String, HashMap<String, f32>>,
    pose_type: &str,
) -> Option<&'a HashMap<String, f32>> {
    by_type
        .get(pose_type)
        .or_else(|| by_type.get(""))
        .filter(|weights| !weights.is_empty())
}

fn anim_names(group: &MotionGroup) -> [&str; 2] {
    [&group.anim_name_1, &group.anim_name_2].map(|name| name.as_deref().unwrap_or(""))
}

/// Weighted next pose type from `PoseTypeSets` (legacy `pickPoseType`).
fn pick_pose_type<'a>(
    prev: &'a str,
    gesture: &'a GestureData,
    rng: &mut impl RandomSource,
) -> &'a str {
    let candidates: Vec<_> = gesture
        .emotional_gesture
        .pose_type_sets
        .iter()
        .filter(|s| s.previous_id == prev)
        .collect();
    weighted(&candidates, |s| s.weight.unwrap_or(0.0), rng)
        .and_then(|s| non_empty(Some(&s.new_id)))
        .unwrap_or(prev)
}

fn arm_config(pc: &ProjectConfig) -> Option<&ArmInOutPartConfig> {
    pc.arm_in_out_part_config.as_ref()
}

/// Crossfade between two arm groups from their rank distance (legacy `_rankBlend`).
fn rank_blend(prev: Option<&MotionGroup>, next: &MotionGroup, pc: &ProjectConfig) -> f32 {
    let ranked = arm_config(pc).and_then(|c| Some((c, c.by_group_id.get(&next.group_id)?)));
    let Some((cfg, to)) = ranked else {
        return positive_or(next.blend_time, 0.6);
    };
    let from = prev.and_then(|g| cfg.by_group_id.get(&g.group_id));
    let position = |rank: Option<f32>| {
        rank.and_then(|r| cfg.rank_positions.get(&r.to_string()).copied())
            .unwrap_or(0.0)
    };
    let left = position(to.left) - position(from.and_then(|r| r.left));
    let right = position(to.right) - position(from.and_then(|r| r.right));
    let distance = left.abs().max(right.abs());

    let lo = positive_or(cfg.min_seconds, 0.4);
    let hi = cfg.max_seconds.filter(|v| *v > lo).unwrap_or(1.0);
    let reference = positive_or(cfg.pair_start_delay_reference_distance, 0.35);
    lo + (distance / reference).min(1.0) * (hi - lo)
}

/// Random start delay for a layer's secondary track (legacy `_pairDelay`).
fn pair_delay(pc: &ProjectConfig, rng: &mut impl RandomSource) -> f32 {
    let cfg = arm_config(pc);
    let lo = positive_or(cfg.and_then(|c| c.pair_start_delay_min_seconds), 0.2);
    let hi = cfg
        .and_then(|c| c.pair_start_delay_max_seconds)
        .filter(|v| *v > lo)
        .unwrap_or(lo + 0.15);
    random_range(lo, hi, rng)
}

/// `_in_`/`_out_` routing clip for an additive (legacy `_ioClip`).
fn io_clip<T: AnimationTracks + ?Sized>(
    tracks: &T,
    active_name: Option<&str>,
    phase: &str,
    pc: &ProjectConfig,
) -> Option<String> {
    let active = non_empty(active_name)?;
    let base = active.strip_suffix("_active").unwrap_or(active);
    let configured = arm_config(pc)
        .and_then(|c| non_empty(c.same_part_detour_direction.as_deref()))
        .or(non_empty(pc.same_part_detour_direction.as_deref()));
    configured
        .into_iter()
        .chain(["up", "down"])
        .find_map(|direction| {
            let candidate = format!("{base}_{phase}_{direction}");
            pick_anim(tracks, Some(&candidate)).map(Cow::into_owned)
        })
}

/// Additive track queue request (legacy `_queueAddTrack` arguments).
#[derive(Debug, Clone, Copy)]
struct AddTrackRequest<'a> {
    track: usize,
    /// Looping additive to settle on.
    active: Option<&'a str>,
    /// Entry alpha (`<= 0`/missing → 1).
    alpha: Option<f32>,
    /// Entry speed (`<= 0`/missing → 1).
    speed: Option<f32>,
    /// Crossfade seconds (`<= 0` → 0.6).
    blend: f32,
    /// Additive being replaced (routes through its `_out_` clip).
    leaving: Option<&'a str>,
    /// Seconds to let a live current entry keep playing first.
    start_delay: f32,
}

/// Queues an additive layer change with `_out_` → `_in_` → active routing (legacy
/// `_queueAddTrack`).
fn queue_add_track<T: AnimationTracks + ?Sized>(
    tracks: &mut T,
    req: &AddTrackRequest<'_>,
    pc: &ProjectConfig,
) {
    let track = req.track;
    let mix = positive_or(Some(req.blend), 0.6);
    let params = EntryParams {
        mix_duration: Some(mix),
        alpha: Some(positive_or(req.alpha, 1.0)),
        time_scale: Some(positive_or(req.speed, 1.0)),
    };

    let route = pc.enable_arm_in_out_routing != Some(false);
    let clip = |name, phase| route.then(|| io_clip(&*tracks, name, phase, pc)).flatten();
    let out = clip(req.leaving, "out");
    let inn = clip(req.active, "in");
    let active = pick_anim(&*tracks, req.active);
    // An `_in_` clip whose active additive is missing keeps holding its last frame.
    let fade_out = active.is_none() && (out.is_some() || inn.is_none());

    // The first entry replaces the current one, unless that one should linger.
    let hold = req.start_delay > 0.0 && tracks.current(track).is_some_and(|s| s.is_live());
    if hold {
        tracks.end_current_after(track, req.start_delay);
    }
    let mut replace = !hold;
    let clips = [
        (out.as_deref(), false),
        (inn.as_deref(), false),
        (active.as_deref(), true),
    ];
    for (name, looping) in clips {
        let Some(name) = name else { continue };
        if std::mem::take(&mut replace) {
            tracks.set_animation(track, name, looping, params);
        } else {
            tracks.add_animation(track, name, looping, 0.0, params);
        }
    }
    if fade_out && replace {
        tracks.set_empty_animation(track, mix);
    } else if fade_out {
        tracks.add_empty_animation(track, mix, 0.0);
    }
}

/// Applies (or clears) a motion group on its layer tracks (legacy `applyLayer`).
fn apply_layer<T: AnimationTracks + ?Sized>(
    kind: OccupancyKind,
    group: Option<&MotionGroup>,
    prev: Option<&MotionGroup>,
    immediate: bool,
    tracks: &mut T,
    pc: &ProjectConfig,
    rng: &mut impl RandomSource,
) {
    let (primary, secondary) = kind.tracks();
    let Some(group) = group else {
        let mix = if immediate { 0.0 } else { 0.45 };
        for track in std::iter::once(primary).chain(secondary) {
            tracks.set_empty_animation(track, mix);
        }
        return;
    };
    if !immediate && prev.is_some_and(|p| anim_names(p) == anim_names(group)) {
        return;
    }
    let leaving = prev.filter(|p| p.group_id != group.group_id);
    let blend = if immediate {
        0.0
    } else {
        rank_blend(prev, group, pc)
    };
    let first = AddTrackRequest {
        track: primary,
        active: group.anim_name_1.as_deref(),
        alpha: group.alpha_1,
        speed: group.speed_1,
        blend,
        leaving: leaving.and_then(|p| non_empty(p.anim_name_1.as_deref())),
        start_delay: 0.0,
    };
    queue_add_track(tracks, &first, pc);

    let Some(secondary) = secondary else { return };
    let Some(anim_2) = non_empty(group.anim_name_2.as_deref()) else {
        tracks.set_empty_animation(secondary, blend);
        return;
    };
    let second = AddTrackRequest {
        track: secondary,
        active: Some(anim_2),
        alpha: group.alpha_2.filter(|a| *a != 0.0).or(group.alpha_1),
        speed: group.speed_2.filter(|s| *s != 0.0).or(group.speed_1),
        blend,
        leaving: leaving.and_then(|p| non_empty(p.anim_name_2.as_deref())),
        start_delay: if immediate { 0.0 } else { pair_delay(pc, rng) },
    };
    queue_add_track(tracks, &second, pc);
}

/// Legacy `pokeUnmuteReady`: additives may return once no one-shot/poke is busy, or once
/// the poke's fade to `<empty>` is 60% complete.
pub fn poke_unmute_ready<T: AnimationTracks + ?Sized>(tracks: &T) -> bool {
    if !is_track_busy(tracks, ONE_SHOT_TRACK) && !is_track_busy(tracks, POKE_TRACK) {
        return true;
    }
    tracks.current(POKE_TRACK).is_some_and(|poke| {
        let duration = nonzero_or(Some(poke.mix_duration), 0.3).max(1e-6);
        poke.is_empty && poke.mixing_from_live && poke.mix_time / duration >= 0.6
    })
}

/// Exit crossfade from a tap pose's peak displacement (`base + maxD / 1400`, capped).
fn exit_mix_from_displacement(base: f32, max_displacement: f32) -> f32 {
    clamp(base + max_displacement / 1400.0, base, 0.65)
}

/// Largest bone world displacement between the reference idle and the end pose of
/// `anim_name` layered on track 1 (simulated on a scratch skeleton).
fn max_bone_displacement(
    data: &Arc<SkeletonData>,
    anim_name: &str,
    anim_duration: f32,
) -> Option<f32> {
    let mut skeleton = Skeleton::new(Arc::clone(data));
    let mut state_data = AnimationStateData::new(Arc::clone(data));
    state_data.set_default_mix(0.0);
    let mut state = AnimationState::new(Arc::new(state_data));
    let idle = pick_anim(&state, Some(FALLBACK_IDLE[0]))
        .map(Cow::into_owned)
        .or_else(|| data.animations().next().map(|a| a.name().to_owned()))?;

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

/// Gesture tables and rig state that drive idle and additive picking.
#[derive(Debug, Clone, Copy)]
pub struct MotionContext<'a> {
    gesture: &'a GestureData,
    /// Active emotion name (empty when testing raw gesture tables without emotion weighting).
    emotion: &'a str,
    /// Active emotion profile.
    pub profile: Option<&'a EmotionProfile>,
    /// Active intensity tables.
    pub intensity: Option<&'a IntensityProfile>,
    /// Active tension tables (for torso/waist additive weights).
    pub tension: Option<&'a TensionProfile>,
    sitting_id: &'a str,
    /// Idle time scale (legacy `animTimeScale`).
    pub time_scale: f32,
}

impl<'a> MotionContext<'a> {
    /// Resolves the tables for `emotion` at intensity `band` and tension `t_band`.
    #[must_use]
    pub fn new(
        gesture: &'a GestureData,
        emotion: &'a str,
        band: &str,
        t_band: &str,
        sitting_id: &'a str,
    ) -> Self {
        let profile = gesture.profile(emotion);
        Self {
            gesture,
            emotion,
            profile,
            intensity: profile.and_then(|p| p.intensity(band)),
            tension: profile.and_then(|p| p.tension(t_band)),
            sitting_id,
            time_scale: anim_time_scale(gesture, profile, band),
        }
    }

    /// Whether `pose` is allowed under the current sitting id.
    fn sitting_allows(&self, pose: &BasePose) -> bool {
        let sits = &pose.applicable_sitting_ids;
        sits.is_empty() || sits.iter().any(|s| s == self.sitting_id)
    }

    /// Whether `idle` is allowed under the current sitting id (unlisted idles always are).
    fn idle_applies(&self, idle: &str) -> bool {
        self.intensity
            .and_then(|ip| ip.base_poses.iter().find(|p| p.id == idle))
            .is_none_or(|pose| self.sitting_allows(pose))
    }

    fn groups(&self) -> &'a [MotionGroup] {
        &self.gesture.emotional_gesture.motion_groups
    }

    /// Pose types listed for an idle under any emotion and intensity.
    ///
    /// Most base poses only carry their types in some of the tables.
    fn listed_pose_types(&self, idle: &str) -> Option<&'a [String]> {
        self.gesture
            .emotional_gesture
            .emotion_profiles
            .values()
            .flat_map(|profile| profile.intensity_profiles.values())
            .flat_map(|intensity| &intensity.base_poses)
            .find(|pose| !pose.pose_type_ids.is_empty() && pose.id == idle)
            .map(|pose| pose.pose_type_ids.as_slice())
    }

    /// Pose types of an idle, freehand when unlisted (legacy `poseTypesOf`).
    fn pose_types(&self, idle: &str) -> Vec<&'a str> {
        self.listed_pose_types(idle).map_or_else(
            || vec![DEFAULT_POSE_TYPE],
            |types| types.iter().map(String::as_str).collect(),
        )
    }

    /// Weighted idles for a pose type, falling back to freehand then [`FALLBACK_IDLE`]
    /// (legacy `idlesForType`).
    ///
    /// On bundled Ryza rigs (detected by their `motion_A_*_idle` clip sets), applies
    /// emotion-specific base-pose weights so posture reflects the active emotion while
    /// leaving custom `.crf` rigs on their own `_gesture.json` tables.
    fn idles_for_type<T: AnimationTracks + ?Sized>(
        &self,
        tracks: &T,
        pose_type: &str,
    ) -> Vec<(Cow<'a, str>, f32)> {
        if let Some(weighted_pool) = self.emotion_idle_pool(tracks) {
            return weighted_pool;
        }
        let typed: Vec<_> = self
            .intensity
            .map_or(&[][..], |ip| ip.base_poses.as_slice())
            .iter()
            .filter(|pose| self.sitting_allows(pose))
            .filter(|pose| {
                let types = if pose.pose_type_ids.is_empty() {
                    self.listed_pose_types(&pose.id).unwrap_or_default()
                } else {
                    &pose.pose_type_ids
                };
                types.iter().any(|t| t == pose_type)
            })
            .filter_map(|pose| {
                let name = pick_anim(tracks, Some(&pose.id))?;
                Some((name, positive_or(pose.weight, 1.0)))
            })
            .collect();
        if !typed.is_empty() {
            return typed;
        }
        if pose_type != DEFAULT_POSE_TYPE {
            return self.idles_for_type(tracks, DEFAULT_POSE_TYPE);
        }
        FALLBACK_IDLE
            .into_iter()
            .filter_map(|name| Some((pick_anim(tracks, Some(name))?, 1.0)))
            .collect()
    }

    /// Emotion-aware base-pose pool for bundled Ryza sitting (`_01`) and standing (`_99`)
    /// rigs. Returns `None` when `emotion` is unset or the rig does not match either clip set.
    fn emotion_idle_pool<T: AnimationTracks + ?Sized>(
        &self,
        tracks: &T,
    ) -> Option<Vec<(Cow<'a, str>, f32)>> {
        if self.emotion.is_empty() {
            return None;
        }
        let has_sitting = tracks.has_animation("motion_A_008_idle");
        if has_sitting {
            let allow_leg_tilts = self.sitting_id != "sitting_agura";
            let (subtle_weight, expressive) = sitting_emotion_weights(self.emotion);
            let mut pool = Vec::with_capacity(SITTING_SUBTLE_IDLES.len() + expressive.len());
            if subtle_weight > 0.0 {
                for name in SITTING_SUBTLE_IDLES {
                    if let Some(anim) = pick_anim(tracks, Some(name)) {
                        pool.push((anim, subtle_weight));
                    }
                }
            }
            for &(name, weight) in expressive {
                if weight > 0.0
                    && (allow_leg_tilts
                        || (name != "motion_A_029_idle" && name != "motion_A_032_idle"))
                    && let Some(anim) = pick_anim(tracks, Some(name))
                {
                    pool.push((anim, weight));
                }
            }
            return (!pool.is_empty()).then_some(pool);
        }
        if tracks.has_animation("motion_A_007_idle") {
            let lean_weight = standing_lean_weight(self.emotion);
            let mut pool = Vec::with_capacity(7);
            for name in STANDING_STANDARD_IDLES {
                if let Some(anim) = pick_anim(tracks, Some(name)) {
                    pool.push((anim, 1.0));
                }
            }
            if lean_weight > 0.0
                && let Some(anim) = pick_anim(tracks, Some("motion_A_007_idle"))
            {
                pool.push((anim, lean_weight));
            }
            return (!pool.is_empty()).then_some(pool);
        }
        None
    }

    /// The posture's rest arm group (`idleGroupIds`).
    fn rest_arm_group(&self) -> Option<&'a str> {
        let ids = arm_config(&self.gesture.project_config)?
            .idle_group_ids
            .as_ref()?;
        non_empty(ids.by_posture.get(self.sitting_id).map(String::as_str))
            .or(non_empty(ids.default.as_deref()))
    }

    /// Picks a motion group for a layer (legacy `pickLayerGroup`); returns its index.
    fn pick_layer_group<T: AnimationTracks + ?Sized>(
        &self,
        kind: OccupancyKind,
        idle_name: &str,
        pose_type: &str,
        prefer_rest: bool,
        tracks: &T,
        rng: &mut impl RandomSource,
    ) -> Option<usize> {
        let playable: Vec<(usize, &MotionGroup)> = self
            .groups()
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                occupancy_kind(g) == Some(kind)
                    && anim_names(g)
                        .into_iter()
                        .any(|name| pick_anim(tracks, Some(name)).is_some())
            })
            .collect();
        let mut pick = |weight_of: &dyn Fn(&MotionGroup) -> f32| {
            let candidates: Vec<(usize, f32)> = playable
                .iter()
                .filter(|(_, g)| group_applies(g, idle_name, self.sitting_id))
                .map(|(i, g)| (*i, weight_of(g) * nonzero_or(g.variant_weight, 1.0)))
                .filter(|(_, weight)| *weight > 0.0)
                .collect();
            weighted(&candidates, |(_, weight)| *weight, rng).map(|(i, _)| *i)
        };

        let rest = self.rest_arm_group().filter(|_| kind == OccupancyKind::Arm);
        let is_rest = |g: &MotionGroup| rest == Some(g.group_id.as_str());
        if prefer_rest && let Some(i) = pick(&|g| if is_rest(g) { 1.0 } else { 0.0 }) {
            return Some(i);
        }

        let by_pose_type = self
            .intensity
            .and_then(|ip| pose_type_weights(&ip.arm_group_weights_by_pose_type, pose_type));
        let weights = match kind {
            OccupancyKind::Torso => self
                .tension
                .and_then(|tp| {
                    pose_type_weights(&tp.torso_waist_group_weights_by_pose_type, pose_type)
                        .or(Some(&tp.torso_waist_group_weights).filter(|w| !w.is_empty()))
                })
                .or(by_pose_type),
            _ => by_pose_type.or_else(|| self.intensity.map(|ip| &ip.arm_group_weights)),
        };
        pick(&|g| {
            let weight = if kind == OccupancyKind::Leg {
                g.group_weight
            } else {
                weights.and_then(|w| w.get(&g.group_id).copied())
            };
            weight.unwrap_or(0.0)
        })
        .or_else(|| {
            let (i, _) = playable.iter().find(|(_, g)| is_rest(g))?;
            Some(*i)
        })
    }
}

/// How [`MotionController::sync_additives`] treats the current layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    /// Snap to new picks, preferring the posture's rest arm group (first idle).
    Start,
    /// Crossfade to new picks.
    Repick,
    /// Only replace groups that no longer apply.
    Keep,
}

/// Which additive layers are silenced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mute {
    /// Every layer plays.
    #[default]
    Off,
    /// A base pose is pinned: only a pinned gesture and the cross-legged legs play.
    Pose,
    /// A full-body tap reaction plays: no layer does.
    All,
}

/// Additive layer selections, mute state, idle cycling, and caches.
#[derive(Debug, Clone)]
pub struct MotionController {
    /// Motion group index per [`OccupancyKind`].
    layers: [Option<usize>; 5],
    /// Manually pinned additive gesture (`StudioDock` Gesture tab).
    pinned_layer: Option<(OccupancyKind, usize)>,
    mute: Mute,
    /// The leg layer is what crosses her legs, so a pinned pose keeps it.
    keep_legs: bool,
    exit_mix_cache: HashMap<String, f32>,
    pose_type: String,
    idle_timer: f32,
    idle_gap: f32,
}

impl Default for MotionController {
    fn default() -> Self {
        Self {
            layers: [None; 5],
            pinned_layer: None,
            mute: Mute::Off,
            keep_legs: false,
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

    /// Which additive layers are silenced now.
    #[must_use]
    pub fn mute(&self) -> Mute {
        self.mute
    }

    /// Current pose type.
    #[must_use]
    pub fn pose_type(&self) -> &str {
        &self.pose_type
    }

    /// Sets the pose type; empty lets the next idle decide.
    pub fn set_pose_type(&mut self, pose_type: &str) {
        pose_type.clone_into(&mut self.pose_type);
    }

    /// Advances the idle reroll timer; `true` when a reroll is due.
    pub fn tick_idle(&mut self, dt: f32) -> bool {
        self.idle_timer += dt;
        self.idle_timer > self.idle_gap
    }

    /// Rolls the seconds between idle rerolls from the active intensity.
    pub fn roll_idle_gap(
        &mut self,
        intensity: Option<&IntensityProfile>,
        rng: &mut impl RandomSource,
    ) {
        let min = nonzero_or(intensity.and_then(|i| i.pose_reroll_interval_min), 5.0);
        let max = nonzero_or(intensity.and_then(|i| i.pose_reroll_interval_max), 8.0);
        self.idle_gap = random_range(min, max.max(min), rng);
    }

    /// The set pose type, else the first one `idle` belongs to.
    fn pose_type_or_of<'a>(&'a self, idle: &str, ctx: &MotionContext<'a>) -> &'a str {
        if self.pose_type.is_empty() {
            ctx.pose_types(idle)[0]
        } else {
            &self.pose_type
        }
    }

    /// Whether `kind` plays under `mute`.
    fn plays(&self, kind: OccupancyKind, mute: Mute) -> bool {
        match mute {
            Mute::Off => true,
            Mute::Pose => {
                self.pinned_layer.is_some_and(|(k, _)| k == kind)
                    || (self.keep_legs && kind.is_leg())
            }
            Mute::All => false,
        }
    }

    /// Fades out the layers `mute` silences and restores the ones it lets back in (legacy
    /// `muteAdditives`).
    ///
    /// Only pins change layers while muted, so the layers are their own snapshot.
    pub fn mute_additives<T: AnimationTracks + ?Sized>(
        &mut self,
        mute: Mute,
        tracks: &mut T,
        gesture: &GestureData,
        rng: &mut impl RandomSource,
    ) {
        let before = std::mem::replace(&mut self.mute, mute);
        let groups = &gesture.emotional_gesture.motion_groups;
        for kind in OccupancyKind::ALL {
            match (self.plays(kind, before), self.plays(kind, mute)) {
                // `Leg` covers the single legs' tracks.
                (true, false) if !kind.is_single_leg() => {
                    let (primary, secondary) = kind.tracks();
                    for track in std::iter::once(primary).chain(secondary) {
                        tracks.set_empty_animation(track, 0.08);
                    }
                }
                (false, true) => {
                    let group = self.layers[kind as usize].and_then(|i| groups.get(i));
                    if group.is_some() {
                        let pc = &gesture.project_config;
                        apply_layer(kind, group, None, false, tracks, pc, rng);
                    }
                }
                _ => {}
            }
        }
    }

    /// Re-picks the additive layers for an idle (legacy `syncAdditives`).
    pub fn sync_additives<T: AnimationTracks + ?Sized>(
        &mut self,
        idle: &str,
        mode: SyncMode,
        tracks: &mut T,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        if self.mute != Mute::Off {
            return;
        }
        let groups = ctx.groups();
        let pose_type = self.pose_type_or_of(idle, ctx).to_owned();
        let start = mode == SyncMode::Start;
        for kind in OccupancyKind::ALL {
            if self.pinned_layer.is_some_and(|(k, _)| k == kind) {
                continue;
            }
            if kind.is_single_leg() && self.layers[OccupancyKind::Leg as usize].is_some() {
                self.layers[kind as usize] = None;
                continue;
            }
            let current = self.layers[kind as usize];
            let current_group = current.and_then(|i| groups.get(i));
            if mode == SyncMode::Keep
                && current_group.is_some_and(|g| group_applies(g, idle, ctx.sitting_id))
            {
                continue;
            }
            let pick = ctx.pick_layer_group(kind, idle, &pose_type, start, &*tracks, rng);
            if pick != current || start {
                let group = pick.and_then(|i| groups.get(i));
                let pc = &ctx.gesture.project_config;
                apply_layer(kind, group, current_group, start, tracks, pc, rng);
                self.layers[kind as usize] = pick;
            }
        }
    }

    /// Exit crossfade for a tap reaction, cached per animation (legacy `pokeExitMix`).
    pub fn poke_exit_mix(
        &mut self,
        anim_name: &str,
        pc: &ProjectConfig,
        data: &Arc<SkeletonData>,
    ) -> f32 {
        if let Some(cached) = self.exit_mix_cache.get(anim_name) {
            return *cached;
        }
        let base = positive_or(pc.tap_reaction_exit_mix, 0.3);
        let mix = data
            .find_animation(anim_name)
            .map(|a| a.duration())
            .filter(|duration| *duration > 0.0)
            .and_then(|duration| max_bone_displacement(data, anim_name, duration))
            .map_or(base, |max_d| exit_mix_from_displacement(base, max_d));
        self.exit_mix_cache.insert(anim_name.to_owned(), mix);
        mix
    }

    /// Snaps to a first idle of the current pose type (legacy `setEmotion` while no idle
    /// plays).
    pub fn start_idle<T: AnimationTracks + ?Sized>(
        &mut self,
        tracks: &mut T,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        let pose_type = non_empty(Some(&self.pose_type)).unwrap_or(DEFAULT_POSE_TYPE);
        let idles = ctx.idles_for_type(&*tracks, pose_type);
        let Some((name, _)) = weighted(&idles, |(_, weight)| *weight, rng) else {
            return;
        };
        self.set_pose_type(ctx.pose_types(name)[0]);
        self.play_idle(name, 0.0, SyncMode::Start, tracks, ctx, rng);
    }

    /// Picks and crossfades to the next idle base pose (legacy `rerollIdle`).
    ///
    /// Returns `false` when nothing was picked: track 0 is mid-crossfade, a one-shot or poke
    /// is busy, or no idle resolves. Otherwise the caller re-applies the resting face.
    pub fn reroll_idle<T: AnimationTracks + ?Sized>(
        &mut self,
        tracks: &mut T,
        current_idle: &str,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) -> bool {
        if tracks.current(IDLE_TRACK).is_some_and(|s| s.mixing_from)
            || is_track_busy(tracks, ONE_SHOT_TRACK)
            || is_track_busy(tracks, POKE_TRACK)
        {
            return false;
        }
        self.idle_timer = 0.0;
        let prev_type = self.pose_type_or_of(current_idle, ctx).to_owned();
        let next_type = pick_pose_type(&prev_type, ctx.gesture, rng);
        let idles = ctx.idles_for_type(&*tracks, next_type);
        let Some((name, _)) = weighted(&idles, |(_, weight)| *weight, rng) else {
            return false;
        };
        self.roll_idle_gap(ctx.intensity, rng);
        // The emotion pool ignores the rolled type: arm weights must follow the idle's own.
        let types = ctx.pose_types(name);
        let next_type = if types.contains(&next_type) {
            next_type
        } else {
            types[0]
        };
        self.set_pose_type(next_type);

        let mode = if next_type == prev_type {
            SyncMode::Keep
        } else {
            SyncMode::Repick
        };
        if current_idle == name {
            if mode == SyncMode::Repick {
                self.sync_additives(name, mode, tracks, ctx, rng);
            }
            return true;
        }
        self.crossfade_idle(current_idle, name, mode, tracks, ctx, rng);
        true
    }

    /// Crossfades track 0 to an explicit base idle `target` and mutes additive layers
    /// ([`Mute::Pose`]) so the pinned pose is shown cleanly without arm/torso overrides.
    pub fn pin_idle<T: AnimationTracks + ?Sized>(
        &mut self,
        tracks: &mut T,
        current_idle: &str,
        target: &str,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        self.keep_legs = ctx.sitting_id == "sitting_agura";
        if self.mute == Mute::Off {
            self.mute_additives(Mute::Pose, tracks, ctx.gesture, rng);
        }
        if current_idle == target {
            return;
        }
        let mix = if current_idle.is_empty() {
            0.0
        } else {
            let shares_pose_type = || {
                let to = ctx.pose_types(target);
                ctx.pose_types(current_idle).iter().any(|t| to.contains(t))
            };
            calc_mix_duration(
                current_idle,
                target,
                ctx.profile,
                ctx.gesture.mix_poses(),
                &ctx.gesture.project_config,
                shares_pose_type,
                rng,
            )
        };
        let params = EntryParams {
            mix_duration: Some(mix),
            time_scale: Some(ctx.time_scale),
            alpha: None,
        };
        tracks.set_animation(IDLE_TRACK, target, true, params);
    }

    /// Pins a specific additive `MotionGroup` (`group_id`) on its occupancy layer, or clears
    /// the pin when `group_id` is `None`. Returns `false` when `group_id` is not found in
    /// `gesture`.
    pub fn pin_gesture<T: AnimationTracks + ?Sized>(
        &mut self,
        group_id: Option<&str>,
        tracks: &mut T,
        gesture: &GestureData,
        rng: &mut impl RandomSource,
    ) -> bool {
        let groups = &gesture.emotional_gesture.motion_groups;
        let pc = &gesture.project_config;
        let Some(id) = group_id else {
            if let Some((prev_kind, prev_idx)) = self.pinned_layer.take() {
                let prev_group = groups.get(prev_idx);
                if self.mute != Mute::Off {
                    apply_layer(prev_kind, None, prev_group, false, tracks, pc, rng);
                    self.layers[prev_kind as usize] = None;
                }
            }
            return true;
        };
        let Some((idx, group, kind)) = groups
            .iter()
            .enumerate()
            .find_map(|(i, g)| (g.group_id == id).then(|| occupancy_kind(g).map(|k| (i, g, k)))?)
        else {
            return false;
        };
        if let Some((prev_kind, prev_idx)) = self.pinned_layer
            && prev_kind != kind
        {
            apply_layer(
                prev_kind,
                None,
                groups.get(prev_idx),
                false,
                tracks,
                pc,
                rng,
            );
            self.layers[prev_kind as usize] = None;
        }
        let current_group = self.layers[kind as usize].and_then(|i| groups.get(i));
        let force_restart = self.pinned_layer != Some((kind, idx));
        self.layers[kind as usize] = Some(idx);
        self.pinned_layer = Some((kind, idx));
        // During a tap reaction the pin waits for the unmute.
        if self.plays(kind, self.mute) {
            apply_layer(
                kind,
                Some(group),
                current_group,
                force_restart,
                tracks,
                pc,
                rng,
            );
        }
        true
    }

    /// Applies a live sitting-style change (`sitting_normal` ↔ `sitting_agura`) without
    /// reloading the rig: swaps away from any incompatible base pose and repicks all
    /// additive layers so mandatory leg/arm groups engage immediately.
    pub fn switch_sitting<T: AnimationTracks + ?Sized>(
        &mut self,
        tracks: &mut T,
        current_idle: &str,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        if current_idle.is_empty() {
            self.start_idle(tracks, ctx, rng);
            return;
        }
        if !ctx.idle_applies(current_idle) {
            let pose_type = non_empty(Some(&self.pose_type)).unwrap_or(DEFAULT_POSE_TYPE);
            let idles = ctx.idles_for_type(&*tracks, pose_type);
            if let Some((name, _)) = weighted(&idles, |(_, weight)| *weight, rng) {
                self.set_pose_type(ctx.pose_types(name)[0]);
                self.crossfade_idle(current_idle, name, SyncMode::Repick, tracks, ctx, rng);
                return;
            }
        }
        self.sync_additives(current_idle, SyncMode::Repick, tracks, ctx, rng);
    }

    /// Plays idle `to` over `from` with the rig's crossfade between them.
    fn crossfade_idle<T: AnimationTracks + ?Sized>(
        &mut self,
        from: &str,
        to: &str,
        mode: SyncMode,
        tracks: &mut T,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        let shares_pose_type = || {
            let to = ctx.pose_types(to);
            ctx.pose_types(from).iter().any(|t| to.contains(t))
        };
        let mix = calc_mix_duration(
            from,
            to,
            ctx.profile,
            ctx.gesture.mix_poses(),
            &ctx.gesture.project_config,
            shares_pose_type,
            rng,
        );
        self.play_idle(to, mix, mode, tracks, ctx, rng);
    }

    fn play_idle<T: AnimationTracks + ?Sized>(
        &mut self,
        name: &str,
        mix: f32,
        mode: SyncMode,
        tracks: &mut T,
        ctx: &MotionContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        let params = EntryParams {
            mix_duration: Some(mix),
            time_scale: Some(ctx.time_scale),
            alpha: None,
        };
        tracks.set_animation(IDLE_TRACK, name, true, params);
        self.sync_additives(name, mode, tracks, ctx, rng);
    }
}

#[cfg(test)]
mod tests;
