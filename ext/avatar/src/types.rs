//! Strongly-typed `_gesture.json`, `posture_camera.json`, and scene-config schemas plus the
//! small avatar domain enums (`HitZone`, `MaxFps`, `BlinkMode`).
//!
//! Ported from `legacy/src/lib/avatar/engine/types.ts`. Every numeric field is parsed
//! leniently ([`loose_f32`]): bundled gesture files store `MotionGroups` numbers as strings
//! (`"1.00"`, `""`), and legacy read every number through `Number(x)` coercion.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer};

/// Default posture-type id used whenever a pose has no explicit type (legacy literal).
pub const DEFAULT_POSE_TYPE: &str = "posetype_01_freehand";
/// Default sitting id (legacy `sittingId || 'sitting_normal'`).
pub const DEFAULT_SITTING_ID: &str = "sitting_normal";

// ---------------------------------------------------------------------------
// Lenient number parsing
// ---------------------------------------------------------------------------

fn value_to_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn value_to_f32(value: &serde_json::Value) -> Option<f32> {
    let raw = value_to_f64(value)?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "gesture numbers are small config values; f32 precision matches the runtime"
    )]
    let narrowed = raw as f32;
    narrowed.is_finite().then_some(narrowed)
}

/// Deserializes a number, numeric string, or anything else (→ `None`) into `Option<f32>`.
///
/// Mirrors legacy `Number(x)` coercion: `"0.60"` → `0.6`, `""`/`null`/non-numeric → `None`.
///
/// # Errors
///
/// Only fails when the underlying JSON is malformed.
pub fn loose_f32<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f32>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(value_to_f32))
}

/// Deserializes a packed 32-bit colour leniently. It must never pass through `f32`, whose
/// 24-bit mantissa rounds the blue channel away.
fn loose_color<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "wraps like legacy `Number(x) >>> 0`"
    )]
    Ok(value
        .as_ref()
        .and_then(value_to_f64)
        .map(|n| n as i64 as u32))
}

/// Deserializes a `{ key: number }` map, dropping entries that are not numeric.
///
/// # Errors
///
/// Only fails when the underlying JSON is malformed.
pub fn loose_f32_map<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, f32>, D::Error> {
    let raw = Option::<HashMap<String, serde_json::Value>>::deserialize(deserializer)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| value_to_f32(&v).map(|n| (k, n)))
        .collect())
}

/// Deserializes a `{ outer: { inner: number } }` map leniently.
///
/// # Errors
///
/// Only fails when the underlying JSON is malformed.
pub fn loose_f32_nested_map<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, HashMap<String, f32>>, D::Error> {
    let raw =
        Option::<HashMap<String, HashMap<String, serde_json::Value>>>::deserialize(deserializer)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .map(|(outer, inner)| {
            let inner = inner
                .into_iter()
                .filter_map(|(k, v)| value_to_f32(&v).map(|n| (k, n)))
                .collect();
            (outer, inner)
        })
        .collect())
}

/// Returns `value` when it is strictly positive, else `fallback` (legacy `x > 0 ? x : d`).
#[must_use]
pub fn positive_or(value: Option<f32>, fallback: f32) -> f32 {
    match value {
        Some(v) if v > 0.0 => v,
        _ => fallback,
    }
}

/// Returns `value` when it is non-zero, else `fallback` (legacy `Number(x) || d`).
#[must_use]
pub fn nonzero_or(value: Option<f32>, fallback: f32) -> f32 {
    match value {
        Some(v) if v != 0.0 => v,
        _ => fallback,
    }
}

// ---------------------------------------------------------------------------
// Camera presets (`posture_camera.json`)
// ---------------------------------------------------------------------------

/// `base` framing block of a posture camera entry.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PostureCamBase {
    /// Avatar X offset in world units.
    #[serde(default, deserialize_with = "loose_f32")]
    pub offset_x: Option<f32>,
    /// Avatar Y offset in world units.
    #[serde(default, deserialize_with = "loose_f32")]
    pub offset_y: Option<f32>,
    /// Avatar skeleton scale.
    #[serde(default, deserialize_with = "loose_f32")]
    pub scale: Option<f32>,
    /// Camera zoom (`REF_ZOOM` when missing or `<= 0.2`).
    #[serde(default, deserialize_with = "loose_f32")]
    pub camera_zoom: Option<f32>,
    /// Camera pan X in world units.
    #[serde(default, deserialize_with = "loose_f32")]
    pub camera_pan_x: Option<f32>,
    /// Camera pan Y in world units.
    #[serde(default, deserialize_with = "loose_f32")]
    pub camera_pan_y: Option<f32>,
}

/// `asmr` close-up override of a posture camera entry.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PostureCamAsmr {
    /// Close-up zoom (ignored when `<= 0.2`).
    #[serde(default, deserialize_with = "loose_f32")]
    pub camera_zoom: Option<f32>,
    /// Close-up pan X (overrides base pan X when present).
    #[serde(default, deserialize_with = "loose_f32")]
    pub camera_pan_x: Option<f32>,
}

/// One posture's camera presets.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct PostureCamEntry {
    /// Normal framing; legacy defaults apply when absent.
    #[serde(default)]
    pub base: Option<PostureCamBase>,
    /// ASMR close-up framing.
    #[serde(default)]
    pub asmr: Option<PostureCamAsmr>,
}

