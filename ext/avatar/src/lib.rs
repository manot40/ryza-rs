//! Avatar stage crate: dual Spine 4.2 rigs, premultiplied texture upload, `.crf` store,
//! procedural controllers, bounding-box hit-testing, the multi-pass Spine + rim renderer,
//! the platform-independent [`AvatarEngine`], and the `"ryza.avatarStage"` `nsh-gpu` view.

/// Registered GPU view name ("ryza.avatarStage").
pub const AVATAR_STAGE_NAME: &str = "ryza.avatarStage";

/// Home stage id, re-exported for the stage loader.
pub use shared::HOME_STAGE;

pub mod controllers;
pub mod crfstore;
pub mod engine;
pub mod hit_test;
pub mod platform;
pub mod renderer;
pub mod spine_rig;
pub mod types;
pub mod world_map;

pub use crfstore::{
    CrfError, CrfManifestEntry, CrfRecord, CrfStore, CrfValidation, MAX_CRF_BYTES, MAX_CRF_ENTRIES,
    parse_crf_archive, png_size, safe_name, skeleton_version_ok, validate_crf,
};
pub use engine::{AssetRigSource, AvatarEngine, EngineError, LoadedScene, RigSource};
pub use hit_test::{HitGeometry, HitTester};
pub use platform::{
    AvatarGpuRenderer, FrameMailbox, FramePacer, PointerInput, PointerTracker, StageCommand,
    StageEvent, StageMsg, StageProps, StageSize, send_to_stage,
};
pub use renderer::rim::{RIM_TEXTURE_FORMAT, RimPass, RimUniforms, rim_target_size};
pub use renderer::spine_pass::{
    BatchError, MeshInput, RigLayer, SpineBatch, SpineBatcher, SpinePass, SpineVertex,
    view_projection,
};
pub use renderer::texture::{
    ATLAS_TEXTURE_FORMAT, AtlasTextureUploader, CpuTexture, MAX_ATLAS_DIM, TextureError,
    check_atlas_dims, decode_png_premultiplied, png_dimensions,
};
pub use renderer::{AvatarRenderer, FrameSnapshot, RendererConfig, SCENE_CLEAR_COLOR};
pub use spine_rig::{
    DualRigStage, RigTexturePage, SCENE_CHARA_ROOT_BONE, SCENE_MID_BONE, SpineRig, SpineRigError,
    VariantSwapResult,
};
pub use types::{GestureData, HitZone, MaxFps};
pub use world_map::{MapCameraState, WORLD_MAP_NAME, WorldMapGpuRenderer};

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use nsh_gpu::GpuRegistry;

/// `data_dir()` as seen on the engine thread. Stage render threads cannot call
/// `nsh_core::data_dir()` (it is engine-thread only), so registration and module calls
/// remember it for them.
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

fn remember_data_dir() -> PathBuf {
    if let Some(dir) = nsh_core::data_dir() {
        let _ = DATA_DIR.set(dir.clone());
        return dir;
    }
    if let Some(dir) = DATA_DIR.get() {
        return dir.clone();
    }
    // Headless `nsh test` runs have no engine data dir; `core` then keeps its
    // stores under `./.ryza-data/state` (`JsonStore::default_dir`), so the
    // imported outfits live beside them.
    let dir = dev_data_dir_from(std::env::var("RYZA_DATA_DIR").ok().as_deref());
    let _ = DATA_DIR.set(dir.clone());
    dir
}

/// The data root matching `core`'s dev state dir: the parent of
/// `$RYZA_DATA_DIR` (which names the `state` dir) when set, else `.ryza-data`.
fn dev_data_dir_from(env_value: Option<&str>) -> PathBuf {
    match env_value.map(str::trim) {
        Some(dir) if !dir.is_empty() => {
            let state = Path::new(dir);
            state
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map_or_else(|| state.to_path_buf(), Path::to_path_buf)
        }
        _ => PathBuf::from(".ryza-data"),
    }
}

