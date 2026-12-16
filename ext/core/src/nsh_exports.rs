//! NSH export layer (`#[native_module("core")]`).
//!
//! Domain state lives in plain structs under [`crate::state`] plus the
//! on-disk stores under the app data dir; this module mirrors the
//! pieces TSX needs as Rust-owned signals and persists every mutation
//! back through [`JsonStore`]. Per NSH mixed-mode rules a `Signal`
//! accessor function must take `cx: &mut ModuleCx` (or be `async`) —
//! synchronous functions run outside the reactive runtime and panic
//! on signal use.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use nsh_core::prelude::*;
use serde::de::DeserializeOwned;
use shared::TimeOfDay;

use crate::dev_config;
use crate::state::alarm::AlarmState;
use crate::state::config::Settings;
use crate::state::game::GameState;
use crate::state::longmem::LongMemState;
use crate::state::memory::MemoryState;
use crate::state::misc::{DailyState, NsfwState, OnboardingState, WelcomeState};
use crate::state::quests::QuestState;
use crate::state::session::SessionState;
use crate::state::world::WorldHierarchy;
use crate::storage::JsonStore;
use crate::{RyzaSaveBundle, SaveSnapshot};

/// Snapshot of game state exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct GameSnapshot {
    /// Current stamina.
    pub stamina: u32,
    /// Max stamina for the current level.
    pub max_stamina: u32,
    /// Gold balance.
    pub money: i64,
    /// Current level.
    pub level: u32,
    /// Has sailed off Kurken Island.
    pub sailed: bool,
}

impl From<&GameState> for GameSnapshot {
    fn from(game: &GameState) -> Self {
        Self {
            stamina: game.stamina,
            max_stamina: game.max_stamina(),
            money: game.money,
            level: game.level(),
            sailed: game.sailed,
        }
    }
}

/// Snapshot of the nsfw toggle exposed to TSX as a signal.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NsfwSnapshot {
    /// User opted in to the alternate atlas.
    pub enabled: bool,
    /// Alternate texture currently active.
    pub active: bool,
    /// Prompt screen-fact line for the current state.
    pub screen_fact: String,
}

impl From<&NsfwState> for NsfwSnapshot {
    fn from(nsfw: &NsfwState) -> Self {
        Self {
            enabled: nsfw.enabled,
            active: nsfw.active,
            screen_fact: nsfw.screen_fact().to_owned(),
        }
    }
}

/// Shell-level state exposed to TSX as one signal: what the top bar, the
/// stage props and the navigation chrome read.
///
/// # Rust
///
/// Derived from [`Settings`], [`GameState`] and [`NsfwState`] by
/// [`ShellSnapshot::from_parts`]; every mutation republishes it, so TSX never
/// syncs state by hand.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ShellSnapshot {
    /// Current stamina.
    pub stamina: u32,
    /// Max stamina for the current level.
    pub max_stamina: u32,
    /// Gold balance.
    pub money: i64,
    /// Current level.
    pub level: u32,
    /// Current stage id (`stage_01_001_04`); also the avatar stage's `sceneKey`.
    pub stage: String,
    /// Localized display name of the current stage (empty when the world index is unavailable).
    pub stage_name: String,
    /// Current time-of-day code (`mor`/`aft`/`eve`/`ngt`).
    pub tod: String,
    /// Active outfit/skin id; also the avatar stage's `skinId`.
    pub skin: String,
    /// Avatar posture id.
    pub posture: String,
    /// Conversation mode (`chat`, `story`, `asmr`, `immersive`).
    pub mode: String,
    /// In-game day counter.
    pub day: u32,
    /// Rim-light post-process on/off.
    pub rim: bool,
    /// Alternate (`nsfw`) texture currently on screen.
    pub nsfw_active: bool,
    /// UI language (`en`, `id`, `ja`, `zh`).
    pub lang: String,
}

