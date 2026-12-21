//! Dual Spine 4.2 rig loading (`scene` + `avatar`), Y-up anchor sync, and live texture variants.

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::Vec2;
use rusty_spine::controller::{SkeletonController, SkeletonControllerSettings};
use rusty_spine::{
    AnimationState, AnimationStateData, Atlas, Bone, Physics, Skeleton, SkeletonBinary,
    SkeletonData, SpineError,
};
use shared::{AssetError, AssetStore, AtlasVariant};
use thiserror::Error;

use crate::renderer::texture::{
    AtlasTextureSlot, AtlasTextureUploader, TextureError, decode_png_premultiplied,
};

/// Scene bone that anchors the avatar root (legacy `sceneCharaRootBone`).
pub const SCENE_CHARA_ROOT_BONE: &str = "chara_root";
/// Scene midground bone that aligns a seated avatar (legacy `sceneMidBone` / `sofa_root`).
pub const SCENE_MID_BONE: &str = "sofa_root";

/// Errors from loading or mutating a Spine rig.
#[derive(Debug, Error)]
pub enum SpineRigError {
    /// Reading from the asset store failed.
    #[error(transparent)]
    Asset(#[from] AssetError),
    /// `rusty_spine` failed to parse the atlas or skeleton binary.
    #[error("spine load error: {0}")]
    Spine(#[from] SpineError),
    /// PNG decoding, premultiplication, or downsampling failed.
    #[error(transparent)]
    Texture(#[from] TextureError),
    /// The atlas declares no texture pages.
    #[error("Spine atlas {0:?} has no texture pages")]
    NoTexturePages(String),
    /// A required in-memory rig file is missing.
    #[error("missing rig file: {0}")]
    MissingFile(String),
    /// In-memory rig files must contain exactly one `.atlas`.
    #[error("expected exactly 1 .atlas file, found {0}")]
    AtlasCount(usize),
    /// The gesture file was not valid JSON.
    #[error("invalid gesture JSON: {0}")]
    GestureJson(#[from] serde_json::Error),
}

/// Outcome of [`SpineRig::set_atlas_variant`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantSwapResult {
    /// The requested variant textures are now active.
    Swapped,
    /// The outfit lacks an alternate PNG; the previously active texture stayed resident.
    VariantMiss {
        /// Rig/skin identifier (e.g. `crf_skn_002_0001_99`).
        skin: String,
        /// Requested variant name (`nsfw`).
        variant: String,
    },
}

/// One loaded atlas page and its GPU texture slot.
pub struct RigTexturePage {
    /// Page image name declared in the `.atlas` (e.g. `crf_skn_002_0001_99.png`).
    pub page_name: String,
    /// Decoded (and optionally capped) pixel dimensions.
    pub dimensions: [u32; 2],
    /// GPU texture + bind group; empty when the rig was loaded without an uploader.
    pub slot: AtlasTextureSlot,
}

impl RigTexturePage {
    /// The page's active GPU bind group, if textures were uploaded.
    #[must_use]
    pub fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.slot.bind_group()
    }
}

#[derive(Clone)]
enum RigTextureSource {
    Store {
        store: Arc<dyn AssetStore>,
        dir: String,
    },
    Memory {
        files: Arc<BTreeMap<String, Vec<u8>>>,
    },
}

impl RigTextureSource {
    fn read_optional(&self, name: &str) -> Result<Option<Vec<u8>>, SpineRigError> {
        match self {
            Self::Store { store, dir } => {
                let rel = if dir.is_empty() {
                    name.to_owned()
                } else {
                    format!("{dir}/{name}")
                };
                match store.read(&rel) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(AssetError::NotFound(_)) => Ok(None),
                    Err(err) => Err(SpineRigError::Asset(err)),
                }
            }
            Self::Memory { files } => {
                let basename = name.rsplit('/').next().unwrap_or(name);
                Ok(files.get(name).or_else(|| files.get(basename)).cloned())
            }
        }
    }

    fn read_required(&self, name: &str) -> Result<Vec<u8>, SpineRigError> {
        self.read_optional(name)?
            .ok_or_else(|| SpineRigError::MissingFile(name.to_owned()))
    }
}

#[derive(Clone, Default)]
struct LoadOptions {
    uploader: Option<AtlasTextureUploader>,
    max_dim: Option<u32>,
}

/// A loaded Spine 4.2 skeleton, its atlas pages, and optional gesture document.
pub struct SpineRig {
    id: String,
    base_name: String,
    skeleton_data: Arc<SkeletonData>,
    atlas: Arc<Atlas>,
    controller: SkeletonController,
    gesture: Option<serde_json::Value>,
    pages: Vec<RigTexturePage>,
    source: RigTextureSource,
    uploader: Option<AtlasTextureUploader>,
    max_dim: Option<u32>,
    active_variant: AtlasVariant,
}

impl SpineRig {
    /// Loads a rig from an [`AssetStore`] (bundled scene/character files).
    ///
    /// `skel_rel` and `atlas_rel` are asset-store-relative paths; atlas page PNGs are read
    /// from the atlas directory. A missing `gesture_rel` file yields `gesture() == None`,
    /// matching legacy `loadSkin` (`r.ok ? r.json() : null`). Pass `uploader` to upload the
    /// premultiplied CPU textures to the GPU, and `max_dim` (`Some(2048)` on low-RAM Android)
    /// to apply the `2x2` box cap.
    ///
    /// # Errors
    ///
    /// Returns [`SpineRigError`] when an asset is missing/unreadable, the atlas or skeleton
    /// fails to parse, a PNG fails to decode, or gesture JSON is invalid.
    pub fn load_from_store(
        store: Arc<dyn AssetStore>,
        skel_rel: &str,
        atlas_rel: &str,
        gesture_rel: Option<&str>,
        uploader: Option<&AtlasTextureUploader>,
        max_dim: Option<u32>,
    ) -> Result<Self, SpineRigError> {
        let skel = store.read(skel_rel)?;
        let atlas_bytes = store.read(atlas_rel)?;
        let gesture_bytes = match gesture_rel {
            Some(rel) => match store.read(rel) {
                Ok(bytes) => Some(bytes),
                Err(AssetError::NotFound(_)) => None,
                Err(err) => return Err(err.into()),
            },
            None => None,
        };
        let dir = atlas_rel
            .rsplit_once('/')
            .map_or_else(String::new, |(dir, _)| dir.to_owned());
        let atlas_file = atlas_rel.rsplit('/').next().unwrap_or(atlas_rel);
        let base_name = strip_extension(atlas_file, "atlas")
            .unwrap_or(atlas_file)
            .to_owned();
        let source = RigTextureSource::Store { store, dir };
        let options = LoadOptions {
            uploader: uploader.cloned(),
            max_dim,
        };
        Self::finish_load(
            base_name,
            &skel,
            &atlas_bytes,
            gesture_bytes.as_deref(),
            source,
            options,
        )
    }