/// `posture_camera.json`: posture key (`posture_sitting`, `posture_standing`) → presets.
pub type PostureCameraCatalog = HashMap<String, PostureCamEntry>;

/// Derived camera framing for a posture (legacy `CamParams`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CamParams {
    /// Avatar X offset in world units.
    pub offset_x: f32,
    /// Avatar Y offset in world units.
    pub offset_y: f32,
    /// Avatar skeleton scale.
    pub scale: f32,
    /// Effective camera zoom.
    pub zoom: f32,
    /// Camera centre X in world units.
    pub pan_x: f32,
    /// Camera centre Y in world units.
    pub pan_y: f32,
    /// Visible world width.
    pub world_w: f32,
    /// Visible world height.
    pub world_h: f32,
    /// World X at the left viewport edge.
    pub left: f32,
    /// World Y at the bottom viewport edge (Y-up).
    pub bottom: f32,
}

/// Viewport mapping between CSS pixels (Y-down) and Spine world units (Y-up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraView {
    /// World X at the left viewport edge.
    pub left: f32,
    /// World Y at the bottom viewport edge.
    pub bottom: f32,
    /// Visible world width.
    pub world_w: f32,
    /// Visible world height.
    pub world_h: f32,
    /// Viewport width in CSS pixels.
    pub css_w: f32,
    /// Viewport height in CSS pixels.
    pub css_h: f32,
}

impl CameraView {
    /// Builds the view a set of [`CamParams`] frames on a `css_w × css_h` viewport.
    #[must_use]
    pub fn from_cam(cam: &CamParams, css_w: f32, css_h: f32) -> Self {
        Self {
            left: cam.left,
            bottom: cam.bottom,
            world_w: cam.world_w,
            world_h: cam.world_h,
            css_w,
            css_h,
        }
    }
}

/// Skin index row (`_index` skins list).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkinEntry {
    /// Skin id (`crf_skn_002_0001_01`; `_01` sitting, `_99` standing).
    #[serde(default)]
    pub id: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Skin ships a Spine rig.
    #[serde(default)]
    pub has_spine: bool,
    /// Skeleton path.
    #[serde(default)]
    pub skel: Option<String>,
    /// Atlas path.
    #[serde(default)]
    pub atlas: Option<String>,
    /// Gesture JSON path.
    #[serde(default)]
    pub gesture: Option<String>,
}

// ---------------------------------------------------------------------------
// Gesture data (`_gesture.json`)
// ---------------------------------------------------------------------------

/// Idle base pose candidate.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BasePose {
    /// Animation id (e.g. `motion_A_001_idle`).
    #[serde(default)]
    pub id: String,
    /// Selection weight (`<= 0`/missing → 1 in idle picking).
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
    /// Sitting ids this pose is valid for (empty → all).
    #[serde(default)]
    pub applicable_sitting_ids: Vec<String>,
    /// Pose-type ids this pose belongs to.
    #[serde(default)]
    pub pose_type_ids: Vec<String>,
}

/// Facial expression set (eyes, brows, mouth clips).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionSet {
    /// Selection weight.
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
    /// Open-eye clip.
    #[serde(default)]
    pub eye_open: Option<String>,
    /// Closed-eye (blink) clip.
    #[serde(default)]
    pub eye_closed: Option<String>,
    /// Eyebrow clip.
    #[serde(default)]
    pub eyebrow: Option<String>,
    /// Mouth clip.
    #[serde(default)]
    pub mouth: Option<String>,
}

/// Facial effect overlay set (blush, tears, …).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct EffectSet {
    /// Selection weight (`None` → 1, `<= 0` → excluded).
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
    /// Effect names (resolved through `fxOnAnimNames`).
    #[serde(default)]
    pub names: Vec<String>,
}

/// Per-intensity (`weak` / `normal` / `strong`) gesture tables.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IntensityProfile {
    /// Idle base pose candidates.
    #[serde(default)]
    pub base_poses: Vec<BasePose>,
    /// Expression candidates.
    #[serde(default)]
    pub expression_sets: Vec<ExpressionSet>,
    /// Effect candidates.
    #[serde(default)]
    pub effect_sets: Vec<EffectSet>,
    /// Neutral eye clip.
    #[serde(default)]
    pub eye_base: Option<String>,
    /// Neutral eyebrow clip.
    #[serde(default)]
    pub eyebrow_base: Option<String>,
    /// Neutral mouth clip.
    #[serde(default)]
    pub mouth_base: Option<String>,
    /// Eye crossfade seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub mix_duration_eye: Option<f32>,
    /// Eyebrow crossfade seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub mix_duration_eyebrow: Option<f32>,
    /// Minimum seconds between idle rerolls.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pose_reroll_interval_min: Option<f32>,
    /// Maximum seconds between idle rerolls.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pose_reroll_interval_max: Option<f32>,
    /// Additive arm group weights.
    #[serde(default, deserialize_with = "loose_f32_map")]
    pub arm_group_weights: HashMap<String, f32>,
    /// Additive arm group weights keyed by pose type.
    #[serde(default, deserialize_with = "loose_f32_nested_map")]
    pub arm_group_weights_by_pose_type: HashMap<String, HashMap<String, f32>>,
}

