//! Talk-turn bridge for the TSX `TalkLoop` (`src/loop/talk-loop.ts`).
//!
//! The streaming transport lives in [`crate::ai::llm`]; this module owns
//! what surrounds one chat turn on the Rust side so that TSX never sees
//! provider secrets and never patches state JSON by hand:
//!
//! - [`RyzaTalk::begin_turn`] checks stamina/credentials, compiles the
//!   system prompt from the live stores and starts the LLM stream.
//! - [`RyzaTalk::apply_state`] applies a validated `<state>` delta to the
//!   game/quest/settings/nsfw stores, persists them and republishes their
//!   `Signal<T>` snapshots.
//! - [`RyzaTalk::finish_turn`] records the exchange in session history and
//!   working memory, spends the turn's stamina and advances `talk` quests
//!   (`legacy/src/lib/talk-loop.svelte.ts`, `TalkLoopController.say`).
//! - [`RyzaTalk::begin_speech`] speaks the reply while it is still streaming:
//!   [`run_speech_session`] prepares, synthesizes and queues its beats, and
//!   [`RyzaTalk::on_speech_event`] tells the loop when each one starts. An
//!   engine that cannot continue its own audio gets the whole reply as one
//!   beat, so its model controls every pause itself.
//!
//! The pure parts ([`build_chat_request`], [`apply_state_delta`],
//! [`record_turn`], [`run_speech_session`]) take plain stores and trait objects
//! so they are unit-testable without an engine, audio device, or network.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesOrdered, StreamExt};
use nsh_core::prelude::*;
use shared::{Attitude, Emotion, StageId, TimeOfDay};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::SaveSnapshot;
use crate::ai::llm::{ChatMessage, JsChatRequest, shared_runtime, start_turn_inner};
use crate::ai::parsers::StateDelta;
use crate::ai::prompt::{PromptContext, ScreenTags, compile_system_prompt};
use crate::ai::providers::ProviderKind;
use crate::audio::decoder::{decode_bytes, shape_beat};
use crate::audio::mixer::{AudioMixerResult, Clip, PlaybackFx, VoiceSink, mixer_control};
use crate::nsh_exports::{
    MemorySnapshot, NsfwSnapshot, QuestSnapshot, SessionSnapshot, ensure_initialized, now_ms,
    publish_derived, republish_session, snapshot_all, store, sync_quests,
};
use crate::state::config::{Settings, TtsConfig};
use crate::state::game::GameState;
use crate::state::memory::{MemoryCard, MemoryState, Role, fallback_summary};
use crate::state::misc::NsfwState;
use crate::state::quests::QuestState;
use crate::state::session::{HistoryEntry, SessionState};
use crate::state::world::{WorldData, flow_hour, llm_drives_clock};
use crate::tts::cache::VoiceCache;
use crate::tts::chunker::{BeatMode, ProsodicChunker, SpeechBeat, chunk_text};
use crate::tts::prepare::{
    BeatPrior, ContextTurn, LinePreparer, MAX_CONTEXT_TURNS, PreparedLine, SpeechLinePreparer,
    strip_actions,
};
use crate::tts::{ContinuationPrefix, HttpTtsBackend, SpeechSynth};

/// Why a turn could not start or a talk op failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TalkError {
    /// The user message is empty after trimming.
    #[error("message is empty")]
    EmptyText,
    /// The turn id is empty after trimming.
    #[error("turn id is empty")]
    EmptyTurnId,
    /// The configured provider needs an API key and none is set.
    #[error("no-key")]
    NoApiKey,
    /// Not enough stamina for the turn's cost.
    #[error("no-stamina")]
    NoStamina,
    /// The `<state>` payload had nothing valid to apply.
    #[error("invalid state delta")]
    InvalidState,
    /// The line could not be translated, synthesized or played.
    #[error("voice-failed")]
    VoiceFailed,
    /// A history entry id is unknown.
    #[error("unknown history entry {0:?}")]
    UnknownEntry(String),
    /// A store could not be written.
    #[error("storage: {0}")]
    Storage(String),
}

impl From<TalkError> for String {
    fn from(error: TalkError) -> Self {
        error.to_string()
    }
}

// --- Pure turn logic -------------------------------------------------------

/// The stores one chat turn reads and mutates.
#[derive(Debug, Clone, Default)]
pub struct TurnStores {
    /// Settings (stage/tod/mode, provider config, cheat flag).
    pub settings: Settings,
    /// Game progress and bags.
    pub game: GameState,
    /// Quest progress.
    pub quests: QuestState,
    /// Working memory.
    pub memory: MemoryState,
    /// Chat history.
    pub session: SessionState,
    /// Alternate-texture toggle.
    pub nsfw: NsfwState,
    /// Time of day the turn's prompt showed (not a store, never persisted):
    /// a reply repeating it is an echo, not a change.
    pub prompt_tod: Option<TimeOfDay>,
}

/// Which [`TurnStores`] members an op changed (each is persisted and
/// republished only when set).
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent dirty flag per persisted store, not a state machine"
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Changed {
    /// `config.json`.
    pub settings: bool,
    /// `game.json`.
    pub game: bool,
    /// `quests.json`.
    pub quests: bool,
    /// `memory.json`.
    pub memory: bool,
    /// `session.json`.
    pub session: bool,
    /// `nsfw.json`.
    pub nsfw: bool,
}

/// Stamina cost of one turn under the current mode/style/cheat settings.
#[must_use]
pub fn turn_cost(settings: &Settings) -> u32 {
    GameState::turn_cost(
        Some(settings.state.mode.as_str()),
        Some(settings.state.style.as_str()),
        settings.app.cheat,
    )
}

/// Builds the transport request for one turn from the live stores: the
/// compiled system prompt (with `emotion`/`attitude` as the live Line-1
/// screen tags), prompt history (working memory when enabled, else the last
/// `history_turns` exchanges of session history), and the provider settings.
/// Secrets stay inside this request on the Rust side.
///
/// # Errors
///
/// [`TalkError::EmptyTurnId`]/[`TalkError::EmptyText`] for blank input,
/// [`TalkError::NoApiKey`] when the detected provider needs a key and none
/// is configured, and [`TalkError::NoStamina`] when the turn is
/// unaffordable.
pub fn build_chat_request(
    snapshot: &SaveSnapshot,
    world: Option<&WorldData>,
    turn_id: &str,
    user_text: &str,
    emotion: &str,
    attitude: &str,
) -> Result<JsChatRequest, TalkError> {
    let turn_id = turn_id.trim();
    if turn_id.is_empty() {
        return Err(TalkError::EmptyTurnId);
    }
    let user_text = user_text.trim();
    if user_text.is_empty() {
        return Err(TalkError::EmptyText);
    }
    let settings = &snapshot.settings;
    let llm = &settings.llm;
    let kind = ProviderKind::detect(&llm.base_url, &llm.model);
    if kind.requires_api_key() && llm.api_key.trim().is_empty() {
        return Err(TalkError::NoApiKey);
    }
    let cost = turn_cost(settings);
    if !snapshot.game.can_act(cost, settings.app.cheat) {
        return Err(TalkError::NoStamina);
    }

    let mut ctx = PromptContext::from_snapshot(snapshot, user_text);
    let mut screen = ctx.screen.clone();
    screen.emotion = Emotion::parse(emotion);
    screen.attitude = Attitude::parse(attitude);
    ctx = ctx.with_screen(screen);
    if let Some(world) = world {
        ctx = ctx.with_world(world);
    }
    let system_prompt = compile_system_prompt(&ctx);
    let tag_line = ctx.screen.tag_line();

    let keep = usize::try_from(llm.history_turns.max(1)).unwrap_or(usize::MAX) * 2;
    let history: Vec<ChatMessage> = if settings.memory.enabled {
        let lines = snapshot.memory.to_chat_history(&tag_line);
        let skip = lines.len().saturating_sub(keep);
        lines
            .iter()
            .skip(skip)
            .map(|(role, content)| ChatMessage::new(role_name(*role), content))
            .collect()
    } else {
        let lines = &snapshot.session.history;
        let skip = lines.len().saturating_sub(keep);
        lines
            .iter()
            .skip(skip)
            .map(|entry| ChatMessage::new(&entry.role, &entry.text))
            .collect()
    };
    let history_json = if history.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&history).map_err(|error| TalkError::Storage(error.to_string()))?
    };

    Ok(JsChatRequest {
        turn_id: turn_id.to_owned(),
        provider: String::new(),
        base_url: llm.base_url.trim().to_owned(),
        api_key: llm.api_key.trim().to_owned(),
        model: llm.model.trim().to_owned(),
        system_prompt,
        user_text: user_text.to_owned(),
        history_json,
        temperature: llm.temperature,
        max_tokens: llm.max_tokens,
        reasoning: llm.reasoning.clone(),
    })
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