    /// Loads a rig from raw in-memory files (e.g. a validated `.crf` outfit).
    ///
    /// The map must contain exactly one `.atlas` plus its `<base>.skel` and `<base>.png`
    /// plus any alternate PNGs (such as `<base>nsfw.png`). `<base>_gesture.json` is parsed
    /// when present. Non-PNG extras are dropped after loading to keep memory bounded.
    ///
    /// # Errors
    ///
    /// Returns [`SpineRigError`] when the file set is incomplete, the atlas or skeleton fails
    /// to parse, a PNG fails to decode, or gesture JSON is invalid.
    pub fn load_from_files(
        mut files: BTreeMap<String, Vec<u8>>,
        uploader: Option<&AtlasTextureUploader>,
        max_dim: Option<u32>,
    ) -> Result<Self, SpineRigError> {
        let atlas_names: Vec<String> = files
            .keys()
            .filter(|name| has_extension(name, "atlas"))
            .cloned()
            .collect();
        if atlas_names.len() != 1 {
            return Err(SpineRigError::AtlasCount(atlas_names.len()));
        }
        let Some(atlas_name) = atlas_names.into_iter().next() else {
            return Err(SpineRigError::AtlasCount(0));
        };
        let base_name = strip_extension(&atlas_name, "atlas")
            .unwrap_or(&atlas_name)
            .to_owned();
        let atlas_bytes = files
            .remove(&atlas_name)
            .ok_or_else(|| SpineRigError::MissingFile(atlas_name.clone()))?;
        let skel_name = format!("{base_name}.skel");
        let skel = files
            .remove(&skel_name)
            .ok_or_else(|| SpineRigError::MissingFile(skel_name.clone()))?;
        let gesture_name = format!("{base_name}_gesture.json");
        let gesture_bytes = files.remove(&gesture_name);
        files.retain(|name, _| has_extension(name, "png"));
        let source = RigTextureSource::Memory {
            files: Arc::new(files),
        };
        let options = LoadOptions {
            uploader: uploader.cloned(),
            max_dim,
        };
        Self::finish_load(
            base_name,
            &skel,
            &atlas_bytes,
            gesture_bytes.as_deref(),
            source,
            options,
        )
    }

    fn finish_load(
        base_name: String,
        skel: &[u8],
        atlas_bytes: &[u8],
        gesture_bytes: Option<&[u8]>,
        source: RigTextureSource,
        options: LoadOptions,
    ) -> Result<Self, SpineRigError> {
        // Legacy `Skeleton.yDown = false`: keep native Y-up authoring/camera coordinates.
        Bone::set_y_down(false);

        let atlas = Arc::new(Atlas::new(atlas_bytes, "")?);
        let page_names: Vec<String> = atlas.pages().map(|page| page.name().to_owned()).collect();
        if page_names.is_empty() {
            return Err(SpineRigError::NoTexturePages(base_name));
        }

        let binary = SkeletonBinary::new(atlas.clone());
        let skeleton_data = Arc::new(binary.read_skeleton_data(skel)?);
        let mut animation_state_data = AnimationStateData::new(skeleton_data.clone());
        animation_state_data.set_default_mix(0.12);
        let controller =
            SkeletonController::new(skeleton_data.clone(), Arc::new(animation_state_data))
                .with_settings(SkeletonControllerSettings::new().with_premultiplied_alpha(true));

        let id = base_name.clone();
        let decode_cap = upload_cap(options.uploader.as_ref(), options.max_dim);
        let mut pages = Vec::with_capacity(page_names.len());
        for page_name in page_names {
            let png_bytes = source.read_required(&page_name)?;
            let image = decode_png_premultiplied(&png_bytes, decode_cap)?;
            let dimensions = [image.width, image.height];
            let mut slot = AtlasTextureSlot::new();
            if let Some(uploader) = &options.uploader {
                let label = format!("ryza-rig:{id}:{page_name}");
                slot.upload(uploader, &label, &image);
            }
            pages.push(RigTexturePage {
                page_name,
                dimensions,
                slot,
            });
        }

        let gesture = match gesture_bytes {
            Some(bytes) => Some(serde_json::from_slice::<serde_json::Value>(bytes)?),
            None => None,
        };
        let LoadOptions { uploader, max_dim } = options;
        Ok(Self {
            id,
            base_name,
            skeleton_data,
            atlas,
            controller,
            gesture,
            pages,
            source,
            uploader,
            max_dim,
            active_variant: AtlasVariant::Default,
        })
    }