/// Attitude-bound one-shot gesture.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FixedGestureBinding {
    /// Attitude id (`agree`, `deny`, `question`).
    #[serde(default)]
    pub attitude: Option<String>,
    /// One-shot animation to play.
    #[serde(default)]
    pub one_shot_animation: Option<String>,
    /// Selection weight.
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
}

/// Gaze direction entry of a tension profile.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GazeEntry {
    /// Direction id (`lookAtUser`, …).
    #[serde(default)]
    pub direction: String,
    /// Seconds to hold the direction.
    #[serde(default, deserialize_with = "loose_f32")]
    pub hold_seconds: Option<f32>,
    /// Selection weight.
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
}

/// Blink behaviour selected per blink cycle.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BlinkMode {
    /// Normal blink.
    #[default]
    Blink,
    /// Quick blink.
    BlinkFast,
    /// Eyes stay shut for `durationSeconds`.
    Closed,
    /// Unknown mode in data; never selected.
    #[serde(other)]
    Other,
}

/// Blink mode entry of a tension profile.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EyeModeEntry {
    /// Blink mode.
    #[serde(default)]
    pub mode: BlinkMode,
    /// Base seconds between blinks.
    #[serde(default, deserialize_with = "loose_f32")]
    pub interval_seconds: Option<f32>,
    /// Random ± jitter seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub jitter_seconds: Option<f32>,
    /// Closed-eye hold seconds (`closed` mode).
    #[serde(default, deserialize_with = "loose_f32")]
    pub duration_seconds: Option<f32>,
    /// Selection weight.
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
}

/// Ambient look-driver binding of a tension profile.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AmbientBinding {
    /// `DriverDefs[].Id` to use.
    #[serde(default)]
    pub driver_def_id: String,
    /// Selection weight.
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
    /// Minimum cycle repeats.
    #[serde(default, deserialize_with = "loose_f32")]
    pub repeat_min: Option<f32>,
    /// Maximum cycle repeats.
    #[serde(default, deserialize_with = "loose_f32")]
    pub repeat_max: Option<f32>,
}

/// Gaze tables of a tension profile.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TensionGaze {
    /// Gaze direction entries.
    #[serde(default)]
    pub gaze_entries: Vec<GazeEntry>,
    /// Blink mode entries.
    #[serde(default)]
    pub eye_mode_entries: Vec<EyeModeEntry>,
}

/// Per-tension-band (`low` / `mid` / `high`) behaviour tables.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TensionProfile {
    /// Ambient look-driver bindings.
    #[serde(default)]
    pub ambient_bindings: Vec<AmbientBinding>,
    /// Gaze and blink tables.
    #[serde(default)]
    pub gaze: Option<TensionGaze>,
    /// Additive torso/waist group weights.
    #[serde(default, deserialize_with = "loose_f32_map")]
    pub torso_waist_group_weights: HashMap<String, f32>,
    /// Additive torso/waist group weights keyed by pose type.
    #[serde(default, deserialize_with = "loose_f32_nested_map")]
    pub torso_waist_group_weights_by_pose_type: HashMap<String, HashMap<String, f32>>,
}

impl TensionProfile {
    /// Blink mode entries (empty when the profile has no gaze table).
    #[must_use]
    pub fn eye_mode_entries(&self) -> &[EyeModeEntry] {
        self.gaze
            .as_ref()
            .map_or(&[], |gaze| gaze.eye_mode_entries.as_slice())
    }

    /// Gaze direction entries (empty when the profile has no gaze table).
    #[must_use]
    pub fn gaze_entries(&self) -> &[GazeEntry] {
        self.gaze
            .as_ref()
            .map_or(&[], |gaze| gaze.gaze_entries.as_slice())
    }
}

/// Per-emotion gesture profile (`EmotionProfilesV4[emotion]`).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EmotionProfile {
    /// Intensity band → tables.
    #[serde(default)]
    pub intensity_profiles: HashMap<String, IntensityProfile>,
    /// Attitude → one-shot gesture bindings.
    #[serde(default)]
    pub fixed_gesture_bindings_by_attitude: HashMap<String, Vec<FixedGestureBinding>>,
    /// Tension band → tables.
    #[serde(default)]
    pub tension_profiles: HashMap<String, TensionProfile>,
    /// Shortest idle crossfade seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub mix_duration_min: Option<f32>,
    /// Longest idle crossfade seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub mix_duration_max: Option<f32>,
    /// Mouth clip scrubbed by lip-sync.
    #[serde(default)]
    pub lip_sync_scrub_clip: Option<String>,
    /// Base animation time scale.
    #[serde(default, deserialize_with = "loose_f32")]
    pub base_anim_time_scale: Option<f32>,
}

