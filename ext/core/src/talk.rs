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
//! - [`RyzaTalk::speak_reply`] prepares, synthesizes, and plays the finished
//!   reply as one clip on the Voice bus so the TTS model controls inter-sentence
//!   pauses and prosody naturally.
//!
//! The pure parts ([`build_chat_request`], [`apply_state_delta`],
//! [`record_turn`], [`run_reply_speech`]) take plain stores and trait objects so
//! they are unit-testable without an engine, audio device, or network.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use shared::{Attitude, Emotion, StageId, TimeOfDay};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::SaveSnapshot;
use crate::ai::llm::{ChatMessage, JsChatRequest, shared_runtime, start_turn_inner};
use crate::ai::parsers::StateDelta;
use crate::ai::prompt::{PromptContext, ScreenTags, compile_system_prompt};
use crate::ai::providers::ProviderKind;
use crate::audio::decoder::decode_bytes;
use crate::audio::mixer::{Clip, PlaybackFx, VoiceSink, mixer_control};
use crate::nsh_exports::{
    MemorySnapshot, NsfwSnapshot, QuestSnapshot, SessionSnapshot, ensure_initialized, now_ms,
    publish_derived, republish_session, snapshot_all, store, sync_quests,
};
use crate::state::config::Settings;
use crate::state::game::GameState;
use crate::state::memory::{MemoryCard, MemoryState, Role, fallback_summary};
use crate::state::misc::NsfwState;
use crate::state::quests::QuestState;
use crate::state::session::{HistoryEntry, SessionState};
use crate::state::world::{WorldData, flow_hour, llm_drives_clock};
use crate::tts::cache::VoiceCache;
use crate::tts::prepare::{ContextTurn, LinePreparer, MAX_CONTEXT_TURNS, SpeechLinePreparer};
use crate::tts::{HttpTtsBackend, SpeechSynth};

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
    /// The turn id (links speech clips to the reply entry).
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

// --- Sentence speech --------------------------------------------------------

/// Voice output for synthesized sentences: decoded at `sample_rate`, shaped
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
    pub tts: crate::state::config::TtsConfig,
    /// Speech language code.
    pub lang: String,
    /// Conversation mode.
    pub mode: String,
}

/// Tells a speech request how it went: the clip's playback duration in
/// milliseconds once audio starts, or [`TalkError::VoiceFailed`]. Dropped
/// without a message when cancelled or nothing is left to say.
type SpeechStarted = tokio::sync::oneshot::Sender<Result<u32, TalkError>>;

/// Reports a failed speech request to its waiting caller.
fn speech_failed(on_start: Option<SpeechStarted>) {
    if let Some(tx) = on_start {
        let _ = tx.send(Err(TalkError::VoiceFailed));
    }
}

/// Decodes `audio` and starts it on the Voice bus; returns its playback
/// duration, or `None` when it cannot play.
fn start_audio(
    audio: &[u8],
    output: &SpeechOutput,
    on_start: Option<SpeechStarted>,
) -> Option<Duration> {
    let clip = match decode_bytes(audio, None, output.sample_rate) {
        Ok(decoded) => Clip::new(decoded).with_fx(output.fx),
        Err(error) => {
            crate::diag::log_error(
                "tts",
                "synthesized sentence failed to decode",
                &error.to_string(),
            );
            speech_failed(on_start);
            return None;
        }
    };
    let duration_ms = clip.playback_duration_ms();
    if let Err(error) = output.sink.play_voice(clip) {
        tracing::warn!(%error, "voice bus rejected sentence");
        speech_failed(on_start);
        return None;
    }
    if let Some(tx) = on_start {
        let _ = tx.send(Ok(u32::try_from(duration_ms).unwrap_or(u32::MAX)));
    }
    Some(Duration::from_millis(duration_ms))
}

/// Waits until the clip of length `wait` has played; `false` when cancelled.
async fn clip_played(wait: Duration, output: &SpeechOutput, cancel: &CancellationToken) -> bool {
    let completed = tokio::select! {
        () = cancel.cancelled() => false,
        () = tokio::time::sleep(wait) => true,
    };
    if !completed {
        return false;
    }
    // The audio callback drains the Voice bus asynchronously; wait briefly
    // until it finishes the tail of this clip so the next sentence never cuts
    // off the end of this one (capped so test sinks that stay `speaking`
    // cannot hang).
    const TAIL_POLL: Duration = Duration::from_millis(15);
    const MAX_TAIL_POLLS: usize = 16; // ~240 ms ceiling
    for _ in 0..MAX_TAIL_POLLS {
        if !output.sink.is_voice_speaking() {
            break;
        }
        tokio::select! {
            () = cancel.cancelled() => return false,
            () = tokio::time::sleep(TAIL_POLL) => {}
        }
    }
    true
}

