//! `AvatarEngine`: the platform-independent core of `"ryza.avatarStage"`.
//!
//! Ports the orchestration of `legacy/src/lib/avatar/engine/avatar-engine.ts`: it owns the
//! dual-rig stage, every procedural controller, hit-testing, and the multi-pass renderer;
//! diffs [`StageProps`] so unchanged props never reload rigs or textures; runs commands; and
//! queues [`StageEvent`]s for the OS glue to emit. It never touches an OS API, so it runs on
//! the stage's render thread on every platform (and headless in tests).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use glam::Vec2;
use rusty_spine::draw::CombinedDrawBuffer;
use rusty_spine::{Physics, Skeleton};
use serde::Deserialize;
use shared::{AssetError, AssetStore, AtlasVariant, LipSyncBus, LipSyncLevel, TimeOfDay};
use thiserror::Error;

use crate::controllers::blinking::{BLINK_TRACK, BlinkInputs, BlinkingController};
use crate::controllers::camera::{
    CoverRect, PLAYER_ZOOM_STEP, POSTURE_SITTING, PlacementInput, PlayerCamera, cover_for,
    get_cam_params, head_target_fraction, outfit_of, place_character, posture_of_skin_id,
};
use crate::controllers::distance_mix::calc_overlay_mix;
use crate::controllers::gaze::GazeController;
use crate::controllers::lipsync::{LipSyncController, MOUTH_TRACK};
use crate::controllers::motion::{
    ATTITUDES, EMOTIONS, IDLE_TRACK, IdleContext, IdleReroll, MotionContext, MotionController,
    ONE_SHOT_TRACK, POKE_TRACK, SyncFlags, anim_time_scale, intensity_band, one_shot,
    poke_unmute_ready, sitting_from_posture, step_tension, tension_band, tension_rate,
};
use crate::controllers::{
    AnimationTracks, EntryParams, SplitMix64, clamp_frame_dt, is_track_busy, pick_anim,
};
use crate::crfstore::{CrfError, CrfStore};
use crate::hit_test::HitTester;
use crate::platform::{PointerAction, StageCommand, StageEvent, StageProps};
use crate::renderer::spine_pass::{RigLayer, view_projection};
use crate::renderer::texture::AtlasTextureUploader;
use crate::renderer::{AvatarRenderer, FrameParams, FrameSnapshot, GpuContext, RendererConfig};
use crate::spine_rig::{DualRigStage, SpineRig, SpineRigError, VariantSwapResult};
use crate::types::{
    CameraView, GestureData, HitZone, PostureCameraCatalog, SceneConfigData, SkinEntry,
};

/// Fallback mouth scrub clip (legacy `FALLBACK_LIP`).
pub const FALLBACK_LIP: &str = "facial_mouth_002_scrub_02";
/// Wind sway track (legacy `playWind`).
pub const WIND_TRACK: usize = 10;
/// Default wind animation prefix (`projectConfig.windAnimationPrefix`).
pub const WIND_PREFIX: &str = "effect_wind";
/// Voice level above which the character counts as talking.
pub const TALK_THRESHOLD: f32 = 0.01;
/// Seconds the character keeps "talking" after the voice falls silent (gaps between words).
pub const TALK_HOLD: f32 = 0.35;

/// Errors while loading stage content.
#[derive(Debug, Error)]
pub enum EngineError {
    /// Reading an asset failed.
    #[error(transparent)]
    Asset(#[from] AssetError),
    /// A rig failed to load.
    #[error(transparent)]
    Rig(#[from] SpineRigError),
    /// The `.crf` store failed.
    #[error(transparent)]
    Crf(#[from] CrfError),
    /// An index or config file was not valid JSON.
    #[error("invalid {what}: {source}")]
    Json {
        /// Which file.
        what: &'static str,
        /// Parse error.
        #[source]
        source: serde_json::Error,
    },
    /// No bundled or imported skin matches.
    #[error("no Spine skin for {0:?}")]
    UnknownSkin(String),
    /// No scene matches the stage id.
    #[error("no scene for stage {0:?}")]
    UnknownScene(String),
}

/// A loaded background scene and its config (`light`, constraint overrides).
pub struct LoadedScene {
    /// The scene rig.
    pub rig: SpineRig,
    /// `<scene>.json`, when present and valid.
    pub config: Option<SceneConfigData>,
}

/// Where the engine's rigs come from. Implementations must not keep GPU state; textures
/// are uploaded through the `uploader` the engine passes (`None` when headless).
pub trait RigSource: Send + 'static {
    /// Loads the background scene for stage `scene_key` at `tod`.
    ///
    /// # Errors
    ///
    /// [`EngineError`] when the stage is unknown or its files fail to load.
    fn load_scene(
        &mut self,
        scene_key: &str,
        tod: TimeOfDay,
        uploader: Option<&AtlasTextureUploader>,
    ) -> Result<LoadedScene, EngineError>;

    /// Loads skin `skin_id` (bundled or an imported `.crf`).
    ///
    /// # Errors
    ///
    /// [`EngineError`] when the skin is unknown or its files fail to load.
    fn load_skin(
        &mut self,
        skin_id: &str,
        uploader: Option<&AtlasTextureUploader>,
    ) -> Result<SpineRig, EngineError>;

    /// Posture camera framing (`data/posture_camera.json`), if available.
    fn posture_camera(&mut self) -> Option<PostureCameraCatalog> {
        None
    }

    /// Applies a runtime atlas max-dimension cap (`Some(2048)` when enabled, `None` to fall
    /// back to the platform default). Returns `true` when the effective cap changed.
    fn set_max_dim(&mut self, _max_dim: Option<u32>) -> bool {
        false
    }
}

#[derive(Debug, Clone, Deserialize)]
struct SceneArtifact {
    skel: String,
    atlas: String,
    #[serde(default)]
    config: Option<String>,
}

type SceneIndex = HashMap<String, BTreeMap<String, SceneArtifact>>;

/// Index paths are web URLs (`assets/spine/...`); the store is rooted at `assets/`.
fn asset_rel(path: &str) -> &str {
    let path = path.trim_start_matches('/');
    path.strip_prefix("assets/").unwrap_or(path)
}

/// [`RigSource`] over the bundled asset pack (`_index/skins.json`, `_index/scenes.json`,
/// `_index/stage_background_map.json`) plus user-imported `.crf` outfits.
pub struct AssetRigSource {
    store: Arc<dyn AssetStore>,
    crfs: Option<CrfStore>,
    default_max_dim: Option<u32>,
    max_dim: Option<u32>,
    skins: Option<Vec<SkinEntry>>,
    scenes: Option<SceneIndex>,
    stage_map: Option<HashMap<String, String>>,
}

impl std::fmt::Debug for AssetRigSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetRigSource")
            .field("crfs", &self.crfs)
            .field("default_max_dim", &self.default_max_dim)
            .field("max_dim", &self.max_dim)
            .finish_non_exhaustive()
    }
}