/// The rig source a stage uses: the bundled pack under `assets` (or the default
/// asset store — `base.apk` on packaged Android, else discovered dev `.assets/`),
/// plus imported outfits when the app's data dir is known.
pub(crate) fn rig_source_at(assets: Option<&Path>, max_dim: Option<u32>) -> AssetRigSource {
    let store: Arc<dyn shared::AssetStore> = match assets {
        Some(path) => Arc::new(shared::FsAssetStore::new(path)),
        None => shared::default_asset_store(),
    };
    AssetRigSource::new(store, DATA_DIR.get().map(CrfStore::in_data_dir), max_dim)
}

/// Maximum atlas edge length (pixels) when the low-RAM texture cap is active.
pub const LOW_RAM_TEXTURE_CAP_DIM: u32 = 2048;

/// [`rig_source_at`] with the discovered asset root and optional low-RAM Android cap.
pub(crate) fn default_rig_source() -> AssetRigSource {
    #[cfg(target_os = "android")]
    let max_dim = low_ram_android().then_some(LOW_RAM_TEXTURE_CAP_DIM);
    #[cfg(not(target_os = "android"))]
    let max_dim = None;
    rig_source_at(None, max_dim)
}

/// Android devices with less than 6 GiB total RAM cap atlases to 2048 px.
#[cfg(target_os = "android")]
fn low_ram_android() -> bool {
    const LOW_RAM_KIB: u64 = 6 * 1024 * 1024;
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else {
        return false;
    };
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kb| kb.parse::<u64>().ok())
        .is_some_and(|kb| kb < LOW_RAM_KIB)
}

/// A user-imported `.crf` outfit.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct CrfOutfit {
    /// Outfit id, usable as the stage's `skinId`.
    pub id: String,
    /// Atlas base filename.
    pub base: String,
    /// Import time, milliseconds since the Unix epoch.
    pub added_at: f64,
}

impl From<&CrfManifestEntry> for CrfOutfit {
    #[expect(
        clippy::cast_precision_loss,
        reason = "epoch milliseconds stay below 2^53 for millennia"
    )]
    fn from(entry: &CrfManifestEntry) -> Self {
        Self {
            id: entry.id.clone(),
            base: entry.base.clone(),
            added_at: entry.added_at as f64,
        }
    }
}

/// Imports a `.crf` archive into `store`; returns the stored outfit.
///
/// # Errors
///
/// The validation or I/O error, as a message.
pub fn import_crf_into(store: &CrfStore, archive: &[u8]) -> Result<CrfOutfit, String> {
    let validation = store.import(archive).map_err(|e| e.to_string())?;
    let entries = store.list().map_err(|e| e.to_string())?;
    entries
        .iter()
        .find(|entry| entry.id == validation.id)
        .map(CrfOutfit::from)
        .ok_or_else(|| format!("outfit {:?} missing after import", validation.id))
}

/// Lists the outfits in `store`.
///
/// # Errors
///
/// The I/O error, as a message.
pub fn list_crfs_in(store: &CrfStore) -> Result<Vec<CrfOutfit>, String> {
    let entries = store.list().map_err(|e| e.to_string())?;
    Ok(entries.iter().map(CrfOutfit::from).collect())
}

/// Deletes outfit `id` from `store`; `true` when it existed.
///
/// # Errors
///
/// The I/O error (or an invalid id), as a message.
pub fn delete_crf_in(store: &CrfStore, id: &str) -> Result<bool, String> {
    store.delete(id).map_err(|e| e.to_string())
}

fn crf_store() -> CrfStore {
    CrfStore::in_data_dir(remember_data_dir())
}

async fn run_blocking<T: Send + 'static>(
    f: impl FnOnce(CrfStore) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let store = crf_store();
    blocking(move || f(store))
        .await
        .map_err(|e| e.to_string())?
}

/// The `RyzaAvatar` NSH module: stage commands/input and user-imported `.crf` outfits.
#[module]
pub struct RyzaAvatar;

#[module]
impl RyzaAvatar {
    /// The GPU view name to pass to `gpuView` (`"ryza.avatarStage"`).
    #[must_use]
    pub fn stage_component_name() -> String {
        AVATAR_STAGE_NAME.to_owned()
    }

    /// The GPU view name to pass to `gpuView` (`"ryza.worldMap"`).
    #[must_use]
    pub fn world_map_component_name() -> String {
        WORLD_MAP_NAME.to_owned()
    }