    /// Rig identifier (atlas base filename, e.g. `crf_skn_002_0001_99`).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Base filename shared by `.skel`, `.atlas`, `.png`, and `_gesture.json`.
    #[must_use]
    pub fn base_name(&self) -> &str {
        &self.base_name
    }

    /// Parsed skeleton data.
    #[must_use]
    pub fn skeleton_data(&self) -> &SkeletonData {
        &self.skeleton_data
    }

    /// Parsed atlas metadata.
    #[must_use]
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// The live skeleton.
    #[must_use]
    pub fn skeleton(&self) -> &Skeleton {
        &self.controller.skeleton
    }

    /// The live skeleton, mutable for camera placement and controller edits.
    pub fn skeleton_mut(&mut self) -> &mut Skeleton {
        &mut self.controller.skeleton
    }

    /// The live animation state.
    #[must_use]
    pub fn animation_state(&self) -> &AnimationState {
        &self.controller.animation_state
    }

    /// The live animation state, mutable for motion control.
    pub fn animation_state_mut(&mut self) -> &mut AnimationState {
        &mut self.controller.animation_state
    }

    /// The underlying `SkeletonController`.
    #[must_use]
    pub fn controller(&self) -> &SkeletonController {
        &self.controller
    }

    /// Mutable `SkeletonController` access.
    pub fn controller_mut(&mut self) -> &mut SkeletonController {
        &mut self.controller
    }

    /// Parsed `_gesture.json` document (character rigs only).
    #[must_use]
    pub fn gesture(&self) -> Option<&serde_json::Value> {
        self.gesture.as_ref()
    }

    /// Loaded atlas pages, in atlas order.
    #[must_use]
    pub fn pages(&self) -> &[RigTexturePage] {
        &self.pages
    }

    /// Active atlas texture variant.
    #[must_use]
    pub fn active_variant(&self) -> AtlasVariant {
        self.active_variant
    }

    /// Number of bones in the loaded skeleton.
    #[must_use]
    pub fn bone_count(&self) -> usize {
        self.skeleton_data.bones_count()
    }

    /// Number of slots in the loaded skeleton.
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.skeleton_data.slots_count()
    }

    /// Active bind group for the named atlas page, if textures are resident.
    #[must_use]
    pub fn page_bind_group(&self, page_name: &str) -> Option<&wgpu::BindGroup> {
        self.pages
            .iter()
            .find(|page| page.page_name == page_name)
            .and_then(|page| page.slot.bind_group())
    }

    /// Drops every resident GPU texture and bind group (strict single-outfit eviction).
    pub fn evict_textures(&mut self) {
        for page in &mut self.pages {
            page.slot.evict();
        }
    }

    /// Advances animation state, skeleton transforms, and world transforms by `delta_seconds`.
    pub fn update(&mut self, delta_seconds: f32, physics: Physics) {
        self.controller.update(delta_seconds, physics);
    }

    /// Advances only the animation state (track times, mixes, queued entries) without
    /// posing the skeleton or running physics: the cheap "parked" step for a hidden rig.
    pub fn advance_animation(&mut self, delta_seconds: f32) {
        self.controller.animation_state.update(delta_seconds);
    }

    /// [`SpineRig::update`] with `before_world` run after the animation is applied and
    /// before world transforms (legacy `beforeUpdateWorldTransforms`, used for gaze aim).
    pub fn update_with(
        &mut self,
        delta_seconds: f32,
        physics: Physics,
        before_world: impl FnOnce(&mut Skeleton),
    ) {
        let controller = &mut self.controller;
        controller.animation_state.update(delta_seconds);
        controller.animation_state.apply(&mut controller.skeleton);
        before_world(&mut controller.skeleton);
        controller.skeleton.update(delta_seconds);
        controller.skeleton.update_world_transform(physics);
    }

    /// The skeleton data hash, lower-cased (legacy `skelHash`, keys measured mix poses).
    #[must_use]
    pub fn skeleton_hash(&self) -> String {
        self.skeleton_data.hash().to_lowercase()
    }

    /// Shared handle to the skeleton data (pose-distance measurement).
    #[must_use]
    pub fn skeleton_data_arc(&self) -> &Arc<SkeletonData> {
        &self.skeleton_data
    }

