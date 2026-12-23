//! NSH export layer (`#[native_module("core")]`).
//!
//! Domain state lives in plain structs under [`crate::state`] plus the
//! on-disk stores under the app data dir; this module mirrors the
//! pieces TSX needs as Rust-owned signals and persists every mutation
//! back through [`JsonStore`]. Per NSH mixed-mode rules a `Signal`
//! accessor function must take `cx: &mut ModuleCx` (or be `async`) —
//! synchronous functions run outside the reactive runtime and panic
//! on signal use.

mod game_content;
mod snapshots;

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use nsh_core::prelude::*;
use serde::de::DeserializeOwned;
use shared::TimeOfDay;

pub(crate) use game_content::localize_canonical;
use game_content::localized_game_content;
pub use snapshots::*;

use crate::dev_config;
use crate::state::alarm::AlarmState;
use crate::state::config::Settings;
use crate::state::game::GameState;
use crate::state::longmem::LongMemState;
use crate::state::memory::MemoryState;
use crate::state::misc::{DailyState, NsfwState, OnboardingState, WelcomeState};
use crate::state::quests::QuestState;
use crate::state::session::SessionState;
use crate::storage::JsonStore;
use crate::tts::cache::VoiceCache;
use crate::{RyzaSaveBundle, SaveSnapshot};

/// Recomputes the snapshots derived from several stores (shell, game, config)
/// and publishes them.
pub(crate) fn publish_derived() {
    let settings = global::<Settings>().with(Clone::clone);
    let location = crate::talk::world_data().and_then(|world| world.find(&settings.state.stage));
    let game = global::<GameState>().with(|game| {
        GameSnapshot::from_parts(
            game,
            &settings.state.stage,
            location.as_ref(),
            &settings.app.lang,
            settings.app.cheat,
        )
    });
    let stage_name = game.stage_name.clone();
    let mut shell = global::<GameState>().with(|game| {
        global::<NsfwState>()
            .with(|nsfw| ShellSnapshot::from_parts(&settings, game, nsfw, stage_name))
    });
    shell.stage_skin = stage_skin_id(
        &settings.state.skin,
        &settings.state.posture,
        crate::rpg::skin_rig_ids(),
    );
    shell.main_quest_ready = global::<GameState>().with(|game| {
        global::<QuestState>().with(|quests| quests.main_ready(game, settings.app.cheat))
    });
    global::<GameSnapshot>().set(game);
    global::<ShellSnapshot>().set(shell);
    global::<ConfigSnapshot>().set(ConfigSnapshot::from(&settings));
}

/// Brings milestone quest progress up to date before stores are saved.
pub(crate) fn sync_quests(quests: &mut QuestState, game: &GameState, settings: &Settings) {
    let area = crate::talk::world_data().and_then(|world| world.area_of(&settings.state.stage));
    quests.sync(game, area.as_deref(), settings.app.cheat);
}

/// Runs `op` on a copy of every store, persists the stores it changed, and
/// only then commits them to the live signals and republishes their
/// snapshots (plus the derived shell/game/config ones when settings, game,
/// quests or nsfw changed). A failed `op` or write leaves memory unchanged.
///
/// # Errors
///
/// Returns `op`'s error, or the storage error of the first failed write.
pub(crate) fn transact<T>(
    op: impl FnOnce(&mut SaveSnapshot) -> Result<T, String>,
) -> Result<T, String> {
    ensure_initialized();
    let before = snapshot_all();
    let mut after = before.clone();
    let value = op(&mut after)?;
    sync_quests(&mut after.quests, &after.game, &after.settings);
    persist_snapshot(&store(), Some(&before), &after)?;
    publish_snapshot(Some(&before), after);
    Ok(value)
}

/// Equips `skin_id` (see `RyzaCore.setSkin`): bundled ids lose their posture
/// suffix, imported `.crf` ids are stored verbatim.
fn equip_skin(skin_id: &str) -> Result<(), String> {
    let skin = crate::state::config::outfit_id(skin_id.trim()).to_owned();
    if skin.is_empty() {
        return Err("skin id is empty".to_owned());
    }
    transact(|stores| {
        stores.settings.state.skin = skin;
        stores.welcome.mark_milestone("skin");
        Ok(())
    })
}