impl AssetRigSource {
    /// A source reading `store`, with imported outfits from `crfs`. `max_dim` sets the
    /// platform-default atlas cap (`Some(2048)` on low-RAM Android); runtime overrides via
    /// [`RigSource::set_max_dim`] can tighten it further without lifting a platform cap.
    #[must_use]
    pub fn new(store: Arc<dyn AssetStore>, crfs: Option<CrfStore>, max_dim: Option<u32>) -> Self {
        Self {
            store,
            crfs,
            default_max_dim: max_dim,
            max_dim,
            skins: None,
            scenes: None,
            stage_map: None,
        }
    }

    /// The currently active atlas max-dimension cap.
    #[must_use]
    pub fn max_dim(&self) -> Option<u32> {
        self.max_dim
    }

    fn read_json<T: for<'de> Deserialize<'de>>(
        &self,
        rel: &str,
        what: &'static str,
    ) -> Result<T, EngineError> {
        let bytes = self.store.read(rel)?;
        serde_json::from_slice(&bytes).map_err(|source| EngineError::Json { what, source })
    }

    fn skins(&mut self) -> Result<&[SkinEntry], EngineError> {
        if self.skins.is_none() {
            self.skins = Some(self.read_json("_index/skins.json", "skins index")?);
        }
        Ok(self.skins.as_deref().unwrap_or_default())
    }

    fn resolve_skin(&mut self, skin_id: &str) -> Result<SkinEntry, EngineError> {
        let skins = self.skins()?;
        let usable = |s: &&SkinEntry| s.has_spine && s.skel.is_some() && s.atlas.is_some();
        let outfit = outfit_of(skin_id);
        let default_outfit = outfit_of("");
        // Exact id first (props carry the posture suffix), then legacy `resolveSkel` order.
        let order = [
            skin_id.to_owned(),
            format!("{outfit}_99"),
            format!("{outfit}_01"),
            format!("{default_outfit}_99"),
            format!("{default_outfit}_01"),
        ];
        order
            .iter()
            .find_map(|id| skins.iter().filter(usable).find(|s| &s.id == id))
            .or_else(|| skins.iter().find(usable))
            .cloned()
            .ok_or_else(|| EngineError::UnknownSkin(skin_id.to_owned()))
    }
}

impl RigSource for AssetRigSource {
    fn load_scene(
        &mut self,
        scene_key: &str,
        tod: TimeOfDay,
        uploader: Option<&AtlasTextureUploader>,
    ) -> Result<LoadedScene, EngineError> {
        if self.scenes.is_none() {
            self.scenes = Some(self.read_json("_index/scenes.json", "scenes index")?);
        }
        if self.stage_map.is_none() {
            // Optional, like legacy (`r.ok ? r.json() : {}`).
            self.stage_map = Some(
                self.read_json("_index/stage_background_map.json", "stage map")
                    .unwrap_or_default(),
            );
        }
        let background = self
            .stage_map
            .as_ref()
            .and_then(|m| m.get(scene_key))
            .map_or(scene_key, String::as_str);
        let artifact = self
            .scenes
            .as_ref()
            .and_then(|s| s.get(background).or_else(|| s.get(scene_key)))
            .and_then(|by_tod| by_tod.get(tod.code()).or_else(|| by_tod.values().next()))
            .cloned()
            .ok_or_else(|| EngineError::UnknownScene(scene_key.to_owned()))?;
        let rig = SpineRig::load_from_store(
            Arc::clone(&self.store),
            asset_rel(&artifact.skel),
            asset_rel(&artifact.atlas),
            None,
            uploader,
            self.max_dim,
        )?;
        // A missing or broken config only disables rim/overrides (legacy `.catch(() => null)`).
        let config = artifact
            .config
            .as_deref()
            .and_then(|rel| self.read_json(asset_rel(rel), "scene config").ok());
        Ok(LoadedScene { rig, config })
    }

    fn load_skin(
        &mut self,
        skin_id: &str,
        uploader: Option<&AtlasTextureUploader>,
    ) -> Result<SpineRig, EngineError> {
        if let Some(crfs) = &self.crfs
            && let Some(record) = crfs.get(skin_id)?
        {
            return Ok(SpineRig::load_from_files(
                record.files,
                uploader,
                self.max_dim,
            )?);
        }
        let entry = self.resolve_skin(skin_id)?;
        let (Some(skel), Some(atlas)) = (entry.skel.as_deref(), entry.atlas.as_deref()) else {
            return Err(EngineError::UnknownSkin(skin_id.to_owned()));
        };
        Ok(SpineRig::load_from_store(
            Arc::clone(&self.store),
            asset_rel(skel),
            asset_rel(atlas),
            entry.gesture.as_deref().map(asset_rel),
            uploader,
            self.max_dim,
        )?)
    }

    fn posture_camera(&mut self) -> Option<PostureCameraCatalog> {
        self.read_json("data/posture_camera.json", "posture camera")
            .map_err(|err| tracing::debug!(%err, "posture camera unavailable"))
            .ok()
    }

    fn set_max_dim(&mut self, max_dim: Option<u32>) -> bool {
        let effective = match (self.default_max_dim, max_dim) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if self.max_dim == effective {
            return false;
        }
        self.max_dim = effective;
        true
    }
}

/// Derives "talking" from the shared Voice bus: on above [`TALK_THRESHOLD`] (or while a
/// recorded envelope plays), off after [`TALK_HOLD`] seconds of silence.
#[derive(Debug, Clone, Copy, Default)]
struct TalkDetector {
    hold: f32,
}

impl TalkDetector {
    fn update(&mut self, dt: f32, level: LipSyncLevel) -> bool {
        let loud = match level {
            LipSyncLevel::Envelope(_) => true,
            LipSyncLevel::Voice(rms) => rms > TALK_THRESHOLD,
        };
        if loud {
            self.hold = TALK_HOLD;
        } else {
            self.hold = (self.hold - dt).max(0.0);
        }
        self.hold > 0.0
    }
}