impl ShellSnapshot {
    /// Builds the snapshot from its stores and an already-resolved stage name.
    #[must_use]
    pub fn from_parts(
        settings: &Settings,
        game: &GameState,
        nsfw: &NsfwState,
        stage_name: String,
    ) -> Self {
        Self {
            stamina: game.stamina,
            max_stamina: game.max_stamina(),
            money: game.money,
            level: game.level(),
            stage: settings.state.stage.clone(),
            stage_name,
            tod: TimeOfDay::parse(&settings.state.tod).code().to_owned(),
            skin: settings.state.skin.clone(),
            posture: settings.state.posture.clone(),
            mode: settings.state.mode.clone(),
            day: settings.state.day,
            rim: settings.app.rim,
            nsfw_active: nsfw.active,
            lang: settings.app.lang.clone(),
        }
    }
}

/// Parsed `_index/world_hierarchy.json`, read once (it only changes when
/// assets are re-imported); `None` when the asset is missing.
fn world_hierarchy() -> Option<&'static WorldHierarchy> {
    static WORLD: OnceLock<Option<WorldHierarchy>> = OnceLock::new();
    WORLD
        .get_or_init(|| {
            let path = shared::FsAssetStore::discover().join("_index/world_hierarchy.json");
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
        })
        .as_ref()
}

/// Canonical (Japanese) stage name for `stage_id`, if the world index knows it.
fn canonical_stage_name(hierarchy: &WorldHierarchy, stage_id: &str) -> Option<String> {
    hierarchy
        .areas
        .iter()
        .flat_map(|area| &area.fields)
        .flat_map(|field| &field.stages)
        .find(|stage| stage.id == stage_id)
        .map(|stage| stage.name.clone())
}

/// Recomputes [`ShellSnapshot`] from the live stores and publishes it.
fn publish_shell() {
    let settings = global::<Settings>().with(|value| value.clone());
    let stage_name = world_hierarchy()
        .and_then(|hierarchy| canonical_stage_name(hierarchy, &settings.state.stage))
        .map(|name| localized_game_content(&settings.app.lang, &name))
        .unwrap_or_default();
    let snapshot = global::<GameState>().with(|game| {
        global::<NsfwState>()
            .with(|nsfw| ShellSnapshot::from_parts(&settings, game, nsfw, stage_name))
    });
    global::<ShellSnapshot>().set(snapshot);
}

/// Applies `edit` to the settings, persists `config.json`, and republishes
/// the shell snapshot.
fn update_settings(edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
    global::<Settings>().update(edit);
    let settings = global::<Settings>().with(|value| value.clone());
    store()
        .save("config", &settings)
        .map_err(|error| error.to_string())?;
    publish_shell();
    Ok(())
}

fn publish_snapshot(snapshot: &SaveSnapshot) {
    global::<Settings>().set(snapshot.settings.clone());
    global::<GameState>().set(snapshot.game.clone());
    global::<QuestState>().set(snapshot.quests.clone());
    global::<MemoryState>().set(snapshot.memory.clone());
    global::<LongMemState>().set(snapshot.longmem.clone());
    global::<SessionState>().set(snapshot.session.clone());
    global::<AlarmState>().set(snapshot.alarms.clone());
    global::<DailyState>().set(snapshot.daily.clone());
    global::<WelcomeState>().set(snapshot.welcome.clone());
    global::<OnboardingState>().set(snapshot.onboarding.clone());
    global::<NsfwState>().set(snapshot.nsfw);
    global::<GameSnapshot>().set(GameSnapshot::from(&snapshot.game));
    global::<NsfwSnapshot>().set(NsfwSnapshot::from(&snapshot.nsfw));
    global::<String>().set(snapshot.settings.app.lang.clone());
    publish_shell();
}

fn snapshot_all() -> SaveSnapshot {
    SaveSnapshot {
        settings: global::<Settings>().with(|value| value.clone()),
        game: global::<GameState>().with(|value| value.clone()),
        quests: global::<QuestState>().with(|value| value.clone()),
        memory: global::<MemoryState>().with(|value| value.clone()),
        longmem: global::<LongMemState>().with(|value| value.clone()),
        session: global::<SessionState>().with(|value| value.clone()),
        alarms: global::<AlarmState>().with(|value| value.clone()),
        daily: global::<DailyState>().with(|value| value.clone()),
        welcome: global::<WelcomeState>().with(|value| value.clone()),
        onboarding: global::<OnboardingState>().with(|value| value.clone()),
        nsfw: global::<NsfwState>().with(|value| *value),
    }
}

