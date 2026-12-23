//! `AvatarEngine`: the platform-independent core of `"ryza.avatarStage"`.
//!
//! Ports the orchestration of `legacy/src/lib/avatar/engine/avatar-engine.ts`: it owns the
//! dual-rig stage, every procedural controller, and hit-testing; diffs [`StageProps`] so unchanged props never reload rigs or textures; runs commands;
//! queues [`StageEvent`]s for the OS glue to emit; and batches each frame into a
//! [`FrameSnapshot`] for the renderer. It never touches an OS API, so it runs on the stage's
//! engine thread on every platform (and headless in tests).

mod source;

use glam::Vec2;
use rusty_spine::draw::CombinedDrawBuffer;
use rusty_spine::{Physics, Skeleton};
use shared::{AtlasVariant, LipSyncBus, LipSyncLevel, TimeOfDay};

use crate::controllers::blinking::{BLINK_TRACK, BlinkInputs, BlinkingController};
use crate::controllers::camera::{
    Bounds, PLAYER_ZOOM_STEP, POSTURE_SITTING, PanLimits, Placement, PlacementInput, PlayerCamera,
    character_bounds, cover_for, get_cam_params, head_target_fraction, place_character,
    posture_of_skin_id, screen_to_world,
};
use crate::controllers::effects::{EffectsController, FxContext, hide_fx_slots};
use crate::controllers::gaze::GazeController;
use crate::controllers::lipsync::{LipSyncController, MOUTH_TRACK};
use crate::controllers::motion::{
    ATTITUDES, EMOTIONS, IDLE_TRACK, MotionContext, MotionController, Mute, ONE_SHOT_TRACK,
    POKE_TRACK, SyncMode, intensity_band, one_shot, play_one_shot, poke_unmute_ready,
    sitting_from_posture, step_tension, tension_band, tension_rate,
};
use crate::controllers::{
    AnimationTracks, EntryParams, SplitMix64, clamp_frame_dt, is_track_busy, pick_anim, weighted,
};
use crate::hit_test::HitTester;
use crate::platform::{PointerAction, StageCommand, StageEvent, StageProps};
use crate::renderer::FrameSnapshot;
use crate::renderer::spine_pass::{RigLayer, view_projection};
use crate::renderer::texture::AtlasTextureUploader;
use crate::spine_rig::{DualRigStage, SpineRig, VariantSwapResult};
use crate::types::{
    CamParams, CameraView, EmotionProfile, GestureData, HitZone, PostureCameraCatalog,
    SceneConfigBody, nonzero_or,
};

pub use source::{AssetRigSource, EngineError, LoadedScene, RigSource};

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
/// Eyebrow expression track.
const BROW_TRACK: usize = 3;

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
pub struct AvatarEngine<S: RigSource> {
    source: S,
    uploader: Option<AtlasTextureUploader>,
    stage: DualRigStage,
    draw_buffer: CombinedDrawBuffer,
    applied: Option<StageProps>,
    events: Vec<StageEvent>,
    bus: LipSyncBus,
    rng: SplitMix64,

    blinking: BlinkingController,
    effects: EffectsController,
    gaze: GazeController,
    lipsync: LipSyncController,
    motion: MotionController,
    camera: PlayerCamera,
    hit: HitTester,
    talk: TalkDetector,

    gesture: Option<GestureData>,
    scene_config: SceneConfigBody,
    posture_cam: Option<PostureCameraCatalog>,
    cover: Option<Bounds>,
    css: [f32; 2],
    view: Option<CameraView>,
    view_auth: Option<CameraView>,
    head_local: Option<f32>,
    /// Skeleton-local bounds of the character, which bound the player pan.
    character: Option<Bounds>,

    emotion: String,
    attitude: String,
    tension: f32,
    talking: bool,
    eye_open: Option<String>,
    eye_closed: Option<String>,
    mouth_idle: Option<String>,
    /// Intensity band the current face was picked for.
    face_band: &'static str,
    poke_mouth_hold: bool,
    /// Manually pinned base idle pose (Studio pose picker); pauses automatic idle rerolls.
    pinned_pose: Option<String>,
    /// The avatar skipped posing/physics while hidden; the next visible step resets physics.
    avatar_parked: bool,
    /// Placement drawn on the previous visible frame (for translating physics on pan/zoom).
    last_avatar_placement: Option<Placement>,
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
    /// An engine that uploads atlas textures with `uploader` and produces [`FrameSnapshot`]s
    /// for the GPU thread.
    pub fn with_uploader(source: S, uploader: AtlasTextureUploader) -> Self {
        let mut engine = Self::headless(source);
        engine.uploader = Some(uploader);
        engine
    }