    /// Synchronizes camera, spotlight, and dive blackout state for the mounted world map
    /// view identified by `map_id`. Wakes the GPU clock only when a value changed.
    #[expect(
        clippy::too_many_arguments,
        clippy::cast_possible_truncation,
        reason = "NSH module export passes flat CSS-space f64 camera/spotlight lanes to GPU f32"
    )]
    pub fn set_map_camera(
        map_id: u32,
        pan_x: f64,
        pan_y: f64,
        zoom: f64,
        spot_u: f64,
        spot_v: f64,
        spot_radius: f64,
        spot_strength: f64,
        blackout: f64,
    ) {
        let _ = world_map::set_map_camera(
            map_id,
            MapCameraState {
                pan_x: pan_x as f32,
                pan_y: pan_y as f32,
                zoom: zoom as f32,
                spot_u: spot_u as f32,
                spot_v: spot_v as f32,
                spot_radius: spot_radius as f32,
                spot_strength: spot_strength as f32,
                blackout: blackout as f32,
            },
        );
    }

    /// Sends an imperative command (`triggerMotion`, `setPose`, `setGesture`, `zoomBy`,
    /// `zoomReset`, `panBy`, `setGazeTarget`, `tapAt`) to the mounted avatar stage identified by `stage_id`.
    pub fn send_command(stage_id: u32, name: String, args: Option<JsonValue>) {
        let _ = send_to_stage(
            stage_id,
            StageMsg::Command(name, args.unwrap_or(JsonValue::Null)),
        );
    }

    /// Forwards a pointer event (`"down"`, `"move"`, `"up"`, or `"leave"`) in CSS pixels to
    /// the mounted avatar stage identified by `stage_id`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "CSS pixel coordinates fit comfortably in f32"
    )]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "nsh #[module] functions take owned String arguments from JS"
    )]
    pub fn send_pointer(stage_id: u32, kind: String, x: f64, y: f64) {
        let input = match kind.as_str() {
            "down" => PointerInput::Down(x as f32, y as f32),
            "move" => PointerInput::Move(x as f32, y as f32),
            "up" => PointerInput::Up(x as f32, y as f32),
            _ => PointerInput::Leave,
        };
        let _ = send_to_stage(stage_id, StageMsg::Pointer(input));
    }

    /// Forwards a vertical wheel scroll delta (positive downward / zoom out) to the mounted
    /// avatar stage identified by `stage_id`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "wheel notch deltas fit comfortably in f32"
    )]
    pub fn send_wheel(stage_id: u32, notches_y: f64) {
        if notches_y != 0.0 && notches_y.is_finite() {
            let _ = send_to_stage(stage_id, StageMsg::Wheel(notches_y as f32));
        }
    }

    /// Validates and stores a `.crf` outfit archive (≤ 64 MB); resolves with the outfit.
    ///
    /// # Errors
    ///
    /// Rejects with the validation or I/O error message.
    pub async fn import_crf(archive: Vec<u8>) -> Result<CrfOutfit, String> {
        run_blocking(move |store| import_crf_into(&store, &archive)).await
    }

    /// Lists imported outfits.
    ///
    /// # Errors
    ///
    /// Rejects with the I/O error message.
    pub async fn list_crfs() -> Result<Vec<CrfOutfit>, String> {
        run_blocking(|store| list_crfs_in(&store)).await
    }

    /// Deletes an imported outfit; resolves `true` when it existed.
    ///
    /// # Errors
    ///
    /// Rejects with the I/O error (or invalid id) message.
    pub async fn delete_crf(id: String) -> Result<bool, String> {
        run_blocking(move |store| delete_crf_in(&store, &id)).await
    }
}

#[native_module("avatar")]
fn native(registry: &mut Registry) {
    // Only a real engine dir is recorded here: the dev fallback is chosen
    // lazily by the first `.crf` call, never locked in at registration.
    if let Some(dir) = nsh_core::data_dir() {
        let _ = DATA_DIR.set(dir);
    }
    registry
        .module::<RyzaAvatar>()
        .gpu_renderer(AVATAR_STAGE_NAME, AvatarGpuRenderer::new)
        .gpu_renderer(WORLD_MAP_NAME, WorldMapGpuRenderer::new);
}

#[cfg(test)]
mod tests;