/// Additive motion group row (`MotionGroups[]`, `PascalCase` in data).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct MotionGroup {
    /// Group id.
    #[serde(rename = "GroupId", default)]
    pub group_id: String,
    /// Occupancy letters (`B`, `FG`, `E`, `C`, `I`, `J`, …).
    #[serde(rename = "OccupancyLetters", default)]
    pub occupancy_letters: Option<String>,
    /// Comma-separated sitting ids.
    #[serde(rename = "ApplicableSittingIDs", default)]
    pub applicable_sitting_ids: Option<String>,
    /// Comma-separated idle pose ids.
    #[serde(rename = "ApplicablePoseIds", default)]
    pub applicable_pose_ids: Option<String>,
    /// Primary track animation.
    #[serde(rename = "AnimName_1", default)]
    pub anim_name_1: Option<String>,
    /// Secondary track animation.
    #[serde(rename = "AnimName_2", default)]
    pub anim_name_2: Option<String>,
    /// Primary track alpha.
    #[serde(rename = "Alpha1", default, deserialize_with = "loose_f32")]
    pub alpha_1: Option<f32>,
    /// Secondary track alpha.
    #[serde(rename = "Alpha2", default, deserialize_with = "loose_f32")]
    pub alpha_2: Option<f32>,
    /// Primary track speed.
    #[serde(rename = "Speed1", default, deserialize_with = "loose_f32")]
    pub speed_1: Option<f32>,
    /// Secondary track speed.
    #[serde(rename = "Speed2", default, deserialize_with = "loose_f32")]
    pub speed_2: Option<f32>,
    /// Crossfade seconds.
    #[serde(rename = "BlendTime", default, deserialize_with = "loose_f32")]
    pub blend_time: Option<f32>,
    /// Group weight.
    #[serde(rename = "GroupWeight", default, deserialize_with = "loose_f32")]
    pub group_weight: Option<f32>,
    /// Variant weight inside a group.
    #[serde(rename = "VariantWeight", default, deserialize_with = "loose_f32")]
    pub variant_weight: Option<f32>,
}

/// Pose-type transition row.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PoseTypeSet {
    /// Current pose type.
    #[serde(default)]
    pub previous_id: String,
    /// Next pose type.
    #[serde(default)]
    pub new_id: String,
    /// Transition weight.
    #[serde(default, deserialize_with = "loose_f32")]
    pub weight: Option<f32>,
}

/// Measured idle poses for distance-based crossfades.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MixDurationPoses {
    /// Height of the measured rig.
    #[serde(default, deserialize_with = "loose_f32")]
    pub bounds_height: Option<f32>,
    /// Bone → `[x, y]` position at rest.
    #[serde(default)]
    pub setup_pose: HashMap<String, Vec<f32>>,
    /// Animation → bone → `[x, y]` position, for the bones the animation keys.
    #[serde(default)]
    pub anim_poses: HashMap<String, HashMap<String, Vec<f32>>>,
}

/// Look-driver definition; `Spec` is a JSON-encoded [`LookDriverSpec`].
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DriverDef {
    /// Driver id.
    #[serde(rename = "Id", default)]
    pub id: String,
    /// JSON-encoded [`LookDriverSpec`].
    #[serde(rename = "Spec", default)]
    pub spec: String,
}

/// Which bone chain a look driver primarily moves.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LookDriverKind {
    /// Eyes lead; head follows weakly.
    Eye,
    /// Head leads.
    #[default]
    Head,
    /// Unknown driver kind (treated as head).
    #[serde(other)]
    Other,
}

/// Delayed follower part of a look driver.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct LookFollower {
    /// Part id (`body`, `neck`, `head`).
    #[serde(default)]
    pub part: String,
    /// Follow scale (`None` → 0.55).
    #[serde(default, deserialize_with = "loose_f32")]
    pub scale: Option<f32>,
    /// Follow delay seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub delay: Option<f32>,
}

/// Parsed `DriverDefs[].Spec`: random look-target ranges and timing.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LookDriverSpec {
    /// Leading bone chain.
    #[serde(default)]
    pub driver: Option<LookDriverKind>,
    /// Keep the eyes on the user while the head turns.
    #[serde(default)]
    pub look_at_user: bool,
    /// Minimum yaw.
    #[serde(default, deserialize_with = "loose_f32")]
    pub yaw_min: Option<f32>,
    /// Maximum yaw.
    #[serde(default, deserialize_with = "loose_f32")]
    pub yaw_max: Option<f32>,
    /// Minimum pitch.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pitch_min: Option<f32>,
    /// Maximum pitch.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pitch_max: Option<f32>,
    /// Minimum roll.
    #[serde(default, deserialize_with = "loose_f32")]
    pub roll_min: Option<f32>,
    /// Maximum roll.
    #[serde(default, deserialize_with = "loose_f32")]
    pub roll_max: Option<f32>,
    /// Minimum transition seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub transition_min: Option<f32>,
    /// Maximum transition seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub transition_max: Option<f32>,
    /// Minimum hold seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub hold_min: Option<f32>,
    /// Maximum hold seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub hold_max: Option<f32>,
    /// Roll smoothing rate (per second).
    #[serde(default, deserialize_with = "loose_f32")]
    pub roll_follow_speed: Option<f32>,
    /// Delayed follower parts.
    #[serde(default)]
    pub followers: Vec<LookFollower>,
}

/// Idle arm group ids by posture.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IdleGroupIds {
    /// Sitting id → rest group id.
    #[serde(default)]
    pub by_posture: HashMap<String, String>,
    /// Fallback rest group id.
    #[serde(default)]
    pub default: Option<String>,
}