fn fallback_session_summary(cards: &[MemoryCard]) -> String {
    cards
        .iter()
        .map(|card| card.text.as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// What a `<state>` delta did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateOutcome {
    /// Applied-change tags (`exp+5`, `inventory_added:apple`, `quest`, `stage`, ...),
    /// shown by the chat as reward badges.
    pub applied: Vec<String>,
    /// Stores that changed.
    pub changed: Changed,
}

/// Applies one `<state>` JSON delta (as emitted on `state` stream events)
/// to `stores`.
///
/// Game fields go through [`GameState::apply_delta`], `quest` through
/// [`QuestState::apply_delta`], `dynamic_quest` through
/// [`QuestState::apply_dynamic`], `stage`/`tod`/`sleep` move the scene clock
/// in settings (in flow mode `time_advance`/`tod` also advance `game_hour`
/// and re-anchor the clock), and `nsfw` toggles the alternate texture when
/// opted in.
///
/// # Errors
///
/// [`TalkError::InvalidState`] when the payload does not parse or holds
/// nothing valid.
pub fn apply_state_delta(
    stores: &mut TurnStores,
    raw: &str,
    world: Option<&WorldData>,
    at_ms: i64,
) -> Result<StateOutcome, TalkError> {
    // Re-validate with the same parser that produced the event: the bridge
    // must not trust a payload just because it came through TSX.
    let mut delta =
        StateDelta::parse(raw, world, stores.game.sailed).ok_or(TalkError::InvalidState)?;
    // The clock may have ticked on since the prompt; an echo must not undo it.
    delta.tod = delta.tod.filter(|tod| Some(*tod) != stores.prompt_tod);
    let value = delta.to_json_value();
    let mut outcome = StateOutcome::default();
    let cheat = stores.settings.app.cheat;

    let game_tags = stores.game.apply_delta(&value, cheat, at_ms);
    if game_tags.iter().any(|tag| tag != "quest") {
        outcome.changed.game = true;
    }
    outcome
        .applied
        .extend(game_tags.into_iter().filter(|tag| tag != "quest"));

    if let Some(quest) = value.get("quest") {
        let before = (stores.quests.step, stores.quests.side);
        stores.quests.apply_delta(quest);
        if before != (stores.quests.step, stores.quests.side) {
            outcome.changed.quests = true;
            outcome.applied.push("quest".to_owned());
        }
    }
    if let Some(quest) = delta.dynamic_quest.take()
        && stores.quests.apply_dynamic(quest)
    {
        outcome.changed.quests = true;
        outcome.applied.push("quest".to_owned());
    }
    if let Some(stage) = delta.stage.as_deref().filter(|stage| !stage.is_empty())
        && stores.settings.state.stage != stage
    {
        stage.clone_into(&mut stores.settings.state.stage);
        outcome.changed.settings = true;
        outcome.applied.push("stage".to_owned());
    }
    if llm_drives_clock(&stores.settings.app.time_mode)
        && (delta.tod.is_some() || delta.time_advance.is_some())
    {
        let mut hour = flow_hour(
            stores.settings.state.game_hour,
            stores.settings.state.game_clock_at,
            at_ms,
            stores.settings.app.flow_speed,
        );
        if let Some(advance) = delta.time_advance {
            hour = (((hour + advance) % 24.0) + 24.0) % 24.0;
        } else if let Some(tod) = delta.tod
            && tod.code() != stores.settings.state.tod
        {
            hour = tod.start_hour();
        }
        stores.settings.state.game_hour = hour;
        stores.settings.state.game_clock_at = at_ms;
        outcome.changed.settings = true;
        let next = TimeOfDay::from_hour(hour);
        if stores.settings.state.tod != next.code() {
            next.code().clone_into(&mut stores.settings.state.tod);
            outcome.applied.push("tod".to_owned());
        } else if delta.time_advance.is_some() {
            outcome.applied.push("time".to_owned());
        }
    } else if let Some(tod) = delta.tod
        && stores.settings.state.tod != tod.code()
    {
        stores.settings.state.set_time_of_day(tod, at_ms);
        outcome.changed.settings = true;
        outcome.applied.push("tod".to_owned());
    }
    if delta.sleep == Some(true) {
        stores.game.refill();
        stores.settings.state.day = stores.settings.state.day.saturating_add(1);
        stores.settings.state.set_time_of_day(TimeOfDay::Mor, at_ms);
        outcome.changed.game = true;
        outcome.changed.settings = true;
        outcome.applied.push("sleep".to_owned());
    }
    if let Some(on) = delta.nsfw
        && stores.nsfw.enabled
        && stores.nsfw.active != on
    {
        stores.nsfw.apply(on);
        outcome.changed.nsfw = true;
        outcome.applied.push("nsfw".to_owned());
    }
    if outcome
        .applied
        .iter()
        .any(|tag| matches!(tag.as_str(), "stage" | "tod" | "sleep"))
    {
        crate::rpg::meet_guests(&stores.settings, &mut stores.game, world, at_ms);
        outcome.changed.game = true;
    }
    Ok(outcome)
}

/// One finished (or interrupted) exchange, as reported by TSX.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct JsTurnRecord {
    /// The turn id (links speech clips to the reply entry). Empty when the voice missed part of the reply, so that its clips do not become the recording.
    pub turn_id: String,
    /// The player's message.
    pub user_text: String,
    /// Ryza's full reply text (empty when the turn failed or was cancelled before any text).
    pub reply_text: String,
    /// Line-1 emotion tag of the reply (empty when none arrived).
    pub emotion: String,
    /// Line-1 attitude tag of the reply (empty when none arrived).
    pub attitude: String,
    /// The turn completed (`done`); `false` for `error`/`cancelled`, which keep only the player's line.
    pub completed: bool,
    /// A `<state>` delta of this turn already reported quest progress.
    pub quest_reported: bool,
}

/// Ids of the history entries [`record_turn`] appended.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
pub struct JsTurnIds {
    /// The player's entry id.
    pub user_id: String,
    /// Ryza's entry id (empty when the turn did not complete with text).
    pub reply_id: String,
}