    /// An engine without a GPU: rigs load without textures.
    pub fn headless(mut source: S) -> Self {
        Self {
            posture_cam: source.posture_camera(),
            source,
            uploader: None,
            stage: DualRigStage::new(),
            draw_buffer: CombinedDrawBuffer::new(),
            applied: None,
            events: Vec::new(),
            bus: LipSyncBus::global().clone(),
            rng: SplitMix64::from_time(),
            blinking: BlinkingController::new(),
            effects: EffectsController::new(),
            gaze: GazeController::new(),
            lipsync: LipSyncController::new(),
            motion: MotionController::new(),
            camera: PlayerCamera::new(),
            hit: HitTester::new(),
            talk: TalkDetector::default(),
            gesture: None,
            scene_config: SceneConfigBody::default(),
            cover: None,
            css: [0.0, 0.0],
            view: None,
            view_auth: None,
            head_local: None,
            character: None,
            emotion: EMOTIONS[0].to_owned(),
            attitude: ATTITUDES[0].to_owned(),
            tension: 0.0,
            talking: false,
            eye_open: None,
            eye_closed: None,
            mouth_idle: None,
            face_band: "",
            poke_mouth_hold: false,
            pinned_pose: None,
            avatar_parked: false,
            last_avatar_placement: None,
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
        let changed = |differs: fn(&StageProps, &StageProps) -> bool| {
            prev.as_ref().is_none_or(|prev| differs(prev, props))
        };
        let cap_changed = self.source.set_max_dim(
            props
                .low_ram_texture_cap
                .then_some(crate::LOW_RAM_TEXTURE_CAP_DIM),
        );
        let scene_changed = cap_changed
            || changed(|a, b| a.scene_key != b.scene_key || a.time_of_day != b.time_of_day);
        let skin_changed = cap_changed || changed(|a, b| a.skin_id != b.skin_id);
        let pose_changed = changed(|a, b| a.pose_type != b.pose_type);
        let posture_changed = changed(|a, b| a.posture != b.posture);
        let mut loaded = true;
        if scene_changed {
            loaded &= self.load_scene(props.scene_key.as_deref(), props.time_of_day);
        }
        if skin_changed {
            loaded &= self.load_skin(props.skin_id.as_deref());
        }
        if skin_changed || changed(|a, b| a.atlas_variant != b.atlas_variant) {
            self.apply_variant(props.atlas_variant);
        }
        if pose_changed || skin_changed {
            self.motion
                .set_pose_type(props.pose_type.as_deref().unwrap_or(""));
            if !skin_changed {
                self.reroll_idle();
            }
        }
        if posture_changed && !skin_changed {
            self.switch_sitting();
        }
        if skin_changed || changed(|a, b| a.emotion != b.emotion || a.attitude != b.attitude) {
            self.set_emotion(
                props.emotion.as_str(),
                props.attitude.as_str(),
                skin_changed,
            );
        }
        if prev.is_some_and(|p| p.asmr != props.asmr) {
            self.update_view();
            self.refresh_band();
        }
        if loaded && (scene_changed || skin_changed) {
            self.events.push(StageEvent::Ready);
        }
    }

    /// Returns `false` (after queuing an `error`) when loading failed.
    fn load_scene(&mut self, scene_key: Option<&str>, tod: TimeOfDay) -> bool {
        // Drop the outgoing scene atlas before the incoming one is decoded and uploaded.
        self.stage.unload_scene();
        self.scene_config = SceneConfigBody::default();
        self.cover = None;
        let loaded = scene_key.map(|key| {
            (
                key,
                self.source.load_scene(key, tod, self.uploader.as_ref()),
            )
        });
        let mut ok = true;
        match loaded {
            Some((_, Ok(LoadedScene { mut rig, config }))) => {
                let state = rig.animation_state_mut();
                if let Some(fade) = ["anm_fade_in", "anm_fade_in_all"]
                    .into_iter()
                    .find(|name| state.has_animation(name))
                {
                    AnimationTracks::set_animation(state, 0, fade, false, EntryParams::mix(0.0));
                }
                self.stage.set_scene(Some(rig));
                self.cover = self
                    .stage
                    .scene
                    .as_mut()
                    .and_then(|s| cover_for(s.skeleton_mut()));
                self.scene_config = config;
            }
            Some((key, Err(err))) => {
                self.error(format!("scene {key}: {err}"));
                ok = false;
            }
            None => {}
        }
        self.update_view();
        ok
    }

    /// Returns `false` (after queuing an `error`) when loading failed.
    fn load_skin(&mut self, skin_id: Option<&str>) -> bool {
        // Strict single-outfit eviction: the old atlas leaves VRAM before the new one loads.
        self.stage.unload_avatar();
        self.gesture = None;
        self.head_local = None;
        self.character = None;
        self.eye_open = None;
        self.eye_closed = None;
        self.mouth_idle = None;
        self.poke_mouth_hold = false;
        self.pinned_pose = None;
        self.last_avatar_placement = None;
        self.motion.reset();
        self.gaze.reset();
        self.blinking.reset();
        self.effects.reset();
        self.lipsync.reset();
        let loaded = skin_id.map(|id| (id, self.source.load_skin(id, self.uploader.as_ref())));
        let mut ok = true;
        match loaded {
            Some((id, Ok(rig))) => {
                self.gesture = rig.gesture().and_then(|g| {
                    GestureData::from_value(g)
                        .map_err(|err| tracing::warn!(%err, skin = id, "invalid gesture"))
                        .ok()
                });
                self.stage.set_avatar(Some(rig));
                if let Some(avatar) = self.stage.avatar.as_mut() {
                    loosen_avatar_physics(avatar.skeleton_mut());
                }
                self.measure_character();
                self.play_wind();
            }
            Some((id, Err(err))) => {
                self.error(format!("skin {id}: {err}"));
                ok = false;
            }
            None => {}
        }
        self.update_view();
        ok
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
            .and_then(|g| g.project_config.wind_animation_prefix.as_deref())
            .unwrap_or(WIND_PREFIX);
        if let Some(avatar) = self.stage.avatar.as_mut() {
            avatar.play_additive_loop(WIND_TRACK, prefix, 0.4);
        }
    }

    /// Measures the freshly loaded character before anything poses or places it.
    fn measure_character(&mut self) {
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        let skeleton = avatar.skeleton_mut();
        self.character = character_bounds(skeleton);
        skeleton.update_world_transform(Physics::Pose);
        self.head_local = skeleton.find_bone("head").map(|b| b.world_y());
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

    fn band(&self) -> &'static str {
        intensity_band(self.talking, self.tension, self.asmr())
    }

    fn asmr(&self) -> bool {
        self.applied.as_ref().is_some_and(|p| p.asmr)
    }

    fn hidden(&self) -> bool {
        self.applied.as_ref().is_some_and(|p| p.hidden)
    }

    fn sitting_id(&self) -> &'static str {
        let rig = sitting_from_posture(self.loaded_posture());
        let requested = self
            .applied
            .as_ref()
            .and_then(|p| p.posture.as_deref())
            .map(sitting_from_posture);
        match requested {
            // The setting picks the sitting style, but only the rig decides sitting or standing.
            Some(requested) if rig != "standing" && requested != "standing" => requested,
            _ => rig,
        }
    }