/// The shared `"ryza.avatarStage"` engine (see the module docs).
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent legacy engine flags (talking, poke mouth hold, parked avatar, load bookkeeping)"
)]
pub struct AvatarEngine<S: RigSource> {
    source: S,
    uploader: Option<AtlasTextureUploader>,
    renderer: Option<AvatarRenderer>,
    stage: DualRigStage,
    draw_buffer: CombinedDrawBuffer,
    applied: Option<StageProps>,
    awaiting_ready: bool,
    events: Vec<StageEvent>,
    bus: LipSyncBus,
    rng: SplitMix64,

    blinking: BlinkingController,
    gaze: GazeController,
    lipsync: LipSyncController,
    motion: MotionController,
    camera: PlayerCamera,
    hit: HitTester,
    talk: TalkDetector,

    gesture: Option<GestureData>,
    scene_config: Option<SceneConfigData>,
    posture_cam: Option<PostureCameraCatalog>,
    posture_loaded: bool,
    cover: Option<CoverRect>,
    css: [f32; 2],
    view: Option<CameraView>,
    view_auth: Option<CameraView>,
    head_local: Option<f32>,
    skel_hash: String,
    sitting_id: &'static str,

    emotion: String,
    attitude: String,
    tension: f32,
    talking: bool,
    eye_open: Option<String>,
    eye_closed: Option<String>,
    mouth_idle: Option<String>,
    poke_mouth_hold: bool,
    /// The avatar skipped posing/physics while hidden; the next visible step resets physics.
    avatar_parked: bool,
}

impl<S: RigSource> std::fmt::Debug for AvatarEngine<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarEngine")
            .field("applied", &self.applied)
            .field("scene", &self.stage.scene.as_ref().map(SpineRig::id))
            .field("avatar", &self.stage.avatar.as_ref().map(SpineRig::id))
            .field("css", &self.css)
            .finish_non_exhaustive()
    }
}

impl<S: RigSource> AvatarEngine<S> {
    /// An engine rendering with `gpu` into `config.target_format` views.
    pub fn new(source: S, gpu: &GpuContext, config: RendererConfig) -> Self {
        let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
        let renderer = AvatarRenderer::new(&gpu.device, uploader.layout(), config);
        let mut engine = Self::headless(source);
        engine.uploader = Some(uploader);
        engine.renderer = Some(renderer);
        engine
    }

    /// An engine that uploads atlas textures with `uploader` and produces [`FrameSnapshot`]s
    /// for an external GPU renderer (`nsh-gpu`), without owning pipelines itself.
    pub fn with_uploader(source: S, uploader: AtlasTextureUploader) -> Self {
        let mut engine = Self::headless(source);
        engine.uploader = Some(uploader);
        engine
    }

    /// An engine without a GPU: rigs load without textures and [`Self::render`] records
    /// nothing. Used by tests and tooling.
    pub fn headless(source: S) -> Self {
        Self {
            source,
            uploader: None,
            renderer: None,
            stage: DualRigStage::new(),
            draw_buffer: CombinedDrawBuffer::new(),
            applied: None,
            awaiting_ready: false,
            events: Vec::new(),
            bus: LipSyncBus::global().clone(),
            rng: SplitMix64::from_time(),
            blinking: BlinkingController::new(),
            gaze: GazeController::new(),
            lipsync: LipSyncController::new(),
            motion: MotionController::new(),
            camera: PlayerCamera::new(),
            hit: HitTester::new(),
            talk: TalkDetector::default(),
            gesture: None,
            scene_config: None,
            posture_cam: None,
            posture_loaded: false,
            cover: None,
            css: [0.0, 0.0],
            view: None,
            view_auth: None,
            head_local: None,
            skel_hash: String::new(),
            sitting_id: sitting_from_posture(POSTURE_SITTING),
            emotion: EMOTIONS[0].to_owned(),
            attitude: ATTITUDES[0].to_owned(),
            tension: 0.0,
            talking: false,
            eye_open: None,
            eye_closed: None,
            mouth_idle: None,
            poke_mouth_hold: false,
            avatar_parked: false,
        }
    }

    /// Replaces the lip-sync bus (tests; production uses [`LipSyncBus::global`]).
    #[must_use]
    pub fn with_bus(mut self, bus: LipSyncBus) -> Self {
        self.bus = bus;
        self
    }

    /// The rig source.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// The dual-rig stage.
    pub fn stage(&self) -> &DualRigStage {
        &self.stage
    }

    /// The player camera (zoom/pan targets).
    pub fn camera(&self) -> &PlayerCamera {
        &self.camera
    }

    /// The gaze controller.
    pub fn gaze(&self) -> &GazeController {
        &self.gaze
    }

    /// The props last applied.
    pub fn applied_props(&self) -> Option<&StageProps> {
        self.applied.as_ref()
    }

    /// The live camera view, once laid out.
    pub fn view(&self) -> Option<&CameraView> {
        self.view.as_ref()
    }