/// Left/right rank of an arm group.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct ArmRank {
    /// Left-arm rank key.
    #[serde(default, deserialize_with = "loose_f32")]
    pub left: Option<f32>,
    /// Right-arm rank key.
    #[serde(default, deserialize_with = "loose_f32")]
    pub right: Option<f32>,
}

/// Arm in/out routing configuration.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArmInOutPartConfig {
    /// Detour direction for `_in_`/`_out_` clips (`up`/`down`).
    #[serde(default)]
    pub same_part_detour_direction: Option<String>,
    /// Shortest rank blend.
    #[serde(default, deserialize_with = "loose_f32")]
    pub min_seconds: Option<f32>,
    /// Longest rank blend.
    #[serde(default, deserialize_with = "loose_f32")]
    pub max_seconds: Option<f32>,
    /// Rank distance that maps to `max_seconds`.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pair_start_delay_reference_distance: Option<f32>,
    /// Minimum secondary-track start delay.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pair_start_delay_min_seconds: Option<f32>,
    /// Maximum secondary-track start delay.
    #[serde(default, deserialize_with = "loose_f32")]
    pub pair_start_delay_max_seconds: Option<f32>,
    /// Rest arm group ids.
    #[serde(default)]
    pub idle_group_ids: Option<IdleGroupIds>,
    /// Group id → arm ranks.
    #[serde(default)]
    pub by_group_id: HashMap<String, ArmRank>,
    /// Rank key → normalized position.
    #[serde(default, deserialize_with = "loose_f32_map")]
    pub rank_positions: HashMap<String, f32>,
}

/// `gazeReturnToFront.entry` / `.exit` timing.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GazeReturnTiming {
    /// Shortest return seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub min_seconds: Option<f32>,
    /// Longest return seconds.
    #[serde(default, deserialize_with = "loose_f32")]
    pub max_seconds: Option<f32>,
    /// Seconds per unit of look distance.
    #[serde(default, deserialize_with = "loose_f32")]
    pub seconds_per_distance: Option<f32>,
}

/// Gaze return-to-front timing.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct GazeReturnToFront {
    /// Timing when the pointer engages.
    #[serde(default)]
    pub entry: Option<GazeReturnTiming>,
    /// Timing when the pointer releases.
    #[serde(default)]
    pub exit: Option<GazeReturnTiming>,
}

/// Lip-sync openness mapping and smoothing.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LipSyncClosure {
    /// Scrub the mouth track (`false` → time-scale mode).
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Map live Voice dB to openness.
    #[serde(default)]
    pub openness_mapping_enabled: Option<bool>,
    /// dB mapped to openness 0.
    #[serde(default, deserialize_with = "loose_f32")]
    pub openness_floor_db: Option<f32>,
    /// dB mapped to openness 1.
    #[serde(default, deserialize_with = "loose_f32")]
    pub openness_ceiling_db: Option<f32>,
    /// Output multiplier.
    #[serde(default, deserialize_with = "loose_f32")]
    pub openness_output_scale: Option<f32>,
    /// Opening smoothing time constant (ms).
    #[serde(default, deserialize_with = "loose_f32")]
    pub openness_attack_ms: Option<f32>,
    /// Closing smoothing time constant (ms).
    #[serde(default, deserialize_with = "loose_f32")]
    pub openness_release_ms: Option<f32>,
    /// Minimum hold before a dip may close the mouth (ms).
    #[serde(default, deserialize_with = "loose_f32")]
    pub min_hold_ms: Option<f32>,
    /// Openness drop that counts as a dip.
    #[serde(default, deserialize_with = "loose_f32")]
    pub dip_threshold: Option<f32>,
}

/// Tension decay configuration.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TensionConfig {
    /// Fallback decay rate.
    #[serde(default, deserialize_with = "loose_f32")]
    pub default_decay_rate: Option<f32>,
    /// Tension band → decay rate.
    #[serde(default, deserialize_with = "loose_f32_map")]
    pub decay_rates: HashMap<String, f32>,
}