/// Records one exchange: the player's line always; on a completed turn
/// also Ryza's reply, the working-memory pair when memory is enabled
/// (tagged with the reply's screen tags, rolled into session cards, with
/// excess sessions promoted into summary cards and both layers capped),
/// the stamina cost, and `talk` quest progress unless the turn's
/// `<state>` already reported quest progress.
pub fn record_turn(
    stores: &mut TurnStores,
    record: &JsTurnRecord,
    at_ms: i64,
) -> (JsTurnIds, Changed) {
    let mut changed = Changed::default();
    let mut ids = JsTurnIds::default();
    let user_text = record.user_text.trim();
    if !user_text.is_empty() {
        ids.user_id = stores.session.push_history("user", user_text, at_ms, "");
        changed.session = true;
    }
    let reply = record.reply_text.trim();
    if !record.completed || reply.is_empty() {
        return (ids, changed);
    }
    ids.reply_id = stores
        .session
        .push_history("assistant", reply, at_ms, &record.emotion);
    changed.session = true;

    let settings = &stores.settings;
    let tags = ScreenTags {
        emotion: Emotion::parse(&record.emotion),
        attitude: Attitude::parse(&record.attitude),
        stage: StageId::parse(&settings.state.stage),
        tod: TimeOfDay::parse(&settings.state.tod),
        nsfw: stores.nsfw.active,
        llm_drives_clock: settings.app.time_mode == "flow",
    };
    if settings.memory.enabled {
        let before = stores.memory.clone();
        let tag_line = tags.tag_line();
        stores
            .memory
            .ingest(user_text, reply, Some(tag_line.as_str()), at_ms);
        let memory_cfg = &settings.memory;
        stores
            .memory
            .maybe_roll_pending(fallback_summary, memory_cfg.turns_per_session, at_ms);
        stores.memory.maybe_promote_sessions(
            fallback_session_summary,
            memory_cfg.session_cap,
            at_ms,
        );
        stores
            .memory
            .enforce_caps(memory_cfg.session_cap, memory_cfg.summary_cap);
        changed.memory = stores.memory != before;
    }

    let cost = turn_cost(settings);
    let cheat = settings.app.cheat;
    if cost > 0 && !cheat {
        stores.game.spend(cost, cheat);
        changed.game = true;
    }
    if !record.quest_reported {
        // A no-op unless the current chain quest is a `talk` quest; the
        // legacy loop advanced it only when `<state>` did not report quests.
        stores.quests.progress_event("talk");
        stores.quests.progress_side("talk");
        changed.quests = true;
    }
    // Welcome missions count completed conversations.
    *stores
        .game
        .welcome_activity
        .entry("talk".to_owned())
        .or_insert(0) += 1;
    changed.game = true;
    (ids, changed)
}

// --- Engine-side store plumbing ---------------------------------------------

thread_local! {
    static PROMPT_TOD: Cell<Option<TimeOfDay>> = const { Cell::new(None) };
    /// When the current turn began, until its first audio is logged.
    static TURN_STARTED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Logs the time from `begin_turn` to the turn's first audio, once per turn.
fn log_first_audio() {
    if let Some(started) = TURN_STARTED.take() {
        crate::diag::log_timing("talk", "first-audio", started.elapsed());
    }
}

/// Copies the turn's stores out of the live signals.
fn live_stores() -> TurnStores {
    TurnStores {
        settings: global::<Settings>().with(Clone::clone),
        game: global::<GameState>().with(Clone::clone),
        quests: global::<QuestState>().with(Clone::clone),
        memory: global::<MemoryState>().with(Clone::clone),
        session: global::<SessionState>().with(Clone::clone),
        nsfw: global::<NsfwState>().with(|nsfw| *nsfw),
        prompt_tod: PROMPT_TOD.get(),
    }
}

/// Persists every changed store, then commits them to the live signals and
/// republishes their snapshots (plus the derived shell/game/config ones).
/// Every write happens before any signal changes, so a failed write leaves
/// the UI showing the last persisted state.
fn commit(mut stores: TurnStores, mut changed: Changed) -> Result<(), TalkError> {
    let quests_before = stores.quests.clone();
    sync_quests(&mut stores.quests, &stores.game, &stores.settings);
    changed.quests |= stores.quests != quests_before;
    let store = store();
    let save =
        |name: &str, ok: bool, write: &dyn Fn() -> Result<(), crate::storage::StorageError>| {
            if ok {
                write().map_err(|error| {
                    tracing::error!(store = name, %error, "talk state failed to persist");
                    TalkError::Storage(error.to_string())
                })
            } else {
                Ok(())
            }
        };
    save("config", changed.settings, &|| {
        store.save("config", &stores.settings)
    })?;
    save("game", changed.game, &|| store.save("game", &stores.game))?;
    save("quests", changed.quests, &|| {
        store.save("quests", &stores.quests)
    })?;
    save("memory", changed.memory, &|| {
        store.save("memory", &stores.memory)
    })?;
    save("session", changed.session, &|| {
        store.save("session", &stores.session)
    })?;
    save("nsfw", changed.nsfw, &|| store.save("nsfw", &stores.nsfw))?;

    let TurnStores {
        settings,
        game,
        quests,
        memory,
        session,
        nsfw,
        prompt_tod: _,
    } = stores;
    if changed.quests {
        global::<QuestSnapshot>().set(QuestSnapshot::from(&quests));
        global::<QuestState>().set(quests);
    }
    if changed.memory {
        global::<MemorySnapshot>().set(MemorySnapshot::from(&memory));
        global::<MemoryState>().set(memory);
    }
    if changed.session {
        global::<SessionSnapshot>().set(SessionSnapshot::from(&session));
        global::<SessionState>().set(session);
    }
    if changed.nsfw {
        global::<NsfwSnapshot>().set(NsfwSnapshot::from(&nsfw));
        global::<NsfwState>().set(nsfw);
    }
    if changed.game {
        global::<GameState>().set(game);
    }
    if changed.settings {
        global::<Settings>().set(settings);
    }
    if changed.game || changed.quests || changed.settings || changed.nsfw {
        publish_derived();
    }
    Ok(())
}

/// World hierarchy + NPC placement for prompt scoping and stage validation,
/// read once; `None` when the assets are not on disk (tests, CI).
pub(crate) fn world_data() -> Option<&'static WorldData> {
    static WORLD: OnceLock<Option<WorldData>> = OnceLock::new();
    WORLD
        .get_or_init(|| {
            let store = shared::default_asset_store();
            let hierarchy_bytes = store.read("_index/world_hierarchy.json").ok()?;
            let hierarchy = String::from_utf8(hierarchy_bytes).ok()?;
            let placement = store
                .read("_index/npc_placement.json")
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .unwrap_or_else(|| r#"{"npcs":[]}"#.to_owned());
            WorldData::from_json(&hierarchy, &placement).ok()
        })
        .as_ref()
}

// --- Speech -----------------------------------------------------------------

/// Voice output for synthesized beats: decoded at `sample_rate`, shaped
/// by `fx`, sent to `sink`.
#[derive(Clone)]
pub struct SpeechOutput {
    /// Voice-bus sink (the mixer in the app, a recorder in tests).
    pub sink: Arc<dyn VoiceSink>,
    /// Decode target rate (the mixer's output rate).
    pub sample_rate: u32,
    /// Mode playback modifiers.
    pub fx: PlaybackFx,
}

/// Settings snapshot one turn's speech synthesizes with.
#[derive(Debug, Clone)]
pub struct SpeechSettings {
    /// TTS provider settings.
    pub tts: TtsConfig,
    /// Speech language code.
    pub lang: String,
    /// Conversation mode.
    pub mode: String,
}

/// Makes "queue a clip unless cancelled" and "cancel, then silence" exclude
/// each other, so a clip of a stopped session never reaches the Voice bus.
static VOICE_GATE: Mutex<()> = Mutex::new(());

fn lock_voice_gate() -> MutexGuard<'static, ()> {
    VOICE_GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Queues `clip` on the Voice bus and returns the id it was queued under, or
/// `None` when `cancel` already fired.
fn queue_clip(
    sink: &dyn VoiceSink,
    cancel: &CancellationToken,
    clip: Clip,
) -> AudioMixerResult<Option<u64>> {
    static NEXT_CLIP_ID: AtomicU64 = AtomicU64::new(1);
    let _gate = lock_voice_gate();
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let id = NEXT_CLIP_ID.fetch_add(1, Ordering::Relaxed);
    sink.queue_voice(id, clip)?;
    Ok(Some(id))
}

/// Decodes `audio`, the clip at `position` among a reply's spoken clips, with
/// the pause that belongs before it. Live speech and replays share this, so
/// both sound the same.
fn decode_beat(audio: &[u8], position: usize, output: &SpeechOutput) -> Result<Clip, String> {
    let mut decoded =
        decode_bytes(audio, None, output.sample_rate).map_err(|error| error.to_string())?;
    shape_beat(&mut decoded, u32::try_from(position).unwrap_or(u32::MAX));
    Ok(Clip::new(decoded).with_fx(output.fx))
}

/// What a speech session reports, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechSessionEvent {
    /// Beat `index` began to play, or was reached when it has nothing to say
    /// (`duration_ms` is then `0`).
    BeatStarted {
        /// Position of the beat in the reply, from 0.
        index: u32,
        /// The beat's exact slice of the reply.
        text: String,
        /// Playback duration of its clip.
        duration_ms: u32,
    },
    /// Every beat was synthesized and queued: the reply's cache digests in
    /// order. Sent while the reply may still be playing, and never for an
    /// incomplete one.
    ClipsReady(Vec<String>),
    /// No more beats will come: all started, or the session was cancelled.
    Done,
    /// A beat could not be prepared, synthesized or played.
    Failed(String),
}