    /// Takes the queued events, oldest first.
    pub fn drain_events(&mut self) -> std::vec::Drain<'_, StageEvent> {
        self.events.drain(..)
    }

    fn error(&mut self, message: String) {
        tracing::warn!(%message, "avatar stage error");
        self.events.push(StageEvent::Error { message });
    }

    // -----------------------------------------------------------------------
    // Props
    // -----------------------------------------------------------------------

    /// Applies `props`, doing only the work their changes require: a new scene or time of
    /// day reloads the scene, a new skin reloads the avatar (evicting the old atlas first),
    /// a new variant swaps textures in place, and expression props only re-pose.
    pub fn apply_props(&mut self, props: &StageProps) {
        let prev = self.applied.replace(props.clone());
        let prev = prev.as_ref();
        if self.posture_cam.is_none() && !self.posture_loaded {
            self.posture_loaded = true;
            self.posture_cam = self.source.posture_camera();
        }

        let cap_changed = self.source.set_max_dim(
            props
                .low_ram_texture_cap
                .then_some(crate::LOW_RAM_TEXTURE_CAP_DIM),
        );
        let scene_changed = cap_changed
            || prev.is_none_or(|p| {
                p.scene_key != props.scene_key || p.time_of_day != props.time_of_day
            });
        let skin_changed = cap_changed || prev.is_none_or(|p| p.skin_id != props.skin_id);
        let mut failed = false;
        if scene_changed {
            self.awaiting_ready = true;
            failed |= !self.load_scene(props.scene_key.as_deref(), props.time_of_day);
        }
        if skin_changed {
            self.awaiting_ready = true;
            failed |= !self.load_skin(props.skin_id.as_deref());
        }
        if (skin_changed || prev.is_none_or(|p| p.atlas_variant != props.atlas_variant))
            && self.stage.avatar.is_some()
        {
            self.apply_variant(props.atlas_variant);
        }
        let pose_changed = prev.is_none_or(|p| p.pose_type != props.pose_type);
        if pose_changed || skin_changed {
            self.motion
                .set_pose_type(props.pose_type.as_deref().unwrap_or(""));
            if pose_changed && !skin_changed {
                self.reroll_idle();
            }
        }
        let expression_changed =
            prev.is_none_or(|p| p.emotion != props.emotion || p.attitude != props.attitude);
        if (expression_changed || skin_changed) && self.stage.avatar.is_some() {
            self.set_emotion(
                props.emotion.as_str(),
                props.attitude.as_str(),
                skin_changed,
            );
        } else if expression_changed {
            // Remembered for the next skin load.
            self.store_expression(props.emotion.as_str(), props.attitude.as_str());
        }

        if self.awaiting_ready {
            self.awaiting_ready = false;
            if !failed {
                self.events.push(StageEvent::Ready);
            }
        }
    }

    /// Returns `false` (after queuing an `error`) when loading failed.
    fn load_scene(&mut self, scene_key: Option<&str>, tod: TimeOfDay) -> bool {
        // Drop the outgoing scene atlas before the incoming one is decoded and uploaded.
        self.stage.unload_scene();
        self.scene_config = None;
        self.cover = None;
        let Some(key) = scene_key else {
            self.update_view();
            return true;
        };
        let uploader = self.uploader.as_ref();
        let loaded = self.source.load_scene(key, tod, uploader);
        match loaded {
            Ok(LoadedScene { mut rig, config }) => {
                if let Some(fade) = ["anm_fade_in", "anm_fade_in_all"]
                    .iter()
                    .find(|n| AnimationTracks::has_animation(rig.animation_state(), n))
                {
                    AnimationTracks::set_animation(
                        rig.animation_state_mut(),
                        0,
                        fade,
                        false,
                        EntryParams::mix(0.0),
                    );
                }
                if let Some(cfg) = &config {
                    apply_constraint_overrides(rig.skeleton_mut(), cfg);
                }
                self.stage.set_scene(Some(rig));
                self.cover = self
                    .stage
                    .scene
                    .as_mut()
                    .and_then(|s| cover_for(s.skeleton_mut()));
                self.scene_config = config;
                self.update_view();
                true
            }
            Err(err) => {
                self.update_view();
                self.error(format!("scene {key}: {err}"));
                false
            }
        }
    }

    /// Returns `false` (after queuing an `error`) when loading failed.
    fn load_skin(&mut self, skin_id: Option<&str>) -> bool {
        // Strict single-outfit eviction: the old atlas leaves VRAM before the new one loads.
        self.stage.unload_avatar();
        self.gesture = None;
        self.head_local = None;
        self.skel_hash.clear();
        self.eye_open = None;
        self.eye_closed = None;
        self.mouth_idle = None;
        self.poke_mouth_hold = false;
        self.motion.reset();
        self.gaze.reset();
        self.blinking.reset();
        self.lipsync.reset();
        let Some(id) = skin_id else {
            self.update_view();
            return true;
        };
        let uploader = self.uploader.as_ref();
        let loaded = self.source.load_skin(id, uploader);
        match loaded {
            Ok(rig) => {
                self.gesture = rig.gesture().and_then(|g| {
                    GestureData::from_value(g)
                        .map_err(|err| tracing::warn!(%err, skin = id, "invalid gesture"))
                        .ok()
                });
                self.skel_hash = rig.skeleton_hash();
                self.stage.set_avatar(Some(rig));
                self.sitting_id = sitting_from_posture(self.loaded_posture());
                self.measure_head_local();
                self.play_wind();
                self.update_view();
                true
            }
            Err(err) => {
                self.update_view();
                self.error(format!("skin {id}: {err}"));
                false
            }
        }
    }

    fn apply_variant(&mut self, variant: AtlasVariant) {
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        match avatar.set_atlas_variant(variant) {
            Ok(VariantSwapResult::Swapped) => {}
            Ok(VariantSwapResult::VariantMiss { skin, variant }) => {
                self.events.push(StageEvent::VariantMiss { skin, variant });
            }
            Err(err) => self.error(format!("atlas variant {}: {err}", variant.name())),
        }
    }

    fn play_wind(&mut self) {
        let prefix = self
            .gesture
            .as_ref()
            .and_then(|g| g.project_config.wind_animation_prefix.clone())
            .unwrap_or_else(|| WIND_PREFIX.to_owned());
        if let Some(avatar) = self.stage.avatar.as_mut() {
            avatar.play_additive_loop(WIND_TRACK, &prefix, 0.4);
        }
    }

    fn measure_head_local(&mut self) {
        self.head_local = self.stage.avatar.as_mut().and_then(|rig| {
            let skeleton = rig.skeleton_mut();
            skeleton.update_world_transform(Physics::Pose);
            skeleton.find_bone("head").map(|b| b.world_y())
        });
    }

    /// Legacy `loadedPosture`: the loaded skin's `_01`/`_99` suffix, sitting otherwise.
    fn loaded_posture(&self) -> &'static str {
        self.stage
            .avatar
            .as_ref()
            .and_then(|a| posture_of_skin_id(a.id()))
            .or_else(|| {
                self.applied
                    .as_ref()
                    .and_then(|p| p.skin_id.as_deref())
                    .and_then(posture_of_skin_id)
            })
            .unwrap_or(POSTURE_SITTING)
    }

    // -----------------------------------------------------------------------
    // Expression and motion
    // -----------------------------------------------------------------------

    fn store_expression(&mut self, emotion: &str, attitude: &str) {
        if EMOTIONS.contains(&emotion) {
            emotion.clone_into(&mut self.emotion);
        }
        if ATTITUDES.contains(&attitude) {
            attitude.clone_into(&mut self.attitude);
        }
    }

    fn band(&self) -> &'static str {
        intensity_band(self.talking, self.tension, false)
    }

    /// Legacy `setEmotion`: idle (when none plays), one-shot gesture, face, gaze target,
    /// and blink timing for the current emotion and attitude.
    fn set_emotion(&mut self, emotion: &str, attitude: &str, immediate: bool) {
        self.store_expression(emotion, attitude);
        let band = self.band();
        let t_band = tension_band(self.tension);
        let Self {
            stage,
            gesture,
            motion,
            gaze,
            blinking,
            rng,
            skel_hash,
            sitting_id,
            emotion,
            attitude,
            ..
        } = self;
        let (Some(avatar), Some(gesture)) = (stage.avatar.as_mut(), gesture.as_ref()) else {
            return;
        };
        let profile = gesture.profile(emotion);
        let intensity = profile.and_then(|p| p.intensity(band));
        let time_scale = anim_time_scale(gesture, emotion, band);
        *sitting_id =
            sitting_from_posture(posture_of_skin_id(avatar.id()).unwrap_or(POSTURE_SITTING));
        let motion_ctx = MotionContext {
            gesture,
            sitting_id,
            intensity,
        };
        let current_idle = avatar.current_animation(IDLE_TRACK);
        let state = avatar.animation_state_mut();
        match current_idle.as_deref() {
            None => {
                let ctx = IdleContext {
                    motion: motion_ctx,
                    profile,
                    skel_hash,
                    time_scale,
                };
                motion.reroll_idle(state, "", &ctx, rng);
            }
            Some(idle) => {
                AnimationTracks::set_current_timing(state, IDLE_TRACK, time_scale, None);
                let shot = one_shot(profile, attitude, rng)
                    .and_then(|n| pick_anim(&*state, Some(n)).map(std::borrow::Cow::into_owned));
                let pose_type = motion.pose_type().to_owned();
                match shot {
                    Some(shot) if !immediate => {
                        let pc = Some(&gesture.project_config);
                        let fade = pc
                            .and_then(|c| c.tap_reaction_exit_mix)
                            .filter(|f| *f > 0.0)
                            .unwrap_or(0.3);
                        AnimationTracks::set_animation(
                            state,
                            ONE_SHOT_TRACK,
                            &shot,
                            false,
                            EntryParams::mix(calc_overlay_mix(profile, pc)),
                        );
                        AnimationTracks::add_empty_animation(state, ONE_SHOT_TRACK, fade, 0.0);
                        let flags = SyncFlags {
                            keep_if_ok: true,
                            ..SyncFlags::default()
                        };
                        motion.sync_additives(idle, &pose_type, flags, state, &motion_ctx, rng);
                    }
                    _ => {
                        let flags = SyncFlags {
                            immediate,
                            keep_if_ok: !immediate,
                            prefer_rest: false,
                        };
                        motion.sync_additives(idle, &pose_type, flags, state, &motion_ctx, rng);
                    }
                }
            }
        }
        gaze.pick_look(profile, t_band, Some(gesture), rng);
        blinking.reset();
        self.apply_face(immediate);
    }

    /// Legacy `applyFace`: eye, brow, and (when not talking) mouth expression tracks.
    fn apply_face(&mut self, immediate: bool) {
        let band = self.band();
        let Self {
            stage,
            gesture,
            rng,
            emotion,
            eye_open,
            eye_closed,
            mouth_idle,
            talking,
            poke_mouth_hold,
            ..
        } = self;
        let (Some(avatar), Some(gesture)) = (stage.avatar.as_mut(), gesture.as_ref()) else {
            return;
        };
        let intensity = gesture.profile(emotion).and_then(|p| p.intensity(band));
        let state = avatar.animation_state_mut();
        let mix_eye = if immediate {
            0.0
        } else {
            intensity.and_then(|i| i.mix_duration_eye).unwrap_or(0.25)
        };
        let mix_brow = if immediate {
            0.0
        } else {
            intensity
                .and_then(|i| i.mix_duration_eyebrow)
                .unwrap_or(0.25)
        };
        let live: Vec<_> = intensity
            .map_or(&[][..], |i| i.expression_sets.as_slice())
            .iter()
            .filter(|s| s.weight.is_none_or(|w| w > 0.0))
            .collect();
        let expr = crate::controllers::weighted(
            &live,
            |s| s.weight.filter(|w| *w > 0.0).unwrap_or(1.0),
            rng,
        )
        .copied();
        let pick = |a: Option<&str>, b: Option<&str>| {
            pick_anim(&*state, a)
                .or_else(|| pick_anim(&*state, b))
                .map(std::borrow::Cow::into_owned)
        };
        *eye_open = pick(
            expr.and_then(|e| e.eye_open.as_deref()),
            intensity.and_then(|i| i.eye_base.as_deref()),
        );
        *eye_closed = pick(
            expr.and_then(|e| e.eye_closed.as_deref()),
            gesture.project_config.closed_eye_animation.as_deref(),
        );
        let brow = pick(
            expr.and_then(|e| e.eyebrow.as_deref()),
            intensity.and_then(|i| i.eyebrow_base.as_deref()),
        );
        *mouth_idle = pick(
            expr.and_then(|e| e.mouth.as_deref()),
            intensity.and_then(|i| i.mouth_base.as_deref()),
        );
        if let Some(eye) = eye_open.as_deref() {
            AnimationTracks::set_animation(
                state,
                BLINK_TRACK,
                eye,
                true,
                EntryParams::mix(mix_eye),
            );
        }
        if let Some(brow) = brow.as_deref() {
            AnimationTracks::set_animation(state, 3, brow, true, EntryParams::mix(mix_brow));
        }
        if !*talking
            && !*poke_mouth_hold
            && let Some(mouth) = mouth_idle.as_deref()
        {
            let mix = if immediate { 0.0 } else { 0.25 };
            AnimationTracks::set_animation(state, MOUTH_TRACK, mouth, true, EntryParams::mix(mix));
        }
    }

    /// Legacy `rerollIdle`.
    fn reroll_idle(&mut self) {
        let band = self.band();
        let Self {
            stage,
            gesture,
            motion,
            rng,
            skel_hash,
            sitting_id,
            emotion,
            talking,
            ..
        } = self;
        let (Some(avatar), Some(gesture)) = (stage.avatar.as_mut(), gesture.as_ref()) else {
            return;
        };
        let profile = gesture.profile(emotion);
        let ctx = IdleContext {
            motion: MotionContext {
                gesture,
                sitting_id,
                intensity: profile.and_then(|p| p.intensity(band)),
            },
            profile,
            skel_hash,
            time_scale: anim_time_scale(gesture, emotion, band),
        };
        let current = avatar.current_animation(IDLE_TRACK).unwrap_or_default();
        let result = motion.reroll_idle(avatar.animation_state_mut(), &current, &ctx, rng);
        let talking = *talking;
        if matches!(
            result,
            IdleReroll::Kept { .. } | IdleReroll::Switched { .. }
        ) && !talking
        {
            self.apply_face(false);
        }
    }

    /// Legacy `setTalking` transitions (mouth clip, tension, gaze to the user).
    fn set_talking(&mut self, on: bool) {
        self.talking = on;
        if on {
            self.tension = 1.0;
            self.poke_mouth_hold = false;
        }
        let t_band = tension_band(self.tension);
        let band = self.band();
        let Self {
            stage,
            gesture,
            gaze,
            emotion,
            mouth_idle,
            poke_mouth_hold,
            ..
        } = self;
        let Some(avatar) = stage.avatar.as_mut() else {
            return;
        };
        let profile = gesture.as_ref().and_then(|g| g.profile(emotion));
        let state = avatar.animation_state_mut();
        if on {
            let clip = profile.and_then(|p| p.lip_sync_scrub_clip.as_deref());
            if let Some(lip) =
                pick_anim(&*state, clip).or_else(|| pick_anim(&*state, Some(FALLBACK_LIP)))
            {
                AnimationTracks::set_animation(
                    state,
                    MOUTH_TRACK,
                    &lip,
                    true,
                    EntryParams::mix(0.12),
                );
            }
            gaze.look_at_user_now(profile, t_band, gesture.as_ref().map(|g| &g.project_config));
        } else if !*poke_mouth_hold && let Some(mouth) = mouth_idle.as_deref() {
            AnimationTracks::set_animation(state, MOUTH_TRACK, mouth, true, EntryParams::mix(0.2));
        }
        if let Some(gesture) = gesture.as_ref() {
            AnimationTracks::set_current_timing(
                state,
                IDLE_TRACK,
                anim_time_scale(gesture, emotion, band),
                None,
            );
        }
    }

    /// Legacy `poke`: plays a tap reaction for `zone`; returns the overlay id.
    fn poke(&mut self, zone: HitZone) -> Option<String> {
        let talking = self.talking;
        let Self {
            stage,
            gesture,
            motion,
            rng,
            poke_mouth_hold,
            ..
        } = self;
        let (Some(avatar), Some(gesture)) = (stage.avatar.as_mut(), gesture.as_ref()) else {
            return None;
        };
        let reactions: Vec<_> = gesture
            .emotional_gesture
            .tap_reactions
            .iter()
            .filter(|r| r.part_name == zone.part_name())
            .collect();
        let pick = crate::controllers::weighted(&reactions, |_| 1.0, rng)?;
        let anim =
            pick_anim(avatar.animation_state(), Some(pick.overlay_id.as_str()))?.into_owned();
        let pc = Some(&gesture.project_config);
        let mut enter = pc
            .and_then(|c| c.tap_reaction_enter_mix)
            .filter(|m| *m >= 0.0)
            .unwrap_or(0.2);
        if enter == 0.0 && is_track_busy(avatar.animation_state(), POKE_TRACK) {
            enter = 0.15;
        }
        let duration = avatar
            .skeleton_data()
            .find_animation(&anim)
            .map_or(0.0, |a| a.duration());
        let exit = motion.poke_exit_mix(&anim, duration, pc, Some(avatar.skeleton_data_arc()));
        let state = avatar.animation_state_mut();
        motion.mute_additives(true, state, gesture, rng);
        if !talking {
            AnimationTracks::set_empty_animation(state, MOUTH_TRACK, 0.08);
            *poke_mouth_hold = true;
        }
        AnimationTracks::set_animation(state, POKE_TRACK, &anim, false, EntryParams::mix(enter));
        AnimationTracks::add_empty_animation(state, POKE_TRACK, exit, 0.0);
        Some(pick.overlay_id.clone())
    }

    fn restore_mouth_after_poke(&mut self) {
        if !self.poke_mouth_hold {
            return;
        }
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        if is_track_busy(avatar.animation_state(), POKE_TRACK) {
            return;
        }
        self.poke_mouth_hold = false;
        if self.talking {
            return;
        }
        if let Some(mouth) = self.mouth_idle.as_deref() {
            AnimationTracks::set_animation(
                avatar.animation_state_mut(),
                MOUTH_TRACK,
                mouth,
                true,
                EntryParams::mix(0.2),
            );
        }
    }

    // -----------------------------------------------------------------------
    // Commands and input
    // -----------------------------------------------------------------------

    /// Runs a `ref.command(...)`.
    pub fn command(&mut self, command: &StageCommand) {
        match command {
            StageCommand::TriggerMotion(name) => self.trigger_motion(name),
            StageCommand::ZoomBy(delta) => {
                self.camera.zoom_by(*delta);
            }
            StageCommand::ZoomReset => {
                self.camera.zoom_reset();
            }
            StageCommand::PanBy { dx, dy } => self.pan_by(*dx, *dy),
            StageCommand::SetGazeTarget(Some((x, y))) => self.gaze.set_pointer(*x, *y, true),
            StageCommand::SetGazeTarget(None) => self.gaze.set_pointer(0.0, 0.0, false),
            StageCommand::TapAt { x, y } => self.tap(*x, *y),
        }
    }

    fn trigger_motion(&mut self, name: &str) {
        let Some(avatar) = self.stage.avatar.as_mut() else {
            self.error(format!("triggerMotion {name:?}: no character loaded"));
            return;
        };
        let state = avatar.animation_state_mut();
        let Some(anim) = pick_anim(&*state, Some(name)).map(std::borrow::Cow::into_owned) else {
            self.error(format!("triggerMotion: no animation {name:?}"));
            return;
        };
        let pc = self.gesture.as_ref().map(|g| &g.project_config);
        let profile = self.gesture.as_ref().and_then(|g| g.profile(&self.emotion));
        let fade = pc
            .and_then(|c| c.tap_reaction_exit_mix)
            .filter(|f| *f > 0.0)
            .unwrap_or(0.3);
        AnimationTracks::set_animation(
            state,
            ONE_SHOT_TRACK,
            &anim,
            false,
            EntryParams::mix(calc_overlay_mix(profile, pc)),
        );
        AnimationTracks::add_empty_animation(state, ONE_SHOT_TRACK, fade, 0.0);
    }

    fn pan_by(&mut self, dx: f32, dy: f32) {
        if let Some(view) = self.view {
            self.camera.pan_by(&view, Vec2::new(dx, dy));
        }
    }

    /// Applies a pointer action from [`crate::platform::PointerTracker`].
    pub fn pointer(&mut self, action: PointerAction) {
        match action {
            PointerAction::Gaze { x, y, on } => self.gaze.set_pointer(x, y, on),
            PointerAction::Pan { dx, dy } => self.pan_by(dx, dy),
            PointerAction::Tap { x, y } => self.tap(x, y),
        }
    }

    /// Wheel notches over the stage (legacy: up zooms in one step, down out).
    pub fn wheel(&mut self, notches_y: f32) {
        if notches_y < 0.0 {
            self.camera.zoom_by(PLAYER_ZOOM_STEP);
        } else if notches_y > 0.0 {
            self.camera.zoom_by(-PLAYER_ZOOM_STEP);
        }
    }

    /// Legacy `hitPartAt` + `poke`: emits `tapZone` when the tap hits the character.
    fn tap(&mut self, x: f32, y: f32) {
        if self.applied.as_ref().is_some_and(|p| p.hidden) {
            return;
        }
        let (Some(view), Some(avatar)) = (self.view, self.stage.avatar.as_ref()) else {
            return;
        };
        let names = self
            .gesture
            .as_ref()
            .and_then(|g| g.project_config.hit_part_names.as_ref());
        let Some(zone) = self
            .hit
            .zone_at_screen(avatar.skeleton(), &view, Vec2::new(x, y), names)
        else {
            return;
        };
        let overlay = self.poke(zone);
        self.events.push(StageEvent::TapZone {
            zone,
            x,
            y,
            overlay,
        });
    }

    // -----------------------------------------------------------------------
    // Layout, frame step, render
    // -----------------------------------------------------------------------

    /// The view was laid out at `width × height` CSS pixels.
    pub fn resize(&mut self, width: f32, height: f32) {
        let css = [width.max(0.0), height.max(0.0)];
        #[expect(clippy::float_cmp, reason = "exact change detection of laid-out sizes")]
        let changed = css != self.css;
        if changed {
            self.css = css;
            self.update_view();
        }
    }

    /// Legacy `applyCamera`: frames the posture camera, clamped to the scene's cover.
    fn update_view(&mut self) {
        let [w, h] = self.css;
        if w <= 0.0 || h <= 0.0 {
            self.view = None;
            self.view_auth = None;
            return;
        }
        let active = get_cam_params(
            self.loaded_posture(),
            false,
            self.posture_cam.as_ref(),
            w,
            h,
        );
        let mut win = active;
        if let Some(cover) = self.cover.filter(|c| c.w > 0.0 && c.h > 0.0) {
            let aspect = w / h;
            let frac = panel_frac(h);
            let vh = win
                .world_h
                .min((cover.h / (1.0 - frac).max(0.4)).min(cover.w / aspect));
            let vw = vh * aspect;
            let mut bottom = win.bottom.max(cover.y0 - vh * frac);
            if bottom > cover.y1 - vh {
                bottom = cover.y1 - vh;
            }
            let mut left = (win.left + (win.world_w - vw) / 2.0).max(cover.x0);
            if cover.w >= vw && left > cover.x1 - vw {
                left = cover.x1 - vw;
            }
            win.left = left;
            win.bottom = bottom;
            win.world_w = vw;
            win.world_h = vh;
        }
        let view = CameraView::from_cam(&win, w, h);
        self.camera.clamp_to_view(&view);
        self.view = Some(view);
        self.view_auth = Some(CameraView::from_cam(&active, w, h));
    }

    /// Legacy `placeCharacter`.
    fn place_avatar(&mut self) {
        let [w, h] = self.css;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let posture = self.loaded_posture();
        let cam = get_cam_params(posture, false, self.posture_cam.as_ref(), w, h);
        let seated_on_mid = posture == POSTURE_SITTING && self.stage.scene_mid_bone().is_some();
        let anchor =
            Vec2::new(cam.offset_x, cam.offset_y) + self.stage.anchor_offset(seated_on_mid);
        let placement = place_character(&PlacementInput {
            cam: &cam,
            anchor,
            seated_on_mid,
            view: self.view.as_ref(),
            view_auth: self.view_auth.as_ref(),
            head_local: self.head_local,
            head_target: head_target_fraction(false, posture),
            zoom: self.camera.shown_zoom(),
            pan: self.camera.shown_pan(),
        });
        if let Some(avatar) = self.stage.avatar.as_mut() {
            let skeleton = avatar.skeleton_mut();
            skeleton.set_x(placement.x);
            skeleton.set_y(placement.y);
            skeleton.set_scale_x(placement.scale);
            skeleton.set_scale_y(placement.scale);
        }
    }

    /// Advances one frame (legacy `renderFrame`, minus drawing). `raw_dt` is clamped to
    /// [`crate::controllers::MAX_FRAME_DT`].
    pub fn step(&mut self, raw_dt: f32) {
        let dt = clamp_frame_dt(raw_dt);
        self.camera.update(dt);

        let level = self.bus.read();
        let talking = self.talk.update(dt, level);
        if talking != self.talking {
            self.set_talking(talking);
        }

        if let Some(scene) = self.stage.scene.as_mut() {
            scene.update(dt, Physics::Update);
        }

        if self.stage.avatar.is_some() {
            // Placement keeps tracking the animated scene anchor, camera, and viewport even
            // while hidden, so revealing never teleports the skeleton.
            self.place_avatar();
            if self.applied.as_ref().is_some_and(|p| p.hidden) {
                // Hidden (character toggle): the avatar is not batched, so skip gaze, pose,
                // and physics. The animation state still advances so motions, mixes, and
                // blinks stay in time; lip-sync resumes from the live bus level on reveal.
                if let Some(avatar) = self.stage.avatar.as_mut() {
                    avatar.advance_animation(dt);
                }
                self.avatar_parked = true;
            } else {
                // First visible step after parking: physics restarts from the current pose
                // instead of reacting to the whole hidden interval (hair/cloth whip).
                let physics = if std::mem::take(&mut self.avatar_parked) {
                    Physics::Reset
                } else {
                    Physics::Update
                };
                self.step_avatar(dt, talking.then_some(level), physics);
            }
        }

        // Tension decay (legacy: toward 1 while talking, 0 otherwise).
        let target = if self.talking { 1.0 } else { 0.0 };
        let band = if target > self.tension {
            "high"
        } else {
            tension_band(self.tension)
        };
        let pc = self.gesture.as_ref().map(|g| &g.project_config);
        self.tension = step_tension(self.tension, target, tension_rate(pc, band), dt);

        if self.motion.tick_idle(dt) && self.stage.avatar.is_some() {
            self.reroll_idle();
        }
        self.unmute_additives();
        self.restore_mouth_after_poke();
        self.blink(dt, band);
    }

    fn step_avatar(&mut self, dt: f32, level: Option<LipSyncLevel>, physics: Physics) {
        let view = self.view;
        let Self {
            stage,
            gesture,
            gaze,
            lipsync,
            ..
        } = self;
        let Some(avatar) = stage.avatar.as_mut() else {
            return;
        };
        let pc = gesture.as_ref().map(|g| &g.project_config);
        let one_shot_busy = is_track_busy(avatar.animation_state(), ONE_SHOT_TRACK);
        let poke_ready = poke_unmute_ready(avatar.animation_state());
        let to_world = |css: Vec2| {
            view.map_or(css, |v| {
                crate::controllers::camera::screen_to_world(&v, css)
            })
        };
        gaze.update(
            dt,
            Some(avatar.skeleton()),
            pc,
            to_world,
            one_shot_busy,
            poke_ready,
        );
        let closure = pc.and_then(|c| c.lip_sync_closure.as_ref());
        lipsync.step(dt, Some(avatar.animation_state_mut()), level, closure);
        avatar.update_with(dt, physics, |skeleton: &mut Skeleton| {
            gaze.apply(skeleton, pc, dt, one_shot_busy);
        });
    }

    fn unmute_additives(&mut self) {
        if !self.motion.add_muted() {
            return;
        }
        let Self {
            stage,
            gesture,
            motion,
            rng,
            ..
        } = self;
        if let (Some(avatar), Some(gesture)) = (stage.avatar.as_mut(), gesture.as_ref())
            && poke_unmute_ready(avatar.animation_state())
        {
            motion.mute_additives(false, avatar.animation_state_mut(), gesture, rng);
        }
    }

    fn blink(&mut self, dt: f32, band: &str) {
        let Self {
            stage,
            gesture,
            blinking,
            rng,
            emotion,
            eye_open,
            eye_closed,
            ..
        } = self;
        let Some(avatar) = stage.avatar.as_mut() else {
            return;
        };
        let profile = gesture
            .as_ref()
            .and_then(|g| g.profile(emotion))
            .and_then(|p| p.tension(band));
        let one_shot_busy = is_track_busy(avatar.animation_state(), ONE_SHOT_TRACK);
        let inputs = BlinkInputs {
            eye_open: eye_open.as_deref(),
            eye_closed: eye_closed.as_deref(),
            one_shot_busy,
            profile,
        };
        blinking.update(dt, Some(avatar.animation_state_mut()), &inputs, rng);
    }

    /// Batches the current posed stage into `out` (`Send`), reusing its allocations.
    /// Returns `false` before the view has been laid out (nothing to draw).
    pub fn snapshot_into(&mut self, seq: u64, out: &mut FrameSnapshot) -> bool {
        let Some(view) = self.view else {
            return false;
        };
        let hidden = self.applied.as_ref().is_some_and(|p| p.hidden);
        let rim_enabled = self.applied.as_ref().is_none_or(|p| p.rim_enabled) && !hidden;
        let light = self
            .scene_config
            .as_ref()
            .and_then(|c| c.config.as_ref())
            .and_then(|c| c.light.as_ref())
            .cloned();

        out.seq = seq;
        out.view_proj = view_projection(view.left, view.bottom, view.world_w, view.world_h);
        out.logical_size = self.css;
        out.light = light;
        out.rim_enabled = rim_enabled;
        out.batcher.begin();
        out.scene_pages.clear();
        out.avatar_pages.clear();

        if let Some(scene) = self.stage.scene.as_mut() {
            let renderables = scene
                .controller_mut()
                .combined_renderables_into(&mut self.draw_buffer);
            out.batcher
                .push_combined(RigLayer::Scene, renderables, |_| 0);
            out.scene_pages
                .extend(scene.pages().iter().map(|p| p.bind_group().cloned()));
        }
        if !hidden && let Some(avatar) = self.stage.avatar.as_mut() {
            let renderables = avatar
                .controller_mut()
                .combined_renderables_into(&mut self.draw_buffer);
            out.batcher
                .push_combined(RigLayer::Avatar, renderables, |_| 0);
            out.avatar_pages
                .extend(avatar.pages().iter().map(|p| p.bind_group().cloned()));
        }
        true
    }

    /// Records the stage into `output` (`output_size` physical pixels). Does nothing
    /// headless or before layout.
    pub fn render(
        &mut self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        output_size: [u32; 2],
    ) {
        let (Some(renderer), Some(view)) = (self.renderer.as_mut(), self.view) else {
            return;
        };
        let hidden = self.applied.as_ref().is_some_and(|p| p.hidden);
        let rim_enabled = self.applied.as_ref().is_none_or(|p| p.rim_enabled) && !hidden;
        let light = self
            .scene_config
            .as_ref()
            .and_then(|c| c.config.as_ref())
            .and_then(|c| c.light.as_ref());
        let frame = FrameParams {
            view_proj: view_projection(view.left, view.bottom, view.world_w, view.world_h),
            logical_size: self.css,
            light,
            rim_enabled,
        };
        // Hidden: draw the scene only (legacy `avatarContainer.visible = false`).
        let parked = if hidden {
            self.stage.avatar.take()
        } else {
            None
        };
        renderer.encode_stage(
            gpu,
            encoder,
            output,
            output_size,
            &frame,
            &mut self.stage,
            &mut self.draw_buffer,
        );
        if parked.is_some() {
            self.stage.avatar = parked;
        }
    }
}

