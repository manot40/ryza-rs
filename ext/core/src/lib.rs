//! Game loop, AI/TTS/audio, and the NSH exports over the `state` crate.
//!
//! The NSH export layer ([`nsh_exports`]) is compiled unconditionally:
//! NSH describe/host builds use default features only, so a gated
//! registration would vanish from `nsh check`. Pure domain logic in
//! [`state`] stays runtime-free regardless.

pub mod ai;
pub mod audio;
pub mod dev_config;
pub mod journal;
pub mod nsh_exports;
pub mod rpg;
pub mod settings;
pub mod talk;
pub mod tts;

// Split into their own crates; re-exported so `crate::{diag, state, storage}`
// paths keep resolving.
pub use ryza_state::{self as state, storage};
pub use shared::diag;

use nsh_core::prelude::*;

/// The `core` NSH module registration (must sit at the crate root).
#[native_module("core")]
fn native(registry: &mut Registry) {
    registry.module::<nsh_exports::RyzaCore>();
    registry.module::<ai::llm::RyzaAi>();
    registry.module::<audio::RyzaAudio>();
    registry.module::<talk::RyzaTalk>();
    registry.module::<rpg::RyzaRpg>();
    registry.module::<journal::RyzaJournal>();
    registry.module::<settings::RyzaSettings>();
    registry.fake("ryza-audio", std::sync::Arc::new(audio::HeadlessAudio));
}

use serde::{Deserialize, Serialize};
use thiserror::Error;

use state::alarm::AlarmState;
use state::config::Settings;
use state::game::GameState;
use state::longmem::LongMemState;
use state::memory::MemoryState;
use state::misc::{DailyState, NsfwState, OnboardingState, WelcomeState};
use state::quests::QuestState;
use state::session::{HistoryEntry, SessionState};
use storage::{JsonStore, StorageError};

/// Save-bundle failures.
#[derive(Debug, Error)]
pub enum BundleError {
    /// Underlying JSON store failure.
    #[error("save bundle storage error: {0}")]
    Storage(#[from] StorageError),
    /// Bundle JSON did not parse.
    #[error("save bundle json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Bundle schema version is newer/older than supported.
    #[error("unsupported save bundle schema version {found}, expected {expected}")]
    UnsupportedVersion {
        /// Version found in the bundle.
        found: u32,
        /// Version this build writes/reads.
        expected: u32,
    },
}

/// Result alias for bundle operations.
pub type BundleResult<T> = Result<T, BundleError>;

/// Typed snapshot of every domain store at one moment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SaveSnapshot {
    /// Settings document.
    #[serde(default)]
    pub settings: Settings,
    /// Game/RPG state.
    #[serde(default)]
    pub game: GameState,
    /// Quest progress.
    #[serde(default)]
    pub quests: QuestState,
    /// Working conversation memory.
    #[serde(default)]
    pub memory: MemoryState,
    /// Episodic long-term memory.
    #[serde(default)]
    pub longmem: LongMemState,
    /// Session history + slots.
    #[serde(default)]
    pub session: SessionState,
    /// Alarm definitions.
    #[serde(default)]
    pub alarms: AlarmState,
    /// Daily-login state.
    #[serde(default)]
    pub daily: DailyState,
    /// Welcome-mission state.
    #[serde(default)]
    pub welcome: WelcomeState,
    /// Onboarding progress.
    #[serde(default)]
    pub onboarding: OnboardingState,
    /// Alternate-atlas toggle state.
    #[serde(default)]
    pub nsfw: NsfwState,
}

/// Full-save export (schema v1): every domain store, typed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RyzaSaveBundle {
    /// Bundle schema version ([`storage::SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Epoch milliseconds when exported.
    #[serde(rename = "exportedAt", default)]
    pub exported_at_ms: i64,
    /// The snapshot itself. Required, like the version: with defaults, any
    /// JSON object would import as a blank save.
    pub current: SaveSnapshot,
    /// Optional extra save slots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<Option<SaveSnapshot>>,
}

impl RyzaSaveBundle {
    /// Wraps a snapshot as a fresh v1 bundle stamped `exported_at_ms`.
    #[must_use]
    pub fn new(current: SaveSnapshot, exported_at_ms: i64) -> Self {
        Self {
            schema_version: storage::SCHEMA_VERSION,
            exported_at_ms,
            current,
            slots: Vec::new(),
        }
    }

    /// Serializes to pretty JSON (the `DataTab` export format).
    pub fn to_json_string(&self) -> BundleResult<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Parses a bundle, rejecting unsupported schema versions.
    pub fn from_json_string(text: &str) -> BundleResult<Self> {
        let bundle: Self = serde_json::from_str(text)?;
        if bundle.schema_version != storage::SCHEMA_VERSION {
            return Err(BundleError::UnsupportedVersion {
                found: bundle.schema_version,
                expected: storage::SCHEMA_VERSION,
            });
        }
        Ok(bundle)
    }

    /// Persists as `bundle.json` in the store (atomic via [`JsonStore`]).
    pub fn save(&self, store: &JsonStore) -> BundleResult<()> {
        Ok(store.save_to(&store.dir().join("bundle.json"), self)?)
    }

    /// Loads `bundle.json`; `Ok(None)` when no bundle exists yet.
    pub fn load(store: &JsonStore) -> BundleResult<Option<Self>> {
        match store.load_from::<Self>(&store.dir().join("bundle.json"))? {
            Some(bundle) if bundle.schema_version != storage::SCHEMA_VERSION => {
                Err(BundleError::UnsupportedVersion {
                    found: bundle.schema_version,
                    expected: storage::SCHEMA_VERSION,
                })
            }
            other => Ok(other),
        }
    }

    /// Chat history carried by this bundle's session snapshot.
    #[must_use]
    pub fn history(&self) -> &[HistoryEntry] {
        &self.current.session.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_json_roundtrip_preserves_snapshot() {
        let mut snapshot = SaveSnapshot::default();
        snapshot.game.money = 777;
        snapshot.settings.app.lang = "ja".to_owned();
        let bundle = RyzaSaveBundle::new(snapshot, 42);
        let text = bundle.to_json_string().expect("serialize");
        let loaded = RyzaSaveBundle::from_json_string(&text).expect("parse");
        assert_eq!(loaded, bundle);
        assert_eq!(loaded.current.game.money, 777);
    }

    #[test]
    fn bundle_rejects_future_schema_version() {
        let mut bundle = RyzaSaveBundle::new(SaveSnapshot::default(), 0);
        bundle.schema_version = 99;
        let text = bundle.to_json_string().expect("serialize");
        let result = RyzaSaveBundle::from_json_string(&text);
        assert!(matches!(
            result,
            Err(BundleError::UnsupportedVersion { found: 99, .. })
        ));
    }

    #[test]
    fn bundle_save_and_load_through_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        assert_eq!(RyzaSaveBundle::load(&store).expect("load"), None);
        let bundle = RyzaSaveBundle::new(SaveSnapshot::default(), 7);
        bundle.save(&store).expect("save");
        let loaded = RyzaSaveBundle::load(&store)
            .expect("load")
            .expect("present");
        assert_eq!(loaded.exported_at_ms, 7);
    }
}
