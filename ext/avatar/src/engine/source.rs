//! Where the engine's rigs come from: the [`RigSource`] seam and the bundled asset pack.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Deserialize;
use shared::{AssetError, AssetStore, TimeOfDay};
use thiserror::Error;

use crate::controllers::camera::outfit_of;
use crate::crfstore::{CrfError, CrfStore};
use crate::renderer::texture::AtlasTextureUploader;
use crate::spine_rig::{SpineRig, SpineRigError};
use crate::types::{PostureCameraCatalog, SceneConfigBody, SceneConfigData, SkinEntry};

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

/// A loaded background scene and its config.
pub struct LoadedScene {
    /// The scene rig.
    pub rig: SpineRig,
    /// `<scene>.json`'s config (default when missing or invalid).
    pub config: SceneConfigBody,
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
pub(super) fn asset_rel(path: &str) -> &str {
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

    pub(super) fn resolve_skin(&mut self, skin_id: &str) -> Result<SkinEntry, EngineError> {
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
        // A missing or broken config only disables the rim (legacy `.catch(() => null)`).
        let config = artifact
            .config
            .as_deref()
            .and_then(|rel| self.read_json(asset_rel(rel), "scene config").ok())
            .and_then(|data: SceneConfigData| data.config)
            .unwrap_or_default();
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
        let effective = [self.default_max_dim, max_dim].into_iter().flatten().min();
        if self.max_dim == effective {
            return false;
        }
        self.max_dim = effective;
        true
    }
}
