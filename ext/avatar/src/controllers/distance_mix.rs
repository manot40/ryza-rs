//! Pose-distance idle crossfade durations (port of
//! `legacy/src/lib/avatar/engine/distance-mix.ts`).
//!
//! When measured idle poses (`MixDurationPoses`) match the live skeleton, the crossfade
//! scales with the average bone travel; otherwise it falls back to pose-type similarity.

use super::{RandomSource, contains_ignore_ascii_case, hash_hex, swap_hash_halves};
use crate::types::{EmotionProfile, MixDurationPoses, ProjectConfig, positive_or};

/// Bone travel (world units) that reaches ~63% of the mix range (`1 - e^-1`).
pub const POSE_DISTANCE_SCALE: f32 = 180.0;
/// Default `mixDurationMin` seconds.
pub const DEFAULT_MIX_MIN: f32 = 0.4;
/// Default `mixDurationSaturationRatio`.
pub const DEFAULT_SATURATION_RATIO: f32 = 0.1;
/// Bone-name fragments excluded from pose distance (legacy `/control_|_IK|template_|aim_|roll_/i`).
pub const EXCLUDED_BONE_PATTERNS: [&str; 5] = ["control_", "_ik", "template_", "aim_", "roll_"];

/// Crossfade range in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MixRange {
    /// Shortest crossfade.
    pub min: f32,
    /// Longest crossfade.
    pub max: f32,
}

/// Measured poses were taken from the live skeleton (exact, half-swapped, or suffix match).
#[must_use]
pub fn is_mix_hash_valid(bag: Option<&MixDurationPoses>, live_skel_hash: &str) -> bool {
    let Some(source) = bag.and_then(|b| b.source_hash.as_deref()) else {
        return false;
    };
    if source.is_empty() || live_skel_hash.is_empty() {
        return false;
    }
    let src = hash_hex(source);
    let live = hash_hex(live_skel_hash);
    if src.is_empty() || live.is_empty() {
        return false;
    }
    src == live || swap_hash_halves(&src) == live || src.ends_with(&live) || live.ends_with(&src)
}

/// `name` has at least one measured bone with an `[x, y]` pair.
#[must_use]
pub fn has_pose_bones(name: &str, bag: Option<&MixDurationPoses>) -> bool {
    bag.and_then(|b| b.anim_poses.get(name))
        .is_some_and(|bones| bones.values().any(|xy| xy.len() >= 2))
}

/// Bone excluded from distance measurement (control/IK/template/aim/roll rigs).
#[must_use]
pub fn is_excluded_bone(name: &str) -> bool {
    EXCLUDED_BONE_PATTERNS
        .iter()
        .any(|pattern| contains_ignore_ascii_case(name, pattern))
}

/// Mean world distance between matching deform bones of two measured poses; `0` if unknown.
#[must_use]
pub fn calc_pose_distance(from: &str, to: &str, bag: Option<&MixDurationPoses>) -> f32 {
    let Some(poses) = bag.map(|b| &b.anim_poses) else {
        return 0.0;
    };
    let (Some(pa), Some(pb)) = (poses.get(from), poses.get(to)) else {
        return 0.0;
    };
    let mut sum = 0.0;
    let mut n = 0u32;
    for (bone, a) in pa {
        if is_excluded_bone(bone) {
            continue;
        }
        let Some(b) = pb.get(bone) else { continue };
        if a.len() < 2 || b.len() < 2 {
            continue;
        }
        sum += (a[0] - b[0]).hypot(a[1] - b[1]);
        n += 1;
    }
    if n > 0 {
        #[expect(clippy::cast_precision_loss, reason = "bone counts are tiny")]
        let n = n as f32;
        sum / n
    } else {
        0.0
    }
}

/// Profile mix range (`min` defaults to 0.4, `max` to `min`, `max >= min`).
#[must_use]
pub fn get_mix_range(profile: Option<&EmotionProfile>) -> MixRange {
    let min = positive_or(profile.and_then(|p| p.mix_duration_min), DEFAULT_MIX_MIN);
    let max = positive_or(profile.and_then(|p| p.mix_duration_max), min).max(min);
    MixRange { min, max }
}

