//! `AvatarEngine` tests: prop diffing, load requests, events, commands, and input, all
//! headless (no GPU) with a [`RigSource`] that records requests instead of loading rigs.

use std::path::Path;
use std::sync::Arc;

use shared::{
    AssetError, AssetStore, AtlasVariant, Attitude, Emotion, FsAssetStore, LipSyncBus, TimeOfDay,
};

use super::source::asset_rel;
use super::*;
use crate::controllers::motion::ADD_TRACKS;
use crate::platform::{PointerAction, StageCommand, StageEvent, StageProps};
use crate::spine_rig::SpineRigError;
use crate::types::MaxFps;

/// Records every load request and fails it (no Spine fixtures are tracked).
#[derive(Debug, Default)]
struct RecordingSource {
    scenes: Vec<(String, TimeOfDay)>,
    skins: Vec<String>,
}

impl RigSource for RecordingSource {
    fn load_scene(
        &mut self,
        scene_key: &str,
        tod: TimeOfDay,
        _uploader: Option<&AtlasTextureUploader>,
    ) -> Result<LoadedScene, EngineError> {
        self.scenes.push((scene_key.to_owned(), tod));
        Err(EngineError::UnknownScene(scene_key.to_owned()))
    }

    fn load_skin(
        &mut self,
        skin_id: &str,
        _uploader: Option<&AtlasTextureUploader>,
    ) -> Result<SpineRig, EngineError> {
        self.skins.push(skin_id.to_owned());
        Err(EngineError::UnknownSkin(skin_id.to_owned()))
    }
}

fn engine() -> AvatarEngine<RecordingSource> {
    AvatarEngine::headless(RecordingSource::default()).with_bus(LipSyncBus::new())
}

fn stage_props(scene: Option<&str>, skin: Option<&str>) -> StageProps {
    StageProps {
        scene_key: scene.map(str::to_owned),
        skin_id: skin.map(str::to_owned),
        ..StageProps::default()
    }
}

fn events(engine: &mut AvatarEngine<RecordingSource>) -> Vec<StageEvent> {
    engine.drain_events().collect()
}

fn loads(engine: &AvatarEngine<RecordingSource>) -> (usize, usize) {
    (engine.source().scenes.len(), engine.source().skins.len())
}

// ---------------------------------------------------------------------------
// Prop diffing and load requests
// ---------------------------------------------------------------------------

#[test]
fn first_apply_without_scene_or_skin_is_ready_without_loading() {
    let mut engine = engine();

    engine.apply_props(&StageProps::default());

    assert_eq!(loads(&engine), (0, 0));
    assert_eq!(events(&mut engine), [StageEvent::Ready]);
}

#[test]
fn first_apply_requests_the_scene_at_its_time_of_day_and_the_skin() {
    let mut engine = engine();
    let props = StageProps {
        time_of_day: TimeOfDay::Ngt,
        ..stage_props(Some("stage_01_001_04"), Some("crf_skn_002_0001_99"))
    };

    engine.apply_props(&props);

    assert_eq!(
        engine.source().scenes,
        [("stage_01_001_04".to_owned(), TimeOfDay::Ngt)]
    );
    assert_eq!(engine.source().skins, ["crf_skn_002_0001_99"]);
}

#[test]
fn failed_loads_emit_one_error_each_and_no_ready() {
    let mut engine = engine();

    engine.apply_props(&stage_props(Some("stage_x"), Some("skin_x")));

    let events = events(&mut engine);
    assert_eq!(events.len(), 2, "events = {events:?}");
    assert!(
        events.iter().all(|e| matches!(e, StageEvent::Error { .. })),
        "events = {events:?}"
    );
}

#[test]
fn reapplying_identical_props_loads_nothing_and_emits_nothing() {
    let mut engine = engine();
    let props = stage_props(Some("stage_x"), Some("skin_x"));
    engine.apply_props(&props);
    let _ = events(&mut engine);

    engine.apply_props(&props);

    assert_eq!(loads(&engine), (1, 1));
    assert_eq!(events(&mut engine), []);
}

#[test]
fn expression_and_display_props_never_reload_rigs() {
    let mut engine = engine();
    let props = stage_props(Some("stage_x"), Some("skin_x"));
    engine.apply_props(&props);

    engine.apply_props(&StageProps {
        emotion: Emotion::parse("happy"),
        attitude: Attitude::parse("deny"),
        pose_type: Some("posetype_02".into()),
        rim_enabled: false,
        max_fps: MaxFps::Fps120,
        interactive: false,
        hidden: true,
        ..props
    });

    assert_eq!(loads(&engine), (1, 1));
}

