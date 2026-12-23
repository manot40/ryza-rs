use super::*;
use crate::controllers::TrackStatus;
use crate::controllers::test_support::{FakeTracks, SeqRandom, TrackOp};
use crate::types::{BasePose, FixedGestureBinding, IdleGroupIds, PoseTypeSet};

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
fn group_applies_checks_sitting_and_pose_lists() {
    let mut g = group("g", "B", "a", 1.0);
    assert!(group_applies(&g, "idle_1", DEFAULT_SITTING_ID));
    g.applicable_sitting_ids = Some("sitting_agura, standing".into());
    assert!(!group_applies(&g, "idle_1", DEFAULT_SITTING_ID));
    assert!(group_applies(&g, "idle_1", "standing"));
    g.applicable_sitting_ids = Some(String::new());
    g.applicable_pose_ids = Some("idle_1,idle_2".into());
    assert!(group_applies(&g, "idle_2", DEFAULT_SITTING_ID));
    assert!(!group_applies(&g, "idle_3", DEFAULT_SITTING_ID));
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
    assert!((anim_time_scale(&g, g.profile("happy"), "strong") - 1.65).abs() < 1e-6);
    assert!((anim_time_scale(&g, g.profile("happy"), "normal") - 1.1).abs() < 1e-6);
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
    assert!((rank_blend(Some(&g1), &g2, &pc) - 1.0).abs() < 1e-6);
    assert!((rank_blend(Some(&g1), &g1, &pc) - 0.4).abs() < 1e-6);
    let unknown = group("gx", "B", "c", 1.0);
    assert!((rank_blend(Some(&g1), &unknown, &pc) - 0.6).abs() < 1e-6);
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
        &ProjectConfig::default(),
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
        &ProjectConfig::default(),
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
        &ProjectConfig::default(),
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
        OccupancyKind::Arm,
        None,
        None,
        false,
        &mut tracks,
        &ProjectConfig::default(),
        &mut SeqRandom::constant(0.5),
    );
    let empty = |track| TrackOp::SetEmpty { track, mix: 0.45 };
    assert_eq!(tracks.ops, [empty(8), empty(9)]);
}

#[test]
fn apply_layer_skips_same_animations_unless_immediate() {
    let g = group("g", "B", "a", 1.0);
    let mut tracks = FakeTracks::with_animations(&["a"]);
    let mut apply = |immediate| {
        apply_layer(
            OccupancyKind::Arm,
            Some(&g),
            Some(&g),
            immediate,
            &mut tracks,
            &ProjectConfig::default(),
            &mut SeqRandom::constant(0.5),
        );
        std::mem::take(&mut tracks.ops)
    };
    assert_eq!(apply(false), []);
    assert_eq!(apply(true).len(), 2);
}

/// Context over `gesture` with explicit intensity tables.
fn context<'a>(
    gesture: &'a GestureData,
    sitting_id: &'a str,
    intensity: Option<&'a IntensityProfile>,
) -> MotionContext<'a> {
    MotionContext {
        intensity,
        ..MotionContext::new(gesture, "neutral", "normal", "low", sitting_id)
    }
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
    let ctx = context(&g, DEFAULT_SITTING_ID, Some(&ip));
    let pick = |kind, anims: &[&str]| {
        let tracks = FakeTracks::with_animations(anims);
        let mut rng = SeqRandom::constant(0.5);
        ctx.pick_layer_group(kind, "idle", "", false, &tracks, &mut rng)
    };
    assert_eq!(pick(OccupancyKind::Arm, &["a1", "a2", "t1"]), Some(1));
    assert_eq!(pick(OccupancyKind::Arm, &["a1"]), None);
    assert_eq!(
        pick(OccupancyKind::Torso, &["a1", "a2", "t1"]),
        None,
        "torso uses by-pose-type weights only"
    );
}

/// A weighted arm group plus the posture's (unweighted) rest group.
fn rest_gesture() -> (GestureData, IntensityProfile) {
    let mut g = gesture_with_groups(vec![
        group("busy", "B", "busy", 0.0),
        group("rest", "FG", "rest", 0.0),
    ]);
    g.project_config.arm_in_out_part_config = Some(ArmInOutPartConfig {
        idle_group_ids: Some(IdleGroupIds {
            by_posture: [(DEFAULT_SITTING_ID.to_owned(), "rest".to_owned())]
                .into_iter()
                .collect(),
            default: None,
        }),
        ..ArmInOutPartConfig::default()
    });
    let ip = IntensityProfile {
        arm_group_weights: [("busy".to_owned(), 1.0)].into_iter().collect(),
        ..IntensityProfile::default()
    };
    (g, ip)
}

