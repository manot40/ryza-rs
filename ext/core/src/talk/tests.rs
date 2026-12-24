use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore};

use crate::audio::decoder::DecodedAudio;
use crate::audio::mixer::AudioMixerResult;
use crate::state::config::TtsConfig;
use crate::state::game::BagOwner;
use crate::state::session::HistoryEntry;
use crate::tts::backend::{TtsBackend, pcm_to_wav};
use crate::tts::prepare::{BeatPrior, PreparedLine};
use crate::tts::{TtsError, TtsRequest};

/// A snapshot whose provider is configured and affordable.
fn ready_snapshot() -> SaveSnapshot {
    let mut snapshot = SaveSnapshot::default();
    snapshot.settings.llm.base_url = "https://api.openai.com/v1".to_owned();
    snapshot.settings.llm.model = "gpt-test".to_owned();
    snapshot.settings.llm.api_key = "sk-test".to_owned();
    snapshot.game.stamina = 60;
    snapshot
}

fn stores_from(snapshot: &SaveSnapshot) -> TurnStores {
    TurnStores {
        settings: snapshot.settings.clone(),
        game: snapshot.game.clone(),
        quests: snapshot.quests.clone(),
        memory: snapshot.memory.clone(),
        session: snapshot.session.clone(),
        nsfw: snapshot.nsfw,
        prompt_tod: None,
    }
}

#[test]
fn build_chat_request_carries_provider_prompt_and_user_text() {
    let snapshot = ready_snapshot();
    let request = build_chat_request(&snapshot, None, " turn-1 ", "  hello  ", "neutral", "agree")
        .expect("request");
    assert_eq!(request.turn_id, "turn-1");
    assert_eq!(request.user_text, "hello");
    assert_eq!(request.api_key, "sk-test");
    assert_eq!(request.model, "gpt-test");
    assert!(
        !request.system_prompt.is_empty(),
        "system prompt is compiled: {:?}",
        request.system_prompt
    );
    assert_eq!(request.history_json, "", "no prior turns, no history");
}

#[test]
fn build_chat_request_rejects_a_keyless_hosted_provider() {
    let mut snapshot = ready_snapshot();
    snapshot.settings.llm.api_key.clear();
    assert_eq!(
        build_chat_request(&snapshot, None, "t", "hi", "neutral", "agree"),
        Err(TalkError::NoApiKey)
    );
}

#[test]
fn build_chat_request_rejects_an_unaffordable_turn() {
    let mut snapshot = ready_snapshot();
    snapshot.game.stamina = 0;
    assert_eq!(
        build_chat_request(&snapshot, None, "t", "hi", "neutral", "agree"),
        Err(TalkError::NoStamina)
    );
}

#[test]
fn build_chat_request_rejects_blank_text() {
    let snapshot = ready_snapshot();
    assert_eq!(
        build_chat_request(&snapshot, None, "t", "   ", "neutral", "agree"),
        Err(TalkError::EmptyText)
    );
}

#[test]
fn build_chat_request_sends_only_the_last_history_turns_of_session_history() {
    let mut snapshot = ready_snapshot();
    snapshot.settings.memory.enabled = false;
    snapshot.settings.llm.history_turns = 1;
    for (index, role) in ["user", "assistant", "user", "assistant"]
        .iter()
        .enumerate()
    {
        snapshot.session.history.push(HistoryEntry {
            id: format!("h{index}"),
            role: (*role).to_owned(),
            text: format!("line {index}"),
            at_ms: 0,
            favorite: false,
            voice_clips: Vec::new(),
            emotion: String::new(),
        });
    }
    let request =
        build_chat_request(&snapshot, None, "t", "next", "neutral", "agree").expect("request");
    let history: Vec<ChatMessage> = serde_json::from_str(&request.history_json).expect("json");
    assert_eq!(
        history,
        vec![
            ChatMessage::new("user", "line 2"),
            ChatMessage::new("assistant", "line 3")
        ]
    );
}

#[test]
fn apply_state_delta_adds_exp_and_items_and_reports_tags() {
    let mut stores = stores_from(&ready_snapshot());
    let before = stores.game.exp_total;
    let outcome = apply_state_delta(
        &mut stores,
        r#"{"exp_delta":5,"inventory_added":[{"id":"uni","count":1}]}"#,
        None,
        1,
    )
    .expect("applied");
    assert_eq!(stores.game.exp_total, before + 5);
    assert!(outcome.changed.game, "game changed: {outcome:?}");
    assert!(!outcome.changed.settings, "settings untouched: {outcome:?}");
    assert!(
        outcome.applied.contains(&"exp+5".to_owned()),
        "tags: {:?}",
        outcome.applied
    );
}