#[test]
fn atlas_variant_change_without_a_character_reloads_nothing() {
    let mut engine = engine();
    let props = stage_props(None, Some("skin_x"));
    engine.apply_props(&props);
    let _ = events(&mut engine);

    engine.apply_props(&StageProps {
        atlas_variant: AtlasVariant::Nsfw,
        ..props
    });

    assert_eq!(loads(&engine), (0, 1));
    assert_eq!(events(&mut engine), []);
}

#[test]
fn time_of_day_change_reloads_only_the_scene() {
    let mut engine = engine();
    let props = stage_props(Some("stage_x"), Some("skin_x"));
    engine.apply_props(&props);

    engine.apply_props(&StageProps {
        time_of_day: TimeOfDay::Eve,
        ..props
    });

    assert_eq!(loads(&engine), (2, 1));
    assert_eq!(
        engine.source().scenes[1],
        ("stage_x".to_owned(), TimeOfDay::Eve)
    );
}

#[test]
fn skin_change_reloads_only_the_skin() {
    let mut engine = engine();
    let props = stage_props(Some("stage_x"), Some("skin_x"));
    engine.apply_props(&props);

    engine.apply_props(&StageProps {
        skin_id: Some("skin_y".into()),
        ..props
    });

    assert_eq!(loads(&engine), (1, 2));
    assert_eq!(engine.source().skins[1], "skin_y");
}

#[test]
fn pose_type_survives_skin_reload_and_clears_when_removed() {
    let mut engine = engine();
    let props = StageProps {
        pose_type: Some("posetype_02".into()),
        ..stage_props(None, Some("skin_x"))
    };
    engine.apply_props(&props);
    assert_eq!(engine.motion.pose_type(), "posetype_02");

    let swapped = StageProps {
        skin_id: Some("skin_y".into()),
        ..props
    };
    engine.apply_props(&swapped);
    assert_eq!(engine.motion.pose_type(), "posetype_02");

    engine.apply_props(&StageProps {
        pose_type: None,
        ..swapped
    });
    assert_eq!(engine.motion.pose_type(), "");
}

#[test]
fn clearing_the_skin_unloads_without_a_request_and_is_ready() {
    let mut engine = engine();
    let props = stage_props(None, Some("skin_x"));
    engine.apply_props(&props);
    let _ = events(&mut engine);

    engine.apply_props(&StageProps {
        skin_id: None,
        ..props
    });

    assert_eq!(loads(&engine), (0, 1));
    assert!(engine.stage().avatar.is_none());
    assert_eq!(events(&mut engine), [StageEvent::Ready]);
}

#[test]
fn applied_props_reflect_the_last_apply() {
    let mut engine = engine();
    let props = StageProps {
        rim_enabled: false,
        ..StageProps::default()
    };

    engine.apply_props(&props);

    assert_eq!(engine.applied_props(), Some(&props));
}

// ---------------------------------------------------------------------------
// Commands and input
// ---------------------------------------------------------------------------

#[test]
fn zoom_by_moves_the_zoom_target_within_limits() {
    let mut engine = engine();

    engine.command(&StageCommand::ZoomBy(0.5));
    assert!(
        (engine.camera().zoom() - 1.5).abs() < 1e-6,
        "zoom = {}",
        engine.camera().zoom()
    );

    engine.command(&StageCommand::ZoomBy(10.0));
    assert!(
        (engine.camera().zoom() - 2.5).abs() < 1e-6,
        "zoom = {}",
        engine.camera().zoom()
    );
}

#[test]
fn zoom_reset_restores_zoom_and_pan() {
    let mut engine = engine();
    engine.resize(540.0, 960.0);
    engine.command(&StageCommand::ZoomBy(0.5));
    engine.command(&StageCommand::PanBy { dx: 40.0, dy: 0.0 });

    engine.command(&StageCommand::ZoomReset);

    assert_eq!(engine.camera().zoom(), 1.0);
    assert_eq!(engine.camera().pan(), Vec2::ZERO);
}

#[test]
fn pan_by_before_layout_does_nothing() {
    let mut engine = engine();

    engine.command(&StageCommand::PanBy { dx: 40.0, dy: 20.0 });

    assert_eq!(engine.camera().pan(), Vec2::ZERO);
}

#[test]
fn pan_by_after_layout_moves_the_pan_in_world_units() {
    let mut engine = engine();
    engine.resize(540.0, 960.0);

    engine.command(&StageCommand::PanBy { dx: 40.0, dy: 0.0 });

    let pan = engine.camera().pan();
    assert!(pan.x > 0.0, "pan = {pan:?}");
    assert_eq!(pan.y, 0.0);
}

#[test]
fn set_gaze_target_engages_and_null_releases_the_gaze_pointer() {
    let mut engine = engine();

    engine.command(&StageCommand::SetGazeTarget(Some((120.0, 80.0))));
    assert_eq!(engine.gaze().pointer(), Some(Vec2::new(120.0, 80.0)));

    engine.command(&StageCommand::SetGazeTarget(None));
    assert_eq!(engine.gaze().pointer(), None);
}

