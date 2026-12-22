//! Idle crossfade durations (port of `legacy/src/lib/avatar/engine/distance-mix.ts`).
//!
//! `mixDurationMin..=mixDurationMax` is spread over how far the bones travel between two
//! measured poses, reaching the maximum at `mixDurationSaturationRatio` of the rig's height.
//! Unmeasured poses fall back to pose-type similarity.
//!
//! Legacy ignored the measured `boundsHeight` and `setupPose`: it used the ratio to undercut
//! the minimum tenfold, and snapped between poses that key no common bone.

use super::{RandomSource, contains_ignore_ascii_case, lerp};
use crate::types::{EmotionProfile, MixDurationPoses, ProjectConfig, positive_or};

/// Default `mixDurationMin` seconds.
const DEFAULT_MIX_MIN: f32 = 0.4;
/// Default `mixDurationSaturationRatio`.
const DEFAULT_SATURATION_RATIO: f32 = 0.1;
/// Rig height assumed when `boundsHeight` is missing (bundled rigs: 3616 and 3812).
const DEFAULT_BOUNDS_HEIGHT: f32 = 3600.0;
/// Overlay crossfade as a fraction of `mixDurationMin` (legacy).
const OVERLAY_MIX_FRACTION: f32 = 0.1;
/// Bone-name fragments excluded from pose distance (legacy `/control_|_IK|template_|aim_|roll_/i`).
const EXCLUDED_BONE_PATTERNS: [&str; 5] = ["control_", "_ik", "template_", "aim_", "roll_"];

/// Bone excluded from distance measurement (control/IK/template/aim/roll rigs).
fn is_excluded_bone(name: &str) -> bool {
    EXCLUDED_BONE_PATTERNS
        .iter()
        .any(|pattern| contains_ignore_ascii_case(name, pattern))
}

/// Mean distance the deform bones travel between two measured poses; `None` if unmeasured.
///
/// A pose lists only the bones it keys; the others rest at the setup pose.
fn pose_distance(from: &str, to: &str, poses: &MixDurationPoses) -> Option<f32> {
    let (from, to) = (poses.anim_poses.get(from)?, poses.anim_poses.get(to)?);
    let only_in_to = to.keys().filter(|bone| !from.contains_key(*bone));
    let mut sum = 0.0;
    let mut n = 0.0;
    for bone in from.keys().chain(only_in_to) {
        if is_excluded_bone(bone) {
            continue;
        }
        let at = |pose: &std::collections::HashMap<String, Vec<f32>>| match pose
            .get(bone)
            .or_else(|| poses.setup_pose.get(bone))?[..]
        {
            [x, y, ..] => Some((x, y)),
            _ => None,
        };
        if let (Some(a), Some(b)) = (at(from), at(to)) {
            sum += (a.0 - b.0).hypot(a.1 - b.1);
            n += 1.0;
        }
    }
    (n > 0.0).then(|| sum / n)
}

/// Profile `(min, max)` crossfade seconds (`min` defaults to 0.4, `max` to `min`).
fn mix_range(profile: Option<&EmotionProfile>) -> (f32, f32) {
    let min = positive_or(profile.and_then(|p| p.mix_duration_min), DEFAULT_MIX_MIN);
    let max = positive_or(profile.and_then(|p| p.mix_duration_max), min).max(min);
    (min, max)
}

/// Crossfade seconds for overlay tracks.
#[must_use]
pub fn calc_overlay_mix(profile: Option<&EmotionProfile>) -> f32 {
    mix_range(profile).0 * OVERLAY_MIX_FRACTION
}