/// `_gesture.json` `projectConfig`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConfig {
    /// Prefix of the wind loop animation.
    #[serde(default)]
    pub wind_animation_prefix: Option<String>,
    /// Closed-eye clip.
    #[serde(default)]
    pub closed_eye_animation: Option<String>,
    /// Fraction of `mixDurationMin` used for near-identical poses.
    #[serde(default, deserialize_with = "loose_f32")]
    pub mix_duration_saturation_ratio: Option<f32>,
    /// Tap reaction enter crossfade.
    #[serde(default, deserialize_with = "loose_f32")]
    pub tap_reaction_enter_mix: Option<f32>,
    /// Tap reaction exit crossfade.
    #[serde(default, deserialize_with = "loose_f32")]
    pub tap_reaction_exit_mix: Option<f32>,
    /// Pointer smoothing time constant (s).
    #[serde(default, deserialize_with = "loose_f32")]
    pub finger_track_delay: Option<f32>,
    /// Pointer distance that saturates gaze offsets.
    #[serde(default, deserialize_with = "loose_f32")]
    pub finger_track_max_range: Option<f32>,
    /// Bone the pointer is measured from.
    #[serde(default)]
    pub finger_track_center_bone: Option<String>,
    /// Normalized distance where the head starts following.
    #[serde(default, deserialize_with = "loose_f32")]
    pub finger_track_head_threshold: Option<f32>,
    /// Head follow scale.
    #[serde(default, deserialize_with = "loose_f32")]
    pub finger_track_head_scale: Option<f32>,
    /// Normalized distance where the body starts following.
    #[serde(default, deserialize_with = "loose_f32")]
    pub finger_track_body_threshold: Option<f32>,
    /// Body follow scale.
    #[serde(default, deserialize_with = "loose_f32")]
    pub finger_track_body_scale: Option<f32>,
    /// Skip the secondary body roll for seated rigs.
    #[serde(default)]
    pub lock_sitting_axis: Option<bool>,
    /// Top-level detour direction fallback.
    #[serde(default)]
    pub same_part_detour_direction: Option<String>,
    /// Arm in/out routing.
    #[serde(default)]
    pub arm_in_out_part_config: Option<ArmInOutPartConfig>,
    /// Route additive changes through `_in_`/`_out_` clips (default on).
    #[serde(default)]
    pub enable_arm_in_out_routing: Option<bool>,
    /// Bounding-box slot name → hit part.
    #[serde(default)]
    pub hit_part_names: Option<HashMap<String, String>>,
    /// Tension decay.
    #[serde(default)]
    pub tension_config: Option<TensionConfig>,
    /// Effect name → "on" clip.
    #[serde(default)]
    pub fx_on_anim_names: HashMap<String, String>,
    /// Effect name → "off" clip.
    #[serde(default)]
    pub fx_off_anim_names: HashMap<String, String>,
    /// Gaze return timing.
    #[serde(default)]
    pub gaze_return_to_front: Option<GazeReturnToFront>,
    /// Lip-sync mapping.
    #[serde(default)]
    pub lip_sync_closure: Option<LipSyncClosure>,
}

/// Tap reaction row.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct TapReaction {
    /// Hit part name.
    #[serde(rename = "PartName", default)]
    pub part_name: String,
    /// Overlay animation id.
    #[serde(rename = "OverlayID", default)]
    pub overlay_id: String,
}

/// Performance tuning.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceConfig {
    /// Intensity band → animation speed multiplier.
    #[serde(default, deserialize_with = "loose_f32_map")]
    pub intensity_speed_multipliers: HashMap<String, f32>,
}

/// `_gesture.json` `emotionalGesture` catalog.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct EmotionalGestureCatalog {
    /// Emotion → profile.
    #[serde(rename = "EmotionProfilesV4", default)]
    pub emotion_profiles: HashMap<String, EmotionProfile>,
    /// Additive motion groups.
    #[serde(rename = "MotionGroups", default)]
    pub motion_groups: Vec<MotionGroup>,
    /// Pose-type transitions.
    #[serde(rename = "PoseTypeSets", default)]
    pub pose_type_sets: Vec<PoseTypeSet>,
    /// Measured idle poses.
    #[serde(rename = "MixDurationPoses", default)]
    pub mix_duration_poses: Option<MixDurationPoses>,
    /// Look-driver definitions.
    #[serde(rename = "DriverDefs", default)]
    pub driver_defs: Vec<DriverDef>,
    /// Tap reactions.
    #[serde(rename = "TapReactions", default)]
    pub tap_reactions: Vec<TapReaction>,
    /// Performance tuning.
    #[serde(rename = "performanceConfig", default)]
    pub performance_config: Option<PerformanceConfig>,
}

/// Bone reference in `rigConfig`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct RigSlotBone {
    /// Bone name.
    #[serde(default)]
    pub bone: Option<String>,
}

/// `_gesture.json` `rigConfig`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RigConfig {
    /// Aim slot → bone.
    #[serde(default)]
    pub aim_slots: HashMap<String, RigSlotBone>,
    /// Roll slot → bone.
    #[serde(default)]
    pub roll_slots: HashMap<String, RigSlotBone>,
}

/// Parsed `_gesture.json`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GestureData {
    /// Project configuration.
    #[serde(default)]
    pub project_config: ProjectConfig,
    /// Emotional gesture catalog.
    #[serde(default)]
    pub emotional_gesture: EmotionalGestureCatalog,
    /// Rig configuration.
    #[serde(default)]
    pub rig_config: Option<RigConfig>,
}

impl GestureData {
    /// Parses a `_gesture.json` document already loaded as JSON.
    ///
    /// # Errors
    ///
    /// Returns the `serde_json` error when the document shape is invalid (e.g. a list where
    /// an object is required). Unknown fields and non-numeric numbers are tolerated.
    pub fn from_value(value: &serde_json::Value) -> Result<Self, serde_json::Error> {
        Self::deserialize(value)
    }

    /// Emotion profile, falling back to `neutral` (legacy `profile()`).
    #[must_use]
    pub fn profile(&self, emotion: &str) -> Option<&EmotionProfile> {
        let map = &self.emotional_gesture.emotion_profiles;
        map.get(emotion).or_else(|| map.get("neutral"))
    }