/// Legacy `computePanelFrac` (`$lib/fit-ui`): the chat panel's share of the view height.
fn panel_frac(view_height: f32) -> f32 {
    let vh = view_height.max(1.0);
    let target = (0.34 * vh).clamp(240.0, 340.0);
    (target / vh).min(0.55)
}

/// Legacy `applySceneConstraints`: per-constraint mix overrides (percent or fraction).
fn apply_constraint_overrides(skeleton: &mut Skeleton, config: &SceneConfigData) {
    let Some(overrides) = config.config.as_ref().map(|c| &c.constraint_overrides) else {
        return;
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "constraint mixes are small fractions"
    )]
    let as_mix = |v: Option<&serde_json::Value>| {
        let pct = v.and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))?;
        let mix = if pct > 1.5 { pct / 100.0 } else { pct };
        Some(mix as f32)
    };
    for (name, raw) in overrides {
        let Some(mut constraint) = skeleton.find_transform_constraint_mut(name) else {
            continue;
        };
        if let Some(v) = as_mix(raw.get("translateMixX")) {
            constraint.set_mix_x(v);
        }
        if let Some(v) = as_mix(raw.get("translateMixY")) {
            constraint.set_mix_y(v);
        }
        if let Some(v) = as_mix(raw.get("scaleMixX")) {
            constraint.set_mix_scale_x(v);
        }
        if let Some(v) = as_mix(raw.get("scaleMixY")) {
            constraint.set_mix_scale_y(v);
        }
    }
}

#[cfg(test)]
mod tests;
