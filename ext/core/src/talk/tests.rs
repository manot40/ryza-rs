use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::audio::decoder::DecodedAudio;
use crate::audio::mixer::AudioMixerResult;
use crate::state::config::TtsConfig;
use crate::state::game::BagOwner;
use crate::state::session::HistoryEntry;
use crate::tts::backend::{TtsBackend, pcm_to_wav};
use crate::tts::prepare::{BeatPrior, PassThroughPreparer, PreparedLine};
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

/// 20 ms of 16 kHz mono silence as a WAV file.
fn short_wav() -> Vec<u8> {
    pcm_to_wav(&vec![0_u8; 640], 16_000, 1, 16)
}

/// Returns a one-minute WAV for every request, recording the spoken texts: a
/// test that waited for the clip to end would time out.
struct WavBackend {
    texts: Arc<Mutex<Vec<String>>>,
}

impl TtsBackend for WavBackend {
    fn synthesize(&self, request: TtsRequest) -> BoxFuture<'_, Result<Vec<u8>, TtsError>> {
        Box::pin(async move {
            let text = match request {
                TtsRequest::Http(http) => http
                    .body
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                TtsRequest::Voicevox { text, .. } => text,
            };
            self.texts.lock().expect("texts").push(text);
            Ok(pcm_to_wav(&vec![0_u8; 60 * 32_000], 16_000, 1, 16))
        })
    }
}

/// Records the clips sent to the Voice bus.
#[derive(Default)]
struct RecordingSink {
    played: Mutex<Vec<usize>>,
    stopped: AtomicBool,
    stop_calls: AtomicUsize,
    speaking: AtomicBool,
}

impl RecordingSink {
    fn stop_calls(&self) -> usize {
        self.stop_calls.load(Ordering::SeqCst)
    }
}

impl VoiceSink for RecordingSink {
    fn play_voice(&self, clip: Clip) -> AudioMixerResult<()> {
        self.played.lock().expect("played").push(clip.frames());
        self.speaking.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn queue_voice(&self, _id: u64, clip: Clip) -> AudioMixerResult<()> {
        self.play_voice(clip)
    }

    fn wait_voice_started<'a>(
        &'a self,
        _id: u64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }

    fn stop_voice(&self) {
        self.stop_calls.fetch_add(1, Ordering::SeqCst);
        self.stopped.store(true, Ordering::SeqCst);
        self.speaking.store(false, Ordering::SeqCst);
    }

