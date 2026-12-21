//! Asset lookup, lip-sync bus, and enums shared by `core`/`avatar`.
//!
//! Plain path dependency on purpose: only crates listed in `nsh.json`
//! are exported to TSX — this one must not be.

pub mod asset_store;
pub mod diag;
pub mod lipsync_bus;
pub mod types;

pub use asset_store::{
    ApkAssetStore, AssetError, AssetResult, AssetStore, FsAssetStore, default_asset_store,
};
pub use lipsync_bus::{Envelope, LipSyncBus, LipSyncLevel};
pub use types::{AtlasVariant, Attitude, Emotion, HOME_STAGE, StageId, TimeOfDay};