    /// Name of the animation playing on `track`, if any.
    #[must_use]
    pub fn current_animation(&self, track: usize) -> Option<String> {
        self.controller
            .animation_state
            .get_current(track)
            .map(|entry| entry.animation().name().to_owned())
    }

    /// Loops the first animation whose name starts with `prefix` on `track` with additive
    /// blending and a `mix` crossfade (legacy `playWind`: `mixBlend = MixBlend.add`).
    /// Returns the animation name, or `None` when the rig has none.
    pub fn play_additive_loop(&mut self, track: usize, prefix: &str, mix: f32) -> Option<String> {
        let name = self
            .skeleton_data
            .animations()
            .map(|a| a.name().to_owned())
            .find(|n| n.starts_with(prefix))?;
        let mut entry = self
            .controller
            .animation_state
            .set_animation_by_name(track, &name, true)
            .ok()?;
        entry.set_mix_duration(mix);
        // `rusty_spine` has no `mixBlend` setter; a replace-blended wind loop would
        // overwrite the idle pose of the bones it keys instead of adding sway.
        #[expect(
            unsafe_code,
            reason = "spine-c field write; rusty_spine exposes no mixBlend accessor"
        )]
        // SAFETY: `entry` was just returned by `setAnimation` on this live animation state,
        // so its pointer is valid and uniquely borrowed for this statement; `mixBlend` is a
        // plain enum field spine-c reads on the next `apply`.
        unsafe {
            (*entry.c_ptr()).mixBlend = rusty_spine::c::SP_MIX_BLEND_ADD;
        }
        Some(name)
    }

    /// Swaps the active atlas texture in place without touching the skeleton or animation state.
    ///
    /// `Default` resolves the original `<base>.png` page; `Nsfw` resolves `<base>nsfw.png`
    /// (with legacy `<base>_nsfw.png` fallback). All incoming PNGs are decoded before any
    /// outgoing GPU slot is evicted, then every slot is evicted before the incoming textures
    /// are uploaded, so peak VRAM never holds two complete outfits. Missing alternate PNGs
    /// leave the current textures untouched and return [`VariantSwapResult::VariantMiss`].
    ///
    /// # Errors
    ///
    /// Returns [`SpineRigError`] for asset-store I/O errors (other than not-found) or invalid
    /// PNG data in the resolved variant image.
    pub fn set_atlas_variant(
        &mut self,
        variant: AtlasVariant,
    ) -> Result<VariantSwapResult, SpineRigError> {
        let textures_resident =
            self.uploader.is_none() || self.pages.iter().all(|page| page.slot.is_occupied());
        if self.active_variant == variant && textures_resident {
            return Ok(VariantSwapResult::Swapped);
        }

        let mut target_bytes = Vec::with_capacity(self.pages.len());
        for page in &self.pages {
            let mut resolved = None;
            for candidate in variant_page_candidates(&page.page_name, variant) {
                if let Some(bytes) = self.source.read_optional(&candidate)? {
                    resolved = Some(bytes);
                    break;
                }
            }
            let Some(bytes) = resolved else {
                tracing::debug!(
                    skin = %self.id,
                    variant = %variant.name(),
                    page = %page.page_name,
                    "atlas variant texture missing"
                );
                return Ok(VariantSwapResult::VariantMiss {
                    skin: self.id.clone(),
                    variant: variant.name().to_owned(),
                });
            };
            target_bytes.push(bytes);
        }

        let decode_cap = upload_cap(self.uploader.as_ref(), self.max_dim);
        let mut images = Vec::with_capacity(target_bytes.len());
        for bytes in &target_bytes {
            images.push(decode_png_premultiplied(bytes, decode_cap)?);
        }

        // Evict every outgoing texture/bind group before allocating incoming ones.
        for page in &mut self.pages {
            page.slot.evict();
        }
        if let Some(uploader) = &self.uploader {
            for (page, image) in self.pages.iter_mut().zip(&images) {
                let label = format!("ryza-rig:{}:{}", self.id, page.page_name);
                page.slot.upload(uploader, &label, image);
            }
        }
        for (page, image) in self.pages.iter_mut().zip(&images) {
            page.dimensions = [image.width, image.height];
        }
        self.active_variant = variant;
        tracing::debug!(skin = %self.id, variant = %variant.name(), "atlas variant swapped");
        Ok(VariantSwapResult::Swapped)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct SceneMidBinding {
    name: String,
    bind: Vec2,
}

/// Manages the background `scene` rig and foreground `avatar` rig in Spine Y-up space.
pub struct DualRigStage {
    /// Loaded background scene rig, if any.
    pub scene: Option<SpineRig>,
    /// Loaded character avatar rig, if any.
    pub avatar: Option<SpineRig>,
    scene_chara_root_bone: Option<String>,
    scene_mid_binding: Option<SceneMidBinding>,
}

impl Default for DualRigStage {
    fn default() -> Self {
        Bone::set_y_down(false);
        Self {
            scene: None,
            avatar: None,
            scene_chara_root_bone: None,
            scene_mid_binding: None,
        }
    }
}

impl DualRigStage {
    /// Creates an empty stage and enforces Spine Y-up coordinates (`y_down = false`).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops the current scene rig and installs `scene`, then caches its anchor bones.
    pub fn set_scene(&mut self, scene: Option<SpineRig>) {
        self.unload_scene();
        self.scene = scene;
        self.sync_scene_anchors();
    }

    /// Evicts and removes the current scene rig.
    pub fn unload_scene(&mut self) {
        if let Some(mut rig) = self.scene.take() {
            rig.evict_textures();
        }
        self.scene_chara_root_bone = None;
        self.scene_mid_binding = None;
    }

    /// Drops the current avatar rig and installs `avatar`.
    ///
    /// Call [`unload_avatar`](Self::unload_avatar) before loading a different outfit so the
    /// outgoing atlas leaves VRAM before the incoming one is allocated.
    pub fn set_avatar(&mut self, avatar: Option<SpineRig>) {
        self.unload_avatar();
        self.avatar = avatar;
    }

    /// Evicts and removes the current avatar rig (strict single-outfit eviction).
    pub fn unload_avatar(&mut self) {
        if let Some(mut rig) = self.avatar.take() {
            rig.evict_textures();
        }
    }

    /// Mirrors legacy `cacheMidBind`: resets the scene to its setup pose, updates world
    /// transforms without physics, and caches `chara_root` and `sofa_root` anchor bindings.
    pub fn sync_scene_anchors(&mut self) {
        let mut chara_root = None;
        let mut mid_binding = None;
        if let Some(scene) = self.scene.as_mut() {
            let skeleton = scene.skeleton_mut();
            skeleton.set_to_setup_pose();
            skeleton.update_world_transform(Physics::None);
            if skeleton.find_bone(SCENE_CHARA_ROOT_BONE).is_some() {
                chara_root = Some(SCENE_CHARA_ROOT_BONE.to_owned());
            }
            if let Some(bone) = skeleton.find_bone(SCENE_MID_BONE) {
                mid_binding = Some(SceneMidBinding {
                    name: SCENE_MID_BONE.to_owned(),
                    bind: Vec2::new(bone.world_x(), bone.world_y()),
                });
            }
        }
        self.scene_chara_root_bone = chara_root;
        self.scene_mid_binding = mid_binding;
    }

    /// Name of the cached scene root anchor bone (`chara_root`), if present.
    #[must_use]
    pub fn scene_chara_root_bone(&self) -> Option<&str> {
        self.scene_chara_root_bone.as_deref()
    }

    /// Name of the cached scene midground bone (`sofa_root`), if present.
    #[must_use]
    pub fn scene_mid_bone(&self) -> Option<&str> {
        self.scene_mid_binding
            .as_ref()
            .map(|binding| binding.name.as_str())
    }

    /// Current world position of `sceneCharaRootBone` (with `chara_root` fallback lookup).
    #[must_use]
    pub fn scene_chara_root_bone_world(&self) -> Option<Vec2> {
        let name = self
            .scene_chara_root_bone
            .as_deref()
            .unwrap_or(SCENE_CHARA_ROOT_BONE);
        self.scene_bone_world(name)
    }

    /// Current world position of `sceneMidBone` (`sofa_root`), if cached.
    #[must_use]
    pub fn scene_mid_bone_world(&self) -> Option<Vec2> {
        let binding = self.scene_mid_binding.as_ref()?;
        self.scene_bone_world(&binding.name)
    }

    /// Setup-pose world position cached for `sceneMidBone`.
    #[must_use]
    pub fn scene_mid_bone_bind(&self) -> Option<Vec2> {
        self.scene_mid_binding.as_ref().map(|binding| binding.bind)
    }

    /// Anchor offset added to the avatar's camera position (legacy `placeCharacter`).
    ///
    /// Adds `chara_root`'s world position, plus the `sofa_root` displacement from its bind
    /// position when `seated_on_mid` is true.
    #[must_use]
    pub fn anchor_offset(&self, seated_on_mid: bool) -> Vec2 {
        let mut offset = self.scene_chara_root_bone_world().unwrap_or(Vec2::ZERO);
        if seated_on_mid
            && let Some(binding) = &self.scene_mid_binding
            && let Some(world) = self.scene_bone_world(&binding.name)
        {
            offset += world - binding.bind;
        }
        offset
    }

    /// Advances both loaded rigs by `delta_seconds` using `physics`.
    pub fn update(&mut self, delta_seconds: f32, physics: Physics) {
        let scene_physics = duplicate_physics(&physics);
        if let Some(scene) = &mut self.scene {
            scene.update(delta_seconds, scene_physics);
        }
        if let Some(avatar) = &mut self.avatar {
            avatar.update(delta_seconds, physics);
        }
    }

    fn scene_bone_world(&self, name: &str) -> Option<Vec2> {
        let scene = self.scene.as_ref()?;
        let bone = scene.skeleton().find_bone(name)?;
        Some(Vec2::new(bone.world_x(), bone.world_y()))
    }
}

fn duplicate_physics(physics: &Physics) -> Physics {
    match physics {
        Physics::None => Physics::None,
        Physics::Reset => Physics::Reset,
        Physics::Update => Physics::Update,
        Physics::Pose => Physics::Pose,
        Physics::Unknown => Physics::Unknown,
    }
}

fn has_extension(name: &str, ext: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, actual)| actual.eq_ignore_ascii_case(ext))
}