/// Everything one reply is spoken with.
#[derive(Clone)]
pub struct SpeechSession {
    /// Synthesizer and clip cache.
    pub synth: SpeechSynth,
    /// Settings snapshot.
    pub settings: SpeechSettings,
    /// The avatar's emotion tag, a hint for the first beat.
    pub emotion: String,
    /// Voice output.
    pub output: SpeechOutput,
    /// Ends the session. The caller silences the Voice bus itself.
    pub cancel: CancellationToken,
    /// Translates or enriches each beat.
    pub preparer: Arc<dyn LinePreparer>,
}

/// How long a beat waits to learn how the ones before it were translated. A
/// quick translator answers in time; behind one that thinks for 10-25 s the
/// voice would run out of speech and fall silent mid-reply.
const PRIOR_WAIT: Duration = Duration::from_millis(1_500);

/// The reply as prepared so far.
#[derive(Debug, Clone, Default)]
struct Said {
    /// Spoken beats prepared, in order.
    beats: usize,
    /// The first one's feeling, kept for the whole reply.
    emotion: Option<String>,
    prepared: String,
}

impl Said {
    /// Adds the next beat's `line` and gives it the reply's feeling.
    fn add(&mut self, line: &mut PreparedLine) {
        let emotion = self.emotion.get_or_insert_with(|| line.emotion.clone());
        line.emotion.clone_from(emotion);
        if !self.prepared.is_empty() {
            self.prepared.push(' ');
        }
        self.prepared.push_str(&line.text);
        self.beats += 1;
    }
}

/// A beat with what to synthesize for it, or `None` when it stays silent.
struct PreparedBeat {
    beat: SpeechBeat,
    line: Option<PreparedLine>,
}

/// A beat with its queued clip's id and duration, or `None` when silent.
struct QueuedBeat {
    beat: SpeechBeat,
    clip: Option<(u64, u32)>,
}

/// The previous spoken beat, which the next one continues.
struct SpokenBeat {
    path: PathBuf,
    text: String,
    digest: String,
}

/// Sends a session's one terminal event as it goes, whichever way it ends:
/// finished, failed, cancelled or panicked. The turn waits for it.
struct TerminalEvent<'a, F: Fn(SpeechSessionEvent)> {
    on_event: &'a F,
    failure: Option<String>,
}

impl<F: Fn(SpeechSessionEvent)> Drop for TerminalEvent<'_, F> {
    fn drop(&mut self) {
        (self.on_event)(match self.failure.take() {
            Some(message) => SpeechSessionEvent::Failed(message),
            None => SpeechSessionEvent::Done,
        });
    }
}

/// Speaks `beats` until their channel closes. Preparing, synthesizing and
/// playing overlap: the next beat is prepared while this one is synthesized,
/// and synthesized while this one plays.
///
/// A failed stage passes its error down in beat order, so earlier beats still
/// play and report first. The last event is always exactly one of
/// [`SpeechSessionEvent::Done`] and [`SpeechSessionEvent::Failed`].
pub async fn run_speech_session(
    session: SpeechSession,
    beats: mpsc::UnboundedReceiver<SpeechBeat>,
    on_event: impl Fn(SpeechSessionEvent) + Send + Sync,
) {
    let mut end = TerminalEvent {
        on_event: &on_event,
        failure: None,
    };
    let (prepared_tx, prepared_rx) = mpsc::unbounded_channel();
    let (queued_tx, queued_rx) = mpsc::unbounded_channel();
    let work = async {
        tokio::join!(
            session.prepare_beats(beats, prepared_tx),
            session.synthesize_beats(prepared_rx, queued_tx, &on_event),
        );
        std::future::pending::<()>().await;
    };
    // Only the last stage ends the session: after a failure the reply may
    // still be streaming in.
    tokio::select! {
        biased;
        () = session.cancel.cancelled() => {}
        outcome = session.report_beats(queued_rx, &on_event) => end.failure = outcome.err(),
        () = work => {}
    }
}

impl SpeechSession {
    /// Prepares the beats and passes them on in order, all with the first
    /// one's feeling. A beat waits only [`PRIOR_WAIT`] for the ones before it,
    /// so a slow translator works on them at the same time.
    async fn prepare_beats(
        &self,
        mut beats: mpsc::UnboundedReceiver<SpeechBeat>,
        out: mpsc::UnboundedSender<Result<PreparedBeat, String>>,
    ) {
        let said = watch::Sender::new(Said::default());
        let mut preparing = FuturesOrdered::new();
        let mut source_so_far = String::new();
        let mut spoken_beats = 0;
        let mut open = true;
        while open || !preparing.is_empty() {
            let (beat, prepared) = tokio::select! {
                beat = beats.recv(), if open => {
                    let Some(beat) = beat else {
                        open = false;
                        continue;
                    };
                    let spoken = strip_actions(&beat.raw_text);
                    // A tail like `😊` or the `.` after an action closes a reply
                    // that was already spoken: it is not worth a pause and a
                    // request.
                    let worth_saying = if spoken_beats > 0 {
                        spoken.contains(char::is_alphanumeric)
                    } else {
                        !spoken.is_empty()
                    };
                    let source = source_so_far.clone();
                    source_so_far.push_str(&beat.raw_text);
                    let position = worth_saying.then_some(spoken_beats);
                    spoken_beats += usize::from(worth_saying);
                    preparing.push_back(self.prepare_one(beat, position, source, said.subscribe()));
                    continue;
                }
                Some(done) = preparing.next() => done,
            };
            let line = match prepared {
                None => None,
                Some(None) => {
                    let _ = out.send(Err("the line could not be translated".to_owned()));
                    return;
                }
                Some(Some(mut line)) => {
                    said.send_modify(|said| said.add(&mut line));
                    Some(line).filter(|line| !line.text.trim().is_empty())
                }
            };
            if out.send(Ok(PreparedBeat { beat, line })).is_err() {
                return;
            }
        }
    }

    /// Prepares one beat, `position`th of the spoken ones. The outer `None`
    /// means it has nothing to say, the inner one that preparing it failed.
    async fn prepare_one(
        &self,
        beat: SpeechBeat,
        position: Option<usize>,
        source_so_far: String,
        mut said: watch::Receiver<Said>,
    ) -> (SpeechBeat, Option<Option<PreparedLine>>) {
        let Some(position) = position else {
            return (beat, None);
        };
        let known = said.wait_for(|said| said.beats == position);
        // Too slow is fine: the beat is then prepared from what is known.
        drop(tokio::time::timeout(PRIOR_WAIT, known).await);
        let Said {
            emotion, prepared, ..
        } = said.borrow().clone();
        let prior = (position > 0).then(|| BeatPrior {
            locked_emotion: emotion.as_deref().unwrap_or(&self.emotion),
            source_so_far: &source_so_far,
            prepared_so_far: &prepared,
        });
        let line = self
            .preparer
            .prepare_beat(beat.raw_text.trim(), &self.emotion, prior)
            .await;
        (beat, Some(line))
    }