/// How to replay one assistant history entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReplayPlan {
    /// Play the exact recorded cache digests in order.
    Clips(Vec<String>),
    /// Re-prepare and re-synthesize the full reply as one clip.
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
/// else falls back to re-speaking the entry as one whole-reply clip.
pub(crate) fn replay_plan(entry: &HistoryEntry, has_clip: impl Fn(&str) -> bool) -> ReplayPlan {
    if !entry.voice_clips.is_empty() && entry.voice_clips.iter().all(|d| has_clip(d)) {
        ReplayPlan::Clips(entry.voice_clips.clone())
    } else {
        ReplayPlan::Speak
    }
}

/// Plays cached clips in order on the Voice bus; stops on cancel. Returns the
/// digests played.
pub async fn play_cached_clips(
    cache: Arc<VoiceCache>,
    digests: Vec<String>,
    output: SpeechOutput,
    cancel: CancellationToken,
) -> Vec<String> {
    let mut played = Vec::new();
    for digest in digests {
        if cancel.is_cancelled() {
            break;
        }
        let audio = match cache.get_digest(&digest) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(error) => {
                crate::diag::log_error("tts", "failed to read cached clip", &error.to_string());
                continue;
            }
        };
        let Some(wait) = start_audio(&audio, &output, None) else {
            continue;
        };
        played.push(digest);
        if !clip_played(wait, &output, &cancel).await {
            break;
        }
    }
    played
}

/// Prepares and synthesizes one full reply and starts it on the Voice bus,
/// returning its cache digest once it plays, not when it ends, so the reply is
/// replayable at once (or `None` when cancelled, blank, or failed). `on_start` hears the moment playback starts on the Voice bus,
/// or that the line failed.
///
/// `cancel` stops preparation or synthesis; the caller silences
/// the Voice bus synchronously through the active speech sink before
/// cancelling so a cancelled task cannot silence a newer replay.
#[expect(
    clippy::too_many_arguments,
    reason = "pure testable entry point taking explicit dependencies"
)]
pub async fn run_reply_speech(
    synth: SpeechSynth,
    settings: SpeechSettings,
    text: String,
    emotion: Option<String>,
    output: SpeechOutput,
    cancel: CancellationToken,
    preparer: Arc<dyn LinePreparer>,
    on_start: Option<SpeechStarted>,
) -> Option<String> {
    if cancel.is_cancelled() {
        return None;
    }
    let prepared = tokio::select! {
        biased;
        () = cancel.cancelled() => return None,
        line = preparer.prepare(&text, emotion.as_deref().unwrap_or_default()) => line,
    };
    let Some(prepared) = prepared else {
        speech_failed(on_start);
        return None;
    };
    if prepared.text.trim().is_empty() {
        return None;
    }
    let emotion = Some(prepared.emotion.as_str()).filter(|emotion| !emotion.is_empty());
    let clip = match tokio::select! {
        biased;
        () = cancel.cancelled() => return None,
        result = synth.synthesize(&settings.tts, &prepared.text, &settings.lang, &settings.mode, emotion) => result,
    } {
        Ok(clip) => clip,
        Err(error) => {
            crate::diag::log_error("tts", "reply synthesis failed", &error.to_string());
            speech_failed(on_start);
            return None;
        }
    };
    if cancel.is_cancelled() {
        return None;
    }
    if start_audio(&clip.audio, &output, on_start).is_some() {
        return Some(clip.digest);
    }
    if let Some(cache) = synth.cache()
        && let Err(error) = cache.remove_digest(&clip.digest)
    {
        // An unplayable clip left in the cache would fail every retry.
        tracing::warn!(%error, "failed to drop an unplayable clip");
    }
    None
}

/// The speech task currently playing on the Voice bus.
struct ActiveSpeech {
    cancel: CancellationToken,
    sink: Arc<dyn VoiceSink>,
}

static ACTIVE_SPEECH: Mutex<Option<ActiveSpeech>> = Mutex::new(None);

fn lock_speech() -> std::sync::MutexGuard<'static, Option<ActiveSpeech>> {
    match ACTIVE_SPEECH.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Stops and cancels the active speech task (if any), silencing the