fn strip_extension<'a>(name: &'a str, ext: &str) -> Option<&'a str> {
    let (stem, actual) = name.rsplit_once('.')?;
    actual.eq_ignore_ascii_case(ext).then_some(stem)
}

fn variant_page_candidates(default_page: &str, variant: AtlasVariant) -> Vec<String> {
    if variant == AtlasVariant::Default {
        return vec![default_page.to_owned()];
    }
    let suffix = variant.suffix();
    let (stem, ext) = match default_page.rsplit_once('.') {
        Some((stem, ext)) => (stem, format!(".{ext}")),
        None => (default_page, ".png".to_owned()),
    };
    vec![
        format!("{stem}{suffix}{ext}"),
        format!("{stem}_{suffix}{ext}"),
    ]
}

/// The decode cap for a rig: `max_dim` limited to the uploading device's texture size.
fn upload_cap(uploader: Option<&AtlasTextureUploader>, max_dim: Option<u32>) -> Option<u32> {
    uploader.map_or(max_dim, |uploader| uploader.clamp_max_dim(max_dim))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use png::{BitDepth, ColorType};
    use shared::FsAssetStore;

    fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
        writer.finish().expect("png finish");
        out
    }

    fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let pixels = usize::try_from(width * height).expect("pixel count");
        encode_png(width, height, &color.repeat(pixels))
    }

    fn write_varint(out: &mut Vec<u8>, mut value: u32) {
        loop {
            let mut byte = u8::try_from(value & 0x7f).expect("varint byte");
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn write_spine_string(out: &mut Vec<u8>, value: &str) {
        write_varint(
            out,
            u32::try_from(value.len() + 1).expect("spine string length"),
        );
        out.extend_from_slice(value.as_bytes());
    }

    fn synthetic_skel(version: &str, bones: &[(&str, Option<usize>, f32, f32)]) -> Vec<u8> {
        let mut out = vec![0_u8; 8];
        write_spine_string(&mut out, version);
        for value in [0.0_f32, 0.0, 0.0, 0.0, 1.0] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out.push(0); // nonessential
        write_varint(&mut out, 0); // strings
        write_varint(&mut out, u32::try_from(bones.len()).expect("bone count"));
        for (index, &(name, parent, x, y)) in bones.iter().enumerate() {
            write_spine_string(&mut out, name);
            if index > 0 {
                write_varint(
                    &mut out,
                    u32::try_from(parent.unwrap_or(0)).expect("parent"),
                );
            }
            for value in [0.0_f32, x, y, 1.0, 1.0, 0.0, 0.0, 0.0] {
                out.extend_from_slice(&value.to_be_bytes());
            }
            write_varint(&mut out, 0); // inherit normal
            out.push(0); // skinRequired
        }
        write_varint(&mut out, 0); // slots
        write_varint(&mut out, 0); // ik constraints
        write_varint(&mut out, 0); // transform constraints
        write_varint(&mut out, 0); // path constraints
        write_varint(&mut out, 0); // physics constraints
        write_varint(&mut out, 0); // default skin slot count (0 -> null default skin)
        write_varint(&mut out, 0); // skins
        write_varint(&mut out, 0); // events
        write_varint(&mut out, 0); // animations
        out
    }

    fn synthetic_atlas(base: &str, width: u32, height: u32) -> Vec<u8> {
        format!(
            "{base}.png\nsize:{width},{height}\nformat:RGBA8888\nfilter:Linear,Linear\nrepeat:none\nregion\nbounds:0,0,{width},{height}\n"
        )
        .into_bytes()
    }

    fn rig_files(
        base: &str,
        skeleton: Vec<u8>,
        png_width: u32,
        png_height: u32,
        extra_pngs: Vec<(String, Vec<u8>)>,
    ) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        files.insert(
            format!("{base}.atlas"),
            synthetic_atlas(base, png_width, png_height),
        );
        files.insert(format!("{base}.skel"), skeleton);
        files.insert(
            format!("{base}.png"),
            solid_png(png_width, png_height, [255, 0, 0, 255]),
        );
        files.insert(
            format!("{base}_gesture.json"),
            br#"{"emotionalGesture":{"smile":"agree"}}"#.to_vec(),
        );
        for (name, bytes) in extra_pngs {
            files.insert(name, bytes);
        }
        files
    }

    #[test]
    fn loads_rig_from_synthetic_memory_files() {
        let skeleton = synthetic_skel("4.2.0", &[("chara_root", None, 12.0, 34.0)]);
        let files = rig_files("crf_custom_01", skeleton, 4, 2, Vec::new());
        let rig = SpineRig::load_from_files(files, None, None).expect("load rig");
        assert_eq!(rig.id(), "crf_custom_01");
        assert_eq!(rig.base_name(), "crf_custom_01");
        assert_eq!(rig.bone_count(), 1);
        assert_eq!(rig.slot_count(), 0);
        assert_eq!(rig.pages().len(), 1);
        assert_eq!(rig.pages()[0].page_name, "crf_custom_01.png");
        assert_eq!(rig.pages()[0].dimensions, [4, 2]);
        assert!(!rig.pages()[0].slot.is_occupied());
        assert!(rig.gesture().is_some());
        assert_eq!(rig.active_variant(), AtlasVariant::Default);
        assert!(!Bone::is_y_down(), "Spine rigs must use Y-up coordinates");
        let bone = rig.skeleton().find_bone("chara_root").expect("chara_root");
        assert!((bone.world_x() - 12.0).abs() < 1e-4);
        assert!((bone.world_y() - 34.0).abs() < 1e-4);
    }

    #[test]
    fn loads_rig_from_asset_store_with_cap_and_missing_gesture_tolerated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rig_dir = dir.path().join("spine/custom");
        std::fs::create_dir_all(&rig_dir).expect("rig dir");
        let base = "crf_store_01";
        std::fs::write(
            rig_dir.join(format!("{base}.atlas")),
            synthetic_atlas(base, 8, 4),
        )
        .expect("atlas");
        std::fs::write(
            rig_dir.join(format!("{base}.skel")),
            synthetic_skel("4.2.0", &[("root", None, 0.0, 0.0)]),
        )
        .expect("skel");
        std::fs::write(
            rig_dir.join(format!("{base}.png")),
            solid_png(8, 4, [10, 20, 30, 128]),
        )
        .expect("png");
        std::fs::write(
            rig_dir.join(format!("{base}_gesture.json")),
            br#"{"emotionalGesture":{}}"#,
        )
        .expect("gesture");

        let store: Arc<dyn AssetStore> = Arc::new(FsAssetStore::new(dir.path()));
        let skel_rel = format!("spine/custom/{base}.skel");
        let atlas_rel = format!("spine/custom/{base}.atlas");
        let gesture_rel = format!("spine/custom/{base}_gesture.json");

        let rig = SpineRig::load_from_store(
            store.clone(),
            &skel_rel,
            &atlas_rel,
            Some(&gesture_rel),
            None,
            Some(4),
        )
        .expect("load from store");
        assert_eq!(rig.bone_count(), 1);
        assert_eq!(rig.pages()[0].dimensions, [4, 2]);
        assert!(rig.gesture().is_some());

        let without_gesture = SpineRig::load_from_store(
            store,
            &skel_rel,
            &atlas_rel,
            Some("spine/custom/missing_gesture.json"),
            None,
            None,
        )
        .expect("missing gesture is tolerated");
        assert!(without_gesture.gesture().is_none());
        assert_eq!(without_gesture.pages()[0].dimensions, [8, 4]);
    }

    #[test]
    fn load_from_files_requires_exactly_one_atlas() {
        let empty = BTreeMap::new();
        assert!(matches!(
            SpineRig::load_from_files(empty, None, None),
            Err(SpineRigError::AtlasCount(0))
        ));
    }

    #[test]
    fn set_atlas_variant_swaps_texture_source_without_resetting_skeleton() {
        let base = "crf_custom_02";
        let files = rig_files(
            base,
            synthetic_skel("4.2.0", &[("root", None, 0.0, 0.0)]),
            4,
            2,
            vec![(format!("{base}nsfw.png"), solid_png(6, 2, [0, 0, 255, 128]))],
        );
        let mut rig = SpineRig::load_from_files(files, None, None).expect("load");
        rig.skeleton_mut().set_x(42.0);
        rig.skeleton_mut().set_scale_y(1.5);

        let outcome = rig.set_atlas_variant(AtlasVariant::Nsfw).expect("swap");
        assert_eq!(outcome, VariantSwapResult::Swapped);
        assert_eq!(rig.active_variant(), AtlasVariant::Nsfw);
        assert_eq!(rig.pages()[0].dimensions, [6, 2]);
        assert_eq!(rig.skeleton().x(), 42.0);
        assert_eq!(rig.skeleton().scale_y(), 1.5);

        let restored = rig
            .set_atlas_variant(AtlasVariant::Default)
            .expect("swap back");
        assert_eq!(restored, VariantSwapResult::Swapped);
        assert_eq!(rig.active_variant(), AtlasVariant::Default);
        assert_eq!(rig.pages()[0].dimensions, [4, 2]);
        assert_eq!(rig.skeleton().x(), 42.0);
    }

    #[test]
    fn set_atlas_variant_accepts_legacy_underscore_page_suffix() {
        let base = "crf_custom_03";
        let files = rig_files(
            base,
            synthetic_skel("4.2.0", &[]),
            4,
            2,
            vec![(
                format!("{base}_nsfw.png"),
                solid_png(8, 2, [0, 255, 0, 128]),
            )],
        );
        let mut rig = SpineRig::load_from_files(files, None, None).expect("load");
        let outcome = rig.set_atlas_variant(AtlasVariant::Nsfw).expect("swap");
        assert_eq!(outcome, VariantSwapResult::Swapped);
        assert_eq!(rig.pages()[0].dimensions, [8, 2]);
    }

    #[test]
    fn set_atlas_variant_reports_variant_miss_and_keeps_current_texture() {
        let files = rig_files(
            "crf_custom_04",
            synthetic_skel("4.2.0", &[]),
            4,
            2,
            Vec::new(),
        );
        let mut rig = SpineRig::load_from_files(files, None, None).expect("load");
        let outcome = rig.set_atlas_variant(AtlasVariant::Nsfw).expect("attempt");
        assert_eq!(
            outcome,
            VariantSwapResult::VariantMiss {
                skin: "crf_custom_04".to_owned(),
                variant: "nsfw".to_owned(),
            }
        );
        assert_eq!(rig.active_variant(), AtlasVariant::Default);
        assert_eq!(rig.pages()[0].dimensions, [4, 2]);
    }

    #[test]
    fn dual_rig_stage_caches_scene_anchors_and_tracks_midground_displacement() {
        let scene = SpineRig::load_from_files(
            rig_files(
                "scene_01",
                synthetic_skel(
                    "4.2.0",
                    &[
                        ("chara_root", None, 100.0, 200.0),
                        ("sofa_root", Some(0), 10.0, 20.0),
                    ],
                ),
                4,
                2,
                Vec::new(),
            ),
            None,
            None,
        )
        .expect("scene");
        let mut stage = DualRigStage::new();
        assert!(!Bone::is_y_down(), "stage must enforce Y-up");
        stage.set_scene(Some(scene));
        assert_eq!(stage.scene_chara_root_bone(), Some("chara_root"));
        assert_eq!(stage.scene_mid_bone(), Some("sofa_root"));
        assert_eq!(
            stage.scene_chara_root_bone_world(),
            Some(Vec2::new(100.0, 200.0))
        );
        assert_eq!(stage.scene_mid_bone_world(), Some(Vec2::new(110.0, 220.0)));
        assert_eq!(stage.scene_mid_bone_bind(), Some(Vec2::new(110.0, 220.0)));
        assert_eq!(stage.anchor_offset(false), Vec2::new(100.0, 200.0));
        assert_eq!(stage.anchor_offset(true), Vec2::new(100.0, 200.0));

        {
            let skeleton = stage.scene.as_mut().expect("scene").skeleton_mut();
            let mut sofa = skeleton.find_bone_mut("sofa_root").expect("sofa_root");
            sofa.set_x(35.0);
        }
        {
            let skeleton = stage.scene.as_mut().expect("scene").skeleton_mut();
            skeleton.update_world_transform(Physics::None);
        }
        assert_eq!(stage.scene_mid_bone_world(), Some(Vec2::new(135.0, 220.0)));
        assert_eq!(stage.anchor_offset(false), Vec2::new(100.0, 200.0));
        assert_eq!(stage.anchor_offset(true), Vec2::new(125.0, 200.0));

        stage.unload_scene();
        assert!(stage.scene.is_none());
        assert_eq!(stage.scene_chara_root_bone(), None);
        assert_eq!(stage.scene_mid_bone(), None);
        assert_eq!(stage.anchor_offset(true), Vec2::ZERO);
    }

    #[test]
    #[ignore = "requires local .assets/"]
    fn loads_real_scene_and_character_rigs_from_assets() {
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
        assert!(
            assets.is_dir(),
            "missing local assets directory at {}",
            assets.display()
        );
        let store: Arc<dyn AssetStore> = Arc::new(FsAssetStore::new(assets));

        let scene_base = "spine/scenes/stage_01_001_04_aft/spine/stage_01_001_04_aft";
        let scene = SpineRig::load_from_store(
            store.clone(),
            &format!("{scene_base}.skel"),
            &format!("{scene_base}.atlas"),
            None,
            None,
            Some(2048),
        )
        .expect("load real scene rig");
        assert!(
            scene.bone_count() > 0,
            "scene bone count should be non-zero"
        );
        assert!(
            scene.slot_count() > 0,
            "scene slot count should be non-zero"
        );

        let avatar_dir = "spine/crf_chr_002/crf_skn_002_0001_99";
        let avatar_base = "crf_skn_002_0001_99";
        let mut avatar = SpineRig::load_from_store(
            store.clone(),
            &format!("{avatar_dir}/{avatar_base}.skel"),
            &format!("{avatar_dir}/{avatar_base}.atlas"),
            Some(&format!("{avatar_dir}/{avatar_base}_gesture.json")),
            None,
            Some(2048),
        )
        .expect("load real character rig");
        assert!(
            avatar.bone_count() > 0,
            "avatar bone count should be non-zero"
        );
        assert!(
            avatar.slot_count() > 0,
            "avatar slot count should be non-zero"
        );
        assert!(
            avatar.gesture().is_some(),
            "avatar gesture JSON should load"
        );
        let dimension = avatar.pages()[0].dimensions;
        assert_eq!(
            dimension[0].max(dimension[1]),
            2048,
            "real 4096-tall atlas should be capped to 2048; got {dimension:?}"
        );

        let swapped = avatar
            .set_atlas_variant(AtlasVariant::Nsfw)
            .expect("nsfw swap");
        assert_eq!(
            swapped,
            VariantSwapResult::Swapped,
            "real _99 outfit includes an nsfw png"
        );
        let restored = avatar
            .set_atlas_variant(AtlasVariant::Default)
            .expect("default swap");
        assert_eq!(restored, VariantSwapResult::Swapped);
    }
}