#[test]
fn trigger_motion_without_a_character_emits_an_error() {
    let mut engine = engine();

    engine.command(&StageCommand::TriggerMotion("motion_A_001_idle".into()));

    let events = events(&mut engine);
    assert!(
        matches!(events.as_slice(), [StageEvent::Error { message }] if message.contains("motion_A_001_idle")),
        "events = {events:?}"
    );
}

#[test]
fn set_pose_parses_string_object_and_null() {
    assert_eq!(
        StageCommand::parse("setPose", &serde_json::json!("motion_A_015_idle")).unwrap(),
        StageCommand::SetPose(Some("motion_A_015_idle".into()))
    );
    assert_eq!(
        StageCommand::parse(
            "setPose",
            &serde_json::json!({ "name": "motion_A_002_idle" })
        )
        .unwrap(),
        StageCommand::SetPose(Some("motion_A_002_idle".into()))
    );
    assert_eq!(
        StageCommand::parse("setPose", &serde_json::Value::Null).unwrap(),
        StageCommand::SetPose(None)
    );
    assert_eq!(
        StageCommand::parse("setPose", &serde_json::json!("")).unwrap(),
        StageCommand::SetPose(None)
    );
}

#[test]
fn set_pose_without_a_character_emits_an_error_and_null_is_quiet() {
    let mut engine = engine();

    engine.command(&StageCommand::SetPose(None));
    assert_eq!(events(&mut engine), []);

    engine.command(&StageCommand::SetPose(Some("motion_A_015_idle".into())));
    let events = events(&mut engine);
    assert!(
        matches!(events.as_slice(), [StageEvent::Error { message }] if message.contains("motion_A_015_idle")),
        "events = {events:?}"
    );
}

#[test]
fn set_gesture_parses_string_object_and_null() {
    assert_eq!(
        StageCommand::parse("setGesture", &serde_json::json!("grp_fg_004")).unwrap(),
        StageCommand::SetGesture(Some("grp_fg_004".into()))
    );
    assert_eq!(
        StageCommand::parse("setGesture", &serde_json::json!({ "id": "grp_eh_11" })).unwrap(),
        StageCommand::SetGesture(Some("grp_eh_11".into()))
    );
    assert_eq!(
        StageCommand::parse("setGesture", &serde_json::Value::Null).unwrap(),
        StageCommand::SetGesture(None)
    );
    assert_eq!(
        StageCommand::parse("setGesture", &serde_json::json!("")).unwrap(),
        StageCommand::SetGesture(None)
    );
}

#[test]
fn set_gesture_without_a_character_emits_an_error_and_null_is_quiet() {
    let mut engine = engine();

    engine.command(&StageCommand::SetGesture(None));
    assert_eq!(events(&mut engine), []);

    engine.command(&StageCommand::SetGesture(Some("grp_fg_004".into())));
    let events = events(&mut engine);
    assert!(
        matches!(events.as_slice(), [StageEvent::Error { message }] if message.contains("grp_fg_004")),
        "events = {events:?}"
    );
}

#[test]
fn tap_without_a_character_emits_nothing() {
    let mut engine = engine();
    engine.resize(540.0, 960.0);

    engine.command(&StageCommand::TapAt { x: 270.0, y: 300.0 });
    engine.pointer(PointerAction::Tap { x: 270.0, y: 300.0 });

    assert_eq!(events(&mut engine), []);
}

#[test]
fn gaze_pointer_action_sets_the_gaze_pointer() {
    let mut engine = engine();

    engine.pointer(PointerAction::Gaze {
        x: 10.0,
        y: 20.0,
        on: true,
    });

    assert_eq!(engine.gaze().pointer(), Some(Vec2::new(10.0, 20.0)));
}

#[test]
fn wheel_up_zooms_in_and_down_zooms_out_one_step() {
    let mut engine = engine();

    engine.wheel(-1.0);
    assert!((engine.camera().zoom() - 1.25).abs() < 1e-6);
    engine.wheel(3.0);
    assert!((engine.camera().zoom() - 1.0).abs() < 1e-6);
    engine.wheel(0.0);
    assert!((engine.camera().zoom() - 1.0).abs() < 1e-6);
}

#[test]
fn avatar_view_maps_screen_points_into_avatar_local_space_under_zoom_and_pan() {
    let mut engine = engine();
    engine.apply_props(&stage_props(None, Some("crf_skn_002_0001_99")));
    engine.resize(540.0, 960.0);
    engine.command(&StageCommand::ZoomBy(0.75));
    engine.command(&StageCommand::PanBy {
        dx: 80.0,
        dy: -40.0,
    });
    for _ in 0..30 {
        engine.step(1.0 / 60.0);
    }

    let view = engine.view().expect("view");
    let placement = engine.shown_placement().expect("placement");
    assert!(placement.scale > 1.2, "zoomed scale = {}", placement.scale);
    let av_view = engine.avatar_view().expect("avatar_view");
    let css = Vec2::new(200.0, 350.0);
    let expected =
        (screen_to_world(view, css) - Vec2::new(placement.x, placement.y)) / placement.scale;
    let actual = screen_to_world(&av_view, css);
    assert!(
        (actual - expected).length() < 1e-3,
        "actual={actual:?} expected={expected:?}"
    );
}