/// App state store: NSH `data_dir()/state` in the running app, the dev
/// fallback dir when no native directory is configured (describe
/// builds, tests) so behavior never depends on the engine thread.
fn store() -> JsonStore {
    JsonStore::new(
        nsh_core::data_dir()
            .map(|dir| dir.join("state"))
            .unwrap_or_else(JsonStore::default_dir),
    )
}

fn persist_snapshot(store: &JsonStore, snapshot: &SaveSnapshot) -> Result<(), String> {
    macro_rules! each {
        ($($name:expr => $field:ident),+ $(,)?) => {
            $(store
                .save($name, &snapshot.$field)
                .map_err(|error| error.to_string())?;)+
        };
    }
    each! {
        "config" => settings,
        "game" => game,
        "quests" => quests,
        "memory" => memory,
        "longmem" => longmem,
        "session" => session,
        "alarms" => alarms,
        "daily" => daily,
        "welcome" => welcome,
        "onboarding" => onboarding,
        "nsfw" => nsfw,
    }
    Ok(())
}

fn load_one<T: DeserializeOwned + Default>(store: &JsonStore, name: &str) -> T {
    match store.load(name) {
        Ok(Some(value)) => value,
        // A corrupt file falls back to defaults: freshly-reset state is
        // recoverable, a startup crash on a bad save is not.
        Ok(None) => T::default(),
        Err(error) => {
            tracing::warn!(store = name, %error, "state file unreadable; using defaults");
            T::default()
        }
    }
}

