//! `AvatarEngine` tests: prop diffing, load requests, events, commands, and input, all
//! headless (no GPU) with a [`RigSource`] that records requests instead of loading rigs.

use std::path::Path;

use shared::{AtlasVariant, Attitude, Emotion, FsAssetStore, LipSyncBus, TimeOfDay};

use super::*;
use crate::platform::{PointerAction, StageCommand, StageEvent, StageProps};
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
    let pointer = engine.gaze().pointer();
    assert_eq!((pointer.x, pointer.y, pointer.on), (120.0, 80.0, true));

    engine.command(&StageCommand::SetGazeTarget(None));
    assert!(!engine.gaze().pointer().on);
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

    let pointer = engine.gaze().pointer();
    assert_eq!((pointer.x, pointer.y, pointer.on), (10.0, 20.0, true));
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