/// Idle-to-idle crossfade seconds (legacy `calcMixDuration`).
///
/// `shares_pose_type` is only consulted when the poses are not measured; it reports whether
/// the two idles share any pose type.
pub fn calc_mix_duration(
    from: &str,
    to: &str,
    profile: Option<&EmotionProfile>,
    poses: Option<&MixDurationPoses>,
    project: &ProjectConfig,
    shares_pose_type: impl FnOnce() -> bool,
    rng: &mut impl RandomSource,
) -> f32 {
    let (min, max) = mix_range(profile);
    let measured = poses.and_then(|p| Some((pose_distance(from, to, p)?, p.bounds_height)));
    let t = if let Some((distance, height)) = measured {
        let ratio = positive_or(
            project.mix_duration_saturation_ratio,
            DEFAULT_SATURATION_RATIO,
        );
        (distance / (ratio * positive_or(height, DEFAULT_BOUNDS_HEIGHT))).min(1.0)
    } else if shares_pose_type() {
        0.0
    } else {
        rng.next_f32()
    };
    lerp(min, max, t)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::controllers::test_support::SeqRandom;

    /// `(bone, [x, y])` rows of one measured pose.
    type PoseRows<'a> = &'a [(&'a str, [f32; 2])];

    fn pose(rows: PoseRows<'_>) -> HashMap<String, Vec<f32>> {
        rows.iter()
            .map(|(bone, xy)| ((*bone).to_owned(), xy.to_vec()))
            .collect()
    }

    fn measured(setup: PoseRows<'_>, a: PoseRows<'_>, b: PoseRows<'_>) -> MixDurationPoses {
        MixDurationPoses {
            bounds_height: Some(1000.0),
            setup_pose: pose(setup),
            anim_poses: HashMap::from([("a".to_owned(), pose(a)), ("b".to_owned(), pose(b))]),
        }
    }

    fn profile(min: Option<f32>, max: Option<f32>) -> EmotionProfile {
        EmotionProfile {
            mix_duration_min: min,
            mix_duration_max: max,
            ..EmotionProfile::default()
        }
    }

    /// Crossfade from `a` to `b` in `0.5..=1.0` s with a 0.1 saturation ratio.
    fn mix(poses: Option<&MixDurationPoses>, shares_pose_type: bool) -> f32 {
        calc_mix_duration(
            "a",
            "b",
            Some(&profile(Some(0.5), Some(1.0))),
            poses,
            &ProjectConfig::default(),
            || shares_pose_type,
            &mut SeqRandom::constant(0.5),
        )
    }

    #[test]
    fn pose_distance_averages_deform_bones_and_skips_control_bones() {
        let poses = measured(
            &[],
            &[
                ("bone1", [0.0, 0.0]),
                ("bone2", [10.0, 20.0]),
                ("control_aim", [100.0, 100.0]),
            ],
            &[
                ("bone1", [3.0, 4.0]),
                ("bone2", [10.0, 20.0]),
                ("control_aim", [0.0, 0.0]),
            ],
        );
        assert_eq!(pose_distance("a", "b", &poses), Some(2.5));
    }

    #[test]
    fn bones_keyed_by_one_pose_travel_from_the_setup_pose() {
        let setup: PoseRows<'_> = &[("arm", [0.0, 0.0]), ("leg", [5.0, 5.0])];
        let poses = measured(setup, &[("arm", [3.0, 4.0])], &[("leg", [5.0, 6.0])]);
        assert_eq!(pose_distance("a", "b", &poses), Some(3.0));
    }

    #[test]
    fn excluded_bone_filter_is_case_insensitive() {
        assert!(is_excluded_bone("arm_L_IK"));
        assert!(is_excluded_bone("Template_x"));
        assert!(is_excluded_bone("aim_eye"));
        assert!(is_excluded_bone("control_roll_body"));
        assert!(!is_excluded_bone("arm_L2"));
    }

    #[test]
    fn mix_range_defaults_and_custom_values() {
        assert_eq!(mix_range(None), (0.4, 0.4));
        assert_eq!(mix_range(Some(&profile(Some(0.3), Some(0.8)))), (0.3, 0.8));
        assert_eq!(mix_range(Some(&profile(Some(0.9), Some(0.5)))), (0.9, 0.9));
    }

    #[test]
    fn overlay_mix_is_a_tenth_of_the_minimum() {
        assert!((calc_overlay_mix(Some(&profile(Some(0.5), None))) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn measured_mix_grows_with_distance_until_it_saturates() {
        let moved = |x| measured(&[], &[("b", [0.0, 0.0])], &[("b", [x, 0.0])]);
        // Saturates at 0.1 × 1000 units.
        assert_eq!(mix(Some(&moved(0.0)), false), 0.5);
        assert_eq!(mix(Some(&moved(50.0)), false), 0.75);
        assert_eq!(mix(Some(&moved(900.0)), false), 1.0);
    }

    #[test]
    fn unmeasured_mix_uses_pose_type_similarity() {
        assert_eq!(mix(None, true), 0.5);
        assert_eq!(mix(None, false), 0.75);
        let empty = measured(&[], &[], &[]);
        assert_eq!(mix(Some(&empty), false), 0.75);
    }
}