// ---------------------------------------------------------------------------
// Layout and frame step
// ---------------------------------------------------------------------------

#[test]
fn resize_frames_a_view_matching_the_viewport_aspect() {
    let mut engine = engine();

    engine.resize(540.0, 960.0);

    let view = engine.view().copied().unwrap();
    assert_eq!((view.css_w, view.css_h), (540.0, 960.0));
    let aspect = view.world_w / view.world_h;
    assert!((aspect - 540.0 / 960.0).abs() < 1e-4, "aspect = {aspect}");
}

#[test]
fn zero_size_layout_clears_the_view() {
    let mut engine = engine();
    engine.resize(540.0, 960.0);

    engine.resize(0.0, 960.0);

    assert!(engine.view().is_none());
}

#[test]
fn step_clamps_long_frames_to_the_max_frame_dt() {
    let mut long = engine();
    let mut capped = engine();
    long.command(&StageCommand::ZoomBy(1.0));
    capped.command(&StageCommand::ZoomBy(1.0));

    long.step(10.0);
    capped.step(crate::controllers::MAX_FRAME_DT);

    assert_eq!(long.camera().shown_zoom(), capped.camera().shown_zoom());
    assert!(long.camera().shown_zoom() < 2.0);
}

#[test]
fn step_without_rigs_or_layout_is_a_no_op_that_does_not_panic() {
    let mut engine = engine();

    for dt in [0.0, f32::NAN, -1.0, 0.016, 5.0] {
        engine.step(dt);
    }

    assert_eq!(events(&mut engine), []);
}

#[test]
fn talk_detector_holds_through_short_silences_then_releases() {
    let mut talk = TalkDetector::default();

    assert!(talk.update(0.016, LipSyncLevel::Voice(0.5)));
    assert!(talk.update(TALK_HOLD / 2.0, LipSyncLevel::Voice(0.0)));
    assert!(!talk.update(TALK_HOLD, LipSyncLevel::Voice(0.0)));
}

#[test]
fn talk_detector_treats_a_playing_envelope_as_talking() {
    let mut talk = TalkDetector::default();

    assert!(talk.update(0.016, LipSyncLevel::Envelope(0.0)));
}

#[test]
fn talk_detector_ignores_voice_below_the_threshold() {
    let mut talk = TalkDetector::default();

    assert!(!talk.update(0.016, LipSyncLevel::Voice(TALK_THRESHOLD / 2.0)));
}

#[test]
fn panel_frac_matches_legacy_fit_ui() {
    assert!((panel_frac(1000.0) - 0.34).abs() < 1e-6);
    assert!((panel_frac(500.0) - 0.48).abs() < 1e-6);
    assert!((panel_frac(300.0) - 0.55).abs() < 1e-6);
}

// ---------------------------------------------------------------------------
// AssetRigSource
// ---------------------------------------------------------------------------

#[test]
fn asset_rel_strips_the_web_assets_prefix() {
    assert_eq!(asset_rel("assets/spine/a.skel"), "spine/a.skel");
    assert_eq!(asset_rel("/assets/spine/a.skel"), "spine/a.skel");
    assert_eq!(asset_rel("spine/a.skel"), "spine/a.skel");
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn source_at(root: &Path) -> AssetRigSource {
    AssetRigSource::new(Arc::new(FsAssetStore::new(root)), None, None)
}

const SKINS: &str = r#"[
  {"id":"crf_skn_002_0001_01","hasSpine":true,"skel":"assets/spine/a/s01.skel","atlas":"assets/spine/a/s01.atlas"},
  {"id":"crf_skn_002_0001_99","hasSpine":true,"skel":"assets/spine/a/s99.skel","atlas":"assets/spine/a/s99.atlas"},
  {"id":"crf_skn_002_0002_01","hasSpine":true,"skel":"assets/spine/b/s01.skel","atlas":"assets/spine/b/s01.atlas"},
  {"id":"crf_skn_002_0003_99","hasSpine":false}
]"#;

fn resolved(source: &mut AssetRigSource, id: &str) -> String {
    source.resolve_skin(id).unwrap().id
}

#[test]
fn resolve_skin_prefers_the_exact_id() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/skins.json", SKINS);
    let mut source = source_at(temp.path());

    assert_eq!(
        resolved(&mut source, "crf_skn_002_0001_01"),
        "crf_skn_002_0001_01"
    );
}