    fn switch_sitting(&mut self) {
        self.pinned_pose = None;
        if let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref()) {
            self.motion
                .pin_gesture(None, avatar.animation_state_mut(), gesture, &mut self.rng);
        }
        self.unmute_additives();
        let (band, sitting, t_band) = (self.band(), self.sitting_id(), tension_band(self.tension));
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        let ctx = MotionContext::new(gesture, &self.emotion, band, t_band, sitting);
        let current = avatar.current_animation(IDLE_TRACK).unwrap_or_default();
        self.motion
            .switch_sitting(avatar.animation_state_mut(), &current, &ctx, &mut self.rng);
    }

    /// Legacy `setEmotion`: idle, one-shot gesture, face, effects, gaze target, and blink
    /// timing for the current emotion and attitude. Without a loaded character they are only
    /// remembered.
    fn set_emotion(&mut self, emotion: &str, attitude: &str, immediate: bool) {
        let emotion_changed = EMOTIONS.contains(&emotion) && self.emotion != emotion;
        if emotion_changed {
            emotion.clone_into(&mut self.emotion);
        }
        if ATTITUDES.contains(&attitude) {
            attitude.clone_into(&mut self.attitude);
        }
        let (band, sitting) = (self.band(), self.sitting_id());
        let t_band = tension_band(self.tension);
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        let ctx = MotionContext::new(gesture, &self.emotion, band, t_band, sitting);
        let (motion, rng) = (&mut self.motion, &mut self.rng);
        let current_idle = avatar.current_animation(IDLE_TRACK);
        let state = avatar.animation_state_mut();
        motion.roll_idle_gap(ctx.intensity, rng);
        let mut rerolled = false;
        if let Some(ref idle) = current_idle {
            AnimationTracks::set_current_timing(state, IDLE_TRACK, ctx.time_scale, None);
            if emotion_changed && !immediate && self.pinned_pose.is_none() {
                rerolled = motion.reroll_idle(state, idle, &ctx, rng);
            }
        } else {
            motion.start_idle(state, &ctx, rng);
        }
        if !immediate
            && let Some(shot) = pick_anim(&*state, one_shot(ctx.profile, &self.attitude, rng))
        {
            play_one_shot(state, &shot, ctx.profile, Some(&gesture.project_config));
        }
        if !rerolled && let Some(idle) = current_idle {
            motion.sync_additives(&idle, SyncMode::Keep, state, &ctx, rng);
        }
        if emotion_changed {
            self.gaze.clear_cycle();
        }
        self.gaze.pick_look(ctx.profile, t_band, gesture, rng);
        self.blinking
            .reschedule(ctx.profile.and_then(|p| p.tension(t_band)), rng);
        self.apply_face(immediate);
        self.sync_fx(immediate);
    }

    /// Legacy `syncFx`: blush, tear, and sweat overlays of the current emotion.
    fn sync_fx(&mut self, immediate: bool) {
        let band = self.band();
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        let ctx = FxContext {
            emotion: &self.emotion,
            band,
            intensity: gesture
                .profile(&self.emotion)
                .and_then(|p| p.intensity(band)),
            project: Some(&gesture.project_config),
        };
        let state = avatar.animation_state_mut();
        self.effects.sync_fx(immediate, state, &ctx, &mut self.rng);
    }

    /// Legacy `applyFace`: eye, brow, and mouth expression tracks.
    fn apply_face(&mut self, immediate: bool) {
        let band = self.band();
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        self.face_band = band;
        let mouth_now = avatar.current_animation(MOUTH_TRACK);
        let profile = gesture.profile(&self.emotion);
        let intensity = profile.and_then(|p| p.intensity(band));
        let state = avatar.animation_state_mut();
        let mix = |seconds| {
            if immediate {
                0.0
            } else {
                nonzero_or(seconds, 0.25)
            }
        };
        let live: Vec<_> = intensity
            .map_or(&[][..], |i| i.expression_sets.as_slice())
            .iter()
            .filter(|s| s.weight.is_none_or(|w| w > 0.0))
            .collect();
        let expr = weighted(
            &live,
            |s| s.weight.filter(|w| *w > 0.0).unwrap_or(1.0),
            &mut self.rng,
        )
        .copied();
        let pick = |a: Option<&str>, b: Option<&str>| {
            pick_anim(&*state, a)
                .or_else(|| pick_anim(&*state, b))
                .map(std::borrow::Cow::into_owned)
        };
        self.eye_open = pick(
            expr.and_then(|e| e.eye_open.as_deref()),
            intensity.and_then(|i| i.eye_base.as_deref()),
        );
        self.eye_closed = pick(
            expr.and_then(|e| e.eye_closed.as_deref()),
            gesture.project_config.closed_eye_animation.as_deref(),
        );
        let brow = pick(
            expr.and_then(|e| e.eyebrow.as_deref()),
            intensity.and_then(|i| i.eyebrow_base.as_deref()),
        );
        self.mouth_idle = pick(
            expr.and_then(|e| e.mouth.as_deref()),
            intensity.and_then(|i| i.mouth_base.as_deref()),
        );
        // Each emotion scrubs its own mouth clip (legacy kept the previous one until the next
        // line), so speech restarts the mouth track only when the clip changes.
        let mouth = if self.talking {
            scrub_clip(state, profile).filter(|lip| mouth_now.as_ref() != Some(lip))
        } else if self.poke_mouth_hold {
            None
        } else {
            self.mouth_idle.clone()
        };
        let mix_eye = mix(intensity.and_then(|i| i.mix_duration_eye));
        let mix_brow = mix(intensity.and_then(|i| i.mix_duration_eyebrow));
        loop_clip(state, BLINK_TRACK, self.eye_open.as_deref(), mix_eye);
        loop_clip(state, BROW_TRACK, brow.as_deref(), mix_brow);
        loop_clip(state, MOUTH_TRACK, mouth.as_deref(), mix(None));
    }

    /// Legacy `rerollIdle`.
    fn reroll_idle(&mut self) {
        let (band, sitting, t_band) = (self.band(), self.sitting_id(), tension_band(self.tension));
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        let ctx = MotionContext::new(gesture, &self.emotion, band, t_band, sitting);
        let current = avatar.current_animation(IDLE_TRACK).unwrap_or_default();
        let picked =
            self.motion
                .reroll_idle(avatar.animation_state_mut(), &current, &ctx, &mut self.rng);
        if picked && !self.talking {
            self.apply_face(false);
        }
    }

    /// Legacy `setTalking` transitions (mouth clip, tension, gaze to the user, and the new
    /// intensity band).
    fn set_talking(&mut self, on: bool) {
        self.talking = on;
        if on {
            self.tension = 1.0;
            self.poke_mouth_hold = false;
        }
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        let profile = self.gesture.as_ref().and_then(|g| g.profile(&self.emotion));
        let state = avatar.animation_state_mut();
        if on {
            let lip = scrub_clip(state, profile);
            loop_clip(state, MOUTH_TRACK, lip.as_deref(), 0.12);
            let pc = self.gesture.as_ref().map(|g| &g.project_config);
            self.gaze
                .look_at_user_now(profile, tension_band(self.tension), pc);
        } else if !self.poke_mouth_hold {
            loop_clip(state, MOUTH_TRACK, self.mouth_idle.as_deref(), 0.2);
        }
        self.refresh_band();
    }

    /// Moves the idle speed, additives, face, and effects to the current intensity band.
    fn refresh_band(&mut self) {
        let (band, sitting, t_band) = (self.band(), self.sitting_id(), tension_band(self.tension));
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        if let Some(idle) = avatar.current_animation(IDLE_TRACK) {
            let ctx = MotionContext::new(gesture, &self.emotion, band, t_band, sitting);
            let state = avatar.animation_state_mut();
            AnimationTracks::set_current_timing(state, IDLE_TRACK, ctx.time_scale, None);
            self.motion
                .sync_additives(&idle, SyncMode::Keep, state, &ctx, &mut self.rng);
        }
        if self.face_band != band {
            self.apply_face(false);
        }
        self.sync_fx(false);
    }

    /// Legacy `poke`: plays a tap reaction for `zone`; returns the overlay id.
    fn poke(&mut self, zone: HitZone) -> Option<String> {
        let avatar = self.stage.avatar.as_ref()?;
        let gesture = self.gesture.as_ref()?;
        let reactions: Vec<_> = gesture
            .emotional_gesture
            .tap_reactions
            .iter()
            .filter(|r| r.part_name == zone.part_name())
            .collect();
        let overlay = weighted(&reactions, |_| 1.0, &mut self.rng)?
            .overlay_id
            .clone();
        let anim = pick_anim(avatar.animation_state(), Some(&overlay))?.into_owned();
        self.play_reaction(&anim);
        Some(overlay)
    }

    /// Plays `anim` once on [`POKE_TRACK`] with the additive layers and the resting mouth
    /// out of its way: they would pull the arms, torso, and legs out of a full-body clip.
    fn play_reaction(&mut self, anim: &str) {
        let (Some(avatar), Some(gesture)) = (self.stage.avatar.as_mut(), self.gesture.as_ref())
        else {
            return;
        };
        let pc = &gesture.project_config;
        let mut enter = pc
            .tap_reaction_enter_mix
            .filter(|m| *m >= 0.0)
            .unwrap_or(0.2);
        if enter == 0.0 && is_track_busy(avatar.animation_state(), POKE_TRACK) {
            enter = 0.15;
        }
        let exit = self
            .motion
            .poke_exit_mix(anim, pc, avatar.skeleton_data_arc());
        let state = avatar.animation_state_mut();
        self.motion
            .mute_additives(Mute::All, state, gesture, &mut self.rng);
        if !self.talking {
            AnimationTracks::set_empty_animation(state, MOUTH_TRACK, 0.08);
            self.poke_mouth_hold = true;
        }
        AnimationTracks::set_animation(state, POKE_TRACK, anim, false, EntryParams::mix(enter));
        AnimationTracks::add_empty_animation(state, POKE_TRACK, exit, 0.0);
    }

    fn restore_mouth_after_poke(&mut self) {
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        let state = avatar.animation_state_mut();
        if !self.poke_mouth_hold || is_track_busy(state, POKE_TRACK) {
            return;
        }
        self.poke_mouth_hold = false;
        if !self.talking {
            loop_clip(state, MOUTH_TRACK, self.mouth_idle.as_deref(), 0.2);
        }
    }

    // -----------------------------------------------------------------------
    // Commands and input
    // -----------------------------------------------------------------------

    /// Runs a `ref.command(...)`.
    pub fn command(&mut self, command: &StageCommand) {
        match command {
            StageCommand::TriggerMotion(name) => self.trigger_motion(name),
            StageCommand::SetPose(name) => self.set_pose(name.as_deref()),
            StageCommand::SetGesture(id) => self.set_gesture(id.as_deref()),
            StageCommand::ZoomBy(delta) => self.zoom_by(*delta),
            StageCommand::ZoomReset => self.camera.zoom_reset(),
            StageCommand::PanBy { dx, dy } => self.pan_by(*dx, *dy),
            StageCommand::SetGazeTarget(Some((x, y))) => {
                self.gaze.set_pointer(Some(Vec2::new(*x, *y)));
            }
            StageCommand::SetGazeTarget(None) => self.gaze.set_pointer(None),
            StageCommand::TapAt { x, y } => self.tap(*x, *y),
        }
    }

    fn trigger_motion(&mut self, name: &str) {
        let Some(avatar) = self.stage.avatar.as_ref() else {
            self.error(format!("triggerMotion {name:?}: no character loaded"));
            return;
        };
        let anim = pick_anim(avatar.animation_state(), Some(name));
        let Some(anim) = anim.map(std::borrow::Cow::into_owned) else {
            self.error(format!("triggerMotion: no animation {name:?}"));
            return;
        };
        self.play_reaction(&anim);
    }

    fn set_pose(&mut self, name: Option<&str>) {
        let Some(name) = name else {
            if self.pinned_pose.take().is_some() {
                self.unmute_additives();
                self.reroll_idle();
            }
            return;
        };
        let (band, sitting, t_band) = (self.band(), self.sitting_id(), tension_band(self.tension));
        let Some(avatar) = self.stage.avatar.as_mut() else {
            self.error(format!("setPose {name:?}: no character loaded"));
            return;
        };
        let Some(anim) =
            pick_anim(avatar.animation_state(), Some(name)).map(std::borrow::Cow::into_owned)
        else {
            self.error(format!("setPose: no animation {name:?}"));
            return;
        };
        let current = avatar.current_animation(IDLE_TRACK).unwrap_or_default();
        self.pinned_pose = Some(anim.clone());
        let state = avatar.animation_state_mut();
        if let Some(gesture) = self.gesture.as_ref() {
            let ctx = MotionContext::new(gesture, &self.emotion, band, t_band, sitting);
            self.motion
                .pin_idle(state, &current, &anim, &ctx, &mut self.rng);
        } else {
            AnimationTracks::set_animation(state, IDLE_TRACK, &anim, true, EntryParams::mix(0.3));
        }
    }

    fn set_gesture(&mut self, group_id: Option<&str>) {
        let (band, sitting, t_band) = (self.band(), self.sitting_id(), tension_band(self.tension));
        let Some(avatar) = self.stage.avatar.as_mut() else {
            if let Some(id) = group_id {
                self.error(format!("setGesture {id:?}: no character loaded"));
            }
            return;
        };
        let Some(gesture) = self.gesture.as_ref() else {
            if let Some(id) = group_id {
                self.error(format!("setGesture {id:?}: no gesture data"));
            }
            return;
        };
        let current_idle = avatar.current_animation(IDLE_TRACK).unwrap_or_default();
        let state = avatar.animation_state_mut();
        if !self
            .motion
            .pin_gesture(group_id, state, gesture, &mut self.rng)
            && let Some(id) = group_id
        {
            self.error(format!("setGesture: no motion group {id:?}"));
            return;
        }
        if self.pinned_pose.is_none() && !current_idle.is_empty() {
            // Clearing rerolls every layer; a new pin only refills the one an older pin left.
            let mode = if group_id.is_none() {
                SyncMode::Repick
            } else {
                SyncMode::Keep
            };
            let ctx = MotionContext::new(gesture, &self.emotion, band, t_band, sitting);
            self.motion
                .sync_additives(&current_idle, mode, state, &ctx, &mut self.rng);
        }
    }

    fn pan_by(&mut self, dx: f32, dy: f32) {
        if let Some(view) = self.view {
            self.camera.pan_by(&view, Vec2::new(dx, dy));
            self.clamp_pan();
        }
    }

    fn zoom_by(&mut self, delta: f32) {
        self.camera.zoom_by(delta);
        self.clamp_pan();
    }

    /// Re-clamps the pan to what the character needs at the target zoom.
    fn clamp_pan(&mut self) {
        let Some(view) = self.view else {
            return;
        };
        let character = self
            .character
            .zip(self.placement(self.camera.zoom(), Vec2::ZERO))
            .map(|(bounds, placement)| bounds.placed(&placement));
        self.camera.clamp_pan(&PanLimits::new(&view, character));
    }

    /// Applies a pointer action from [`crate::platform::PointerTracker`].
    pub fn pointer(&mut self, action: PointerAction) {
        match action {
            PointerAction::Gaze { x, y, on } => {
                self.gaze.set_pointer(on.then_some(Vec2::new(x, y)));
            }
            PointerAction::Pan { dx, dy } => self.pan_by(dx, dy),
            PointerAction::Tap { x, y } => self.tap(x, y),
        }
    }

    /// Wheel notches over the stage (legacy: up zooms in one step, down out).
    pub fn wheel(&mut self, notches_y: f32) {
        if notches_y < 0.0 {
            self.zoom_by(PLAYER_ZOOM_STEP);
        } else if notches_y > 0.0 {
            self.zoom_by(-PLAYER_ZOOM_STEP);
        }
    }

    /// Legacy `hitPartAt` + `poke`: emits `tapZone` when the tap hits the character.
    fn tap(&mut self, x: f32, y: f32) {
        if self.hidden() {
            return;
        }
        let (Some(view), Some(avatar)) = (self.avatar_view(), self.stage.avatar.as_ref()) else {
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

    /// The camera framing `posture` in the current mode and layout.
    fn cam(&self, posture: &str) -> CamParams {
        let [w, h] = self.css;
        get_cam_params(posture, self.asmr(), self.posture_cam.as_ref(), w, h)
    }

    /// Legacy `applyCamera`: frames the posture camera, clamped to the scene's cover.
    fn update_view(&mut self) {
        let [w, h] = self.css;
        if w <= 0.0 || h <= 0.0 {
            self.view = None;
            self.view_auth = None;
            return;
        }
        let posture = self.loaded_posture();
        let active = self.cam(posture);
        // A scene staged for both postures keeps one framing whichever the character takes.
        let mut win = match self.scene_config.midground_postures.as_slice() {
            [primary, _, ..] => self.cam(primary),
            _ => active,
        };
        if let Some(cover) = self.cover {
            let size = cover.size();
            let aspect = w / h;
            let frac = panel_frac(h);
            // Keep vertical framing consistent across desktop/landscape viewports instead of
            // shrinking `vh` to `size.x / aspect` (which over-zoomed the character on wide
            // windows). When the view is wider than the portrait scene cover, scale the
            // background scene uniformly around its anchor pivot so it fills cleanly.
            let vh = win.world_h.min(size.y / (1.0 - frac).max(0.4));
            let vw = vh * aspect;
            let fill = (vw / size.x).max(1.0);
            let pivot = self
                .stage
                .scene_mid_bone_bind()
                .unwrap_or_else(|| (cover.min + cover.max) / 2.0);
            let origin = pivot * (1.0 - fill);
            if let Some(scene) = self.stage.scene.as_mut() {
                let skeleton = scene.skeleton_mut();
                skeleton.set_x(origin.x);
                skeleton.set_y(origin.y);
                skeleton.set_scale_x(fill);
                skeleton.set_scale_y(fill);
                skeleton.update_world_transform(Physics::None);
            }
            let cover = cover.placed(&Placement {
                x: origin.x,
                y: origin.y,
                scale: fill,
            });
            let bottom = win
                .bottom
                .max(cover.min.y - vh * frac)
                .min(cover.max.y - vh);
            // `fill` makes the cover at least `vw` wide, so both clamps can hold.
            let left = (win.left + (win.world_w - vw) / 2.0)
                .max(cover.min.x)
                .min(cover.max.x - vw);
            win.left = left;
            win.bottom = bottom;
            win.world_w = vw;
            win.world_h = vh;
        }
        self.view = Some(CameraView::from_cam(&win, w, h));
        self.view_auth = Some(CameraView::from_cam(&active, w, h));
        self.clamp_pan();
    }

    /// Where the character goes at `zoom` and `pan` (legacy `placeCharacter`), once laid out.
    fn placement(&self, zoom: f32, pan: Vec2) -> Option<Placement> {
        let view = self.view.as_ref()?;
        let posture = self.loaded_posture();
        let cam = self.cam(posture);
        let seated_on_mid = posture == POSTURE_SITTING && self.stage.scene_mid_bone().is_some();
        let anchor =
            Vec2::new(cam.offset_x, cam.offset_y) + self.stage.anchor_offset(seated_on_mid);
        Some(place_character(&PlacementInput {
            cam: &cam,
            anchor,
            seated_on_mid,
            view: Some(view),
            view_auth: self.view_auth.as_ref(),
            head_local: self.head_local,
            head_target: head_target_fraction(self.asmr(), posture),
            zoom,
            pan,
        }))
    }

    /// Where the character is drawn this frame (eased zoom and pan).
    fn shown_placement(&self) -> Option<Placement> {
        self.placement(self.camera.shown_zoom(), self.camera.shown_pan())
    }

    /// Camera view expressed in the avatar skeleton's local space (`(world - origin) / scale`).
    ///
    /// Keeping the avatar skeleton at `(0, 0, scale = 1)` during `Physics::Update` ensures
    /// Spine `PhysicsConstraint`s simulate in native authoring space (immune to `spine-c`'s
    /// unscaled `limit`/`wind`/`gravity` and to camera pan/zoom velocity spikes).
    fn avatar_view(&self) -> Option<CameraView> {
        let view = self.view?;
        let placement = self.shown_placement()?;
        let scale = if placement.scale.abs() > f32::EPSILON {
            placement.scale
        } else {
            1.0
        };
        Some(CameraView {
            left: (view.left - placement.x) / scale,
            bottom: (view.bottom - placement.y) / scale,
            world_w: view.world_w / scale,
            world_h: view.world_h / scale,
            css_w: view.css_w,
            css_h: view.css_h,
        })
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
            if self.hidden() {
                // Hidden (character toggle): the avatar is not batched, so skip gaze, pose,
                // and physics. The animation state still advances so motions, mixes, and
                // blinks stay in time; lip-sync resumes from the live bus level on reveal.
                if let Some(avatar) = self.stage.avatar.as_mut() {
                    avatar.advance_animation(dt);
                }
                self.avatar_parked = true;
                self.last_avatar_placement = None;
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
        if self.band() != self.face_band {
            self.refresh_band();
        }

        if self.pinned_pose.is_none() && self.motion.tick_idle(dt) && self.stage.avatar.is_some() {
            self.reroll_idle();
        }
        self.unmute_additives();
        self.restore_mouth_after_poke();
        self.blink(dt, band);
    }

    fn step_avatar(&mut self, dt: f32, level: Option<LipSyncLevel>, physics: Physics) {
        let view = self.avatar_view();
        let placement = self.shown_placement();
        let pan_delta = match (
            matches!(physics, Physics::Update),
            self.last_avatar_placement,
            placement,
        ) {
            (true, Some(prev), Some(curr)) => {
                let scale = if curr.scale.abs() > f32::EPSILON {
                    curr.scale
                } else {
                    1.0
                };
                let dx = (curr.x - prev.x) / scale;
                let dy = (curr.y - prev.y) / scale;
                (dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON).then_some((dx, dy))
            }
            _ => None,
        };
        self.last_avatar_placement = placement;
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        if let Some((dx, dy)) = pan_delta {
            const PAN_PHYSICS_SCALE: f32 = 0.25;
            const BODY_PAN_PHYSICS_SCALE: f32 = 0.20;
            for mut constraint in avatar.skeleton_mut().physics_constraints_mut() {
                let gain = if is_soft_body_constraint(&constraint) {
                    BODY_PAN_PHYSICS_SCALE
                } else {
                    PAN_PHYSICS_SCALE
                };
                constraint.translate(dx * gain, dy * gain);
            }
        }
        let pc = self.gesture.as_ref().map(|g| &g.project_config);
        let one_shot_busy = is_track_busy(avatar.animation_state(), ONE_SHOT_TRACK);
        let poke_ready = poke_unmute_ready(avatar.animation_state());
        let gaze = &mut self.gaze;
        gaze.update(
            dt,
            avatar.skeleton(),
            pc,
            |css| view.map_or(css, |v| screen_to_world(&v, css)),
            one_shot_busy,
            poke_ready,
        );
        if gaze.look_finished()
            && let Some(gesture) = self.gesture.as_ref()
        {
            let profile = gesture.profile(&self.emotion);
            gaze.pick_look(profile, tension_band(self.tension), gesture, &mut self.rng);
        }
        let closure = pc.and_then(|c| c.lip_sync_closure.as_ref());
        self.lipsync
            .step(dt, avatar.animation_state_mut(), level, closure);
        gaze.release(avatar.skeleton_mut());
        let fx_on = self.effects.fx_on();
        avatar.update_with(dt, physics, |skeleton: &mut Skeleton| {
            gaze.apply(skeleton, pc, dt, one_shot_busy);
            hide_fx_slots(skeleton, fx_on);
        });
    }

    fn unmute_additives(&mut self) {
        let mute = if self.pinned_pose.is_some() {
            Mute::Pose
        } else {
            Mute::Off
        };
        if self.motion.mute() != mute
            && let (Some(avatar), Some(gesture)) =
                (self.stage.avatar.as_mut(), self.gesture.as_ref())
            && poke_unmute_ready(avatar.animation_state())
        {
            let state = avatar.animation_state_mut();
            self.motion
                .mute_additives(mute, state, gesture, &mut self.rng);
        }
    }

    fn blink(&mut self, dt: f32, band: &str) {
        let Some(avatar) = self.stage.avatar.as_mut() else {
            return;
        };
        let state = avatar.animation_state_mut();
        let inputs = BlinkInputs {
            eye_open: self.eye_open.as_deref(),
            eye_closed: self.eye_closed.as_deref(),
            one_shot_busy: is_track_busy(state, ONE_SHOT_TRACK),
            profile: self
                .gesture
                .as_ref()
                .and_then(|g| g.profile(&self.emotion))
                .and_then(|p| p.tension(band)),
        };
        self.blinking.update(dt, state, &inputs, &mut self.rng);
    }

    /// Batches the current posed stage into `out` (`Send`), reusing its allocations.
    /// Returns `false` before the view has been laid out (nothing to draw).
    pub fn snapshot_into(&mut self, seq: u64, out: &mut FrameSnapshot) -> bool {
        let Some(view) = self.view else {
            return false;
        };
        let rim_enabled = self.applied.as_ref().is_none_or(|p| p.rim_enabled);
        out.seq = seq;
        out.view_proj = view_projection(view.left, view.bottom, view.world_w, view.world_h);
        out.logical_size = self.css;
        out.rim = self
            .scene_config
            .light
            .filter(|light| rim_enabled && light.rim_on());
        out.batcher.begin();
        out.release_atlases();

        let hidden = self.hidden();
        let avatar_placement = self.shown_placement().unwrap_or(Placement::IDENTITY);
        let mut batch = |layer, rig: Option<&mut SpineRig>, placement| {
            let rig = rig?;
            let renderables = rig
                .controller_mut()
                .combined_renderables_into(&mut self.draw_buffer);
            out.batcher.push_combined(layer, renderables, placement);
            rig.pages().first()?.bind_group.clone()
        };
        out.scene_atlas = batch(
            RigLayer::Scene,
            self.stage.scene.as_mut(),
            Placement::IDENTITY,
        );
        if !hidden {
            out.avatar_atlas = batch(
                RigLayer::Avatar,
                self.stage.avatar.as_mut(),
                avatar_placement,
            );
        }
        true
    }
}

/// Pure X/Y translation constraints (bust and thighs) vs rotational hair/accessory chains.
fn is_soft_body_constraint(constraint: &rusty_spine::PhysicsConstraint) -> bool {
    let data = constraint.data();
    data.x() > 0.0 && data.y() > 0.0 && data.rotate() == 0.0
}

/// Loosens a character rig's Spine physics constraints (hair, accessories, bust, thighs)
/// slightly so secondary motion carries through naturally without over-oscillating.
fn loosen_avatar_physics(skeleton: &mut Skeleton) {
    for mut c in skeleton.physics_constraints_mut() {
        let (strength_scale, inertia_scale, max_inertia, damping_loss_scale, max_damping) =
            if is_soft_body_constraint(&c) {
                (0.96, 1.02, 1.02, 0.96, 0.865)
            } else {
                (0.95, 1.04, 1.03, 0.95, 0.87)
            };
        let strength = c.strength() * strength_scale;
        let inertia = (c.inertia() * inertia_scale).min(max_inertia);
        let damping = (1.0 - (1.0 - c.damping()) * damping_loss_scale).clamp(0.0, max_damping);
        c.set_strength(strength);
        c.set_intertia(inertia);
        c.set_damping(damping);
    }
}

/// Loops `clip` on `track` after a `mix` second crossfade (`None` leaves the track alone).
fn loop_clip<T: AnimationTracks + ?Sized>(
    tracks: &mut T,
    track: usize,
    clip: Option<&str>,
    mix: f32,
) {
    if let Some(clip) = clip {
        tracks.set_animation(track, clip, true, EntryParams::mix(mix));
    }
}

/// The mouth clip lip-sync scrubs for an emotion.
fn scrub_clip<T: AnimationTracks + ?Sized>(
    tracks: &T,
    profile: Option<&EmotionProfile>,
) -> Option<String> {
    pick_anim(
        tracks,
        profile.and_then(|p| p.lip_sync_scrub_clip.as_deref()),
    )
    .or_else(|| pick_anim(tracks, Some(FALLBACK_LIP)))
    .map(std::borrow::Cow::into_owned)
}

/// Legacy `computePanelFrac` (`$lib/fit-ui`): the chat panel's share of the view height.
fn panel_frac(view_height: f32) -> f32 {
    let vh = view_height.max(1.0);
    let target = (0.34 * vh).clamp(240.0, 340.0);
    (target / vh).min(0.55)
}

#[cfg(test)]
mod tests;