#[test]
fn apply_state_delta_moves_the_clock() {
    let mut stores = stores_from(&ready_snapshot());
    stores.settings.state.tod = "aft".to_owned();
    let outcome = apply_state_delta(&mut stores, r#"{"tod":"ngt"}"#, None, 1).expect("applied");
    assert_eq!(stores.settings.state.tod, "ngt");
    assert!(outcome.changed.settings, "settings changed: {outcome:?}");
}

#[test]
fn a_time_of_day_set_by_the_reply_survives_the_next_clock_tick() {
    for (mode, delta, tod) in [
        ("real", r#"{"tod":"ngt"}"#, "ngt"),
        ("real", r#"{"sleep":true}"#, "mor"),
        ("flow", r#"{"sleep":true}"#, "mor"),
    ] {
        let mut stores = stores_from(&ready_snapshot());
        stores.settings.app.time_mode = mode.to_owned();
        stores.settings.state.game_hour = 13.0;
        stores.settings.state.game_clock_at = 1_000;
        apply_state_delta(&mut stores, delta, None, 1_000).expect("applied");
        assert!(!stores.settings.tick_clock(13, 1_000), "{mode} {delta}");
        assert_eq!(stores.settings.state.tod, tod, "{mode} {delta}");
    }
}

#[test]
fn a_reply_repeating_the_prompts_time_of_day_does_not_wind_the_clock_back() {
    for mode in ["flow", "real"] {
        let mut stores = stores_from(&ready_snapshot());
        stores.settings.app.time_mode = mode.to_owned();
        stores.prompt_tod = Some(TimeOfDay::Aft);
        // The clock ticked on while the reply was pending.
        stores.settings.state.tod = "eve".to_owned();
        stores.settings.state.game_hour = 17.0;
        stores.settings.state.game_clock_at = 1_000;
        let before = stores.settings.clone();
        apply_state_delta(&mut stores, r#"{"tod":"aft"}"#, None, 1_000).expect("applied");
        assert_eq!(stores.settings, before, "{mode}");
    }
}

#[test]
fn apply_state_delta_advances_the_flow_clock_by_time_advance() {
    let mut stores = stores_from(&ready_snapshot());
    stores.settings.app.time_mode = "flow".to_owned();
    stores.settings.state.tod = "mor".to_owned();
    stores.settings.state.game_hour = 10.75;
    stores.settings.state.game_clock_at = 1_000;
    let outcome =
        apply_state_delta(&mut stores, r#"{"time_advance":0.5}"#, None, 1_000).expect("applied");
    assert_eq!(stores.settings.state.tod, "aft");
    assert!((stores.settings.state.game_hour - 11.25).abs() < 1e-9);
    assert!(outcome.changed.settings, "settings changed: {outcome:?}");
    assert!(
        outcome.applied.contains(&"tod".to_owned()),
        "tags: {:?}",
        outcome.applied
    );
}

#[test]
fn apply_state_delta_ignores_time_advance_outside_flow_mode() {
    let mut stores = stores_from(&ready_snapshot());
    stores.settings.app.time_mode = "real".to_owned();
    stores.settings.state.game_hour = 10.75;
    let outcome =
        apply_state_delta(&mut stores, r#"{"time_advance":0.5}"#, None, 1_000).expect("applied");
    assert!((stores.settings.state.game_hour - 10.75).abs() < 1e-9);
    assert!(!outcome.changed.settings, "settings untouched: {outcome:?}");
}

#[test]
fn dynamic_quest_delta_respects_active_side_quest() {
    let mut stores = stores_from(&SaveSnapshot::default());
    let offer =
        r#"{"dynamic_quest":{"type":"gather","goal":"Find 2 herbs","obstacle":"Slippery rocks"}}"#;
    let goal = |stores: &TurnStores| stores.quests.dynamic_side.as_ref().map(|q| q.goal.clone());

    stores.quests.start_side(0);
    apply_state_delta(&mut stores, offer, None, 1).expect("parsed");
    assert_eq!(goal(&stores), None, "a pool quest is never replaced");

    stores.quests.side = None;
    let outcome = apply_state_delta(&mut stores, offer, None, 1).expect("parsed");
    assert!(outcome.changed.quests);
    assert_eq!(goal(&stores).as_deref(), Some("Find 2 herbs"));
    assert!(!stores.quests.side_ready());

    let other = r#"{"dynamic_quest":{"goal":"Different goal"}}"#;
    apply_state_delta(&mut stores, other, None, 1).expect("parsed");
    assert_eq!(goal(&stores).as_deref(), Some("Find 2 herbs"));

    let done = r#"{"dynamic_quest":{"complete":true}}"#;
    apply_state_delta(&mut stores, done, None, 1).expect("parsed");
    assert!(stores.quests.side_ready());
}

#[test]
fn an_ignored_quest_delta_reports_no_progress() {
    let mut stores = stores_from(&SaveSnapshot::default());
    stores.quests.chain_no = 14;
    let raw = r#"{"quest":{"step_add":1}}"#;
    let outcome = apply_state_delta(&mut stores, raw, None, 1).expect("parsed");
    assert_eq!(outcome.applied, Vec::<String>::new());
    assert!(!outcome.changed.quests);
}

#[test]
fn dynamic_quest_survives_the_stream_round_trip() {
    let raw = r#"{"dynamic_quest":{"type":"explore","goal":"See the lake","cost":9}}"#;
    let delta = StateDelta::parse(raw, None, false).expect("parsed");
    let quest = delta.dynamic_quest.clone().expect("quest");
    assert_eq!(
        (quest.quest_type.as_str(), quest.title.as_str(), quest.cost),
        ("explore", "See the lake", 5)
    );
    let again = StateDelta::parse(&delta.to_json_value().to_string(), None, false);
    assert_eq!(again.expect("reparsed").dynamic_quest, Some(quest));
}

#[test]
fn apply_state_delta_routes_quest_progress_to_quests() {
    let mut stores = stores_from(&ready_snapshot());
    let outcome =
        apply_state_delta(&mut stores, r#"{"quest":{"step_add":1}}"#, None, 1).expect("applied");
    assert_eq!(stores.quests.step, 1);
    assert!(outcome.changed.quests, "quests changed: {outcome:?}");
    assert_eq!(outcome.applied, vec!["quest".to_owned()]);
}

#[test]
fn apply_state_delta_ignores_nsfw_without_opt_in() {
    let mut stores = stores_from(&ready_snapshot());
    let result =
        apply_state_delta(&mut stores, r#"{"nsfw":true,"exp_delta":1}"#, None, 1).expect("applied");
    assert!(!stores.nsfw.active, "nsfw stays off without opt-in");
    assert!(!result.changed.nsfw, "outcome: {result:?}");
}

#[test]
fn apply_state_delta_rejects_garbage() {
    let mut stores = stores_from(&ready_snapshot());
    assert_eq!(
        apply_state_delta(&mut stores, "not json", None, 1),
        Err(TalkError::InvalidState)
    );
}

#[test]
fn record_turn_appends_both_lines_ingests_memory_and_spends_stamina() {
    let mut stores = stores_from(&ready_snapshot());
    let cost = turn_cost(&stores.settings);
    let record = JsTurnRecord {
        turn_id: String::new(),
        user_text: "hi".to_owned(),
        reply_text: "Hey there!".to_owned(),
        emotion: "happy".to_owned(),
        attitude: "agree".to_owned(),
        completed: true,
        quest_reported: false,
    };
    let (ids, changed) = record_turn(&mut stores, &record, 42);
    assert!(
        !ids.user_id.is_empty() && !ids.reply_id.is_empty(),
        "ids: {ids:?}"
    );
    let roles: Vec<&str> = stores
        .session
        .history
        .iter()
        .map(|e| e.role.as_str())
        .collect();
    assert_eq!(roles, vec!["user", "assistant"]);
    assert_eq!(stores.memory.pending_turns(), 1);
    assert_eq!(stores.game.stamina, 60 - cost);
    assert_eq!(stores.quests.step, 1, "chain quest 1 is a talk quest");
    assert!(
        changed.session && changed.memory && changed.game && changed.quests,
        "changed: {changed:?}"
    );
}

#[test]
fn record_turn_keeps_only_the_user_line_of_a_failed_turn() {
    let mut stores = stores_from(&ready_snapshot());
    let record = JsTurnRecord {
        user_text: "hi".to_owned(),
        reply_text: "partial".to_owned(),
        completed: false,
        ..JsTurnRecord::default()
    };
    let (ids, changed) = record_turn(&mut stores, &record, 42);
    assert_eq!(ids.reply_id, "");
    assert_eq!(stores.session.history.len(), 1);
    assert_eq!(stores.game.stamina, 60, "a failed turn costs nothing");
    assert_eq!(
        changed,
        Changed {
            session: true,
            ..Changed::default()
        }
    );
}

#[test]
fn record_turn_skips_talk_progress_when_state_reported_a_quest() {
    let mut stores = stores_from(&ready_snapshot());
    let record = JsTurnRecord {
        user_text: "hi".to_owned(),
        reply_text: "ok".to_owned(),
        completed: true,
        quest_reported: true,
        ..JsTurnRecord::default()
    };
    record_turn(&mut stores, &record, 1);
    assert_eq!(stores.quests.step, 0);
}

#[test]
fn record_turn_ignores_memory_when_disabled() {
    let mut snapshot = ready_snapshot();
    snapshot.settings.memory.enabled = false;
    let mut stores = stores_from(&snapshot);
    let record = JsTurnRecord {
        turn_id: String::new(),
        user_text: "hi".to_owned(),
        reply_text: "hey".to_owned(),
        emotion: "happy".to_owned(),
        attitude: "agree".to_owned(),
        completed: true,
        quest_reported: false,
    };
    let (_ids, changed) = record_turn(&mut stores, &record, 42);
    assert!(
        stores.memory.pending.is_empty(),
        "pending: {:?}",
        stores.memory.pending
    );
    assert!(stores.memory.sessions.is_empty());
    assert!(stores.memory.summaries.is_empty());
    assert!(!changed.memory, "changed: {changed:?}");
    assert!(
        changed.session && changed.game && changed.quests,
        "changed: {changed:?}"
    );
}

#[test]
fn record_turn_promotes_excess_sessions_into_summary_cards() {
    let mut snapshot = ready_snapshot();
    snapshot.settings.memory.turns_per_session = 1;
    snapshot.settings.memory.session_cap = 1;
    snapshot.settings.memory.summary_cap = 4;
    let mut stores = stores_from(&snapshot);

    let first = JsTurnRecord {
        user_text: "first day".to_owned(),
        reply_text: "Reply one".to_owned(),
        completed: true,
        ..JsTurnRecord::default()
    };
    let (_ids, first_changed) = record_turn(&mut stores, &first, 1);
    assert!(first_changed.memory, "changed: {first_changed:?}");
    assert_eq!(stores.memory.sessions.len(), 1);
    assert!(stores.memory.summaries.is_empty());

    let second = JsTurnRecord {
        user_text: "second day".to_owned(),
        reply_text: "Reply two".to_owned(),
        completed: true,
        ..JsTurnRecord::default()
    };
    let (_ids, second_changed) = record_turn(&mut stores, &second, 2);
    assert!(second_changed.memory, "changed: {second_changed:?}");
    assert!(
        stores.memory.sessions.is_empty(),
        "sessions promoted: {:?}",
        stores.memory.sessions
    );
    assert_eq!(stores.memory.summaries.len(), 1);
    let summary = stores.memory.summaries[0].text.clone();
    assert!(summary.contains("first day"), "{summary}");
    assert!(summary.contains("second day"), "{summary}");
}

#[test]
fn talk_error_codes_are_stable_for_the_tsx_loop() {
    assert_eq!(String::from(TalkError::NoApiKey), "no-key");
    assert_eq!(String::from(TalkError::NoStamina), "no-stamina");
}

#[test]
fn apply_state_delta_only_applies_the_sanitized_delta() {
    let mut stores = stores_from(&ready_snapshot());
    let before_memory_state = stores.memory.clone();
    let exp_before = stores.game.exp_total;

    let mut flags = serde_json::Map::new();
    flags.insert("a_nested".to_owned(), json!([1, 2, 3]));
    flags.insert("b_long".to_owned(), json!("x".repeat(200)));
    for index in 0..16 {
        flags.insert(format!("k{index}"), Value::Bool(true));
    }
    let payload = json!({
        "exp_delta": 7,
        "stamina_set": 999,
        "money_set": 999,
        "unknown_key": "ignored",
        "inventory_added": [
            {"id": "bogus", "count": 5},
            {"id": "uni", "count": 500}
        ],
        "memory_add": (0..12).map(|index| format!("line {index}")).collect::<Vec<_>>(),
        "flags": Value::Object(flags),
    });
    let outcome = apply_state_delta(&mut stores, &payload.to_string(), None, 42).expect("applied");

    assert_eq!(stores.game.exp_total, exp_before + 7);
    assert_eq!(stores.game.stamina, 60, "stamina_set must be dropped");
    assert_eq!(stores.game.money, 30, "money_set must be dropped");
    assert_eq!(stores.game.count_item(BagOwner::You, "bogus"), 0);
    assert_eq!(stores.game.count_item(BagOwner::You, "uni"), 99);
    assert_eq!(stores.game.memory.len(), 8);
    assert_eq!(stores.game.memory[0].text, "line 0");
    assert_eq!(stores.game.memory[7].text, "line 7");
    assert_eq!(stores.game.flags.len(), 16);
    assert!(!stores.game.flags.contains_key("a_nested"));
    assert_eq!(
        stores
            .game
            .flags
            .get("b_long")
            .and_then(Value::as_str)
            .map(str::len),
        Some(120)
    );
    assert_eq!(stores.memory, before_memory_state);
    assert!(outcome.applied.contains(&"exp+7".to_owned()), "{outcome:?}");
}

#[test]
fn build_chat_request_emits_live_emotion_and_attitude_tags() {
    let snapshot = ready_snapshot();
    let request =
        build_chat_request(&snapshot, None, "t", "hi", "shy", "question").expect("request");
    assert!(
        request
            .system_prompt
            .contains("[emotion:shy|attitude:question|"),
        "prompt: {}",
        request.system_prompt
    );
}

// --- Speech pipeline -----------------------------------------------------------

/// Beat 0 and Beat 1 as the chunker would cut them.
const BEATS: [&str; 2] = [
    "Good morning! I already set the cauldron up for today's brand new recipe. ",
    "Bring your basket along.",
];

/// `ms` of a constant 16 kHz mono tone as a WAV file.
fn tone_wav(ms: usize) -> Vec<u8> {
    let pcm: Vec<u8> = std::iter::repeat_n(8_000_i16.to_le_bytes(), ms * 16)
        .flatten()
        .collect();
    pcm_to_wav(&pcm, 16_000, 1, 16)
}

/// The JSON body sent to the engine.
fn request_body(request: TtsRequest) -> Value {
    match request {
        TtsRequest::Http(http) => http.body,
        TtsRequest::Voicevox { .. } => panic!("expected http request"),
    }
}

/// Returns a one-minute clip for every request (a test that waited for one to
/// end would time out), recording the request bodies. An input containing
/// `boom` fails, and `hold` keeps every request waiting.
#[derive(Default)]
struct ToneBackend {
    bodies: Mutex<Vec<Value>>,
    hold: Option<Arc<Notify>>,
}

impl ToneBackend {
    fn inputs(&self) -> Vec<String> {
        let bodies = self.bodies.lock().expect("bodies");
        let input = |body: &Value| body["input"].as_str().unwrap_or_default().to_owned();
        bodies.iter().map(input).collect()
    }
}

impl TtsBackend for ToneBackend {
    fn synthesize(&self, request: TtsRequest) -> BoxFuture<'_, Result<Vec<u8>, TtsError>> {
        let body = request_body(request);
        let boom = body["input"].as_str().is_some_and(|t| t.contains("boom"));
        self.bodies.lock().expect("bodies").push(body);
        Box::pin(async move {
            if let Some(hold) = &self.hold {
                hold.notified().await;
            }
            if boom {
                Err(TtsError::InvalidResponse("boom".to_owned()))
            } else {
                Ok(tone_wav(60_000))
            }
        })
    }
}

/// Answers with bytes that are not audio.
struct GarbageBackend;

impl TtsBackend for GarbageBackend {
    fn synthesize(&self, _: TtsRequest) -> BoxFuture<'_, Result<Vec<u8>, TtsError>> {
        Box::pin(async { Ok(b"not audio".to_vec()) })
    }
}

/// Records what reaches the Voice bus. Queued clips start one per `starts`
/// permit.
struct RecordingSink {
    /// `(id, milliseconds)` of the queued clips.
    queued: Mutex<Vec<(u64, u64)>>,
    played: AtomicUsize,
    stop_calls: AtomicUsize,
    starts: Semaphore,
    lost: AtomicBool,
}

impl RecordingSink {
    /// A sink that starts the first `starts` clips it is asked about.
    fn new(starts: usize) -> Arc<Self> {
        Arc::new(Self {
            queued: Mutex::new(Vec::new()),
            played: AtomicUsize::new(0),
            stop_calls: AtomicUsize::new(0),
            starts: Semaphore::new(starts),
            lost: AtomicBool::new(false),
        })
    }

    fn queued_ms(&self) -> Vec<u64> {
        let queued = self.queued.lock().expect("queued");
        queued.iter().map(|(_, ms)| *ms).collect()
    }
}

impl VoiceSink for RecordingSink {
    fn play_voice(&self, _: Clip) -> AudioMixerResult<()> {
        self.played.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn queue_voice(&self, id: u64, clip: Clip) -> AudioMixerResult<()> {
        let mut queued = self.queued.lock().expect("queued");
        queued.push((id, clip.playback_duration_ms()));
        Ok(())
    }

    fn wait_voice_started<'a>(
        &'a self,
        id: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, bool> {
        let queued = self.queued.lock().expect("queued");
        assert!(
            queued.iter().any(|(queued, _)| *queued == id),
            "unknown clip"
        );
        Box::pin(async move {
            if self.lost.load(Ordering::SeqCst) {
                return false;
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => false,
                permit = self.starts.acquire() => {
                    permit.expect("open").forget();
                    true
                }
            }
        })
    }

    fn stop_voice(&self) {
        self.stop_calls.fetch_add(1, Ordering::SeqCst);
    }

    fn is_voice_speaking(&self) -> bool {
        false
    }
}

/// Appends the emotion to each line and calls Beat 0 `sad`. A line containing
/// `untranslatable` fails, `*sigh*`-like leftovers (`...`) come back empty.
#[derive(Default)]
struct ScriptedPreparer {
    /// `(text, prior)` of every call.
    calls: Mutex<Vec<(String, Option<[String; 3]>)>>,
    /// Told when a later beat is being prepared.
    later_beat: Arc<Notify>,
    /// Never answers.
    stuck: bool,
    /// Beat 0 is answered only once a later beat is being prepared.
    slow_first: bool,
}

impl LinePreparer for ScriptedPreparer {
    fn prepare_beat<'a>(
        &'a self,
        text: &'a str,
        _: &'a str,
        prior: Option<BeatPrior<'a>>,
    ) -> BoxFuture<'a, Option<PreparedLine>> {
        let seen = prior.map(|prior| {
            [
                prior.locked_emotion,
                prior.source_so_far,
                prior.prepared_so_far,
            ]
            .map(str::to_owned)
        });
        if seen.is_some() {
            self.later_beat.notify_one();
        }
        self.calls
            .lock()
            .expect("calls")
            .push((text.to_owned(), seen));
        Box::pin(async move {
            if self.stuck {
                std::future::pending::<()>().await;
            }
            if self.slow_first && prior.is_none() {
                self.later_beat.notified().await;
            }
            if text.contains("untranslatable") {
                return None;
            }
            Some(PreparedLine {
                text: if text == "..." {
                    String::new()
                } else {
                    format!("<{text}>")
                },
                // A later beat that re-rolls the feeling must not win.
                emotion: if prior.is_some() { "happy" } else { "sad" }.to_owned(),
            })
        })
    }
}

fn speech_settings() -> SpeechSettings {
    SpeechSettings {
        tts: TtsConfig {
            provider: "openai".to_owned(),
            wire_style: "speech".to_owned(),
            base_url: "http://localhost:1234/v1".to_owned(),
            api_key: "test-key".to_owned(),
            mode: "preset".to_owned(),
            model: "tts-model".to_owned(),
            preset_voice: "Chloe".to_owned(),
            ..TtsConfig::default()
        },
        lang: "en".to_owned(),
        mode: "chat".to_owned(),
    }
}

/// Settings of an engine that continues its own audio.
fn continuing_settings() -> SpeechSettings {
    let mut settings = speech_settings();
    settings.tts.wire_style = "audio-cpp".to_owned();
    settings.tts.model = "irodori-tts-v5-small".to_owned();
    settings
}

/// One speech session with its fakes and the events it reported.
struct Session {
    speech: SpeechSession,
    sink: Arc<RecordingSink>,
    events: Arc<Mutex<Vec<SpeechSessionEvent>>>,
}

impl Session {
    fn new(
        backend: Arc<dyn TtsBackend>,
        preparer: Arc<dyn LinePreparer>,
        sink: Arc<RecordingSink>,
    ) -> Self {
        Self {
            speech: SpeechSession {
                synth: SpeechSynth::new(backend),
                settings: speech_settings(),
                emotion: "neutral".to_owned(),
                output: SpeechOutput {
                    sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
                    sample_rate: 16_000,
                    fx: PlaybackFx::default(),
                },
                cancel: CancellationToken::new(),
                preparer,
            },
            sink,
            events: Arc::default(),
        }
    }

    /// Starts the session; its input stays open while the sender lives.
    fn start(
        &self,
    ) -> (
        mpsc::UnboundedSender<SpeechBeat>,
        tokio::task::JoinHandle<()>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let events = Arc::clone(&self.events);
        let on_event = move |event| events.lock().expect("events").push(event);
        let task = tokio::spawn(run_speech_session(self.speech.clone(), rx, on_event));
        (tx, task)
    }

    /// Speaks `texts` as one beat each and returns every event.
    async fn speak(&self, texts: &[&str]) -> Vec<SpeechSessionEvent> {
        let (tx, task) = self.start();
        send(&tx, texts);
        drop(tx);
        finish(task).await;
        self.events()
    }

    fn events(&self) -> Vec<SpeechSessionEvent> {
        self.events.lock().expect("events").clone()
    }
}

fn send(tx: &mpsc::UnboundedSender<SpeechBeat>, texts: &[&str]) {
    for (index, text) in (0_u32..).zip(texts) {
        let raw_text = (*text).to_owned();
        tx.send(SpeechBeat { index, raw_text })
            .expect("session reads");
    }
}

async fn finish(task: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the session ends")
        .expect("task");
}

/// Waits until `ready`, failing after a few seconds.
async fn until(ready: impl Fn() -> bool) {
    for _ in 0..1_000 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    panic!("never happened");
}

fn beat_started(index: u32, text: &str, duration_ms: u32) -> SpeechSessionEvent {
    SpeechSessionEvent::BeatStarted {
        index,
        text: text.to_owned(),
        duration_ms,
    }
}

fn clips_ready(events: &[SpeechSessionEvent]) -> Vec<&[String]> {
    let mut clips = Vec::new();
    for event in events {
        if let SpeechSessionEvent::ClipsReady(digests) = event {
            clips.push(digests.as_slice());
        }
    }
    clips
}

/// Events other than `ClipsReady`, whose place among them does not matter.
fn spoken(events: &[SpeechSessionEvent]) -> Vec<SpeechSessionEvent> {
    let kept = |event: &&SpeechSessionEvent| !matches!(event, SpeechSessionEvent::ClipsReady(_));
    events.iter().filter(kept).cloned().collect()
}

#[tokio::test]
async fn speech_session_overlaps_beat1_prepare_with_beat0_tts_and_locks_emotion() {
    let preparer = Arc::new(ScriptedPreparer::default());
    // Every synthesis waits for a later beat's preparation to begin, so a
    // session that prepared Beat 1 after Beat 0's synthesis would hang.
    let backend = Arc::new(ToneBackend {
        hold: Some(Arc::clone(&preparer.later_beat)),
        ..ToneBackend::default()
    });
    let mut session = Session::new(backend.clone(), preparer.clone(), RecordingSink::new(9));
    session.speech.settings = continuing_settings();
    let (tx, task) = session.start();
    send(&tx, &BEATS);
    drop(tx);
    until(|| backend.inputs().len() == 2).await;
    preparer.later_beat.notify_one();
    finish(task).await;

    let calls = preparer.calls.lock().expect("calls").clone();
    assert_eq!(calls[0], (BEATS[0].trim().to_owned(), None));
    assert_eq!(
        calls[1].1,
        Some([
            "sad".to_owned(),
            BEATS[0].to_owned(),
            format!("<{}>", BEATS[0].trim())
        ])
    );
    let bodies = backend.bodies.lock().expect("bodies");
    let style = |body: &Value| body["options"]["style_instruct"].clone();
    assert!(style(&bodies[0]).is_string(), "{}", bodies[0]);
    assert_eq!(
        style(&bodies[0]),
        style(&bodies[1]),
        "one feeling per reply"
    );

    let events = session.events();
    // Beat 0 loses its tail silence only; Beat 1 gains the 700 ms pause.
    assert_eq!(
        spoken(&events),
        [
            beat_started(0, BEATS[0], 60_000),
            beat_started(1, BEATS[1], 60_700),
            SpeechSessionEvent::Done
        ]
    );
    assert_eq!(clips_ready(&events).concat().len(), 2);
}

#[tokio::test]
async fn a_slow_first_translation_does_not_hold_back_the_next_one() {
    // Beat 0's translation outlasts Beat 1's start, as with a reasoning model:
    // one after the other would leave silence between the beats.
    let preparer = Arc::new(ScriptedPreparer {
        slow_first: true,
        ..ScriptedPreparer::default()
    });
    let backend = Arc::new(ToneBackend::default());
    let mut session = Session::new(backend.clone(), preparer.clone(), RecordingSink::new(9));
    session.speech.settings = continuing_settings();
    let events = session.speak(&BEATS).await;

    let calls = preparer.calls.lock().expect("calls").clone();
    let [_, source, prepared] = calls[1].1.clone().expect("prior");
    assert_eq!(source, BEATS[0], "what she said is known");
    assert_eq!(prepared, "", "how it was prepared is not yet");
    assert_eq!(
        spoken(&events),
        [
            beat_started(0, BEATS[0], 60_000),
            beat_started(1, BEATS[1], 60_700),
            SpeechSessionEvent::Done
        ],
        "still in order"
    );
    let bodies = backend.bodies.lock().expect("bodies");
    let style = |body: &Value| body["options"]["style_instruct"].clone();
    assert_eq!(
        style(&bodies[0]),
        style(&bodies[1]),
        "one feeling per reply"
    );
}

#[tokio::test]
async fn action_only_trailing_beat_skips_tts_and_emits_zero_duration_beat_started() {
    let backend = Arc::new(ToneBackend::default());
    let session = Session::new(
        backend.clone(),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(9),
    );
    let events = session.speak(&[BEATS[0], " *smiles softly*", "..."]).await;
    assert_eq!(backend.inputs().len(), 1);
    assert_eq!(
        spoken(&events),
        [
            beat_started(0, BEATS[0], 60_000),
            beat_started(1, " *smiles softly*", 0),
            beat_started(2, "...", 0),
            SpeechSessionEvent::Done
        ]
    );
    assert_eq!(clips_ready(&events).concat().len(), 1);
}

#[tokio::test]
async fn a_wordless_tail_is_shown_but_not_spoken() {
    for tail in ["😊", " ♪", "...", "*grins*."] {
        let backend = Arc::new(ToneBackend::default());
        let preparer = Arc::new(ScriptedPreparer::default());
        let session = Session::new(backend.clone(), preparer.clone(), RecordingSink::new(9));
        let events = session.speak(&[BEATS[0], tail]).await;
        assert_eq!(backend.inputs().len(), 1, "{tail}");
        assert_eq!(preparer.calls.lock().expect("calls").len(), 1, "{tail}");
        assert_eq!(spoken(&events)[1], beat_started(1, tail, 0));
        assert_eq!(clips_ready(&events).concat().len(), 1, "{tail}");
    }
    // On its own it is all the reply has, so the engine gets to try.
    let backend = Arc::new(ToneBackend::default());
    let session = Session::new(
        backend.clone(),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(9),
    );
    session.speak(&["♪"]).await;
    assert_eq!(backend.inputs(), ["<♪>"]);
}

#[tokio::test]
async fn a_reply_with_nothing_to_say_is_revealed_and_records_no_clips() {
    let session = Session::new(
        Arc::new(ToneBackend::default()),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(9),
    );
    assert_eq!(
        session.speak(&["*waves*"]).await,
        [beat_started(0, "*waves*", 0), SpeechSessionEvent::Done]
    );
}

#[tokio::test]
async fn beat1_failure_emits_speech_error_and_returns_none_for_voice_clips() {
    for broken in ["boom", "untranslatable"] {
        let session = Session::new(
            Arc::new(ToneBackend::default()),
            Arc::new(ScriptedPreparer::default()),
            RecordingSink::new(9),
        );
        // The input stays open: a failure must not wait for the reply to end.
        let (tx, task) = session.start();
        send(&tx, &[BEATS[0], broken]);
        finish(task).await;
        drop(tx);
        let events = session.events();
        assert_eq!(events.len(), 2, "{broken}: {events:?}");
        assert_eq!(events[0], beat_started(0, BEATS[0], 60_000));
        assert!(
            matches!(&events[1], SpeechSessionEvent::Failed(_)),
            "{broken}: {events:?}"
        );
    }
}

#[tokio::test]
async fn an_unplayable_clip_fails_the_beat_and_leaves_the_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let mut session = Session::new(
        Arc::new(GarbageBackend),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(9),
    );
    session.speech.synth = session.speech.synth.with_cache(Arc::clone(&cache));
    let events = session.speak(&["Hi"]).await;
    assert!(
        matches!(events[..], [SpeechSessionEvent::Failed(_)]),
        "{events:?}"
    );
    let cached = std::fs::read_dir(cache.dir()).expect("cache dir").count();
    assert_eq!(cached, 0, "a retry must synthesize again");
}

#[tokio::test]
async fn clips_are_ready_before_the_reply_has_finished_playing() {
    let session = Session::new(
        Arc::new(ToneBackend::default()),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(1),
    );
    let (tx, task) = session.start();
    send(&tx, &BEATS);
    drop(tx);
    until(|| !clips_ready(&session.events()).is_empty()).await;
    session.speech.cancel.cancel();
    finish(task).await;
    let events = session.events();
    assert_eq!(clips_ready(&events).concat().len(), 2);
    assert_eq!(
        spoken(&events),
        [beat_started(0, BEATS[0], 60_000), SpeechSessionEvent::Done]
    );
}

/// Puts `session` into a slot as the active speech.
fn slot_of(session: &Session) -> Mutex<Option<ActiveSpeech>> {
    Mutex::new(Some(ActiveSpeech {
        turn_id: None,
        input: None,
        cancel: session.speech.cancel.clone(),
        sink: Arc::clone(&session.sink) as Arc<dyn VoiceSink>,
    }))
}

#[tokio::test]
async fn cancellation_stops_pending_beats_without_touching_next_session() {
    // While Beat 0 is prepared, while it waits to start, and after it.
    for stage in 0..3_usize {
        let preparer = Arc::new(ScriptedPreparer {
            stuck: stage == 0,
            ..ScriptedPreparer::default()
        });
        let session = Session::new(
            Arc::new(ToneBackend::default()),
            preparer.clone(),
            RecordingSink::new(usize::from(stage == 2)),
        );
        let slot = slot_of(&session);
        let (tx, task) = session.start();
        send(&tx, &BEATS[..1]);
        match stage {
            0 => until(|| !preparer.calls.lock().expect("calls").is_empty()).await,
            1 => until(|| !session.sink.queued_ms().is_empty()).await,
            _ => until(|| !session.events().is_empty()).await,
        }
        stop_speech_slot(&slot);
        assert_eq!(
            session.sink.stop_calls.load(Ordering::SeqCst),
            1,
            "silenced synchronously"
        );
        // Text that still arrives must not be spoken.
        let queued = session.sink.queued_ms().len();
        let _ = tx.send(SpeechBeat {
            index: 1,
            raw_text: BEATS[1].to_owned(),
        });
        drop(tx);
        finish(task).await;

        let mut expected = vec![SpeechSessionEvent::Done];
        if stage == 2 {
            expected.insert(0, beat_started(0, BEATS[0], 60_000));
        }
        assert_eq!(session.events(), expected, "stage {stage}");
        assert_eq!(session.sink.queued_ms().len(), queued, "stage {stage}");
        assert_eq!(session.sink.stop_calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn a_cancelled_session_cannot_queue_another_clip() {
    let sink = RecordingSink::new(9);
    let clip = || Clip::new(DecodedAudio::new(16_000, 1, vec![0.1; 16]));
    let cancel = CancellationToken::new();
    assert!(
        queue_clip(sink.as_ref(), &cancel, clip())
            .expect("queued")
            .is_some()
    );
    cancel.cancel();
    assert!(
        queue_clip(sink.as_ref(), &cancel, clip())
            .expect("skipped")
            .is_none()
    );
    assert_eq!(sink.queued_ms().len(), 1);
}

#[tokio::test]
async fn a_lost_output_device_ends_the_session_with_speech_error() {
    let session = Session::new(
        Arc::new(ToneBackend::default()),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(9),
    );
    session.sink.lost.store(true, Ordering::SeqCst);
    let (tx, task) = session.start();
    send(&tx, &BEATS[..1]);
    finish(task).await;
    drop(tx);
    let events = session.events();
    assert!(
        matches!(events[..], [SpeechSessionEvent::Failed(_)]),
        "{events:?}"
    );
}

#[tokio::test]
async fn later_beats_continue_the_previous_spoken_beat() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let backend = Arc::new(ToneBackend::default());
    let mut session = Session::new(
        backend.clone(),
        Arc::new(ScriptedPreparer::default()),
        RecordingSink::new(9),
    );
    session.speech.settings = continuing_settings();
    session.speech.synth = session.speech.synth.with_cache(Arc::clone(&cache));
    let events = session.speak(&[BEATS[0], " *nods* ", BEATS[1]]).await;

    let digests = clips_ready(&events).concat();
    let bodies = backend.bodies.lock().expect("bodies");
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0]["options"].get("continuation_audio").is_none());
    let path = cache.path_for_digest(&digests[0]);
    assert_eq!(
        bodies[1]["options"]["continuation_audio"],
        json!(path.to_str())
    );
    assert_eq!(
        bodies[1]["options"]["continuation_text"],
        bodies[0]["input"]
    );
}

#[test]
fn an_engine_without_continuation_speaks_the_whole_reply_as_one_clip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let synth = SpeechSynth::new(Arc::new(ToneBackend::default()))
        .with_cache(Arc::new(VoiceCache::new(dir.path())));
    let beats = |settings: &SpeechSettings| {
        let mode = beat_mode(&synth, &settings.tts);
        crate::tts::chunker::chunk_text(&BEATS.concat(), mode).len()
    };
    assert_eq!(beats(&speech_settings()), 1);
    assert_eq!(beats(&continuing_settings()), 2);
}

#[test]
fn only_the_turn_that_owns_the_speech_can_feed_it() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let slot = Mutex::new(Some(ActiveSpeech {
        turn_id: Some("t1".to_owned()),
        input: Some(SpeechInput {
            chunker: ProsodicChunker::new(BeatMode::Whole),
            beats: tx,
        }),
        cancel: CancellationToken::new(),
        sink: RecordingSink::new(0),
    }));
    feed_speech(&slot, "t0", "Old turn.");
    finish_speech(&slot, "t0");
    feed_speech(&slot, "t1", "Hi ");
    feed_speech(&slot, "t1", "there.");
    assert!(rx.try_recv().is_err(), "whole mode waits for the end");
    finish_speech(&slot, "t1");
    finish_speech(&slot, "t1");
    feed_speech(&slot, "t1", "Too late.");
    assert_eq!(rx.try_recv().expect("beat").raw_text, "Hi there.");
    assert_eq!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected));
}

#[test]
fn speech_lang_prefers_the_tts_language_then_the_reply_language() {
    let mut settings = Settings::default();
    settings.voice.lang = "zh-tw".to_owned();
    settings.tts.lang = "auto".to_owned();
    settings.llm.lang = "en".to_owned();
    assert_eq!(speech_lang(&settings), "en");
    settings.tts.lang = "ja".to_owned();
    assert_eq!(speech_lang(&settings), "ja");
    settings.tts.lang = "auto".to_owned();
    settings.llm.lang = "auto".to_owned();
    settings.app.lang.clear();
    assert_eq!(speech_lang(&settings), "ja");
}

#[test]
fn ledger_pairs_clips_and_reply_in_either_order() {
    let mut ledger = VoiceLedger::default();
    assert_eq!(ledger.reply_recorded("t1", "r1"), None);
    assert_eq!(
        ledger.clips_ready("t1", vec!["d".to_owned()]),
        Some(("r1".to_owned(), vec!["d".to_owned()]))
    );

    assert_eq!(ledger.clips_ready("t2", vec!["c".to_owned()]), None);
    assert_eq!(
        ledger.reply_recorded("t2", "r2"),
        Some(("r2".to_owned(), vec!["c".to_owned()]))
    );

    assert_eq!(ledger.clips_ready("t1", vec!["d2".to_owned()]), None);
}

#[test]
fn ledger_forgets_the_oldest_unpaired_turns_beyond_the_cap() {
    let mut ledger = VoiceLedger::default();
    for i in 0..=LEDGER_CAP {
        assert_eq!(
            ledger.reply_recorded(&format!("t{i}"), &format!("r{i}")),
            None
        );
    }
    assert_eq!(ledger.clips_ready("t0", vec!["d0".to_owned()]), None);
    let last = format!("t{LEDGER_CAP}");
    let last_reply = format!("r{LEDGER_CAP}");
    assert_eq!(
        ledger.clips_ready(&last, vec!["dl".to_owned()]),
        Some((last_reply, vec!["dl".to_owned()]))
    );
}

#[test]
fn record_turn_stores_the_reply_emotion() {
    let mut stores = stores_from(&ready_snapshot());
    let record = JsTurnRecord {
        turn_id: String::new(),
        user_text: "hi".to_owned(),
        reply_text: "Hey there!".to_owned(),
        emotion: "happy".to_owned(),
        completed: true,
        ..JsTurnRecord::default()
    };
    record_turn(&mut stores, &record, 42);
    assert_eq!(stores.session.history[0].emotion, "");
    assert_eq!(stores.session.history[1].emotion, "happy");
}

#[test]
fn a_replayed_reply_is_paired_with_the_line_it_answers_and_up_to_two_prior_turns() {
    let mut stores = stores_from(&ready_snapshot());
    let turn = |user: &str, reply: &str| JsTurnRecord {
        user_text: user.to_owned(),
        reply_text: reply.to_owned(),
        completed: true,
        ..JsTurnRecord::default()
    };
    record_turn(&mut stores, &turn("Turn 0", "Reply 0"), 1);
    record_turn(&mut stores, &turn("Turn 1", "Reply 1"), 2);
    record_turn(&mut stores, &turn("Turn 2", "Reply 2"), 3);
    let (ids, _) = record_turn(&mut stores, &turn("Did you sleep?", "I'm fine."), 4);
    let (entry, player_text, context) =
        reply_with_prompt(&stores.session.history, &ids.reply_id).expect("reply");
    assert_eq!(entry.text, "I'm fine.");
    assert_eq!(player_text, "Did you sleep?");
    assert_eq!(
        context,
        vec![
            ContextTurn {
                player: "Turn 1".to_owned(),
                line: "Reply 1".to_owned(),
            },
            ContextTurn {
                player: "Turn 2".to_owned(),
                line: "Reply 2".to_owned(),
            },
        ]
    );
}

#[test]
fn prior_turns_handles_orphan_user_and_assistant_entries() {
    let mut stores = stores_from(&ready_snapshot());
    stores.session.push_history("assistant", "Opening", 1, "");
    stores.session.push_history("user", "Lost turn", 2, "");
    stores.session.push_history("user", "Hey", 3, "");
    stores.session.push_history("assistant", "Hi!", 4, "");
    assert_eq!(
        prior_turns(&stores.session.history, 3),
        vec![
            ContextTurn {
                player: String::new(),
                line: "Opening".to_owned(),
            },
            ContextTurn {
                player: "Lost turn".to_owned(),
                line: String::new(),
            },
            ContextTurn {
                player: "Hey".to_owned(),
                line: "Hi!".to_owned(),
            },
        ]
    );
}

#[test]
fn replay_plan_uses_recorded_clips_when_all_are_cached() {
    let entry = HistoryEntry {
        id: "h1".to_owned(),
        role: "assistant".to_owned(),
        text: "Hi! How are you?".to_owned(),
        at_ms: 1,
        favorite: false,
        voice_clips: vec!["a".to_owned(), "b".to_owned()],
        emotion: "happy".to_owned(),
    };
    assert_eq!(
        replay_plan(&entry, |_| true),
        ReplayPlan::Clips(vec!["a".to_owned(), "b".to_owned()])
    );
}

#[test]
fn replay_plan_falls_back_when_any_clip_is_missing() {
    let entry = HistoryEntry {
        id: "h1".to_owned(),
        role: "assistant".to_owned(),
        text: "Hi! How are you?".to_owned(),
        at_ms: 1,
        favorite: false,
        voice_clips: vec!["a".to_owned(), "b".to_owned()],
        emotion: "happy".to_owned(),
    };
    assert_eq!(replay_plan(&entry, |d| d == "a"), ReplayPlan::Speak);

    let no_clips = HistoryEntry {
        voice_clips: Vec::new(),
        ..entry
    };
    assert_eq!(replay_plan(&no_clips, |_| true), ReplayPlan::Speak);
}

#[tokio::test]
async fn play_cached_clips_queues_all_digests_gaplessly_in_order() {
    use crate::tts::VoiceCacheKey;

    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let put = |text: &str, ms: usize| {
        let key = VoiceCacheKey::new("openai", "v", "", text);
        cache.put(&key, &tone_wav(ms)).expect("put");
        key.digest_hex()
    };
    let digests = vec![
        put("one", 200),
        "missing-digest".to_owned(),
        put("two", 300),
    ];
    let sink = RecordingSink::new(0);
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let cancel = CancellationToken::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        play_cached_clips(Arc::clone(&cache), digests, output, cancel),
    )
    .await
    .expect("waits for nothing");
    // The second clip gets the same pause as when it was first spoken.
    assert_eq!(sink.queued_ms(), [200, 1_000]);
    assert_eq!(sink.played.load(Ordering::SeqCst), 0, "never interrupts");
}