#[test]
fn resolve_skin_falls_back_to_the_outfits_other_posture() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/skins.json", SKINS);
    let mut source = source_at(temp.path());

    assert_eq!(
        resolved(&mut source, "crf_skn_002_0002_99"),
        "crf_skn_002_0002_01"
    );
}

#[test]
fn resolve_skin_falls_back_to_the_default_outfit_for_preview_only_skins() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/skins.json", SKINS);
    let mut source = source_at(temp.path());

    assert_eq!(
        resolved(&mut source, "crf_skn_002_0003_99"),
        "crf_skn_002_0001_99"
    );
}

#[test]
fn resolve_skin_fails_when_no_skin_has_a_rig() {
    let temp = tempfile::tempdir().unwrap();
    write(
        temp.path(),
        "_index/skins.json",
        r#"[{"id":"x","hasSpine":false}]"#,
    );
    let mut source = source_at(temp.path());

    let err = source.resolve_skin("x").unwrap_err();

    assert!(
        matches!(err, EngineError::UnknownSkin(ref id) if id == "x"),
        "err = {err:?}"
    );
}

#[test]
fn load_skin_reads_the_resolved_rig_files() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/skins.json", SKINS);
    let mut source = source_at(temp.path());

    let err = source.load_skin("crf_skn_002_0001_99", None).err().unwrap();

    assert!(
        matches!(err, EngineError::Rig(SpineRigError::Asset(AssetError::NotFound(ref p))) if p == "spine/a/s99.skel"),
        "err = {err:?}"
    );
}

const SCENES: &str = r#"{
  "stage_00_000_00": {
    "aft": {"skel":"assets/spine/scenes/bg_aft.skel","atlas":"assets/spine/scenes/bg_aft.atlas"},
    "ngt": {"skel":"assets/spine/scenes/bg_ngt.skel","atlas":"assets/spine/scenes/bg_ngt.atlas"}
  }
}"#;

fn scene_error(source: &mut AssetRigSource, key: &str, tod: TimeOfDay) -> EngineError {
    source.load_scene(key, tod, None).err().unwrap()
}

#[test]
fn load_scene_maps_the_stage_to_its_background_and_time_of_day() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/scenes.json", SCENES);
    write(
        temp.path(),
        "_index/stage_background_map.json",
        r#"{"stage_01_001_04":"stage_00_000_00"}"#,
    );
    let mut source = source_at(temp.path());

    let err = scene_error(&mut source, "stage_01_001_04", TimeOfDay::Ngt);

    assert!(
        matches!(err, EngineError::Rig(SpineRigError::Asset(AssetError::NotFound(ref p))) if p == "spine/scenes/bg_ngt.skel"),
        "err = {err:?}"
    );
}

#[test]
fn load_scene_falls_back_to_the_first_time_of_day() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/scenes.json", SCENES);
    let mut source = source_at(temp.path());

    let err = scene_error(&mut source, "stage_00_000_00", TimeOfDay::Mor);

    assert!(
        matches!(err, EngineError::Rig(SpineRigError::Asset(AssetError::NotFound(ref p))) if p == "spine/scenes/bg_aft.skel"),
        "err = {err:?}"
    );
}

#[test]
fn load_scene_rejects_an_unknown_stage() {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), "_index/scenes.json", SCENES);
    let mut source = source_at(temp.path());

    let err = scene_error(&mut source, "stage_99", TimeOfDay::Aft);

    assert!(
        matches!(err, EngineError::UnknownScene(ref k) if k == "stage_99"),
        "err = {err:?}"
    );
}

#[test]
fn posture_camera_is_none_without_the_data_file() {
    let temp = tempfile::tempdir().unwrap();
    let mut source = source_at(temp.path());

    assert!(source.posture_camera().is_none());
}

#[test]
fn set_max_dim_toggles_runtime_cap_and_preserves_platform_low_ram_cap() {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(shared::FsAssetStore::new(temp.path()));

    // Normal RAM host: runtime toggle enables and disables the 2048 px cap.
    let mut normal = AssetRigSource::new(Arc::clone(&store) as Arc<dyn AssetStore>, None, None);
    assert_eq!(normal.max_dim(), None);
    assert!(!normal.set_max_dim(None));
    assert!(normal.set_max_dim(Some(crate::LOW_RAM_TEXTURE_CAP_DIM)));
    assert_eq!(normal.max_dim(), Some(crate::LOW_RAM_TEXTURE_CAP_DIM));
    assert!(!normal.set_max_dim(Some(crate::LOW_RAM_TEXTURE_CAP_DIM)));
    assert!(normal.set_max_dim(None));
    assert_eq!(normal.max_dim(), None);

    // Low-RAM Android (< 6 GiB): platform cap stays active even when the user toggle is off.
    let mut low_ram = AssetRigSource::new(
        store as Arc<dyn AssetStore>,
        None,
        Some(crate::LOW_RAM_TEXTURE_CAP_DIM),
    );
    assert_eq!(low_ram.max_dim(), Some(crate::LOW_RAM_TEXTURE_CAP_DIM));
    assert!(!low_ram.set_max_dim(None));
    assert_eq!(low_ram.max_dim(), Some(crate::LOW_RAM_TEXTURE_CAP_DIM));
    assert!(!low_ram.set_max_dim(Some(crate::LOW_RAM_TEXTURE_CAP_DIM)));
}