/// Skin id the avatar stage loads for `skin` in `posture`: the outfit with
/// the posture's rig suffix when `rigs` (the bundled skin index ids) ships
/// it, else the outfit's other rig (most outfits only sit), else `skin`
/// unchanged (imported outfits, missing assets).
#[must_use]
pub(crate) fn stage_skin_id(skin: &str, posture: &str, rigs: &[String]) -> String {
    let outfit = crate::state::config::outfit_id(skin);
    let suffixes = if posture.contains("sit") {
        ["_01", "_99"]
    } else {
        ["_99", "_01"]
    };
    suffixes
        .iter()
        .map(|suffix| format!("{outfit}{suffix}"))
        .find(|candidate| rigs.contains(candidate))
        .unwrap_or_else(|| skin.to_owned())
}

/// Commits the stores of `after` that differ from `before` (all of them
/// without one) to their live signals and republishes their snapshots.
fn publish_snapshot(before: Option<&SaveSnapshot>, after: SaveSnapshot) {
    macro_rules! changed {
        ($field:ident) => {
            before.is_none_or(|before| before.$field != after.$field)
        };
    }
    macro_rules! each {
        ($($field:ident: $state:ty => $snap:ty),+ $(,)?) => {
            $(
                if changed!($field) {
                    global::<$snap>().set(<$snap>::from(&after.$field));
                    global::<$state>().set(after.$field);
                }
            )+
        };
    }
    let settings_changed = changed!(settings);
    let derived = settings_changed || changed!(game) || changed!(quests) || changed!(nsfw);
    each! {
        quests: QuestState => QuestSnapshot,
        memory: MemoryState => MemorySnapshot,
        longmem: LongMemState => LongMemSnapshot,
        session: SessionState => SessionSnapshot,
        alarms: AlarmState => AlarmSnapshot,
        daily: DailyState => DailySnapshot,
        welcome: WelcomeState => WelcomeSnapshot,
        onboarding: OnboardingState => OnboardingSnapshot,
        nsfw: NsfwState => NsfwSnapshot,
    }
    if changed!(game) {
        global::<GameState>().set(after.game);
    }
    if settings_changed {
        crate::audio::mixer::apply_live_volumes(&after.settings);
        global::<Settings>().set(after.settings);
    }
    if derived {
        publish_derived();
    }
}

pub(crate) fn snapshot_all() -> SaveSnapshot {
    SaveSnapshot {
        settings: global::<Settings>().with(Clone::clone),
        game: global::<GameState>().with(Clone::clone),
        quests: global::<QuestState>().with(Clone::clone),
        memory: global::<MemoryState>().with(Clone::clone),
        longmem: global::<LongMemState>().with(Clone::clone),
        session: global::<SessionState>().with(Clone::clone),
        alarms: global::<AlarmState>().with(Clone::clone),
        daily: global::<DailyState>().with(Clone::clone),
        welcome: global::<WelcomeState>().with(Clone::clone),
        onboarding: global::<OnboardingState>().with(Clone::clone),
        nsfw: global::<NsfwState>().with(|value| *value),
    }
}

/// App state store: NSH `data_dir()/state` in the running app, the dev
/// fallback dir when no native directory is configured (describe
/// builds, tests) so behavior never depends on the engine thread.
pub(crate) fn store() -> JsonStore {
    if let Some(dir) = nsh_core::data_dir() {
        return JsonStore::new(dir.join("state"));
    }
    let isolated = global::<HeadlessDataDir>().with(|dir| dir.0.clone());
    JsonStore::new(isolated.map_or_else(JsonStore::default_dir, |dir| dir.join("state")))
}

/// This runtime's data root when the engine has no `data_dir()` (headless
/// `nsh test` runs), set by `RyzaCore.useTestDataDir`; `None` keeps the shared
/// dev fallback (`JsonStore::default_dir`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct HeadlessDataDir(Option<std::path::PathBuf>);

/// Points this runtime's stores at `dir` (headless runs only) and reloads
/// them from there, republishing every snapshot.
fn use_headless_data_dir(dir: String) -> Result<(), String> {
    if nsh_core::data_dir().is_some() {
        return Err("useTestDataDir is only for headless runs".to_owned());
    }
    if dir.trim().is_empty() {
        return Err("data dir is empty".to_owned());
    }
    global::<HeadlessDataDir>().set(HeadlessDataDir(Some(std::path::PathBuf::from(dir))));
    global::<StoresLoaded>().set(StoresLoaded(false));
    ensure_initialized();
    Ok(())
}