    /// Synthesizes the beats one after another and queues each clip at once.
    /// Serial, so a local GPU is not shared between beats and each clip is on
    /// disk for the next beat to continue.
    async fn synthesize_beats(
        &self,
        mut prepared: mpsc::UnboundedReceiver<Result<PreparedBeat, String>>,
        out: mpsc::UnboundedSender<Result<QueuedBeat, String>>,
        on_event: &impl Fn(SpeechSessionEvent),
    ) {
        let mut digests = Vec::new();
        let mut previous: Option<SpokenBeat> = None;
        while let Some(next) = prepared.recv().await {
            let queued = match next {
                Ok(PreparedBeat { beat, line: None }) => Ok(QueuedBeat { beat, clip: None }),
                Ok(PreparedBeat {
                    beat,
                    line: Some(line),
                }) => match self
                    .queue_line(&line, digests.len(), previous.as_ref())
                    .await
                {
                    Ok(Some((clip, spoken))) => {
                        digests.push(spoken.digest.clone());
                        previous = Some(spoken);
                        Ok(QueuedBeat {
                            beat,
                            clip: Some(clip),
                        })
                    }
                    Ok(None) => return,
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            let failed = queued.is_err();
            if out.send(queued).is_err() || failed {
                return;
            }
        }
        // A cancelled session's input closes early: its digests are partial.
        if !digests.is_empty() && !self.cancel.is_cancelled() {
            on_event(SpeechSessionEvent::ClipsReady(digests));
        }
    }

    /// Synthesizes one line and queues it, returning its clip's id and
    /// duration. `None` when the session was cancelled meanwhile.
    async fn queue_line(
        &self,
        line: &PreparedLine,
        position: usize,
        previous: Option<&SpokenBeat>,
    ) -> Result<Option<((u64, u32), SpokenBeat)>, String> {
        let SpeechSettings { tts, lang, mode } = &self.settings;
        let emotion = Some(line.emotion.as_str()).filter(|emotion| !emotion.is_empty());
        let prefix = previous.map(|spoken| ContinuationPrefix {
            path: &spoken.path,
            text: &spoken.text,
            digest: &spoken.digest,
        });
        let clip = self
            .synth
            .synthesize_with_prefix(tts, &line.text, lang, mode, emotion, prefix)
            .await
            .map_err(|error| {
                crate::diag::log_error("tts", "reply synthesis failed", &error.to_string());
                error.to_string()
            })?;
        let decoded = decode_beat(&clip.audio, position, &self.output).inspect_err(|error| {
            crate::diag::log_error("tts", "synthesized beat failed to decode", error);
            if let Some(cache) = self.synth.cache()
                && let Err(error) = cache.remove_digest(&clip.digest)
            {
                // An unplayable clip left in the cache would fail every retry.
                tracing::warn!(%error, "failed to drop an unplayable clip");
            }
        })?;
        let duration_ms = u32::try_from(decoded.playback_duration_ms()).unwrap_or(u32::MAX);
        let id = queue_clip(self.output.sink.as_ref(), &self.cancel, decoded)
            .map_err(|error| error.to_string())?;
        let path = self
            .synth
            .cache()
            .map_or_else(PathBuf::new, |cache| cache.path_for_digest(&clip.digest));
        Ok(id.map(|id| {
            let spoken = SpokenBeat {
                path,
                text: clip.spoken_text,
                digest: clip.digest,
            };
            // `0` would mean a silent beat.
            ((id, duration_ms.max(1)), spoken)
        }))
    }

    /// Reports each beat the moment it plays.
    async fn report_beats(
        &self,
        mut queued: mpsc::UnboundedReceiver<Result<QueuedBeat, String>>,
        on_event: &impl Fn(SpeechSessionEvent),
    ) -> Result<(), String> {
        while let Some(next) = queued.recv().await {
            let QueuedBeat { beat, clip } = next?;
            let duration_ms = match clip {
                Some((id, duration_ms)) => {
                    let sink = &self.output.sink;
                    if !sink.wait_voice_started(id, &self.cancel).await {
                        return if self.cancel.is_cancelled() {
                            Ok(())
                        } else {
                            Err("the audio output was lost".to_owned())
                        };
                    }
                    duration_ms
                }
                None => 0,
            };
            on_event(SpeechSessionEvent::BeatStarted {
                index: beat.index,
                text: beat.raw_text,
                duration_ms,
            });
        }
        Ok(())
    }
}

/// Whether replies spoken with `tts` are split into beats: only when the
/// engine can continue its own audio.
fn beat_mode(synth: &SpeechSynth, tts: &TtsConfig) -> BeatMode {
    if synth.can_continue(tts) {
        BeatMode::Split
    } else {
        BeatMode::Whole
    }
}

/// How to replay one assistant history entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReplayPlan {
    /// Play the exact recorded cache digests in order.
    Clips(Vec<String>),
    /// Re-prepare and re-synthesize the full reply.
    Speak,
}

/// Collects up to `limit` turns from the end of `history`, returned oldest first.
pub(crate) fn prior_turns(history: &[HistoryEntry], limit: usize) -> Vec<ContextTurn> {
    let mut turns = Vec::new();
    let mut i = history.len();
    while i > 0 && turns.len() < limit {
        i -= 1;
        let entry = &history[i];
        match entry.role.as_str() {
            "assistant" => {
                let player = if i > 0 && history[i - 1].role == "user" {
                    i -= 1;
                    history[i].text.clone()
                } else {
                    String::new()
                };
                turns.push(ContextTurn {
                    player,
                    line: entry.text.clone(),
                });
            }
            "user" => turns.push(ContextTurn {
                player: entry.text.clone(),
                line: String::new(),
            }),
            _ => {}
        }
    }
    turns.reverse();
    turns
}

/// Ryza's history entry `id`, the player's line right before it (empty when
/// there is none), and up to `MAX_CONTEXT_TURNS - 1` earlier turns.
fn reply_with_prompt(
    history: &[HistoryEntry],
    id: &str,
) -> Option<(HistoryEntry, String, Vec<ContextTurn>)> {
    let index = history
        .iter()
        .position(|entry| entry.id == id && entry.role == "assistant")?;
    let (before_turn, player_text) = if index > 0 && history[index - 1].role == "user" {
        (&history[..index - 1], history[index - 1].text.clone())
    } else {
        (&history[..index], String::new())
    };
    let context = prior_turns(before_turn, MAX_CONTEXT_TURNS.saturating_sub(1));
    Some((history[index].clone(), player_text, context))
}

/// Chooses exact cached-clip replay when every recorded digest is present,
/// else falls back to re-speaking the entry.
pub(crate) fn replay_plan(entry: &HistoryEntry, has_clip: impl Fn(&str) -> bool) -> ReplayPlan {
    if !entry.voice_clips.is_empty() && entry.voice_clips.iter().all(|d| has_clip(d)) {
        ReplayPlan::Clips(entry.voice_clips.clone())
    } else {
        ReplayPlan::Speak
    }
}

/// Queues a reply's cached clips on the Voice bus, skipping unreadable ones.
/// Returns once all are queued; stops early on cancel.
pub async fn play_cached_clips(
    cache: Arc<VoiceCache>,
    digests: Vec<String>,
    output: SpeechOutput,
    cancel: CancellationToken,
) {
    let mut position = 0;
    for digest in digests {
        let clip = match cache.get_digest(&digest) {
            Ok(Some(audio)) => decode_beat(&audio, position, &output),
            Ok(None) => continue,
            Err(error) => Err(error.to_string()),
        };
        let clip = match clip {
            Ok(clip) => clip,
            Err(error) => {
                crate::diag::log_error("tts", "failed to read cached clip", &error);
                continue;
            }
        };
        match queue_clip(output.sink.as_ref(), &cancel, clip) {
            Ok(Some(_)) => position += 1,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "voice bus rejected a cached clip");
                return;
            }
        }
        // Let the first clip play while the next ones are decoded.
        tokio::task::yield_now().await;
    }
}