    fn is_voice_speaking(&self) -> bool {
        self.speaking.load(Ordering::SeqCst)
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

#[tokio::test]
async fn run_reply_speech_returns_the_clip_as_soon_as_it_plays() {
    let texts = Arc::new(Mutex::new(Vec::new()));
    let synth = SpeechSynth::new(Arc::new(WavBackend {
        texts: Arc::clone(&texts),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let digest = tokio::time::timeout(
        Duration::from_secs(5),
        run_reply_speech(
            synth,
            speech_settings(),
            "Hi! Ready?".to_owned(),
            Some("happy".to_owned()),
            output,
            CancellationToken::new(),
            Arc::new(PassThroughPreparer),
            Some(started_tx),
        ),
    )
    .await
    .expect("speech finishes")
    .expect("digest");
    assert!(started_rx.await.expect("start notified").expect("plays") > 0);
    assert_eq!(*texts.lock().expect("texts"), vec!["Hi! Ready?"]);
    assert_eq!(sink.played.lock().expect("played").len(), 1);
    assert!(!sink.stopped.load(Ordering::SeqCst), "not cancelled");
    assert!(!digest.is_empty());
}

#[tokio::test]
async fn cancellation_returns_without_contacting_the_voice_sink() {
    let synth = SpeechSynth::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let digest = tokio::time::timeout(
        Duration::from_secs(5),
        run_reply_speech(
            synth,
            speech_settings(),
            "hello".to_owned(),
            None,
            output,
            cancel,
            Arc::new(PassThroughPreparer),
            None,
        ),
    )
    .await
    .expect("speech stops");
    assert!(digest.is_none());
    assert_eq!(
        sink.stop_calls(),
        0,
        "the caller stops speech synchronously"
    );
    assert!(!sink.stopped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn stopping_active_speech_stops_voice_synchronously_without_silencing_the_next_play() {
    let synth = SpeechSynth::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let cancel = CancellationToken::new();
    let slot = Mutex::new(Some(ActiveSpeech {
        cancel: cancel.clone(),
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
    }));
    let task = tokio::spawn(run_reply_speech(
        synth,
        speech_settings(),
        "slow".to_owned(),
        None,
        output,
        cancel,
        Arc::new(SleepyPreparer),
        None,
    ));
    tokio::task::yield_now().await;

    stop_speech_slot(&slot);
    assert_eq!(sink.stop_calls(), 1, "stop_voice is called synchronously");
    assert!(!sink.is_voice_speaking());

    let next = Clip::new(DecodedAudio::new(16_000, 1, vec![0.1_f32; 16]));
    sink.play_voice(next).expect("play next clip");
    assert!(sink.is_voice_speaking());
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("old speech stops")
        .expect("task");
    assert!(sink.is_voice_speaking());
    assert_eq!(sink.stop_calls(), 1);
    assert_eq!(*sink.played.lock().expect("played"), vec![16]);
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

struct SleepyPreparer;

impl LinePreparer for SleepyPreparer {
    fn prepare_beat<'a>(
        &'a self,
        text: &'a str,
        emotion: &'a str,
        prior: Option<BeatPrior<'a>>,
    ) -> BoxFuture<'a, Option<PreparedLine>> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            PassThroughPreparer.prepare_beat(text, emotion, prior).await
        })
    }
}

struct DropSighPreparer;

impl LinePreparer for DropSighPreparer {
    fn prepare_beat<'a>(
        &'a self,
        text: &'a str,
        emotion: &'a str,
        prior: Option<BeatPrior<'a>>,
    ) -> BoxFuture<'a, Option<PreparedLine>> {
        let spoken = if text == "*sigh*" { "" } else { text };
        PassThroughPreparer.prepare_beat(spoken, emotion, prior)
    }
}

#[tokio::test]
async fn cancel_during_prepare_returns_without_playing() {
    let synth = SpeechSynth::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let cancel = CancellationToken::new();
    let task = tokio::spawn(run_reply_speech(
        synth,
        speech_settings(),
        "slow".to_owned(),
        None,
        output,
        cancel.clone(),
        Arc::new(SleepyPreparer),
        None,
    ));
    tokio::task::yield_now().await;
    cancel.cancel();
    let digest = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancels promptly")
        .expect("task");
    assert!(digest.is_none());
    assert!(sink.played.lock().expect("played").is_empty());
}

#[tokio::test]
async fn an_empty_prepared_reply_is_skipped() {
    let texts = Arc::new(Mutex::new(Vec::new()));
    let synth = SpeechSynth::new(Arc::new(WavBackend {
        texts: Arc::clone(&texts),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let digest = tokio::time::timeout(
        Duration::from_secs(5),
        run_reply_speech(
            synth,
            speech_settings(),
            "*sigh*".to_owned(),
            None,
            output,
            CancellationToken::new(),
            Arc::new(DropSighPreparer),
            None,
        ),
    )
    .await
    .expect("speech finishes");
    assert!(digest.is_none());
    assert!(texts.lock().expect("texts").is_empty());
    assert!(sink.played.lock().expect("played").is_empty());
}

/// Fails every line, like a translator that timed out.
struct FailingPreparer;

impl LinePreparer for FailingPreparer {
    fn prepare_beat<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Option<BeatPrior<'a>>,
    ) -> BoxFuture<'a, Option<PreparedLine>> {
        Box::pin(async { None })
    }
}

#[tokio::test]
async fn a_failed_translation_is_reported_and_stays_silent() {
    let texts = Arc::new(Mutex::new(Vec::new()));
    let synth = SpeechSynth::new(Arc::new(WavBackend {
        texts: Arc::clone(&texts),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let digest = run_reply_speech(
        synth,
        speech_settings(),
        "Hi".to_owned(),
        None,
        output,
        CancellationToken::new(),
        Arc::new(FailingPreparer),
        Some(started_tx),
    )
    .await;
    assert_eq!(digest, None);
    assert_eq!(started_rx.await, Ok(Err(TalkError::VoiceFailed)));
    assert!(texts.lock().expect("texts").is_empty(), "not synthesized");
    assert!(sink.played.lock().expect("played").is_empty());
}

/// Answers with bytes that are not audio.
struct GarbageBackend;

impl TtsBackend for GarbageBackend {
    fn synthesize(&self, _: TtsRequest) -> BoxFuture<'_, Result<Vec<u8>, TtsError>> {
        Box::pin(async { Ok(b"not audio".to_vec()) })
    }
}

#[tokio::test]
async fn an_unplayable_clip_is_reported_and_leaves_the_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let synth = SpeechSynth::new(Arc::new(GarbageBackend)).with_cache(Arc::clone(&cache));
    let output = SpeechOutput {
        sink: Arc::new(RecordingSink::default()),
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let digest = run_reply_speech(
        synth,
        speech_settings(),
        "Hi".to_owned(),
        None,
        output,
        CancellationToken::new(),
        Arc::new(PassThroughPreparer),
        Some(started_tx),
    )
    .await;
    assert_eq!(digest, None);
    assert_eq!(started_rx.await, Ok(Err(TalkError::VoiceFailed)));
    let cached = std::fs::read_dir(cache.dir()).expect("cache dir").count();
    assert_eq!(cached, 0, "a retry must synthesize again");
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
async fn play_cached_clips_plays_every_cached_digest_in_order() {
    use crate::tts::VoiceCacheKey;

    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let k1 = VoiceCacheKey::new("openai", "v", "", "one");
    let k2 = VoiceCacheKey::new("openai", "v", "", "two");
    let wav = short_wav();
    cache.put(&k1, &wav).expect("put k1");
    cache.put(&k2, &wav).expect("put k2");

    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let played = play_cached_clips(
        Arc::clone(&cache),
        vec![
            k1.digest_hex(),
            "missing-digest".to_owned(),
            k2.digest_hex(),
        ],
        output,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(played, vec![k1.digest_hex(), k2.digest_hex()]);
    assert_eq!(sink.played.lock().expect("played").len(), 2);
}