    /// Measured idle poses, if present.
    #[must_use]
    pub fn mix_poses(&self) -> Option<&MixDurationPoses> {
        self.emotional_gesture.mix_duration_poses.as_ref()
    }
}

impl EmotionProfile {
    /// Intensity tables for `band`, falling back `normal` → `strong` → `weak`.
    #[must_use]
    pub fn intensity(&self, band: &str) -> Option<&IntensityProfile> {
        let ip = &self.intensity_profiles;
        ip.get(band)
            .or_else(|| ip.get("normal"))
            .or_else(|| ip.get("strong"))
            .or_else(|| ip.get("weak"))
    }

    /// Tension tables for `band`, falling back `low` → `high`.
    #[must_use]
    pub fn tension(&self, band: &str) -> Option<&TensionProfile> {
        let tp = &self.tension_profiles;
        tp.get(band)
            .or_else(|| tp.get("low"))
            .or_else(|| tp.get("high"))
    }
}

// ---------------------------------------------------------------------------
// Scene config (rim light)
// ---------------------------------------------------------------------------

/// Scene rim-light configuration (`config.light`).
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LightConfig {
    /// Rim light on (`None` → on).
    #[serde(default)]
    pub rim_enabled: Option<bool>,
    /// Rim colour as `0xAARRGGBB` (alpha unused).
    #[serde(default, deserialize_with = "loose_color")]
    pub color: Option<u32>,
    /// Light direction in degrees.
    #[serde(default, deserialize_with = "loose_f32")]
    pub direction: Option<f32>,
    /// Glow width.
    #[serde(default, deserialize_with = "loose_f32")]
    pub rim_glow_width: Option<f32>,
    /// Glow falloff power.
    #[serde(default, deserialize_with = "loose_f32")]
    pub rim_glow_power: Option<f32>,
    /// Glow opacity.
    #[serde(default, deserialize_with = "loose_f32")]
    pub rim_opacity: Option<f32>,
}

impl LightConfig {
    /// True unless the scene explicitly disables the rim (`rimEnabled !== false`).
    #[must_use]
    pub fn rim_on(&self) -> bool {
        self.rim_enabled != Some(false)
    }
}

/// Scene `config` block.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SceneConfigBody {
    /// Rim light.
    #[serde(default)]
    pub light: Option<LightConfig>,
    /// Postures the scene is staged for (`midgroundPostures`), main one first.
    #[serde(default)]
    pub midground_postures: Vec<String>,
}

/// Scene config document.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct SceneConfigData {
    /// Config body.
    #[serde(default)]
    pub config: Option<SceneConfigBody>,
}

// ---------------------------------------------------------------------------
// Domain enums
// ---------------------------------------------------------------------------

/// Tappable body zone, in legacy hit priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HitZone {
    /// `BB_head`.
    Head,
    /// `BB_breast`.
    Breast,
    /// `BB_weast` (legacy spelling of waist).
    Weast,
    /// `BB_arm_L`.
    ArmL,
    /// `BB_arm_R`.
    ArmR,
    /// `BB_body`.
    Body,
}

impl HitZone {
    /// All zones in legacy priority order (`head, breast, weast, arm_l, arm_r, body`).
    pub const PRIORITY: [Self; 6] = [
        Self::Head,
        Self::Breast,
        Self::Weast,
        Self::ArmL,
        Self::ArmR,
        Self::Body,
    ];

    /// Part name emitted to TSX (`head`, `breast`, `weast`, `arm_l`, `arm_r`, `body`).
    #[must_use]
    pub fn part_name(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Breast => "breast",
            Self::Weast => "weast",
            Self::ArmL => "arm_l",
            Self::ArmR => "arm_r",
            Self::Body => "body",
        }
    }

    /// Default bounding-box slot name.
    #[must_use]
    pub fn default_slot(self) -> &'static str {
        match self {
            Self::Head => "BB_head",
            Self::Breast => "BB_breast",
            Self::Weast => "BB_weast",
            Self::ArmL => "BB_arm_L",
            Self::ArmR => "BB_arm_R",
            Self::Body => "BB_body",
        }
    }

    /// Parses a part name; unknown names yield `None`.
    #[must_use]
    pub fn from_part_name(name: &str) -> Option<Self> {
        Self::PRIORITY
            .into_iter()
            .find(|zone| zone.part_name() == name)
    }

    /// Index into [`Self::PRIORITY`].
    #[must_use]
    pub fn priority_index(self) -> usize {
        self as usize
    }
}

/// Render frame-rate cap (`maxFps` prop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum MaxFps {
    /// 60 FPS (Android default).
    #[serde(rename = "60")]
    Fps60,
    /// 120 FPS.
    #[serde(rename = "120")]
    Fps120,
    /// Display native refresh (Desktop default); still VSync-paced.
    #[serde(rename = "native")]
    Native,
}

impl MaxFps {
    /// Platform default: `60` on Android, `native` elsewhere.
    #[must_use]
    pub fn platform_default() -> Self {
        if cfg!(target_os = "android") {
            Self::Fps60
        } else {
            Self::Native
        }
    }