/// The open text input of a live turn's speech.
struct SpeechInput {
    chunker: ProsodicChunker,
    beats: mpsc::UnboundedSender<SpeechBeat>,
}

/// The speech currently playing on the Voice bus or being prepared for it.
struct ActiveSpeech {
    /// The live turn it speaks; `None` for a history entry.
    turn_id: Option<String>,
    /// Present until the reply's text is complete.
    input: Option<SpeechInput>,
    cancel: CancellationToken,
    sink: Arc<dyn VoiceSink>,
}

impl ActiveSpeech {
    /// Cancels the session and silences the Voice bus synchronously. The
    /// session itself never silences it, so it cannot cut off its successor.
    fn stop(&self) {
        let _gate = lock_voice_gate();
        self.cancel.cancel();
        self.sink.stop_voice();
    }
}

static ACTIVE_SPEECH: Mutex<Option<ActiveSpeech>> = Mutex::new(None);

fn lock_speech(slot: &Mutex<Option<ActiveSpeech>>) -> MutexGuard<'_, Option<ActiveSpeech>> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops and cancels the active speech (if any).
fn stop_speech_slot(slot: &Mutex<Option<ActiveSpeech>>) {
    if let Some(active) = lock_speech(slot).take() {
        active.stop();
    }
}

/// Adds streamed text to `turn_id`'s speech; ignored when that is not the
/// active speech or its text is already complete.
fn feed_speech(slot: &Mutex<Option<ActiveSpeech>>, turn_id: &str, text: &str) {
    if let Some(active) = lock_speech(slot).as_mut()
        && active.turn_id.as_deref() == Some(turn_id)
        && let Some(input) = &mut active.input
    {
        for beat in input.chunker.push(text) {
            let _ = input.beats.send(beat);
        }
    }
}

/// Completes the text of `turn_id`'s speech; ignored like [`feed_speech`].
fn finish_speech(slot: &Mutex<Option<ActiveSpeech>>, turn_id: &str) {
    if let Some(active) = lock_speech(slot).as_mut()
        && active.turn_id.as_deref() == Some(turn_id)
        && let Some(mut input) = active.input.take()
    {
        for beat in input.chunker.finish() {
            let _ = input.beats.send(beat);
        }
    }
}

/// Cancels the active speech task (if any) and silences the Voice bus.
fn stop_active_speech() {
    stop_speech_slot(&ACTIVE_SPEECH);
}

/// The Voice-bus output, opening the default device on first use.
fn voice_output(mode: &str) -> Option<SpeechOutput> {
    let control = mixer_control()?;
    let sample_rate = control.sample_rate();
    Some(SpeechOutput {
        sink: control,
        sample_rate,
        fx: PlaybackFx::for_mode(mode),
    })
}

/// Silences the talk speech pipeline (if any) before another Voice-bus clip
/// plays (a celebration line).
pub(crate) fn interrupt_speech() {
    stop_active_speech();
}

/// The shared synthesizer (HTTP backend + disk cache under the app data dir).
fn speech_synth() -> Option<SpeechSynth> {
    static SYNTH: OnceLock<Option<SpeechSynth>> = OnceLock::new();
    SYNTH
        .get_or_init(|| {
            let backend = Arc::new(HttpTtsBackend::new().ok()?);
            let mut synth = SpeechSynth::new(backend).with_assets(shared::default_asset_store());
            if let Some(dir) = nsh_core::data_dir() {
                synth = synth.with_cache(Arc::new(VoiceCache::new(dir.join("tts-cache"))));
            }
            Some(synth)
        })
        .clone()
}

/// Reply language: `llm.lang` if set and not `"auto"`, else `app.lang` if
/// non-empty, else `"ja"`.
pub(crate) fn reply_lang(settings: &Settings) -> String {
    let llm = settings.llm.lang.trim();
    if !llm.is_empty() && !llm.eq_ignore_ascii_case("auto") {
        return llm.to_owned();
    }
    let app = settings.app.lang.trim();
    if app.is_empty() {
        "ja".to_owned()
    } else {
        app.to_owned()
    }
}

/// Speech language: `tts.lang` if set and not `"auto"`, else [`reply_lang`].
pub(crate) fn speech_lang(settings: &Settings) -> String {
    let tts = settings.tts.lang.trim();
    if !tts.is_empty() && !tts.eq_ignore_ascii_case("auto") {
        return tts.to_owned();
    }
    reply_lang(settings)
}

/// Maximum unpaired turns kept on each side of [`VoiceLedger`].
pub(crate) const LEDGER_CAP: usize = 16;

/// Pairs a turn's recorded reply history id with the cache digests of the
/// clips its speech was synthesized to, regardless of which finishes first.
#[derive(Debug, Default)]
pub(crate) struct VoiceLedger {
    replies: VecDeque<(String, String)>,
    clips: VecDeque<(String, Vec<String>)>,
}

impl VoiceLedger {
    /// Pairs with clips already reported for `turn_id`, else remembers the reply.
    pub(crate) fn reply_recorded(
        &mut self,
        turn_id: &str,
        reply_id: &str,
    ) -> Option<(String, Vec<String>)> {
        if let Some(pos) = self.clips.iter().position(|(id, _)| id == turn_id) {
            let (_, clips) = self.clips.remove(pos)?;
            return Some((reply_id.to_owned(), clips));
        }
        if self.replies.len() >= LEDGER_CAP {
            self.replies.pop_front();
        }
        self.replies
            .push_back((turn_id.to_owned(), reply_id.to_owned()));
        None
    }

    /// Pairs with a reply already recorded for `turn_id`, else remembers the clips.
    pub(crate) fn clips_ready(
        &mut self,
        turn_id: &str,
        clips: Vec<String>,
    ) -> Option<(String, Vec<String>)> {
        if let Some(pos) = self.replies.iter().position(|(id, _)| id == turn_id) {
            let (_, reply_id) = self.replies.remove(pos)?;
            return Some((reply_id, clips));
        }
        if self.clips.len() >= LEDGER_CAP {
            self.clips.pop_front();
        }
        self.clips.push_back((turn_id.to_owned(), clips));
        None
    }
}

thread_local! {
    static VOICE_LEDGER: RefCell<VoiceLedger> = RefCell::new(VoiceLedger::default());
}

/// Writes `clips` onto history entry `reply_id` (persist + republish); logs on failure.
fn store_voice_clips(reply_id: &str, clips: Vec<String>) {
    match crate::nsh_exports::transact(|stores| {
        Ok(stores.session.attach_voice_clips(reply_id, clips))
    }) {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(reply_id, "failed to attach voice clips: unknown reply id");
        }
        Err(error) => {
            tracing::warn!(%error, reply_id, "failed to attach voice clips to history entry");
        }
    }
}

/// Which reply a speech session speaks, and so where its clips are stored.
#[derive(Clone)]
enum SpeechOwner {
    /// A live turn whose history entry may not be recorded yet.
    Turn(String),
    /// A recorded history entry.
    Entry(String),
}

fn speech_finished(owner: &SpeechOwner, clips: Vec<String>) {
    match owner {
        SpeechOwner::Turn(turn_id) => {
            if let Some((reply_id, clips)) =
                VOICE_LEDGER.with(|ledger| ledger.borrow_mut().clips_ready(turn_id, clips))
            {
                store_voice_clips(&reply_id, clips);
            }
        }
        SpeechOwner::Entry(entry_id) => store_voice_clips(entry_id, clips),
    }
}