// ---------------------------------------------------------------------------
// Hidden avatar parking (real rig)
// ---------------------------------------------------------------------------

fn head_world(engine: &AvatarEngine<AssetRigSource>) -> (f32, f32) {
    let avatar = engine.stage().avatar.as_ref().expect("avatar loaded");
    let head = avatar.skeleton().find_bone("head").expect("head bone");
    (head.world_x(), head.world_y())
}

fn track_time(engine: &AvatarEngine<AssetRigSource>) -> f32 {
    let avatar = engine.stage().avatar.as_ref().expect("avatar loaded");
    avatar
        .animation_state()
        .tracks()
        .flatten()
        .map(|entry| entry.track_time())
        .fold(0.0, f32::max)
}

#[test]
#[ignore = "requires local .assets/ (real Spine character rig)"]
fn hidden_avatar_parks_its_pose_but_keeps_animation_time_then_resets_physics_on_reveal() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    let mut props = stage_props(None, Some("crf_skn_002_0001_99"));
    engine.apply_props(&props);
    engine.resize(800.0, 600.0);
    for _ in 0..10 {
        engine.step(1.0 / 60.0);
    }

    props.hidden = true;
    engine.apply_props(&props);
    engine.step(1.0 / 60.0);
    let (parked_head, parked_time) = (head_world(&engine), track_time(&engine));
    for _ in 0..60 {
        engine.step(1.0 / 60.0);
    }

    assert_eq!(head_world(&engine), parked_head, "pose must stay parked");
    let advanced = track_time(&engine) - parked_time;
    assert!(advanced > 0.9, "animation time advanced only {advanced}s");
    assert!(engine.avatar_parked);

    props.hidden = false;
    engine.apply_props(&props);
    engine.step(1.0 / 60.0);

    assert!(
        !engine.avatar_parked,
        "reveal step must consume the physics reset"
    );
}

#[test]
#[ignore = "requires local .assets/"]
fn emotion_changes_drive_effects_without_blinking() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    let visible_effect_slots = |engine: &AvatarEngine<AssetRigSource>| {
        let avatar = engine.stage.avatar.as_ref().expect("avatar loaded");
        let visible: Vec<_> = avatar
            .skeleton()
            .slots()
            .filter(|s| s.attachment().is_some())
            .map(|s| s.data().name().to_owned())
            .filter(|n| crate::controllers::effects::is_fx_slot_hidden(n, false))
            .collect();
        visible
    };
    let settle = |engine: &mut AvatarEngine<AssetRigSource>, emotion| {
        engine.apply_props(&StageProps {
            emotion: Emotion::parse(emotion),
            ..stage_props(None, Some("crf_skn_002_0001_01"))
        });
        // Shorter than the 0.45 s minimum blink gap.
        for _ in 0..20 {
            engine.step(1.0 / 60.0);
            let avatar = engine.stage.avatar.as_ref().expect("avatar loaded");
            assert_eq!(
                avatar.current_animation(BLINK_TRACK),
                engine.eye_open,
                "{emotion} must not blink by itself"
            );
        }
    };

    settle(&mut engine, "neutral");
    assert_eq!(visible_effect_slots(&engine), [""; 0]);

    settle(&mut engine, "shy");
    let blushing = visible_effect_slots(&engine);
    assert!(!blushing.is_empty(), "shy must blush");
    assert!(
        !blushing.iter().any(|n| n.contains("nose_hi")),
        "{blushing:?}"
    );

    settle(&mut engine, "neutral");
    assert_eq!(visible_effect_slots(&engine), [""; 0]);
}

#[test]
#[ignore = "requires local .assets/"]
fn talking_refreshes_the_face_for_the_strong_band() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    engine.apply_props(&stage_props(None, Some("crf_skn_002_0001_01")));
    assert_eq!(engine.face_band, "normal");
    assert_ne!(
        engine.motion.pose_type(),
        "",
        "the first idle sets the pose type"
    );

    engine.set_talking(true);
    assert_eq!(engine.face_band, "strong");

    engine.set_talking(false);
    // Tension decays from 1.0 past 0.66; the face must relax back to the normal band.
    for _ in 0..180 {
        engine.step(1.0 / 60.0);
    }
    assert_eq!(engine.face_band, "normal");
}