/// Voice bus synchronously before cancelling the token.
fn stop_speech_slot(slot: &Mutex<Option<ActiveSpeech>>) {
    let active = match slot.lock() {
        Ok(mut guard) => guard.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    if let Some(active) = active {
        active.sink.stop_voice();
        active.cancel.cancel();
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
/// clips `run_speech` played, regardless of which finishes first.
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

/// Which reply a speech request speaks, and so where its clip is stored.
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

/// Starts preparing, synthesizing, and playing `text`, Ryza's reply to
/// `player_text`, on the Voice bus for `owner` (cancelling any previous
/// speech); `fresh` skips the cached translation. Returns a oneshot receiver
/// for the outcome (see [`SpeechStarted`]), or `None` when voice is off, `text` is blank, or no
/// output/runtime is available.
fn start_reply_speech(
    owner: SpeechOwner,
    player_text: &str,
    context: Vec<ContextTurn>,
    text: String,
    emotion: Option<&str>,
    fresh: bool,
) -> Option<tokio::sync::oneshot::Receiver<Result<u32, TalkError>>> {
    let settings = global::<Settings>().with(Clone::clone);
    if !settings.app.voice || text.trim().is_empty() {
        return None;
    }
    let mut active = lock_speech();
    if let Some(previous) = active.take() {
        previous.sink.stop_voice();
        previous.cancel.cancel();
    }
    let (Some(runtime), Some(synth), Some(output)) = (
        shared_runtime(),
        speech_synth(),
        voice_output(&settings.state.mode),
    ) else {
        return None;
    };
    let cancel = CancellationToken::new();
    let sink = Arc::clone(&output.sink);
    let reply = reply_lang(&settings);
    let lang = speech_lang(&settings);
    let preparer: Arc<dyn LinePreparer> = Arc::new(
        SpeechLinePreparer::from_settings(&settings, &reply, &lang, player_text)
            .with_context(context)
            .with_fresh(fresh),
    );
    let speech = SpeechSettings {
        lang,
        mode: settings.state.mode.clone(),
        tts: settings.tts,
    };
    let run_cancel = cancel.clone();
    let emotion_owned = emotion.map(ToOwned::to_owned);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Option<String>>();
    runtime.spawn(async move {
        let clip = run_reply_speech(
            synth,
            speech,
            text,
            emotion_owned,
            output,
            run_cancel,
            preparer,
            Some(started_tx),
        )
        .await;
        let _ = done_tx.send(clip);
    });
    // nsh-core spawns detached tasks; dropping the handle does not cancel it.
    drop(spawn(async move {
        if let Ok(Some(digest)) = done_rx.await {
            speech_finished(&owner, vec![digest]);
        }
    }));
    *active = Some(ActiveSpeech { cancel, sink });
    Some(started_rx)
}

/// Speaks history entry `entry_id`: its recorded clips when all are cached,
/// else (or always when `fresh`) through the whole pipeline, storing the new
/// clip on the entry. `false` when nothing can speak.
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
    let emotion = Some(entry.emotion.as_str()).filter(|value| !value.is_empty());
    let Some(started_rx) = start_reply_speech(
        SpeechOwner::Entry(entry.id),
        &player_text,
        context,
        entry.text.trim().to_owned(),
        emotion,
        fresh,
    ) else {
        return Ok(false);
    };
    // A dropped sender means cancelled or nothing to say, not a failure.
    started_rx.await.unwrap_or(Ok(0)).map(|_| true)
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
    *lock_speech() = Some(ActiveSpeech {
        cancel: cancel.clone(),
        sink: Arc::clone(&output.sink),
    });
    runtime.spawn(async move {
        let _digests = play_cached_clips(cache, digests, output, cancel).await;
    });
    true
}

// --- NSH module ---------------------------------------------------------------

/// Chat-turn operations behind the talk view: start a turn, apply its `<state>` delta, record it in history, and speak its sentences.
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

    /// Speaks `text`, the finished reply of turn `turn_id` to the player's `user_text`, as one clip on the Voice bus. Resolves with the clip's playback duration in milliseconds the moment audio starts playing (so the typewriter can reveal in sync), or `0` when voice replies are off, `text` is blank, or speech was cancelled.
    ///
    /// # Errors
    ///
    /// Rejects with `voice-failed` when the line could not be translated,
    /// synthesized or played.
    pub async fn speak_reply(
        turn_id: String,
        user_text: String,
        text: String,
        emotion: String,
    ) -> Result<u32, String> {
        ensure_initialized();
        let context = global::<SessionState>()
            .with(|session| prior_turns(&session.history, MAX_CONTEXT_TURNS.saturating_sub(1)));
        let emotion = Some(emotion.as_str()).filter(|value| !value.is_empty());
        let owner = SpeechOwner::Turn(turn_id);
        let Some(started_rx) = start_reply_speech(owner, &user_text, context, text, emotion, false)
        else {
            return Ok(0);
        };
        let duration_ms = started_rx.await.unwrap_or(Ok(0))?;
        if duration_ms > 0 {
            log_first_audio();
        }
        Ok(duration_ms)
    }

    /// Replays Ryza's history entry `entry_id` with the clips recorded when it was first spoken; re-speaks and records it when they are gone. Resolves `false` when voice replies are off, no audio output is available, or the entry is not one of Ryza's lines.
    ///
    /// # Errors
    ///
    /// Rejects with `voice-failed` when a re-spoken line could not be
    /// translated, synthesized or played.
    pub async fn replay_entry(entry_id: String) -> Result<bool, String> {
        ensure_initialized();
        Ok(speak_entry(&entry_id, false).await?)
    }

    /// Speaks Ryza's history entry `entry_id` again from the start: a new translation, then synthesis (audio already made for the very same line is reused). The new clip replaces the recorded one; a failure keeps it. Resolves once playback starts or the speech is cancelled, or with `false` when voice replies are off, no audio output is available, or the entry is not one of Ryza's lines.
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