/// One event of a speech session on the Voice bus.
///
/// `kind` discriminates: `beat_started` (a part of the reply began to play),
/// `speech_done` (no more beats will come: all started, or the speech was
/// stopped) and `speech_error`. Every session that `beginSpeech` accepted ends
/// with exactly one of the last two.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct JsSpeechEvent {
    /// Event discriminator (see the struct docs).
    pub kind: String,
    /// The live turn being spoken; empty for a history entry.
    pub turn_id: String,
    /// The history entry being replayed or regenerated; absent for a live turn.
    pub entry_id: Option<String>,
    /// Position of the beat in the reply, from 0 (`beat_started`).
    pub beat_index: u32,
    /// The beat's exact slice of the reply (`beat_started`).
    pub text: Option<String>,
    /// Playback duration in milliseconds, `0` for a beat with nothing to say (`beat_started`).
    pub duration_ms: u32,
    /// What went wrong (`speech_error`).
    pub error: Option<String>,
}

thread_local! {
    /// This engine's `on_speech_event` subscribers.
    static SPEECH_SUBSCRIBERS: RefCell<Vec<(u64, mpsc::UnboundedSender<JsSpeechEvent>)>> =
        const { RefCell::new(Vec::new()) };
}

fn broadcast_speech(event: &JsSpeechEvent) {
    SPEECH_SUBSCRIBERS.with_borrow(|subscribers| {
        for (_, tx) in subscribers {
            let _ = tx.send(event.clone());
        }
    });
}

/// Forwards a session's events to TSX and stores its clips, on the engine
/// thread. `on_start` hears whether an entry's first beat plays; it is dropped
/// unanswered when the speech was stopped or had nothing to say.
async fn forward_speech(
    owner: SpeechOwner,
    mut events: mpsc::UnboundedReceiver<SpeechSessionEvent>,
    on_start: oneshot::Sender<Result<(), TalkError>>,
) {
    let mut on_start = Some(on_start);
    while let Some(event) = events.recv().await {
        let mut js = match &owner {
            SpeechOwner::Turn(turn_id) => JsSpeechEvent {
                turn_id: turn_id.clone(),
                ..JsSpeechEvent::default()
            },
            SpeechOwner::Entry(entry_id) => JsSpeechEvent {
                entry_id: Some(entry_id.clone()),
                ..JsSpeechEvent::default()
            },
        };
        match event {
            SpeechSessionEvent::BeatStarted {
                index,
                text,
                duration_ms,
            } => {
                if let Some(on_start) = on_start.take() {
                    let _ = on_start.send(Ok(()));
                }
                if duration_ms > 0 && matches!(owner, SpeechOwner::Turn(_)) {
                    log_first_audio();
                }
                "beat_started".clone_into(&mut js.kind);
                js.beat_index = index;
                js.text = Some(text);
                js.duration_ms = duration_ms;
            }
            SpeechSessionEvent::ClipsReady(digests) => {
                speech_finished(&owner, digests);
                continue;
            }
            SpeechSessionEvent::Done => "speech_done".clone_into(&mut js.kind),
            SpeechSessionEvent::Failed(message) => {
                // The caller of a replay that never started hears it directly.
                if let Some(on_start) = on_start.take()
                    && matches!(owner, SpeechOwner::Entry(_))
                {
                    let _ = on_start.send(Err(TalkError::VoiceFailed));
                    continue;
                }
                "speech_error".clone_into(&mut js.kind);
                js.error = Some(message);
            }
        }
        broadcast_speech(&js);
    }
}

/// Opens a speech session on the Voice bus for `owner`, answering
/// `player_text` (cancelling any previous speech); `fresh` skips the cached
/// translation. `text` is the complete reply, or `None` when a live turn will
/// feed it with [`feed_speech`]. Returns a receiver for the start (see
/// [`forward_speech`]), or `None` when voice is off or no output/runtime is
/// available.
fn start_speech(
    owner: SpeechOwner,
    player_text: &str,
    context: Vec<ContextTurn>,
    text: Option<&str>,
    emotion: String,
    fresh: bool,
) -> Option<oneshot::Receiver<Result<(), TalkError>>> {
    let settings = global::<Settings>().with(Clone::clone);
    if !settings.app.voice {
        return None;
    }
    let mut active = lock_speech(&ACTIVE_SPEECH);
    if let Some(previous) = active.take() {
        previous.stop();
    }
    let (Some(runtime), Some(synth), Some(output)) = (
        shared_runtime(),
        speech_synth(),
        voice_output(&settings.state.mode),
    ) else {
        return None;
    };
    let reply = reply_lang(&settings);
    let lang = speech_lang(&settings);
    let preparer = SpeechLinePreparer::from_settings(&settings, &reply, &lang, player_text)
        .with_context(context)
        .with_fresh(fresh);
    let mode = beat_mode(&synth, &settings.tts);
    let cancel = CancellationToken::new();
    let sink = Arc::clone(&output.sink);
    let session = SpeechSession {
        synth,
        settings: SpeechSettings {
            lang,
            mode: settings.state.mode,
            tts: settings.tts,
        },
        emotion,
        output,
        cancel: cancel.clone(),
        preparer: Arc::new(preparer),
    };
    let (beats, beats_rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let (started_tx, started_rx) = oneshot::channel();
    runtime.spawn(run_speech_session(session, beats_rx, move |event| {
        let _ = events_tx.send(event);
    }));
    let turn_id = match &owner {
        SpeechOwner::Turn(turn_id) => Some(turn_id.clone()),
        SpeechOwner::Entry(_) => None,
    };
    // nsh-core spawns detached tasks; dropping the handle does not cancel it.
    drop(spawn(forward_speech(owner, events_rx, started_tx)));
    let input = match text {
        Some(text) => {
            for beat in chunk_text(text, mode) {
                let _ = beats.send(beat);
            }
            None
        }
        None => Some(SpeechInput {
            chunker: ProsodicChunker::new(mode),
            beats,
        }),
    };
    *active = Some(ActiveSpeech {
        turn_id,
        input,
        cancel,
        sink,
    });
    Some(started_rx)
}

/// Speaks history entry `entry_id`: its recorded clips when all are cached,
/// else (or always when `fresh`) through the whole pipeline, storing the new
/// clips on the entry. `false` when nothing can speak.
async fn speak_entry(entry_id: &str, fresh: bool) -> Result<bool, TalkError> {
    stop_active_speech();
    let Some((entry, player_text, context)) =
        global::<SessionState>().with(|session| reply_with_prompt(&session.history, entry_id))
    else {
        return Ok(false);
    };
    if !fresh
        && let Some(cache) = speech_synth().and_then(|synth| synth.cache().cloned())
        && let ReplayPlan::Clips(digests) = replay_plan(&entry, |d| cache.contains_digest(d))
    {
        return Ok(play_recorded(cache, digests));
    }
    if !fresh && !entry.voice_clips.is_empty() {
        // The clips were deleted behind the app's back: the UI still offers a replay.
        republish_session();
    }
    let text = entry.text.trim();
    if text.is_empty() {
        return Ok(false);
    }
    let Some(started_rx) = start_speech(
        SpeechOwner::Entry(entry.id),
        &player_text,
        context,
        Some(text),
        entry.emotion,
        fresh,
    ) else {
        return Ok(false);
    };
    // A dropped sender means cancelled or nothing to say, not a failure.
    started_rx.await.unwrap_or(Ok(())).map(|()| true)
}

/// Plays a reply's recorded clips; `false` when voice is off or unavailable.
fn play_recorded(cache: Arc<VoiceCache>, digests: Vec<String>) -> bool {
    let Some(mode) = global::<Settings>().with(|s| s.app.voice.then(|| s.state.mode.clone()))
    else {
        return false;
    };
    let (Some(runtime), Some(output)) = (shared_runtime(), voice_output(&mode)) else {
        return false;
    };
    let cancel = CancellationToken::new();
    *lock_speech(&ACTIVE_SPEECH) = Some(ActiveSpeech {
        turn_id: None,
        input: None,
        cancel: cancel.clone(),
        sink: Arc::clone(&output.sink),
    });
    runtime.spawn(play_cached_clips(cache, digests, output, cancel));
    true
}

// --- NSH module ---------------------------------------------------------------

/// Chat-turn operations behind the talk view: start a turn, apply its `<state>` delta, record it in history, and speak it.
#[module]
pub struct RyzaTalk;

#[module]
#[expect(
    clippy::needless_pass_by_value,
    reason = "NSH module exports take owned JS values"
)]
impl RyzaTalk {
    /// Starts the chat turn `turn_id` for `user_text` with the avatar's current Line-1 `emotion` and `attitude` tags, which feed the prompt's screen tags. Rust compiles the system prompt and history from the live stores and keeps the provider settings (API keys never reach TSX). The turn's events then arrive on `RyzaAi.onStream`. Resolves `true` once the stream started.
    ///
    /// # Errors
    ///
    /// Rejects with `no-key` when the provider needs an API key and none is
    /// configured, `no-stamina` when the turn is unaffordable, or a message
    /// for an empty turn id or message.
    pub fn begin_turn(
        turn_id: String,
        user_text: String,
        emotion: String,
        attitude: String,
        _cx: &mut ModuleCx,
    ) -> Result<bool, String> {
        ensure_initialized();
        let snapshot = snapshot_all();
        let request = build_chat_request(
            &snapshot,
            world_data(),
            &turn_id,
            &user_text,
            &emotion,
            &attitude,
        )?;
        PROMPT_TOD.set(Some(TimeOfDay::parse(&snapshot.settings.state.tod)));
        stop_active_speech();
        TURN_STARTED.set(Some(Instant::now()));
        Ok(start_turn_inner(request))
    }