fn load_snapshot(store: &JsonStore) -> SaveSnapshot {
    SaveSnapshot {
        settings: load_one(store, "config"),
        game: load_one(store, "game"),
        quests: load_one(store, "quests"),
        memory: load_one(store, "memory"),
        longmem: load_one(store, "longmem"),
        session: load_one(store, "session"),
        alarms: load_one(store, "alarms"),
        daily: load_one(store, "daily"),
        welcome: load_one(store, "welcome"),
        onboarding: load_one(store, "onboarding"),
        nsfw: load_one(store, "nsfw"),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Per-runtime "stores are loaded" marker. `global::<T>()` signals live in the
/// engine's reactive runtime, so a process-wide `Once` would leave a second
/// runtime (a headless test's fresh engine, a reloaded host) with default
/// values; the persisted stores on disk are shared, so each runtime loads them
/// once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StoresLoaded(bool);

/// One-time startup per runtime: load persisted stores into the signals, then
/// let the debug-only seeder fill missing provider settings from
/// `./Config.toml` (persisting them when it seeded anything).
fn ensure_initialized() {
    let loaded = global::<StoresLoaded>();
    if loaded.with(|flag| flag.0) {
        return;
    }
    loaded.set(StoresLoaded(true));
    let store = store();
    let mut snapshot = load_snapshot(&store);
    match dev_config::seed_from_default_file(&mut snapshot.settings) {
        Ok(seeded) if seeded > 0 => {
            if let Err(error) = store.save("config", &snapshot.settings) {
                tracing::error!(%error, "seeded config failed to persist");
            }
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!(%error, "dev Config.toml seeding failed");
        }
    }
    publish_snapshot(&snapshot);
}

/// The `core` module: state signals and save-bundle transfer.
#[module]
pub struct RyzaCore;

#[module]
impl RyzaCore {
    /// Crate version string.
    pub fn version() -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }

    /// Game state accessor; updates when Rust-side game mutations run.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn game_state(_cx: &mut ModuleCx) -> Signal<GameSnapshot> {
        ensure_initialized();
        global::<GameSnapshot>()
    }

    /// Shell state accessor (stamina, gold, stage, time of day, outfit, ...);
    /// updates whenever a store it summarizes changes.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn shell_state(_cx: &mut ModuleCx) -> Signal<ShellSnapshot> {
        ensure_initialized();
        global::<ShellSnapshot>()
    }

    /// Sets the time of day (`mor`, `aft`, `eve`, `ngt`; anything else
    /// becomes `aft`), persists it, and republishes the shell snapshot.
    pub fn set_time_of_day(tod: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let code = TimeOfDay::parse(&tod).code().to_owned();
        update_settings(|settings| settings.state.tod = code)
    }

    /// Moves to the stage `stage_id`, persists it, and republishes the shell
    /// snapshot. Rejects an empty id, or an unknown one when the world index
    /// is available.
    pub fn set_stage(stage_id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let stage = stage_id.trim().to_owned();
        if stage.is_empty() {
            return Err("stage id is empty".to_owned());
        }
        if let Some(hierarchy) = world_hierarchy()
            && canonical_stage_name(hierarchy, &stage).is_none()
        {
            return Err(format!("unknown stage {stage:?}"));
        }
        update_settings(|settings| settings.state.stage = stage)
    }

    /// Equips the outfit `skin_id`, persists it, and republishes the shell
    /// snapshot. Rejects an empty id.
    pub fn set_skin(skin_id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let skin = skin_id.trim().to_owned();
        if skin.is_empty() {
            return Err("skin id is empty".to_owned());
        }
        update_settings(|settings| settings.state.skin = skin)
    }

    /// Nsfw toggle accessor.
    pub fn nsfw_state(_cx: &mut ModuleCx) -> Signal<NsfwSnapshot> {
        ensure_initialized();
        global::<NsfwSnapshot>()
    }

    /// Spends stamina (no-op under cheat), persists, and resolves with
    /// the new snapshot.
    pub fn spend_stamina(cost: u32, cheat: bool, cx: &mut ModuleCx) -> GameSnapshot {
        let _ = cx;
        ensure_initialized();
        global::<GameState>().update(|game| {
            let _ = game.spend(cost, cheat);
        });
        let snapshot = global::<GameState>().with(|game| {
            // Logged, not propagated: a failed write must not fail the
            // gameplay op the player just performed.
            if let Err(error) = store().save("game", game) {
                tracing::error!(%error, "game state failed to persist");
            }
            GameSnapshot::from(game)
        });
        global::<GameSnapshot>().set(snapshot.clone());
        publish_shell();
        snapshot
    }

    /// Sets the nsfw opt-in flag, persists, and republishes the snapshot.
    pub fn set_nsfw_enabled(enabled: bool, _cx: &mut ModuleCx) {
        ensure_initialized();
        global::<NsfwState>().update(|nsfw| nsfw.set_enabled(enabled));
        let snapshot = global::<NsfwState>().with(|nsfw| {
            if let Err(error) = store().save("nsfw", nsfw) {
                tracing::error!(%error, "nsfw state failed to persist");
            }
            NsfwSnapshot::from(nsfw)
        });
        global::<NsfwSnapshot>().set(snapshot);
        publish_shell();
    }

    /// Exports the current saves as a bundle JSON string.
    pub fn save_bundle_json(_cx: &mut ModuleCx) -> Result<String, String> {
        ensure_initialized();
        RyzaSaveBundle::new(snapshot_all(), now_ms())
            .to_json_string()
            .map_err(|error| error.to_string())
    }

    /// Current UI language (persisted choice mirrored here for TSX).
    pub fn ui_language(_cx: &mut ModuleCx) -> Signal<String> {
        ensure_initialized();
        global::<String>()
    }

    /// Sets the UI language, persisting it to `config.json`; TSX should
    /// also call `setLocale` from `nsh/i18n` so catalogs switch (see
    /// `src/i18n/index.ts`).
    pub fn set_ui_language(lang: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        global::<Settings>().update(|settings| {
            settings.app.lang.clone_from(&lang);
        });
        let settings = global::<Settings>().with(|settings| settings.clone());
        store()
            .save("config", &settings)
            .map_err(|error| error.to_string())?;
        global::<String>().set(lang);
        publish_shell();
        Ok(())
    }

    /// Localized game-content string by English source text.
    ///
    /// Reads `.assets/data/game-content.json` (written by
    /// `cargo xtask migrate-locales`) through the filesystem asset
    /// store, falling back to English, then to the source text itself.
    pub fn get_game_content(locale: String, msgid: String, _cx: &mut ModuleCx) -> String {
        localized_game_content(&locale, &msgid)
    }

    /// Loads a bundle JSON string into the live signals and persists
    /// every store.
    pub fn load_bundle_json(json: String, _cx: &mut ModuleCx) -> Result<(), String> {
        ensure_initialized();
        let bundle = RyzaSaveBundle::from_json_string(&json).map_err(|error| error.to_string())?;
        publish_snapshot(&bundle.current);
        persist_snapshot(&store(), &bundle.current)
    }
}