/// Writes the stores of `after` that differ from `before` (all of them
/// without one), so an untouched store file is never rewritten.
fn persist_snapshot(
    store: &JsonStore,
    before: Option<&SaveSnapshot>,
    after: &SaveSnapshot,
) -> Result<(), String> {
    macro_rules! each {
        ($($name:literal => $field:ident),+ $(,)?) => {
            $(
                if before.is_none_or(|before| before.$field != after.$field) {
                    store
                        .save($name, &after.$field)
                        .map_err(|error| error.to_string())?;
                }
            )+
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

/// Factory reset: writes every default store and republishes every signal.
pub(crate) fn reset_all_stores() -> Result<(), String> {
    ensure_initialized();
    let snapshot = SaveSnapshot::default();
    persist_snapshot(&store(), None, &snapshot)?;
    publish_snapshot(None, snapshot);
    Ok(())
}

/// The TTS voice cache root (`data_dir()/tts-cache`, or the headless isolated
/// data root when the engine has none).
pub(crate) fn tts_cache_dir() -> std::path::PathBuf {
    if let Some(dir) = nsh_core::data_dir() {
        return dir.join("tts-cache");
    }
    let state_dir = store().dir().to_path_buf();
    let root = state_dir.parent().unwrap_or(state_dir.as_path());
    root.join("tts-cache")
}

/// Rebuilds the session signal after voice clips left the disk.
pub(crate) fn republish_session() {
    let snapshot = global::<SessionState>().with(|session| SessionSnapshot::from(session));
    global::<SessionSnapshot>().set(snapshot);
}

/// Deletes the voice clips no chat entry or save slot refers to (left by
/// regenerated, rewound or cleared replies) and returns how many. Does nothing
/// unless `session.json` reads cleanly and no `.bad` copy awaits recovery:
/// clips it still needs would look unused.
fn prune_voice_cache(store: &JsonStore, cache: &VoiceCache) -> Result<u64, String> {
    if store.dir().join("session.json.bad").exists() {
        return Ok(0);
    }
    let Some(session) = store
        .load::<SessionState>("session")
        .map_err(|error| error.to_string())?
    else {
        return Ok(0);
    };
    let used: HashSet<&str> = session
        .slots
        .iter()
        .flatten()
        .flat_map(|slot| &slot.history)
        .chain(&session.history)
        .flat_map(|entry| &entry.voice_clips)
        .map(String::as_str)
        .collect();
    cache
        .retain(|digest| used.contains(digest))
        .map_err(|error| error.to_string())
}

/// Loads one store. An unreadable file falls back to defaults (a crash at
/// startup is worse) but is moved aside first, or the next save would
/// overwrite what may still be recoverable by hand.
fn load_one<T: DeserializeOwned + Default>(store: &JsonStore, name: &str) -> T {
    store
        .load(name)
        .unwrap_or_else(|error| {
            let path = store.dir().join(format!("{name}.json"));
            let kept = std::fs::rename(&path, path.with_extension("json.bad"));
            tracing::warn!(store = name, %error, ?kept, "state file unreadable; using defaults");
            None
        })
        .unwrap_or_default()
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

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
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
pub(crate) fn ensure_initialized() {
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
    publish_snapshot(None, snapshot);
    // At startup no reply is being spoken, so no fresh clip is still unrecorded.
    if nsh_core::data_dir().is_some() {
        let cache = VoiceCache::new(tts_cache_dir());
        std::thread::spawn(move || match prune_voice_cache(&store, &cache) {
            Ok(removed) => tracing::debug!(removed, "pruned unused voice clips"),
            Err(error) => tracing::warn!(%error, "voice clip pruning failed"),
        });
    }
}

/// The `core` module: state signals and save-bundle transfer.
#[module]
pub struct RyzaCore;

#[module]
impl RyzaCore {
    /// Game state accessor; updates when Rust-side game mutations run.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn game_state(_cx: &mut ModuleCx) -> Signal<GameSnapshot> {
        ensure_initialized();
        global::<GameSnapshot>()
    }

    /// Settings accessor (UI, audio and gameplay preferences; no provider secrets).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn config_state(_cx: &mut ModuleCx) -> Signal<ConfigSnapshot> {
        ensure_initialized();
        global::<ConfigSnapshot>()
    }

    /// Quest progress accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn quests_state(_cx: &mut ModuleCx) -> Signal<QuestSnapshot> {
        ensure_initialized();
        global::<QuestSnapshot>()
    }

    /// Working-memory accessor (pending turn count and roll-up cards).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn memory_state(_cx: &mut ModuleCx) -> Signal<MemorySnapshot> {
        ensure_initialized();
        global::<MemorySnapshot>()
    }

    /// Long-term memory accessor (episodic entries and digest).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn longmem_state(_cx: &mut ModuleCx) -> Signal<LongMemSnapshot> {
        ensure_initialized();
        global::<LongMemSnapshot>()
    }

    /// Session accessor (chat history and save slots).
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn session_state(_cx: &mut ModuleCx) -> Signal<SessionSnapshot> {
        ensure_initialized();
        global::<SessionSnapshot>()
    }

    /// Alarm list accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn alarm_state(_cx: &mut ModuleCx) -> Signal<AlarmSnapshot> {
        ensure_initialized();
        global::<AlarmSnapshot>()
    }

    /// Daily-login accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn daily_state(_cx: &mut ModuleCx) -> Signal<DailySnapshot> {
        ensure_initialized();
        global::<DailySnapshot>()
    }

    /// Welcome-mission accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn welcome_state(_cx: &mut ModuleCx) -> Signal<WelcomeSnapshot> {
        ensure_initialized();
        global::<WelcomeSnapshot>()
    }

    /// Onboarding-progress accessor.
    ///
    /// # Rust
    ///
    /// Taking `cx` makes this an op returning a Promise of the accessor.
    pub fn onboarding_state(_cx: &mut ModuleCx) -> Signal<OnboardingSnapshot> {
        ensure_initialized();
        global::<OnboardingSnapshot>()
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
    /// becomes `aft`), meets whoever that brings to the current stage, persists
    /// it, and republishes the shell snapshot. The real clock leaves the choice
    /// alone for 30 minutes.
    ///
    /// # Errors
    ///
    /// Rejects with the storage error when `config.json` cannot be written;
    /// the live state is then unchanged.
    pub fn set_time_of_day(tod: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            let at_ms = now_ms();
            let tod = TimeOfDay::parse(&tod);
            stores.settings.state.set_time_of_day(tod, at_ms);
            let world = crate::talk::world_data();
            crate::rpg::meet_guests(&stores.settings, &mut stores.game, world, at_ms);
            Ok(())
        })
    }

    /// Moves the time of day with the clock mode (`real` follows `localHour`,
    /// `flow` its own speed, `manual` never); call it about twice a minute with
    /// `new Date().getHours()`. Saves and republishes only when something changed.
    ///
    /// # Errors
    ///
    /// Rejects with the storage error when a state file cannot be written.
    pub fn tick_clock(local_hour: u32, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            let at_ms = now_ms();
            if stores.settings.tick_clock(local_hour, at_ms) {
                let world = crate::talk::world_data();
                crate::rpg::meet_guests(&stores.settings, &mut stores.game, world, at_ms);
            }
            Ok(())
        })
    }

    /// Equips the outfit `skin_id` (a bundled skin's posture rig suffix is
    /// stripped and the posture setting picks the rig; imported `.crf` ids are
    /// kept verbatim), marks the welcome `skin` milestone,
    /// persists both, and republishes the shell and welcome snapshots.
    /// Rejects an empty id.
    ///
    /// # Errors
    ///
    /// Rejects on an empty id, or when a store cannot be written (the live
    /// state is then unchanged).
    pub fn set_skin(skin_id: String, _cx: &mut ModuleCx) -> Result<(), String> {
        equip_skin(&skin_id)
    }

    /// Nsfw toggle accessor.
    pub fn nsfw_state(_cx: &mut ModuleCx) -> Signal<NsfwSnapshot> {
        ensure_initialized();
        global::<NsfwSnapshot>()
    }

    /// Spends stamina (no-op under cheat) and resolves with the new snapshot.
    ///
    /// # Errors
    ///
    /// Rejects when `game.json` cannot be written; the live state is then
    /// unchanged.
    pub fn spend_stamina(
        cost: u32,
        cheat: bool,
        _cx: &mut ModuleCx,
    ) -> Result<GameSnapshot, String> {
        transact(|stores| {
            stores.game.spend(cost, cheat);
            Ok(())
        })?;
        Ok(global::<GameSnapshot>().with(Clone::clone))
    }

    /// Test-only: keeps this app's saves under `dir` (its `state/` folder) instead of the shared dev folder, and reloads every state signal from there. Headless test files run in parallel, so a harness whose tests persist settings (the UI language) isolates itself with this before it binds the state.
    ///
    /// # Errors
    ///
    /// Rejects in an app that has a data directory (only headless runs have
    /// none), or for an empty `dir`.
    pub fn use_test_data_dir(dir: String, _cx: &mut ModuleCx) -> Result<(), String> {
        use_headless_data_dir(dir)
    }

    /// Exports the current saves, without API keys, as a bundle JSON string.
    ///
    /// # Errors
    ///
    /// Rejects when the bundle cannot be serialized.
    pub fn save_bundle_json(_cx: &mut ModuleCx) -> Result<String, String> {
        ensure_initialized();
        let mut snapshot = snapshot_all();
        snapshot.settings.clear_api_keys();
        RyzaSaveBundle::new(snapshot, now_ms())
            .to_json_string()
            .map_err(|error| error.to_string())
    }

    /// Exports the current saves, without API keys, atomically to an absolute file path.
    ///
    /// # Errors
    ///
    /// Rejects when `path` is relative or the bundle cannot be serialized or written.
    pub fn save_bundle_to_file(path: String, _cx: &mut ModuleCx) -> Result<(), String> {
        let target = std::path::Path::new(&path);
        if !target.is_absolute() {
            return Err("export path must be absolute".to_owned());
        }
        ensure_initialized();
        let mut snapshot = snapshot_all();
        snapshot.settings.clear_api_keys();
        let bundle = RyzaSaveBundle::new(snapshot, now_ms());
        store()
            .save_to(target, &bundle)
            .map_err(|error| error.to_string())
    }

    /// Sets the UI language, persisting it to `config.json`; TSX should
    /// also call `setLocale` from `nsh/i18n` so catalogs switch (see
    /// `src/i18n/index.ts`).
    ///
    /// # Errors
    ///
    /// Rejects when `config.json` cannot be written; the live state is then
    /// unchanged.
    pub fn set_ui_language(lang: String, _cx: &mut ModuleCx) -> Result<(), String> {
        transact(|stores| {
            stores.settings.app.lang = lang;
            Ok(())
        })
    }

    /// Localized game-content string by English source text.
    ///
    /// Reads the `gamecontent` section of the committed `locales/*.yml`
    /// catalogs, falling back to English, then to the source text itself.
    pub fn get_game_content(locale: String, msgid: String, _cx: &mut ModuleCx) -> String {
        localized_game_content(&locale, &msgid)
    }

    /// Replaces the current saves with those of a bundle JSON string. A key the bundle lacks keeps its stored value while its server address is unchanged.
    ///
    /// # Errors
    ///
    /// Rejects when `json` is not a save bundle or a store cannot be written
    /// (the live state is then unchanged).
    pub fn load_bundle_json(json: String, _cx: &mut ModuleCx) -> Result<(), String> {
        let mut bundle =
            RyzaSaveBundle::from_json_string(&json).map_err(|error| error.to_string())?;
        transact(|stores| {
            bundle.current.settings.keep_api_keys(&mut stores.settings);
            *stores = bundle.current;
            Ok(())
        })
    }

    /// Announces `message` to the platform screen reader.
    pub fn announce(message: String, _cx: &mut ModuleCx) {
        if !message.trim().is_empty() {
            announce_for_accessibility(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An entered NSH runtime whose engine `data_dir` is a temp dir, so
    /// `global::<T>()` signals and `store()` work in a plain unit test.
    struct Engine {
        dir: tempfile::TempDir,
        _context: nsh_core::element::EngineContextGuard,
        _entered: nsh_core::element::reactive::Entered,
        _runtime: Box<nsh_core::element::Runtime>,
    }

    impl Engine {
        fn start() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut dirs = nsh_core::element::AppDirs::default();
            dirs.data_dir = Some(dir.path().to_path_buf());
            let context = nsh_core::element::EngineContext::default()
                .with(dirs)
                .enter();
            let runtime = Box::new(nsh_core::element::Runtime::default());
            let entered = runtime.enter();
            Self {
                dir,
                _context: context,
                _entered: entered,
                _runtime: runtime,
            }
        }

        fn state_file(&self, name: &str) -> std::path::PathBuf {
            self.dir.path().join("state").join(format!("{name}.json"))
        }

        /// Every state file and its bytes, to prove a refused op wrote nothing.
        fn disk(&self) -> Vec<(String, Vec<u8>)> {
            let Ok(entries) = std::fs::read_dir(self.dir.path().join("state")) else {
                return Vec::new();
            };
            let mut files: Vec<(String, Vec<u8>)> = entries
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read(entry.path()).expect("read state file"),
                    )
                })
                .collect();
            files.sort();
            files
        }
    }

    #[test]
    fn headless_data_dir_override_isolates_this_runtimes_stores() {
        // `Engine::start` gives the runtime a data dir; use a bare runtime to
        // model a headless run, which has none.
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let isolated = dir.path().join("isolated");

        use_headless_data_dir(isolated.to_str().expect("utf-8 path").to_owned()).expect("override");
        transact(|stores| {
            stores.quests.step = 6;
            Ok(())
        })
        .expect("transact");

        let saved: QuestState = JsonStore::new(isolated.join("state"))
            .load("quests")
            .expect("load")
            .expect("quests.json");
        assert_eq!(saved.step, 6, "writes land in the isolated dir");
        assert_eq!(
            use_headless_data_dir("  ".to_owned()),
            Err("data dir is empty".to_owned())
        );
    }

    #[test]
    fn headless_data_dir_override_is_refused_when_the_engine_has_a_data_dir() {
        let _engine = Engine::start();
        assert_eq!(
            use_headless_data_dir("elsewhere".to_owned()),
            Err("useTestDataDir is only for headless runs".to_owned())
        );
    }

    #[test]
    fn transact_err_leaves_live_signals_and_disk_untouched() {
        let engine = Engine::start();
        ensure_initialized();
        let disk = engine.disk();
        let game = global::<GameState>().with(Clone::clone);
        let shell = global::<ShellSnapshot>().with(Clone::clone);
        let quests = global::<QuestSnapshot>().with(Clone::clone);

        let result: Result<(), String> = transact(|stores| {
            stores.game.money += 999;
            stores.quests.step += 3;
            Err("refused".to_owned())
        });

        assert_eq!(result, Err("refused".to_owned()));
        assert_eq!(global::<GameState>().with(Clone::clone), game);
        assert_eq!(global::<ShellSnapshot>().with(Clone::clone), shell);
        assert_eq!(global::<QuestSnapshot>().with(Clone::clone), quests);
        assert_eq!(engine.disk(), disk, "no state file was written");
    }

    #[test]
    fn transact_persists_and_republishes_only_the_changed_store() {
        let engine = Engine::start();
        ensure_initialized();
        let game = global::<GameState>().with(Clone::clone);
        let shell = global::<ShellSnapshot>().with(Clone::clone);
        let config_before = std::fs::read(engine.state_file("config")).ok();

        let value = transact(|stores| {
            stores.quests.step = 4;
            Ok(7)
        });

        assert_eq!(value, Ok(7));
        assert_eq!(global::<QuestSnapshot>().with(|quests| quests.step), 4);
        assert_eq!(global::<QuestState>().with(|quests| quests.step), 4);
        let saved: QuestState = store().load("quests").expect("load").expect("quests.json");
        assert_eq!(saved.step, 4, "the changed store is on disk");
        assert!(
            !engine.state_file("game").exists(),
            "the unchanged game store is not written"
        );
        assert_eq!(
            std::fs::read(engine.state_file("config")).ok(),
            config_before,
            "the unchanged config store is not rewritten"
        );
        assert_eq!(global::<GameState>().with(Clone::clone), game);
        assert_eq!(
            global::<ShellSnapshot>().with(Clone::clone),
            ShellSnapshot {
                main_quest_ready: true,
                ..shell
            },
            "the shell only learns the quest is claimable"
        );
    }

    #[test]
    fn transact_republishes_derived_snapshots_when_game_changes() {
        let engine = Engine::start();
        ensure_initialized();
        let money = global::<GameState>().with(|game| game.money);

        transact(|stores| {
            stores.game.money = money + 120;
            Ok(())
        })
        .expect("transact");

        assert_eq!(
            global::<GameSnapshot>().with(|game| game.money),
            money + 120
        );
        assert_eq!(
            global::<ShellSnapshot>().with(|shell| shell.money),
            money + 120
        );
        let saved: GameState = store().load("game").expect("load").expect("game.json");
        assert_eq!(saved.money, money + 120);
        assert!(engine.state_file("game").exists());
    }

    #[test]
    fn equipping_an_imported_crf_keeps_its_01_suffix() {
        let _engine = Engine::start();
        ensure_initialized();

        equip_skin("crf_custom_01").expect("equip crf");

        assert_eq!(
            global::<Settings>().with(|settings| settings.state.skin.clone()),
            "crf_custom_01"
        );
        assert_eq!(
            global::<ShellSnapshot>().with(|shell| shell.skin.clone()),
            "crf_custom_01"
        );
        let saved: Settings = store().load("config").expect("load").expect("config.json");
        assert_eq!(saved.state.skin, "crf_custom_01");
        assert!(
            global::<WelcomeSnapshot>()
                .with(|welcome| welcome.milestones.iter().any(|id| id == "skin")),
            "the skin milestone is marked"
        );
    }

    #[test]
    fn equipping_a_bundled_rig_id_stores_its_outfit() {
        let _engine = Engine::start();
        ensure_initialized();

        equip_skin(" crf_skn_002_0002_99 ").expect("equip");

        assert_eq!(
            global::<Settings>().with(|settings| settings.state.skin.clone()),
            "crf_skn_002_0002"
        );
        assert_eq!(equip_skin("  "), Err("skin id is empty".to_owned()));
    }

    #[test]
    fn stage_skin_id_keeps_imported_crf_ids_verbatim() {
        let rigs = vec![
            "crf_skn_002_0001_99".to_owned(),
            "crf_skn_002_0001_01".to_owned(),
        ];
        assert_eq!(
            stage_skin_id("crf_custom_01", "posture_standing", &rigs),
            "crf_custom_01"
        );
        assert_eq!(
            stage_skin_id("crf_skn_002_0001", "posture_sitting", &rigs),
            "crf_skn_002_0001_01"
        );
    }

    #[test]
    fn stage_skin_id_falls_back_to_the_only_rig_an_outfit_ships() {
        let rigs = vec!["crf_skn_002_0002_01".to_owned()];
        assert_eq!(
            stage_skin_id("crf_skn_002_0002", "posture_standing", &rigs),
            "crf_skn_002_0002_01"
        );
    }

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
        persist_snapshot(&store, None, &snapshot).expect("persist");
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
    fn persist_snapshot_skips_unchanged_stores() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        let mut before = SaveSnapshot::default();
        before.game.money = 10;
        let mut after = before.clone();
        after.game.money = 25;
        let mut stale = before.settings.clone();
        stale.app.lang = "id".to_owned();
        store.save("config", &stale).expect("seed config");

        persist_snapshot(&store, Some(&before), &after).expect("persist changes");

        let config: Settings = store.load("config").expect("load").expect("some");
        assert_eq!(config.app.lang, "id", "unchanged config was not rewritten");
        let game: GameState = store.load("game").expect("load").expect("some");
        assert_eq!(game.money, 25);
    }

    #[test]
    fn snapshot_load_missing_files_yields_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = JsonStore::new(dir.path());
        assert_eq!(load_snapshot(&store), SaveSnapshot::default());
    }

    #[test]
    fn an_unreadable_state_file_is_moved_aside_before_defaults_replace_it() {
        let engine = Engine::start();
        let path = engine.state_file("game");
        std::fs::create_dir_all(path.parent().expect("state dir")).expect("mkdir");
        std::fs::write(&path, r#"{"money": 777,"#).expect("write torn save");

        transact(|stores| {
            stores.game.money += 1;
            Ok(())
        })
        .expect("transact");

        let kept = std::fs::read_to_string(path.with_extension("json.bad")).expect("kept file");
        assert_eq!(kept, r#"{"money": 777,"#);
    }

    #[test]
    fn an_exported_bundle_has_no_keys_and_importing_it_keeps_only_those_of_unchanged_servers() {
        let _engine = Engine::start();
        let mut cx = ModuleCx::default();
        transact(|stores| {
            let settings = &mut stores.settings;
            settings.llm.api_key = "sk-llm".to_owned();
            settings.translator_llm.api_key = "sk-translator".to_owned();
            settings.stt.base_url = "https://stt.example".to_owned();
            settings.stt.api_key = "sk-stt".to_owned();
            settings.tts.api_key = "sk-tts".to_owned();
            settings.tts.qwen_api_key = "sk-qwen".to_owned();
            Ok(())
        })
        .expect("seed keys");
        let before = global::<Settings>().with(Clone::clone);

        let json = RyzaCore::save_bundle_json(&mut cx).expect("export");
        assert!(!json.contains("sk-"), "{json}");

        RyzaCore::load_bundle_json(json.clone(), &mut cx).expect("import");
        assert_eq!(global::<Settings>().with(Clone::clone), before);

        let mut moved = RyzaSaveBundle::from_json_string(&json).expect("parse");
        moved.current.settings.stt.base_url = "https://other.example".to_owned();
        moved.current.settings.translator_llm.base_url = "https://other.example".to_owned();
        RyzaCore::load_bundle_json(moved.to_json_string().expect("json"), &mut cx).expect("import");
        let after = global::<Settings>().with(Clone::clone);
        assert_eq!(after.stt.api_key, "");
        assert_eq!(after.translator_llm.api_key, "");
        assert_eq!(
            after.llm.api_key, "",
            "the translator would fall back to it"
        );
        assert_eq!(after.tts.api_key, "sk-tts");
    }

    #[test]
    fn a_bundle_import_replaces_the_saves_on_disk_and_other_json_is_refused() {
        let engine = Engine::start();
        let mut cx = ModuleCx::default();
        let mut snapshot = SaveSnapshot::default();
        snapshot.game.money = 4_321;
        let json = RyzaSaveBundle::new(snapshot, 1)
            .to_json_string()
            .expect("bundle");

        RyzaCore::load_bundle_json(json, &mut cx).expect("import");
        let saved: GameState = store().load("game").expect("load").expect("game.json");
        assert_eq!(saved.money, 4_321);

        let disk = engine.disk();
        for other in ["{}", r#"{"schema_version":1}"#, r#"{"game":{"money":5}}"#] {
            assert!(
                RyzaCore::load_bundle_json(other.to_owned(), &mut cx).is_err(),
                "{other}"
            );
        }
        assert_eq!(engine.disk(), disk, "a refused import writes nothing");
        assert_eq!(global::<GameState>().with(|game| game.money), 4_321);
    }

    #[test]
    fn save_bundle_to_file_writes_atomically_without_keys_and_rejects_relative_paths() {
        let engine = Engine::start();
        let mut cx = ModuleCx::default();
        assert!(RyzaCore::save_bundle_to_file("relative.json".to_owned(), &mut cx).is_err());

        transact(|stores| {
            stores.settings.llm.api_key = "sk-secret".to_owned();
            stores.game.money = 987;
            Ok(())
        })
        .expect("seed state");

        let out = engine.dir.path().join("exports").join("backup.json");
        RyzaCore::save_bundle_to_file(out.to_string_lossy().into_owned(), &mut cx)
            .expect("export to file");

        let json = std::fs::read_to_string(&out).expect("read exported bundle");
        assert!(!json.contains("sk-secret"));
        let bundle = RyzaSaveBundle::from_json_string(&json).expect("parse exported bundle");
        assert_eq!(bundle.current.game.money, 987);
    }

    /// A cache holding clips `chat`, `slot` and `unused`, and a session whose
    /// history and first save slot refer to the first two.
    fn voice_fixture(dir: &std::path::Path) -> (JsonStore, VoiceCache) {
        let store = JsonStore::new(dir.join("state"));
        let entry = |clip: &str| serde_json::json!({"role": "assistant", "voiceClips": [clip]});
        let session = serde_json::json!({
            "history": [entry("chat")],
            "slots": [{"at": 1, "history": [entry("slot")]}, null, null],
        });
        store.save("session", &session).expect("session");
        let cache = VoiceCache::new(dir.join("tts-cache"));
        std::fs::create_dir_all(cache.dir()).expect("cache dir");
        for clip in ["chat", "slot", "unused"] {
            std::fs::write(cache.path_for_digest(clip), b"audio").expect("clip");
        }
        (store, cache)
    }

    #[test]
    fn pruning_keeps_the_clips_of_the_chat_and_the_save_slots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (store, cache) = voice_fixture(dir.path());
        assert_eq!(prune_voice_cache(&store, &cache), Ok(1));
        assert!(cache.contains_digest("chat"));
        assert!(cache.contains_digest("slot"));
        assert!(!cache.contains_digest("unused"));
    }

    #[test]
    fn pruning_deletes_nothing_when_the_session_is_missing_unreadable_or_set_aside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (store, cache) = voice_fixture(dir.path());
        let session = store.dir().join("session.json");
        let bad = store.dir().join("session.json.bad");

        std::fs::copy(&session, &bad).expect("set aside");
        assert_eq!(prune_voice_cache(&store, &cache), Ok(0));
        std::fs::remove_file(&bad).expect("remove");

        std::fs::write(&session, b"{ torn").expect("corrupt");
        assert!(prune_voice_cache(&store, &cache).is_err());

        std::fs::remove_file(&session).expect("remove");
        assert_eq!(prune_voice_cache(&store, &cache), Ok(0));
        assert_eq!(cache.stats().expect("stats").entry_count, 3);
    }
}