    /// Parses `"60" | "120" | "native"`; anything else yields the platform default.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "60" => Self::Fps60,
            "120" => Self::Fps120,
            "native" => Self::Native,
            _ => Self::platform_default(),
        }
    }

    /// Prop string value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fps60 => "60",
            Self::Fps120 => "120",
            Self::Native => "native",
        }
    }

    /// Minimum seconds between presented frames; `None` means `VSync` only.
    #[must_use]
    pub fn min_frame_interval(self) -> Option<f32> {
        match self {
            Self::Fps60 => Some(1.0 / 60.0),
            Self::Fps120 => Some(1.0 / 120.0),
            Self::Native => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_group_parses_string_numbers_and_empty_strings() {
        let json = serde_json::json!({
            "GroupId": "grp_b_01", "OccupancyLetters": "B", "AnimName_1": "motion_add_B_002_active",
            "AnimName_2": "", "Alpha1": "1.00", "Alpha2": "", "BlendTime": "0.60",
            "GroupWeight": "0.00", "VariantWeight": "1.00", "Speed1": 1.5
        });
        let group: MotionGroup = serde_json::from_value(json).unwrap();
        assert_eq!(group.alpha_1, Some(1.0));
        assert_eq!(group.alpha_2, None);
        assert_eq!(group.blend_time, Some(0.6));
        assert_eq!(group.group_weight, Some(0.0));
        assert_eq!(group.speed_1, Some(1.5));
    }

    #[test]
    fn gesture_data_parses_minimal_document_with_unknown_fields() {
        let json = serde_json::json!({
            "schemaVersion": 4,
            "projectConfig": {
                "lockSittingAxis": true, "fingerTrackMaxRange": 514.7,
                "lipSyncClosure": { "opennessFloorDb": -40.0, "crossfadeMs": 60.0 }
            },
            "emotionalGesture": {
                "EmotionProfilesV4": {
                    "neutral": {
                        "mixDurationMin": 0.6,
                        "tensionProfiles": { "low": { "gaze": { "eyeModeEntries": [
                            { "mode": "blinkFast", "weight": 1.0 }, { "mode": "wink", "weight": 1.0 }
                        ] } } }
                    }
                },
                "MixDurationPoses": { "boundsHeight": 3616.3, "animPoses": { "a": { "b": [1.0, 2.0] } } }
            }
        });
        let gesture = GestureData::from_value(&json).unwrap();
        assert_eq!(gesture.project_config.lock_sitting_axis, Some(true));
        let profile = gesture.profile("happy").unwrap();
        assert_eq!(profile.mix_duration_min, Some(0.6));
        let modes: Vec<BlinkMode> = profile
            .tension("mid")
            .unwrap()
            .eye_mode_entries()
            .iter()
            .map(|e| e.mode)
            .collect();
        assert_eq!(modes, vec![BlinkMode::BlinkFast, BlinkMode::Other]);
        assert_eq!(
            gesture.mix_poses().unwrap().anim_poses["a"]["b"],
            vec![1.0, 2.0]
        );
    }

    #[test]
    fn posture_camera_catalog_parses_bundled_shape() {
        let json = r#"{"posture_sitting":{"base":{"offsetX":0.0,"offsetY":288.46,"scale":1.0,
            "cameraZoom":1.93,"cameraPanX":0.0,"cameraPanY":1218.8},
            "asmr":{"cameraZoom":3.5,"cameraPanX":0.0,"cameraPanY":3199.0}}}"#;
        let catalog: PostureCameraCatalog = serde_json::from_str(json).unwrap();
        let entry = &catalog["posture_sitting"];
        assert_eq!(entry.base.as_ref().unwrap().camera_zoom, Some(1.93));
        assert_eq!(entry.asmr.as_ref().unwrap().camera_zoom, Some(3.5));
    }

    #[test]
    fn hit_zone_priority_matches_legacy_order() {
        let names: Vec<&str> = HitZone::PRIORITY.iter().map(|z| z.part_name()).collect();
        assert_eq!(names, ["head", "breast", "weast", "arm_l", "arm_r", "body"]);
        assert_eq!(HitZone::from_part_name("arm_r"), Some(HitZone::ArmR));
        assert_eq!(HitZone::Body.priority_index(), 5);
    }

    #[test]
    fn max_fps_parses_prop_values_and_falls_back_to_platform_default() {
        assert_eq!(MaxFps::parse("120"), MaxFps::Fps120);
        assert_eq!(MaxFps::parse("bogus"), MaxFps::platform_default());
        assert_eq!(MaxFps::Native.min_frame_interval(), None);
        let parsed: MaxFps = serde_json::from_str("\"60\"").unwrap();
        assert_eq!(parsed, MaxFps::Fps60);
    }

    #[test]
    fn scene_colour_keeps_every_channel() {
        // The bundled night scenes; as `f32` this rounds to `0xff2b_8f00` (no blue).
        let light: LightConfig = serde_json::from_str(r#"{"color": 4281044680}"#).unwrap();
        assert_eq!(light.color, Some(0xff2b_8ec8));
    }

    #[test]
    fn light_config_rim_defaults_on() {
        assert!(LightConfig::default().rim_on());
        let off = LightConfig {
            rim_enabled: Some(false),
            ..LightConfig::default()
        };
        assert!(!off.rim_on());
    }
}