/// Localized game-content string for `msgid`: `locale`, then English, then
/// the source text itself.
fn localized_game_content(locale: &str, msgid: &str) -> String {
    let catalog = game_content_catalog();
    let lookup = |lang: &str| {
        catalog
            .as_ref()
            .and_then(|value| value.get(lang))
            .and_then(|per_locale| per_locale.get(msgid))
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
    };
    lookup(locale)
        .or_else(|| lookup("en"))
        .unwrap_or_else(|| msgid.to_owned())
}

/// Parsed `game-content.json`, read once: the file only changes when
/// assets are re-imported, and re-reading it per lookup would put disk
/// I/O on a per-string hot path.
fn game_content_catalog() -> &'static Option<serde_json::Value> {
    static CATALOG: OnceLock<Option<serde_json::Value>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let path = shared::FsAssetStore::discover().join("data/game-content.json");
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_persist_load_roundtrip_preserves_distinctive_values() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let mut snapshot = SaveSnapshot::default();
        snapshot.settings.app.lang = "ja".to_owned();
        snapshot.game.money = 777;
        snapshot.quests.chain_no = 4;
        snapshot.daily.streak = 3;
        snapshot.nsfw.set_enabled(true);
        persist_snapshot(&store, &snapshot).expect("persist");
        for name in [
            "config",
            "game",
            "quests",
            "memory",
            "longmem",
            "session",
            "alarms",
            "daily",
            "welcome",
            "onboarding",
            "nsfw",
        ] {
            assert!(
                dir.path().join(format!("{name}.json")).exists(),
                "{name}.json should be written"
            );
        }
        assert_eq!(load_snapshot(&store), snapshot);
    }

    #[test]
    fn shell_snapshot_mirrors_state_and_normalizes_the_time_of_day() {
        let mut settings = Settings::default();
        settings.state.stage = "stage_01_002_01".to_owned();
        settings.state.tod = "EVENING".to_owned();
        settings.state.skin = "crf_skn_002_0002".to_owned();
        settings.app.rim = false;
        let game = GameState {
            money: 321,
            ..GameState::default()
        };
        let nsfw = NsfwState {
            active: true,
            ..NsfwState::default()
        };
        let snapshot = ShellSnapshot::from_parts(&settings, &game, &nsfw, "Hideout".to_owned());
        assert_eq!(snapshot.stage, "stage_01_002_01", "stage id");
        assert_eq!(snapshot.stage_name, "Hideout", "resolved stage name");
        assert_eq!(snapshot.tod, "eve", "tod is normalized to its code");
        assert_eq!(snapshot.skin, "crf_skn_002_0002", "skin id");
        assert_eq!(snapshot.money, 321, "gold");
        assert!(!snapshot.rim, "rim flag follows settings");
        assert!(snapshot.nsfw_active, "nsfw flag follows the store");
    }

    #[test]
    fn canonical_stage_name_finds_stages_across_areas() {
        let hierarchy: WorldHierarchy = serde_json::from_str(
            r#"{"areas":[{"id":"a","name":"A","fields":[{"id":"f","name":"F","stages":[{"id":"s1","name":"One"},{"id":"s2","name":"Two"}]}]}]}"#,
        )
        .expect("world json");
        assert_eq!(
            canonical_stage_name(&hierarchy, "s2").as_deref(),
            Some("Two")
        );
        assert_eq!(canonical_stage_name(&hierarchy, "missing"), None);
    }

    #[test]
    fn snapshot_load_missing_files_yields_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        assert_eq!(load_snapshot(&store), SaveSnapshot::default());
    }
}