#[test]
#[ignore = "requires local .assets/"]
fn asmr_mode_softens_the_face_and_moves_the_camera_closer() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    let props = stage_props(None, Some("crf_skn_002_0001_01"));
    engine.resize(400.0, 800.0);
    engine.apply_props(&props);
    let world_h = |engine: &AvatarEngine<AssetRigSource>| engine.view.expect("laid out").world_h;
    let normal = world_h(&engine);

    engine.apply_props(&StageProps {
        asmr: true,
        ..props.clone()
    });
    assert_eq!(engine.face_band, "weak");
    assert!(
        world_h(&engine) < normal,
        "{} vs {normal}",
        world_h(&engine)
    );

    engine.apply_props(&props);
    assert_eq!(engine.face_band, "normal");
    assert_eq!(world_h(&engine).to_bits(), normal.to_bits());
}

#[test]
#[ignore = "requires local .assets/"]
fn ambient_looks_cycle_and_tilt_the_head_without_spinning_its_bones() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    for skin in ["crf_skn_002_0001_01", "crf_skn_002_0001_99"] {
        let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
        engine.apply_props(&stage_props(None, Some(skin)));
        engine.resize(400.0, 800.0);
        let (mut roll_x, mut finished) = (Vec::new(), 0);
        for _ in 0..60 * 30 {
            engine.step(1.0 / 60.0);
            let avatar = engine.stage.avatar.as_ref().expect("avatar loaded");
            let bone = avatar.skeleton().find_bone("control_roll_head");
            roll_x.push(bone.expect("roll bone").x());
            finished += u32::from(engine.gaze.look_finished());
        }

        let (min, max) = roll_x
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
        assert_eq!(finished, 0, "{skin}: a finished look was not replaced");
        // One look reaches 110 units either way; piling up would reach thousands.
        assert!((1.0..500.0).contains(&(max - min)), "{skin}: {min}..{max}");
    }
}

#[test]
#[ignore = "requires local .assets/ (real Spine character rigs)"]
fn every_part_of_the_character_can_be_panned_into_view_at_any_zoom() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    for skin in ["crf_skn_002_0001_01", "crf_skn_002_0001_99"] {
        let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
        engine.apply_props(&stage_props(None, Some(skin)));
        engine.resize(400.0, 800.0);
        for zoom in [1.0, 2.5] {
            engine.command(&StageCommand::ZoomBy(zoom - engine.camera().zoom()));
            engine.step(1.0 / 60.0);
            let skeleton = engine.stage().avatar.as_ref().expect("avatar").skeleton();
            assert_eq!(skeleton.x(), 0.0, "{skin}: skeleton must stay at origin");
            assert_eq!(skeleton.y(), 0.0, "{skin}: skeleton must stay at origin");
            assert_eq!(
                skeleton.scale_x(),
                1.0,
                "{skin}: skeleton must stay unscaled"
            );
            assert_eq!(
                skeleton.scale_y(),
                1.0,
                "{skin}: skeleton must stay unscaled"
            );
            let mut drag = |dx, dy| {
                engine.command(&StageCommand::PanBy { dx, dy });
                let view = *engine.view().unwrap();
                let placement = engine
                    .placement(engine.camera().zoom(), engine.camera().pan())
                    .unwrap();
                let bounds = engine.character.unwrap().placed(&placement);
                let middle =
                    Vec2::new(view.left, view.bottom) + Vec2::new(view.world_w, view.world_h) / 2.0;
                (bounds, middle)
            };
            let (up, middle) = drag(1e5, -1e5);
            assert!(up.min.y >= middle.y - 1.0, "{skin} x{zoom}: feet {up:?}");
            assert!(up.min.x >= middle.x - 1.0, "{skin} x{zoom}: left {up:?}");
            let (down, middle) = drag(-1e6, 1e6);
            assert!(
                down.max.y <= middle.y + 1.0,
                "{skin} x{zoom}: hair {down:?}"
            );
            assert!(
                down.max.x <= middle.x + 1.0,
                "{skin} x{zoom}: right {down:?}"
            );
        }
        // Zooming back out must not leave the character stranded outside the 1x limits.
        engine.command(&StageCommand::ZoomBy(-5.0));
        let zoomed_out = engine.camera().pan();
        engine.command(&StageCommand::PanBy { dx: -1e6, dy: 1e6 });
        assert_eq!(engine.camera().pan(), zoomed_out, "{skin}");
    }
}