fn saturation_ratio(pc: Option<&ProjectConfig>) -> f32 {
    positive_or(
        pc.and_then(|c| c.mix_duration_saturation_ratio),
        DEFAULT_SATURATION_RATIO,
    )
}

/// Crossfade for overlay tracks: `min * saturationRatio`.
#[must_use]
pub fn calc_overlay_mix(profile: Option<&EmotionProfile>, pc: Option<&ProjectConfig>) -> f32 {
    get_mix_range(profile).min * saturation_ratio(pc)
}

/// Gesture inputs for [`calc_mix_duration`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MixContext<'a> {
    /// Active emotion profile.
    pub profile: Option<&'a EmotionProfile>,
    /// Measured idle poses.
    pub poses: Option<&'a MixDurationPoses>,
    /// Live skeleton hash (`SkeletonData::hash`).
    pub live_skel_hash: &'a str,
    /// Project configuration.
    pub project: Option<&'a ProjectConfig>,
}

/// Idle-to-idle crossfade seconds (legacy `calcMixDuration`).
///
/// `shares_pose_type(from, to)` is only consulted when no measured poses apply; it reports
/// whether the two idles share any pose type.
pub fn calc_mix_duration(
    from: &str,
    to: &str,
    ctx: &MixContext<'_>,
    shares_pose_type: impl FnOnce(&str, &str) -> bool,
    rng: &mut impl RandomSource,
) -> f32 {
    let bag = ctx.poses;
    let range = get_mix_range(ctx.profile);
    let sat = saturation_ratio(ctx.project);
    let close = range.min * sat;
    if from.is_empty() || to.is_empty() || from == to {
        return close;
    }

    if is_mix_hash_valid(bag, ctx.live_skel_hash)
        || (has_pose_bones(from, bag) && has_pose_bones(to, bag))
    {
        let dist = calc_pose_distance(from, to, bag);
        let t = 1.0 - (-dist / POSE_DISTANCE_SCALE).exp();
        return close + t * (range.max - close);
    }

    if shares_pose_type(from, to) {
        close + rng.next_f32() * (range.min * (1.0 - sat))
    } else {
        range.min + rng.next_f32() * (range.max - range.min)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::controllers::test_support::SeqRandom;

    /// `(bone, [x, y])` rows of one measured pose.
    type PoseRows<'a> = &'a [(&'a str, &'a [f32])];

    fn bag(poses: &[(&str, PoseRows<'_>)]) -> MixDurationPoses {
        MixDurationPoses {
            source_hash: None,
            anim_poses: poses
                .iter()
                .map(|(anim, bones)| {
                    let bones: HashMap<String, Vec<f32>> = bones
                        .iter()
                        .map(|(b, xy)| ((*b).to_owned(), xy.to_vec()))
                        .collect();
                    ((*anim).to_owned(), bones)
                })
                .collect(),
        }
    }

    fn hashed(source: &str) -> MixDurationPoses {
        MixDurationPoses {
            source_hash: Some(source.to_owned()),
            anim_poses: HashMap::new(),
        }
    }

    fn profile(min: Option<f32>, max: Option<f32>) -> EmotionProfile {
        EmotionProfile {
            mix_duration_min: min,
            mix_duration_max: max,
            ..EmotionProfile::default()
        }
    }

    #[test]
    fn mix_hash_rejects_missing_or_empty_hashes() {
        assert!(!is_mix_hash_valid(None, "abc"));
        assert!(!is_mix_hash_valid(Some(&hashed("")), "abc"));
    }

    #[test]
    fn mix_hash_accepts_identical_hash() {
        assert!(is_mix_hash_valid(
            Some(&hashed("0123456789abcdef")),
            "0123456789abcdef"
        ));
    }

    #[test]
    fn mix_hash_accepts_swapped_halves() {
        assert!(is_mix_hash_valid(
            Some(&hashed("12345678abcdef01")),
            "abcdef0112345678"
        ));
    }

    #[test]
    fn mix_hash_accepts_prefix_suffix_matches() {
        assert!(is_mix_hash_valid(Some(&hashed("abcdef01")), "0000abcdef01"));
        assert!(is_mix_hash_valid(Some(&hashed("0000abcdef01")), "abcdef01"));
    }

    #[test]
    fn has_pose_bones_requires_an_xy_pair() {
        assert!(!has_pose_bones("idle", None));
        assert!(!has_pose_bones("idle", Some(&bag(&[]))));
        assert!(!has_pose_bones("idle", Some(&bag(&[("idle", &[])]))));
        assert!(has_pose_bones(
            "idle",
            Some(&bag(&[("idle", &[("bone1", &[0.0, 0.0])])]))
        ));
    }

    #[test]
    fn pose_distance_averages_deform_bones_and_skips_control_bones() {
        let b = bag(&[
            (
                "poseA",
                &[
                    ("bone1", &[0.0, 0.0]),
                    ("bone2", &[10.0, 20.0]),
                    ("control_aim", &[100.0, 100.0]),
                ],
            ),
            (
                "poseB",
                &[
                    ("bone1", &[3.0, 4.0]),
                    ("bone2", &[10.0, 20.0]),
                    ("control_aim", &[0.0, 0.0]),
                ],
            ),
        ]);
        let dist = calc_pose_distance("poseA", "poseB", Some(&b));
        assert!((dist - 2.5).abs() < 1e-4, "dist {dist}");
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
        assert_eq!(get_mix_range(None), MixRange { min: 0.4, max: 0.4 });
        assert_eq!(
            get_mix_range(Some(&profile(Some(0.3), Some(0.8)))),
            MixRange { min: 0.3, max: 0.8 }
        );
        assert_eq!(
            get_mix_range(Some(&profile(Some(0.9), Some(0.5)))),
            MixRange { min: 0.9, max: 0.9 }
        );
    }

    #[test]
    fn overlay_mix_uses_saturation_ratio() {
        let pc = ProjectConfig {
            mix_duration_saturation_ratio: Some(0.2),
            ..ProjectConfig::default()
        };
        let overlay = calc_overlay_mix(Some(&profile(Some(0.5), None)), Some(&pc));
        assert!((overlay - 0.1).abs() < 1e-4, "overlay {overlay}");
        let default_overlay = calc_overlay_mix(None, None);
        assert!(
            (default_overlay - 0.04).abs() < 1e-4,
            "default {default_overlay}"
        );
    }

    #[test]
    fn mix_duration_between_measured_poses_stays_in_range() {
        let b = bag(&[
            ("p1", &[("b", &[0.0, 0.0])]),
            ("p2", &[("b", &[10.0, 0.0])]),
        ]);
        let pc = ProjectConfig {
            mix_duration_saturation_ratio: Some(0.1),
            ..ProjectConfig::default()
        };
        let p = profile(Some(0.2), Some(1.0));
        let ctx = MixContext {
            profile: Some(&p),
            poses: Some(&b),
            live_skel_hash: "",
            project: Some(&pc),
        };
        let dur = calc_mix_duration(
            "p1",
            "p2",
            &ctx,
            |_, _| false,
            &mut SeqRandom::constant(0.5),
        );
        assert!((0.02..=1.0).contains(&dur), "dur {dur}");
        let t = 1.0 - (-10.0f32 / 180.0).exp();
        assert!((dur - (0.02 + t * (1.0 - 0.02))).abs() < 1e-6, "dur {dur}");
    }

    #[test]
    fn mix_duration_for_same_clip_is_the_close_mix() {
        let p = profile(Some(0.5), Some(1.0));
        let ctx = MixContext {
            profile: Some(&p),
            ..MixContext::default()
        };
        let dur = calc_mix_duration(
            "a",
            "a",
            &ctx,
            |_, _| panic!("not consulted"),
            &mut SeqRandom::constant(0.5),
        );
        assert!((dur - 0.05).abs() < 1e-6, "dur {dur}");
    }

    #[test]
    fn mix_duration_without_poses_uses_pose_type_similarity() {
        let p = profile(Some(0.5), Some(1.0));
        let ctx = MixContext {
            profile: Some(&p),
            ..MixContext::default()
        };
        let same = calc_mix_duration("a", "b", &ctx, |_, _| true, &mut SeqRandom::constant(1.0));
        assert!((same - (0.05 + 0.5 * 0.9)).abs() < 1e-6, "same {same}");
        let different =
            calc_mix_duration("a", "b", &ctx, |_, _| false, &mut SeqRandom::constant(0.5));
        assert!((different - 0.75).abs() < 1e-6, "different {different}");
    }
}