#[test]
fn pick_layer_group_prefers_rest_group_when_asked_or_without_weights() {
    let (g, ip) = rest_gesture();
    let tracks = FakeTracks::with_animations(&["busy", "rest"]);
    let pick = |intensity, prefer_rest| {
        context(&g, DEFAULT_SITTING_ID, intensity).pick_layer_group(
            OccupancyKind::Arm,
            "idle",
            "",
            prefer_rest,
            &tracks,
            &mut SeqRandom::constant(0.5),
        )
    };
    assert_eq!(pick(Some(&ip), true), Some(1));
    assert_eq!(pick(Some(&ip), false), Some(0));
    assert_eq!(pick(None, false), Some(1));
}

#[test]
fn start_idle_snaps_to_the_pose_type_with_resting_arms() {
    let (mut g, mut ip) = rest_gesture();
    ip.base_poses = vec![
        BasePose {
            id: "crossed_idle".into(),
            pose_type_ids: vec!["posetype_02".into()],
            ..BasePose::default()
        },
        BasePose {
            id: "free_idle".into(),
            pose_type_ids: vec![DEFAULT_POSE_TYPE.into()],
            ..BasePose::default()
        },
    ];
    let profile = EmotionProfile {
        intensity_profiles: [("normal".to_owned(), ip)].into_iter().collect(),
        ..EmotionProfile::default()
    };
    g.emotional_gesture
        .emotion_profiles
        .insert("neutral".into(), profile);
    // A transition table must not move the first idle off the requested pose type.
    g.emotional_gesture.pose_type_sets = vec![PoseTypeSet {
        previous_id: "posetype_02".into(),
        new_id: DEFAULT_POSE_TYPE.into(),
        weight: Some(1.0),
    }];
    let ctx = MotionContext::new(&g, "neutral", "normal", "low", DEFAULT_SITTING_ID);
    let mut tracks = FakeTracks::with_animations(&["crossed_idle", "free_idle", "busy", "rest"]);
    let mut motion = MotionController::new();
    motion.set_pose_type("posetype_02");

    motion.start_idle(&mut tracks, &ctx, &mut SeqRandom::constant(0.5));

    let played: Vec<_> = tracks
        .ops
        .iter()
        .filter_map(|op| match op {
            TrackOp::Set { track, name, .. } => Some((*track, name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(played, [(IDLE_TRACK, "crossed_idle"), (8, "rest")]);
    assert!(
        matches!(&tracks.ops[0], TrackOp::Set { params, .. } if params.mix_duration == Some(0.0)),
        "{:?}",
        tracks.ops[0]
    );
    assert_eq!(motion.pose_type(), "posetype_02");
}

#[test]
fn switch_sitting_leaves_an_idle_only_when_the_new_sitting_id_forbids_it() {
    let pose = |id: &str, sitting: &str| BasePose {
        id: id.into(),
        applicable_sitting_ids: vec![sitting.into()],
        pose_type_ids: vec![DEFAULT_POSE_TYPE.into()],
        ..BasePose::default()
    };
    let ip = IntensityProfile {
        base_poses: vec![
            pose("sit_idle", DEFAULT_SITTING_ID),
            pose("agura_idle", "sitting_agura"),
        ],
        ..IntensityProfile::default()
    };
    let g = gesture_with_groups(vec![]);
    let ctx = context(&g, "sitting_agura", Some(&ip));
    let idle_after = |current: &str| {
        let mut tracks = FakeTracks::with_animations(&["sit_idle", "agura_idle"]);
        let mut rng = SeqRandom::constant(0.5);
        MotionController::new().switch_sitting(&mut tracks, current, &ctx, &mut rng);
        tracks.ops.into_iter().find_map(|op| match op {
            TrackOp::Set { track, name, .. } if track == IDLE_TRACK => Some(name),
            _ => None,
        })
    };
    assert_eq!(idle_after("sit_idle").as_deref(), Some("agura_idle"));
    assert_eq!(idle_after("agura_idle"), None);
}

#[test]
fn unmuting_restores_the_layers_that_were_muted() {
    let g = gesture_with_groups(vec![group("g1", "C", "legs", 1.0)]);
    let ctx = context(&g, DEFAULT_SITTING_ID, None);
    let mut tracks = FakeTracks::with_animations(&["legs"]);
    let mut motion = MotionController::new();
    let mut rng = SeqRandom::constant(0.5);
    motion.sync_additives("idle", SyncMode::Repick, &mut tracks, &ctx, &mut rng);
    tracks.ops.clear();

    motion.mute_additives(Mute::All, &mut tracks, &g, &mut rng);
    motion.sync_additives("idle", SyncMode::Repick, &mut tracks, &ctx, &mut rng);
    assert_eq!(tracks.ops.len(), ADD_TRACKS.len(), "{:?}", tracks.ops);
    tracks.ops.clear();

    motion.mute_additives(Mute::Off, &mut tracks, &g, &mut rng);
    assert!(
        matches!(&tracks.ops[0], TrackOp::Set { track: 13, name, .. } if name == "legs"),
        "{:?}",
        tracks.ops
    );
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
    let idles =
        |sitting| context(&g, sitting, Some(&ip)).idles_for_type(&tracks, DEFAULT_POSE_TYPE);
    let first = (Cow::from("motion_A_001_idle"), 1.0);
    assert_eq!(idles(DEFAULT_SITTING_ID), std::slice::from_ref(&first));
    assert_eq!(
        idles("standing"),
        [first, (Cow::from("motion_A_002_idle"), 3.0)]
    );
}

#[test]
fn idles_for_type_falls_back_to_builtin_idles() {
    let g = GestureData::default();
    let tracks = FakeTracks::with_animations(&["motion_A_005_idle"]);
    let idles = context(&g, DEFAULT_SITTING_ID, None).idles_for_type(&tracks, "posetype_99");
    assert_eq!(idles, [(Cow::from("motion_A_005_idle"), 1.0)]);
}

#[test]
fn reroll_idle_switches_idle_and_schedules_next_gap() {
    let (g, ip) = idle_gesture();
    let mut tracks = FakeTracks::with_animations(&["motion_A_001_idle", "motion_A_002_idle"]);
    let ctx = MotionContext {
        time_scale: 1.2,
        ..context(&g, "standing", Some(&ip))
    };
    let mut motion = MotionController::new();
    let mut rng = SeqRandom::constant(0.9);
    assert!(motion.reroll_idle(&mut tracks, "motion_A_001_idle", &ctx, &mut rng));
    let TrackOp::Set {
        track: IDLE_TRACK,
        name,
        params,
        ..
    } = &tracks.ops[0]
    else {
        panic!("expected an idle switch, got {:?}", tracks.ops[0]);
    };
    assert_eq!(name, "motion_A_002_idle");
    assert!(params.mix_duration.is_some_and(|m| m > 0.0), "{params:?}");
    assert_eq!(params.time_scale, Some(1.2));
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
    let ctx = context(&g, DEFAULT_SITTING_ID, Some(&ip));
    let mut rng = SeqRandom::constant(0.5);
    assert!(!MotionController::new().reroll_idle(&mut tracks, "x", &ctx, &mut rng));
    assert_eq!(tracks.ops, []);
}

#[test]
fn unlisted_idles_are_freehand() {
    let g = GestureData::default();
    let ctx = context(&g, DEFAULT_SITTING_ID, None);
    assert_eq!(ctx.pose_types("unknown"), [DEFAULT_POSE_TYPE]);
}

#[test]
fn standing_emotion_pool_weights_camera_lean_by_emotion() {
    let g = GestureData::default();
    let tracks = FakeTracks::with_animations(&[
        "motion_A_001_idle",
        "motion_A_002_idle",
        "motion_A_003_idle",
        "motion_A_004_idle",
        "motion_A_005_idle",
        "motion_A_006_idle",
        "motion_A_007_idle",
    ]);
    let lean_weight = |emotion: &str| {
        MotionContext::new(&g, emotion, "normal", "low", "standing")
            .idles_for_type(&tracks, DEFAULT_POSE_TYPE)
            .into_iter()
            .find(|(name, _)| name == "motion_A_007_idle")
            .map(|(_, w)| w)
    };
    assert_eq!(lean_weight("tease"), Some(4.0));
    assert_eq!(lean_weight("cuddle"), Some(4.0));
    assert_eq!(lean_weight("happy"), Some(1.5));
    assert_eq!(lean_weight("neutral"), Some(0.3));
    assert_eq!(lean_weight("sad"), None);
    assert_eq!(lean_weight("crying"), None);
    assert_eq!(lean_weight("angry"), None);
}

#[test]
fn sitting_emotion_pool_matches_emotion_and_filters_agura_leg_tilts() {
    let g = GestureData::default();
    let all_sitting: Vec<String> = (1..=34).map(|n| format!("motion_A_{n:03}_idle")).collect();
    let refs: Vec<&str> = all_sitting.iter().map(String::as_str).collect();
    let tracks = FakeTracks::with_animations(&refs);

    let names_for = |emotion: &str, sitting: &str| -> Vec<String> {
        MotionContext::new(&g, emotion, "normal", "low", sitting)
            .idles_for_type(&tracks, DEFAULT_POSE_TYPE)
            .into_iter()
            .map(|(n, _)| n.into_owned())
            .collect()
    };

    let happy = names_for("happy", DEFAULT_SITTING_ID);
    assert!(happy.contains(&"motion_A_008_idle".to_owned()));
    assert!(happy.contains(&"motion_A_025_idle".to_owned()));

    let sad = names_for("sad", DEFAULT_SITTING_ID);
    assert!(!sad.contains(&"motion_A_008_idle".to_owned()));
    assert!(!sad.contains(&"motion_A_025_idle".to_owned()));
    assert!(sad.contains(&"motion_A_029_idle".to_owned()));
    assert!(sad.contains(&"motion_A_032_idle".to_owned()));

    let sad_agura = names_for("sad", "sitting_agura");
    assert!(!sad_agura.contains(&"motion_A_029_idle".to_owned()));
    assert!(!sad_agura.contains(&"motion_A_032_idle".to_owned()));

    let angry = names_for("angry", DEFAULT_SITTING_ID);
    assert!(angry.contains(&"motion_A_010_idle".to_owned()));
    assert!(!angry.contains(&"motion_A_008_idle".to_owned()));
}

#[test]
fn pin_gesture_locks_its_layer_across_mute_and_sync_until_cleared() {
    let g = gesture_with_groups(vec![
        group("grp_fg_004", "FG", "behind_back", 1.0),
        group("grp_eh_11", "EH", "sway", 1.0),
    ]);
    let mut tracks = FakeTracks::with_animations(&["behind_back", "sway"]);
    let mut motion = MotionController::new();
    let mut rng = SeqRandom::constant(0.5);

    assert!(!motion.pin_gesture(Some("missing"), &mut tracks, &g, &mut rng));
    assert!(motion.pin_gesture(Some("grp_fg_004"), &mut tracks, &g, &mut rng));
    assert!(
        tracks
            .ops
            .iter()
            .any(|op| matches!(op, TrackOp::Set { track: 8, name, .. } if name == "behind_back")),
        "{:?}",
        tracks.ops
    );
    tracks.ops.clear();

    // Muting additives for a pinned base pose keeps the pinned arm tracks (8/9) alive.
    motion.mute_additives(Mute::Pose, &mut tracks, &g, &mut rng);
    assert!(
        !tracks
            .ops
            .iter()
            .any(|op| matches!(op, TrackOp::SetEmpty { track: 8 | 9, .. })),
        "{:?}",
        tracks.ops
    );
    tracks.ops.clear();

    // Clearing the pinned gesture while additives are muted fades its tracks out.
    assert!(motion.pin_gesture(None, &mut tracks, &g, &mut rng));
    assert!(
        tracks
            .ops
            .iter()
            .any(|op| matches!(op, TrackOp::SetEmpty { track: 8, .. })),
        "{:?}",
        tracks.ops
    );
}

/// Tracks whose latest op left a clip playing.
fn playing(tracks: &FakeTracks) -> Vec<usize> {
    let mut on = std::collections::BTreeSet::new();
    for op in &tracks.ops {
        match op {
            TrackOp::Set { track, .. } => {
                on.insert(*track);
            }
            TrackOp::SetEmpty { track, .. } => {
                on.remove(track);
            }
            _ => {}
        }
    }
    on.into_iter().collect()
}

#[test]
fn a_tap_reaction_silences_a_pinned_gesture_until_it_ends() {
    let g = gesture_with_groups(vec![group("peace", "B", "peace", 1.0)]);
    let mut tracks = FakeTracks::with_animations(&["peace"]);
    let mut motion = MotionController::new();
    let mut rng = SeqRandom::constant(0.5);
    motion.pin_gesture(Some("peace"), &mut tracks, &g, &mut rng);
    assert_eq!(playing(&tracks), [8]);

    motion.mute_additives(Mute::All, &mut tracks, &g, &mut rng);
    assert_eq!(playing(&tracks), [0; 0]);

    motion.mute_additives(Mute::Pose, &mut tracks, &g, &mut rng);
    assert_eq!(playing(&tracks), [8]);
}

#[test]
fn a_gesture_pinned_during_a_tap_reaction_waits_for_its_end() {
    let g = gesture_with_groups(vec![group("peace", "B", "peace", 1.0)]);
    let mut tracks = FakeTracks::with_animations(&["peace"]);
    let mut motion = MotionController::new();
    let mut rng = SeqRandom::constant(0.5);
    motion.mute_additives(Mute::All, &mut tracks, &g, &mut rng);

    motion.pin_gesture(Some("peace"), &mut tracks, &g, &mut rng);
    assert_eq!(playing(&tracks), [0; 0]);

    motion.mute_additives(Mute::Off, &mut tracks, &g, &mut rng);
    assert_eq!(playing(&tracks), [8]);
}

#[test]
fn pinning_a_gesture_on_another_layer_drops_the_previous_pin() {
    let g = gesture_with_groups(vec![
        group("peace", "B", "peace", 1.0),
        group("sway", "E", "sway", 1.0),
    ]);
    let mut tracks = FakeTracks::with_animations(&["peace", "sway"]);
    let mut motion = MotionController::new();
    let mut rng = SeqRandom::constant(0.5);
    motion.pin_gesture(Some("peace"), &mut tracks, &g, &mut rng);
    motion.pin_gesture(Some("sway"), &mut tracks, &g, &mut rng);
    assert_eq!(playing(&tracks), [11]);
}

#[test]
fn a_pinned_pose_keeps_the_leg_layer_only_when_cross_legged() {
    let legs_after_pin = |sitting: &str| {
        let g = gesture_with_groups(vec![group("legs", "C", "legs", 1.0)]);
        let ctx = context(&g, sitting, None);
        let mut tracks = FakeTracks::with_animations(&["legs", "pose"]);
        let mut motion = MotionController::new();
        let mut rng = SeqRandom::constant(0.5);
        motion.sync_additives("idle", SyncMode::Repick, &mut tracks, &ctx, &mut rng);
        motion.pin_idle(&mut tracks, "idle", "pose", &ctx, &mut rng);
        playing(&tracks).contains(&13)
    };
    assert!(legs_after_pin("sitting_agura"));
    assert!(!legs_after_pin(DEFAULT_SITTING_ID));
}

#[test]
fn reroll_idle_takes_the_pose_type_of_the_idle_it_picked() {
    let (mut g, mut ip) = idle_gesture();
    ip.base_poses = vec![BasePose {
        id: "motion_A_007_idle".into(),
        pose_type_ids: vec!["lean".into()],
        ..BasePose::default()
    }];
    let mut profile = EmotionProfile::default();
    profile.intensity_profiles.insert("normal".into(), ip);
    g.emotional_gesture
        .emotion_profiles
        .insert("tease".into(), profile);
    let mut tracks = FakeTracks::with_animations(&["motion_A_007_idle"]);
    let ctx = MotionContext::new(&g, "tease", "normal", "low", "standing");
    let mut motion = MotionController::new();
    motion.reroll_idle(&mut tracks, "x", &ctx, &mut SeqRandom::constant(0.5));
    assert_eq!(motion.pose_type(), "lean");
}