#[test]
#[ignore = "requires local .assets/ (real Spine character rig)"]
fn changing_emotion_mid_speech_switches_the_scrubbed_mouth_clip() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let bus = LipSyncBus::new();
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(bus.clone());
    engine.resize(400.0, 800.0);
    bus.set_rms(0.2);
    let mut clips = std::collections::HashSet::new();
    for emotion in EMOTIONS {
        engine.apply_props(&StageProps {
            emotion: Emotion::parse(emotion),
            ..stage_props(None, Some("crf_skn_002_0001_01"))
        });
        engine.step(1.0 / 60.0);
        let expected = engine
            .gesture
            .as_ref()
            .and_then(|g| g.profile(emotion))
            .and_then(|p| p.lip_sync_scrub_clip.clone());
        let avatar = engine.stage.avatar.as_ref().unwrap();
        assert_eq!(avatar.current_animation(MOUTH_TRACK), expected, "{emotion}");
        clips.insert(expected);
    }
    assert_eq!(clips.len(), 3, "{clips:?}");
}

#[test]
#[ignore = "requires local .assets/ (real Spine rigs)"]
fn scene_rim_light_reaches_the_frame_only_while_the_toggle_is_on() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    engine.resize(400.0, 800.0);
    let mut props = stage_props(Some("stage_01_001_04"), None);
    let mut frame = FrameSnapshot::default();
    for (on, expected) in [(true, Some(0xff5a_695a)), (false, None)] {
        props.rim_enabled = on;
        engine.apply_props(&props);
        assert!(engine.snapshot_into(1, &mut frame));
        assert_eq!(frame.rim.and_then(|light| light.color), expected);
    }
}

#[test]
#[ignore = "requires local .assets/ (real Spine rigs)"]
fn a_scene_staged_for_both_postures_keeps_its_framing_when_the_posture_changes() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    engine.resize(400.0, 800.0);
    let mut framing = |scene, skin| {
        engine.apply_props(&stage_props(Some(scene), Some(skin)));
        *engine.view().unwrap()
    };
    let (sitting, standing) = ("crf_skn_002_0001_01", "crf_skn_002_0001_99");
    let both = "stage_01_002_01";
    assert_eq!(framing(both, sitting), framing(both, standing));
    let one = "stage_01_001_04";
    assert_ne!(framing(one, sitting), framing(one, standing));
}

#[test]
#[ignore = "requires local .assets/ (real Spine character rig)"]
fn triggered_motion_plays_without_additives_then_brings_them_back() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    engine.resize(400.0, 800.0);
    engine.apply_props(&stage_props(None, Some("crf_skn_002_0001_01")));
    let busy = |engine: &AvatarEngine<AssetRigSource>, track| {
        let avatar = engine.stage.avatar.as_ref().expect("avatar loaded");
        is_track_busy(avatar.animation_state(), track)
    };
    let additives = |engine: &AvatarEngine<AssetRigSource>| {
        ADD_TRACKS.into_iter().filter(|t| busy(engine, *t)).count()
    };
    let resting = additives(&engine);
    assert!(resting > 0, "the idle layers additives");

    engine.command(&StageCommand::TriggerMotion(
        "motion_touch_A_001_active".into(),
    ));
    for _ in 0..12 {
        engine.step(1.0 / 60.0);
    }

    assert!(busy(&engine, POKE_TRACK), "the motion plays");
    assert_eq!(additives(&engine), 0, "additives must not distort it");

    for _ in 0..60 * 15 {
        engine.step(1.0 / 60.0);
        if !busy(&engine, POKE_TRACK) {
            break;
        }
    }
    assert!(!busy(&engine, POKE_TRACK), "the motion ends");
    assert!(additives(&engine) > 0, "additives return after it");
}

#[test]
#[ignore = "requires .assets"]
fn a_pose_pinned_cross_legged_keeps_the_legs_crossed_through_a_tap() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let mut engine = AvatarEngine::headless(source_at(&assets)).with_bus(LipSyncBus::new());
    engine.resize(400.0, 800.0);
    engine.apply_props(&StageProps {
        posture: Some("posture_sitting_agura".into()),
        ..stage_props(None, Some("crf_skn_002_0001_01"))
    });
    let playing = |engine: &AvatarEngine<AssetRigSource>| -> Vec<usize> {
        let avatar = engine.stage.avatar.as_ref().expect("avatar loaded");
        let state = avatar.animation_state();
        ADD_TRACKS
            .into_iter()
            .filter(|t| is_track_busy(state, *t))
            .collect()
    };
    let run = |engine: &mut AvatarEngine<AssetRigSource>, frames| {
        for _ in 0..frames {
            engine.step(1.0 / 60.0);
        }
    };

    engine.command(&StageCommand::SetPose(Some("motion_A_003_idle".into())));
    run(&mut engine, 60);
    let pinned = playing(&engine);
    assert!(
        !pinned.is_empty() && pinned.iter().all(|t| [13, 14].contains(t)),
        "only the legs play: {pinned:?}"
    );

    engine.command(&StageCommand::TriggerMotion(
        "motion_touch_A_001_active".into(),
    ));
    run(&mut engine, 12);
    assert_eq!(playing(&engine), [0; 0]);
    run(&mut engine, 60 * 15);
    assert_eq!(playing(&engine), pinned);
}