    /// Applies a `<state>` JSON delta (a `state` event's `stateJson`) to the game, quest, scene and nsfw state, persists it, and republishes their signals. Resolves with the applied-change tags (`exp+5`, `inventory_added:apple`, `quest`, `stage`, ...).
    ///
    /// # Errors
    ///
    /// Rejects when the payload holds nothing valid or a store cannot be
    /// written (the live state is then unchanged).
    pub fn apply_state(state_json: String, _cx: &mut ModuleCx) -> Result<Vec<String>, String> {
        ensure_initialized();
        let mut stores = live_stores();
        let outcome = apply_state_delta(&mut stores, &state_json, world_data(), now_ms())?;
        commit(stores, outcome.changed)?;
        Ok(outcome.applied)
    }

    /// Records a finished turn: the player's line always; on a completed turn also Ryza's reply, the working-memory pair, the stamina cost, and `talk` quest progress. Persists and republishes the session, memory, game and quest signals. Resolves with the new history entry ids.
    ///
    /// # Errors
    ///
    /// Rejects when a store cannot be written (the live state is then
    /// unchanged).
    pub fn finish_turn(record: JsTurnRecord, _cx: &mut ModuleCx) -> Result<JsTurnIds, String> {
        ensure_initialized();
        let mut stores = live_stores();
        let (ids, changed) = record_turn(&mut stores, &record, now_ms());
        commit(stores, changed)?;
        if !record.turn_id.is_empty()
            && !ids.reply_id.is_empty()
            && let Some((reply, clips)) = VOICE_LEDGER.with(|ledger| {
                ledger
                    .borrow_mut()
                    .reply_recorded(&record.turn_id, &ids.reply_id)
            })
        {
            store_voice_clips(&reply, clips);
        }
        if !ids.reply_id.is_empty()
            && !global::<crate::state::misc::WelcomeState>()
                .with(|welcome| welcome.milestones.get("talk").copied().unwrap_or(false))
        {
            crate::nsh_exports::transact(|stores| {
                stores.welcome.mark_milestone("talk");
                Ok(())
            })?;
        }
        Ok(ids)
    }

    /// Flips the favorite mark of history entry `entry_id`, persists it, and resolves with the new mark.
    ///
    /// # Errors
    ///
    /// Rejects on an unknown id or when `session.json` cannot be written.
    pub fn toggle_favorite(entry_id: String, _cx: &mut ModuleCx) -> Result<bool, String> {
        ensure_initialized();
        let mut stores = live_stores();
        let favorite = stores
            .session
            .toggle_favorite(&entry_id)
            .ok_or_else(|| TalkError::UnknownEntry(entry_id.clone()))?;
        commit(
            stores,
            Changed {
                session: true,
                ..Changed::default()
            },
        )?;
        Ok(favorite)
    }

    /// Subscribes to the speech events of live turns, replays and regenerations. Returns the function that ends the subscription.
    pub fn on_speech_event(#[args(event)] cb: Callback<JsSpeechEvent>, _cx: &mut ModuleCx) -> Stop {
        static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let id = NEXT_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
        SPEECH_SUBSCRIBERS.with_borrow_mut(|subscribers| subscribers.push((id, tx)));
        // The handle lives in the `Stop` closure so that it can end the task,
        // as in `RyzaAi::on_stream`.
        let forwarder = std::rc::Rc::new(RefCell::new(Some(spawn(async move {
            while let Some(event) = rx.recv().await {
                cb.post(event);
            }
        }))));
        Stop::new(move || {
            SPEECH_SUBSCRIBERS
                .with_borrow_mut(|subscribers| subscribers.retain(|(other, _)| *other != id));
            if let Some(task) = forwarder.borrow_mut().take() {
                task.cancel();
            }
        })
    }

    /// Opens the speech of turn `turn_id`, Ryza's reply to the player's `user_text`, stopping any other speech. Feed it with `pushSpeechText`, then call `finishSpeechText`; its events arrive on `onSpeechEvent`. Resolves `false` when voice replies are off or no audio output is available: no event will come then.
    pub fn begin_speech(
        turn_id: String,
        user_text: String,
        emotion: String,
        _cx: &mut ModuleCx,
    ) -> bool {
        ensure_initialized();
        let context = global::<SessionState>()
            .with(|session| prior_turns(&session.history, MAX_CONTEXT_TURNS.saturating_sub(1)));
        let owner = SpeechOwner::Turn(turn_id);
        start_speech(owner, &user_text, context, None, emotion, false).is_some()
    }

    /// Adds the next chunk of the reply to turn `turn_id`'s speech. Ignored once that speech was finished or stopped.
    pub fn push_speech_text(turn_id: String, chunk: String) {
        feed_speech(&ACTIVE_SPEECH, &turn_id, &chunk);
    }

    /// Marks the reply of turn `turn_id` as complete, so that its last part is spoken. Safe to call again.
    pub fn finish_speech_text(turn_id: String) {
        finish_speech(&ACTIVE_SPEECH, &turn_id);
    }

    /// Replays Ryza's history entry `entry_id` with the clips recorded when it was first spoken; re-speaks and records it when they are gone (a failure after playback started arrives as a `speech_error` event). Resolves `false` when voice replies are off, no audio output is available, or the entry is not one of Ryza's lines.
    ///
    /// # Errors
    ///
    /// Rejects with `voice-failed` when a re-spoken line could not be
    /// translated, synthesized or played.
    pub async fn replay_entry(entry_id: String) -> Result<bool, String> {
        ensure_initialized();
        Ok(speak_entry(&entry_id, false).await?)
    }

    /// Speaks Ryza's history entry `entry_id` again from the start: a new translation, then synthesis (audio already made for the very same line is reused). The new clips replace the recorded ones; a failure keeps them. Resolves once playback starts or the speech is cancelled (a later failure arrives as a `speech_error` event), or with `false` when voice replies are off, no audio output is available, or the entry is not one of Ryza's lines.
    ///
    /// # Errors
    ///
    /// Rejects with `voice-failed` when the line could not be translated,
    /// synthesized or played.
    pub async fn regenerate_entry(entry_id: String) -> Result<bool, String> {
        ensure_initialized();
        Ok(speak_entry(&entry_id, true).await?)
    }

    /// Stops speech and silences the Voice bus (an aborted turn, a new message).
    pub fn stop_speech() {
        stop_active_speech();
    }
}

#[cfg(test)]
mod tests;
