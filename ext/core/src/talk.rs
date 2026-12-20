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
//! - [`RyzaTalk::speak_sentence`] synthesizes each sentence as soon as the
//!   parser emits it and plays it on the Voice bus in order, so audio
//!   overlaps the TSX typewriter instead of waiting for the full reply.
//!
//! The pure parts ([`build_chat_request`], [`apply_state_delta`],
//! [`record_turn`], [`run_speech`]) take plain stores and trait objects so
//! they are unit-testable without an engine, audio device, or network.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use nsh_core::prelude::*;
use shared::{Attitude, Emotion, StageId, TimeOfDay};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::SaveSnapshot;
use crate::ai::llm::{ChatMessage, JsChatRequest, shared_runtime, start_turn_inner};
use crate::ai::parsers::StateDelta;
use crate::ai::prompt::{PromptContext, ScreenTags, compile_system_prompt};
use crate::ai::providers::ProviderKind;
use crate::audio::decoder::decode_bytes;
use crate::audio::mixer::{AudioMixer, Bus, Clip, MixerControl};
use crate::audio::voice_player::{PlaybackFx, VoiceSink};
use crate::nsh_exports::{
    MemorySnapshot, NsfwSnapshot, QuestSnapshot, SessionSnapshot, ensure_initialized, now_ms,
    publish_derived, snapshot_all, store,
};
use crate::state::config::Settings;
use crate::state::game::GameState;
use crate::state::memory::{MemoryCard, MemoryState, Role, fallback_summary};
use crate::state::misc::NsfwState;
use crate::state::quests::QuestState;
use crate::state::session::{HistoryEntry, SessionState};
use crate::state::world::{WorldData, flow_hour, llm_drives_clock};
use crate::tts::cache::VoiceCache;
use crate::tts::prepare::{LinePreparer, SpeechLinePreparer};
use crate::tts::{HttpTtsBackend, SentenceTtsQueue, TtsBackend, TtsSentence};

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
/// [`QuestState::apply_delta`], `stage`/`tod`/`sleep` move the scene clock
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
    let delta = StateDelta::parse(raw, world, stores.game.sailed).ok_or(TalkError::InvalidState)?;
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
        stores.quests.apply_delta(quest);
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
    } else if let Some(tod) = delta.tod {
        let code = tod.code();
        if stores.settings.state.tod != code {
            code.clone_into(&mut stores.settings.state.tod);
            outcome.changed.settings = true;
            outcome.applied.push("tod".to_owned());
        }
    }
    if delta.sleep == Some(true) {
        stores.game.refill();
        stores.settings.state.day = stores.settings.state.day.saturating_add(1);
        TimeOfDay::Mor
            .code()
            .clone_into(&mut stores.settings.state.tod);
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

/// Copies the turn's stores out of the live signals.
fn live_stores() -> TurnStores {
    TurnStores {
        settings: global::<Settings>().with(Clone::clone),
        game: global::<GameState>().with(Clone::clone),
        quests: global::<QuestState>().with(Clone::clone),
        memory: global::<MemoryState>().with(Clone::clone),
        session: global::<SessionState>().with(Clone::clone),
        nsfw: global::<NsfwState>().with(|nsfw| *nsfw),
    }
}

/// Persists every changed store, then commits them to the live signals and
/// republishes their snapshots (plus the derived shell/game/config ones).
/// Every write happens before any signal changes, so a failed write leaves
/// the UI showing the last persisted state.
fn commit(stores: TurnStores, changed: Changed) -> Result<(), TalkError> {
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
    if changed.game || changed.settings || changed.nsfw {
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
            let root = shared::FsAssetStore::discover();
            let hierarchy =
                std::fs::read_to_string(root.join("_index/world_hierarchy.json")).ok()?;
            let placement = std::fs::read_to_string(root.join("_index/npc_placement.json"))
                .unwrap_or_else(|_| r#"{"npcs":[]}"#.to_owned());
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

/// Maximum sentences prepared concurrently ahead of synthesis.
pub const PREPARE_AHEAD: usize = 3;

async fn play_audio(
    audio: &[u8],
    digest: &str,
    output: &SpeechOutput,
    cancel: &CancellationToken,
    played: &mut Vec<String>,
) -> bool {
    let clip = match decode_bytes(audio, None, output.sample_rate) {
        Ok(decoded) => shape_clip(Clip::new(decoded), output.fx),
        Err(error) => {
            crate::diag::log_error(
                "tts",
                "synthesized sentence failed to decode",
                &error.to_string(),
            );
            return true;
        }
    };
    let wait = Duration::from_millis(clip.playback_duration_ms());
    if let Err(error) = output.sink.play_voice(clip) {
        tracing::warn!(%error, "voice bus rejected sentence");
        return true;
    }
    played.push(digest.to_owned());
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
    /// Re-prepare and re-synthesize these sentences.
    Speak(Vec<String>),
}

/// Chooses exact cached-clip replay when every recorded digest is present,
/// else falls back to re-speaking the entry as one whole-reply clip.
pub(crate) fn replay_plan(entry: &HistoryEntry, has_clip: impl Fn(&str) -> bool) -> ReplayPlan {
    if !entry.voice_clips.is_empty() && entry.voice_clips.iter().all(|d| has_clip(d)) {
        ReplayPlan::Clips(entry.voice_clips.clone())
    } else {
        let text = entry.text.trim();
        let lines = if text.is_empty() {
            Vec::new()
        } else {
            vec![text.to_owned()]
        };
        ReplayPlan::Speak(lines)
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
        if !play_audio(&audio, &digest, &output, &cancel, &mut played).await {
            break;
        }
    }
    played
}

/// Prepares, synthesizes, and plays sentences from `sentences` in arrival
/// order on the Voice bus, returning the cache digests of the clips it played
/// in order (also when cancelled).
///
/// Up to [`PREPARE_AHEAD`] lines are prepared concurrently (translate/enrich)
/// while synthesis runs ahead of playback (2-slot hand-offs). `cancel` stops
/// all three stages; the caller silences the Voice bus synchronously through
/// the active speech sink before cancelling so a cancelled task cannot silence
/// a newer replay. A sentence whose synthesis or decode fails is skipped
/// (logged) so one bad clip never mutes the rest of the reply.
pub async fn run_speech(
    queue: SentenceTtsQueue,
    settings: SpeechSettings,
    mut sentences: mpsc::UnboundedReceiver<TtsSentence>,
    output: SpeechOutput,
    cancel: CancellationToken,
    preparer: Arc<dyn LinePreparer>,
) -> Vec<String> {
    let (prepared_tx, mut prepared_rx) = mpsc::channel::<TtsSentence>(2);
    let (ready_tx, mut ready_rx) = mpsc::channel::<(Vec<u8>, String)>(2);
    let prep_cancel = cancel.clone();
    let prepare = async move {
        let mut in_flight = futures_util::stream::FuturesOrdered::new();
        let mut previous: Option<String> = None;
        let mut input_open = true;
        loop {
            if !input_open && in_flight.is_empty() {
                return;
            }
            tokio::select! {
                () = prep_cancel.cancelled() => return,
                next = sentences.recv(), if input_open && in_flight.len() < PREPARE_AHEAD => match next {
                    Some(sentence) => {
                        let prev = previous.replace(sentence.text.clone());
                        let p = Arc::clone(&preparer);
                        in_flight.push_back(async move {
                            let emotion = sentence.emotion.clone().unwrap_or_default();
                            let text = p.prepare(&sentence.text, prev.as_deref(), &emotion).await;
                            TtsSentence { text, ..sentence }
                        });
                    }
                    None => input_open = false,
                },
                Some(line) = in_flight.next(), if !in_flight.is_empty() => {
                    if !line.text.trim().is_empty() && prepared_tx.send(line).await.is_err() {
                        return;
                    }
                },
            }
        }
    };
    let synth_cancel = cancel.clone();
    let synth = async move {
        loop {
            let sentence = tokio::select! {
                () = synth_cancel.cancelled() => return,
                next = prepared_rx.recv() => match next {
                    Some(sentence) => sentence,
                    None => return,
                },
            };
            let result = tokio::select! {
                () = synth_cancel.cancelled() => return,
                result = queue.synthesize_sentence(&settings.tts, &settings.lang, &settings.mode, &sentence) => result,
            };
            match result {
                Ok(clip) => {
                    if ready_tx.send((clip.audio, clip.digest)).await.is_err() {
                        return;
                    }
                }
                Err(error) => {
                    crate::diag::log_error(
                        "tts",
                        &format!("sentence {} synthesis failed", sentence.index),
                        &error.to_string(),
                    );
                }
            }
        }
    };
    let play_cancel = cancel.clone();
    let play = async move {
        let mut played = Vec::new();
        while let Some((audio, digest)) = tokio::select! {
            () = play_cancel.cancelled() => None,
            next = ready_rx.recv() => next,
        } {
            if !play_audio(&audio, &digest, &output, &play_cancel, &mut played).await {
                break;
            }
        }
        played
    };
    let ((), (), played) = tokio::join!(prepare, synth, play);
    played
}

fn shape_clip(mut clip: Clip, fx: PlaybackFx) -> Clip {
    if (fx.gain - 1.0).abs() > f32::EPSILON {
        clip = clip.with_gain(fx.gain);
    }
    if (fx.rate - 1.0).abs() > f32::EPSILON {
        clip = clip.with_rate(fx.rate);
    }
    clip
}

/// The speech pipeline of the turn currently speaking.
struct ActiveSpeech {
    turn_id: String,
    sentences: Option<mpsc::UnboundedSender<TtsSentence>>,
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

/// Stops and cancels the active speech pipeline (if any), silencing the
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

/// Cancels the active speech pipeline (if any) and silences the Voice bus.
fn stop_active_speech() {
    stop_speech_slot(&ACTIVE_SPEECH);
}

fn close_speech_slot(slot: &Mutex<Option<ActiveSpeech>>, turn_id: &str) {
    let mut guard = match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(active) = guard.as_mut()
        && active.turn_id == turn_id
    {
        active.sentences = None;
    }
}

/// Closes the sentence channel of `turn_id` without cancelling playback, so
/// queued and in-flight sentences drain, play, and report their clip digests.
pub(crate) fn close_speech_input(turn_id: &str) {
    close_speech_slot(&ACTIVE_SPEECH, turn_id);
}

/// Process-wide handle to the audio mixer thread.
///
/// `cpal::Stream` is `!Send`, and on Windows WASAPI `DefaultDeviceMonitor::drop`
/// touches `cpal`'s `COM_INITIALIZED` `thread_local!`. Hosting `AudioMixer` on
/// a dedicated thread's stack (never in `nsh-engine`'s TLS) prevents the
/// TLS-destruction-order panic (`0xc0000409`) when the engine thread exits.
struct MixerHandle {
    control: Arc<MixerControl>,
    _shutdown_tx: std::sync::mpsc::Sender<()>,
}

static MIXER: Mutex<Option<MixerHandle>> = Mutex::new(None);

fn lock_mixer() -> std::sync::MutexGuard<'static, Option<MixerHandle>> {
    match MIXER.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn spawn_mixer_thread() -> Result<MixerHandle, String> {
    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<Result<Arc<MixerControl>, String>>(1);
    let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("ryza-audio-mixer".to_owned())
        .spawn(move || match AudioMixer::start() {
            Ok(mixer) => {
                let control = mixer.control();
                let _ = ready_tx.send(Ok(control));
                // Keep `mixer` alive on this thread's stack until shutdown;
                // dropping it here runs before this thread's COM TLS tears down.
                let _ = shutdown_rx.recv();
                drop(mixer);
            }
            Err(error) => {
                let _ = ready_tx.send(Err(error.to_string()));
            }
        })
        .map_err(|error| format!("audio mixer thread spawn failed: {error}"))?;
    let control = ready_rx
        .recv()
        .map_err(|_| "audio mixer thread exited before starting".to_owned())??;
    Ok(MixerHandle {
        control,
        _shutdown_tx: shutdown_tx,
    })
}

/// The mixer's `Send + Sync` control, opening the default output device on
/// first use; `None` when no audio output is available, or under the
/// headless driver ([`crate::audio::HeadlessAudio`]).
pub(crate) fn mixer_control() -> Option<Arc<MixerControl>> {
    if crate::audio::headless() {
        return None;
    }
    let mut slot = lock_mixer();
    if let Some(handle) = slot.as_ref() {
        return Some(Arc::clone(&handle.control));
    }
    match spawn_mixer_thread() {
        Ok(handle) => {
            let settings = global::<Settings>().with(Clone::clone);
            let unit = |v: f32| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            };
            handle.control.set_master_volume(unit(settings.app.volume));
            handle
                .control
                .set_volume(Bus::Bgm, unit(settings.audio.bgm));
            handle
                .control
                .set_volume(Bus::Ambient, unit(settings.audio.ambient));
            handle
                .control
                .set_volume(Bus::Voice, unit(settings.audio.voice));
            handle.control.set_volume(Bus::Sfx, unit(settings.audio.se));
            let control = Arc::clone(&handle.control);
            *slot = Some(handle);
            Some(control)
        }
        Err(error) => {
            tracing::warn!(%error, "audio output unavailable; speech disabled");
            None
        }
    }
}

/// Returns the live mixer control only if an output device is already open;
/// never opens the device. Settings volume changes use this so saving an
/// audio tab does not start hardware.
pub(crate) fn live_mixer_control() -> Option<Arc<MixerControl>> {
    lock_mixer()
        .as_ref()
        .map(|handle| Arc::clone(&handle.control))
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

/// The shared synthesis queue (HTTP backend + disk cache under the app data dir).
fn tts_queue() -> Option<SentenceTtsQueue> {
    static QUEUE: OnceLock<Option<SentenceTtsQueue>> = OnceLock::new();
    QUEUE
        .get_or_init(|| {
            let backend: Arc<dyn TtsBackend> = Arc::new(HttpTtsBackend::new().ok()?);
            let mut queue = SentenceTtsQueue::new(backend).with_assets(Arc::new(
                shared::FsAssetStore::new(shared::FsAssetStore::discover()),
            ));
            if let Some(dir) = nsh_core::data_dir() {
                queue = queue.with_cache(Arc::new(VoiceCache::new(dir.join("tts-cache"))));
            }
            Some(queue)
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

fn speech_finished(turn_id: &str, clips: Vec<String>) {
    if clips.is_empty() || turn_id.starts_with("replay-") {
        return;
    }
    if let Some((reply_id, clips)) =
        VOICE_LEDGER.with(|ledger| ledger.borrow_mut().clips_ready(turn_id, clips))
    {
        store_voice_clips(&reply_id, clips);
    }
}

/// Queues `sentence` on the pipeline of `turn_id`, starting a new pipeline
/// (and cancelling the previous turn's) when the turn changed. Returns
/// `false` when voice is off or no output/runtime is available.
fn enqueue_sentence(turn_id: &str, sentence: TtsSentence) -> bool {
    let settings = global::<Settings>().with(Clone::clone);
    if !settings.app.voice || sentence.text.trim().is_empty() {
        return false;
    }
    let mut active = lock_speech();
    if let Some(current) = active.as_ref()
        && current.turn_id == turn_id
        && !current.cancel.is_cancelled()
    {
        return current
            .sentences
            .as_ref()
            .is_some_and(|tx| tx.send(sentence).is_ok());
    }
    if let Some(previous) = active.take() {
        previous.sink.stop_voice();
        previous.cancel.cancel();
    }
    let (Some(runtime), Some(queue), Some(output)) = (
        shared_runtime(),
        tts_queue(),
        voice_output(&settings.state.mode),
    ) else {
        return false;
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let sink = Arc::clone(&output.sink);
    let reply = reply_lang(&settings);
    let lang = speech_lang(&settings);
    let preparer: Arc<dyn LinePreparer> =
        Arc::new(SpeechLinePreparer::from_settings(&settings, &reply, &lang));
    let speech = SpeechSettings {
        lang,
        mode: settings.state.mode.clone(),
        tts: settings.tts,
    };
    let run_cancel = cancel.clone();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    runtime.spawn(async move {
        let clips = run_speech(queue, speech, rx, output, run_cancel, preparer).await;
        let _ = done_tx.send(clips);
    });
    let turn = turn_id.to_owned();
    // nsh-core spawns detached tasks; dropping the handle does not cancel it.
    drop(spawn(async move {
        if let Ok(clips) = done_rx.await {
            speech_finished(&turn, clips);
        }
    }));
    let accepted = tx.send(sentence).is_ok();
    *active = Some(ActiveSpeech {
        turn_id: turn_id.to_owned(),
        sentences: Some(tx),
        cancel,
        sink,
    });
    accepted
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
        stop_active_speech();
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
        if !record.turn_id.is_empty() && record.completed {
            close_speech_input(&record.turn_id);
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

    /// Speaks sentence `index` of turn `turn_id` on the Voice bus: synthesis starts at once and playback follows the turn's earlier sentences in order. Resolves `false` when voice replies are off or no audio output is available.
    pub fn speak_sentence(
        turn_id: String,
        index: u32,
        text: String,
        emotion: String,
        _cx: &mut ModuleCx,
    ) -> bool {
        ensure_initialized();
        let emotion = Some(emotion.as_str()).filter(|value| !value.is_empty());
        enqueue_sentence(&turn_id, TtsSentence::new(index, text, emotion))
    }

    /// Replays Ryza's history entry `entry_id` with the clips recorded when it was first spoken; re-speaks it when they are gone. Resolves `false` when voice replies are off, no audio output is available, or the entry is not one of Ryza's lines.
    pub fn replay_entry(entry_id: String, _cx: &mut ModuleCx) -> bool {
        ensure_initialized();
        stop_active_speech();
        let settings = global::<Settings>().with(Clone::clone);
        if !settings.app.voice {
            return false;
        }
        let Some(entry) = global::<SessionState>().with(|session| {
            session
                .history
                .iter()
                .find(|entry| entry.id == entry_id && entry.role == "assistant")
                .cloned()
        }) else {
            return false;
        };
        let (Some(runtime), Some(queue), Some(output)) = (
            shared_runtime(),
            tts_queue(),
            voice_output(&settings.state.mode),
        ) else {
            return false;
        };
        let turn_id = format!("replay-{}", now_ms());
        let cache = queue.cache().cloned();
        match replay_plan(&entry, |digest| {
            cache.as_ref().is_some_and(|c| c.contains_digest(digest))
        }) {
            ReplayPlan::Clips(digests) => {
                let Some(cache) = cache else {
                    return false;
                };
                let cancel = CancellationToken::new();
                let sink = Arc::clone(&output.sink);
                *lock_speech() = Some(ActiveSpeech {
                    turn_id,
                    sentences: None,
                    cancel: cancel.clone(),
                    sink,
                });
                runtime.spawn(async move {
                    let _digests = play_cached_clips(cache, digests, output, cancel).await;
                });
                true
            }
            ReplayPlan::Speak(sentences) => {
                let emotion = Some(entry.emotion.as_str()).filter(|value| !value.is_empty());
                let mut first = None;
                for (index, sentence) in sentences.into_iter().enumerate() {
                    let accepted = enqueue_sentence(
                        &turn_id,
                        TtsSentence::new(
                            u32::try_from(index).unwrap_or(u32::MAX),
                            sentence,
                            emotion,
                        ),
                    );
                    if first.is_none() {
                        first = Some(accepted);
                    }
                }
                close_speech_input(&turn_id);
                first.unwrap_or(false)
            }
        }
    }

    /// Stops speech and silences the Voice bus (an aborted turn, a new message).
    pub fn stop_speech() {
        stop_active_speech();
    }
}

#[cfg(test)]
mod tests;
