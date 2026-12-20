use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::audio::decoder::DecodedAudio;
use crate::audio::voice_player::VoicePlayerError;
use crate::state::config::TtsConfig;
use crate::state::game::BagOwner;
use crate::state::session::HistoryEntry;
use crate::tts::prepare::PassThroughPreparer;
use crate::tts::{TtsError, TtsRequest, pcm_to_wav};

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

/// Returns a short WAV for every request, recording the spoken texts.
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
            Ok(short_wav())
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
    fn play_voice(&self, clip: Clip) -> Result<(), VoicePlayerError> {
        self.played.lock().expect("played").push(clip.frames());
        self.speaking.store(true, Ordering::SeqCst);
        Ok(())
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
async fn run_speech_plays_every_sentence_in_arrival_order() {
    let texts = Arc::new(Mutex::new(Vec::new()));
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::clone(&texts),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(TtsSentence::new(0, "one", None)).expect("send");
    tx.send(TtsSentence::new(1, "two", Some("happy")))
        .expect("send");
    drop(tx);
    let digests = tokio::time::timeout(
        Duration::from_secs(5),
        run_speech(
            queue,
            speech_settings(),
            rx,
            output,
            CancellationToken::new(),
            Arc::new(PassThroughPreparer),
        ),
    )
    .await
    .expect("speech finishes");
    assert_eq!(*texts.lock().expect("texts"), vec!["one", "two"]);
    assert_eq!(sink.played.lock().expect("played").len(), 2);
    assert!(!sink.stopped.load(Ordering::SeqCst), "not cancelled");
    assert_eq!(digests.len(), 2);
    assert!(!digests[0].is_empty());
    assert!(!digests[1].is_empty());
    assert_ne!(digests[0], digests[1]);
}

#[tokio::test]
async fn cancellation_returns_without_contacting_the_voice_sink() {
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (_tx, rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let task = tokio::spawn(run_speech(
        queue,
        speech_settings(),
        rx,
        output,
        cancel.clone(),
        Arc::new(PassThroughPreparer),
    ));
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("speech stops")
        .expect("task");
    assert_eq!(
        sink.stop_calls(),
        0,
        "the caller stops speech synchronously"
    );
    assert!(!sink.stopped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn stopping_active_speech_stops_voice_synchronously_without_silencing_the_next_play() {
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let slot = Mutex::new(Some(ActiveSpeech {
        turn_id: "old".to_owned(),
        sentences: Some(tx),
        cancel: cancel.clone(),
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
    }));
    let task = tokio::spawn(run_speech(
        queue,
        speech_settings(),
        rx,
        output,
        cancel,
        Arc::new(PassThroughPreparer),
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

struct DelayFirstPreparer;

impl LinePreparer for DelayFirstPreparer {
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        _previous: Option<&'a str>,
        _emotion: &'a str,
    ) -> BoxFuture<'a, String> {
        let owned = text.to_owned();
        Box::pin(async move {
            if owned == "one" {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            format!("{owned}!")
        })
    }
}

struct SleepyPreparer;

impl LinePreparer for SleepyPreparer {
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        _previous: Option<&'a str>,
        _emotion: &'a str,
    ) -> BoxFuture<'a, String> {
        let owned = text.to_owned();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            owned
        })
    }
}

struct DropSighPreparer;

impl LinePreparer for DropSighPreparer {
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        _previous: Option<&'a str>,
        _emotion: &'a str,
    ) -> BoxFuture<'a, String> {
        let owned = if text == "*sigh*" {
            String::new()
        } else {
            text.to_owned()
        };
        Box::pin(async move { owned })
    }
}

#[tokio::test]
async fn prepare_completing_out_of_order_still_plays_in_index_order() {
    let texts = Arc::new(Mutex::new(Vec::new()));
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::clone(&texts),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(TtsSentence::new(0, "one", None)).expect("send");
    tx.send(TtsSentence::new(1, "two", None)).expect("send");
    drop(tx);
    let _digests = tokio::time::timeout(
        Duration::from_secs(5),
        run_speech(
            queue,
            speech_settings(),
            rx,
            output,
            CancellationToken::new(),
            Arc::new(DelayFirstPreparer),
        ),
    )
    .await
    .expect("speech finishes");
    assert_eq!(*texts.lock().expect("texts"), vec!["one!", "two!"]);
}

#[tokio::test]
async fn cancel_during_prepare_returns_without_playing() {
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let task = tokio::spawn(run_speech(
        queue,
        speech_settings(),
        rx,
        output,
        cancel.clone(),
        Arc::new(SleepyPreparer),
    ));
    tx.send(TtsSentence::new(0, "slow", None)).expect("send");
    tokio::task::yield_now().await;
    cancel.cancel();
    let digests = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancels promptly")
        .expect("task");
    assert!(digests.is_empty());
    assert!(sink.played.lock().expect("played").is_empty());
}

#[tokio::test]
async fn an_empty_prepared_line_is_skipped() {
    let texts = Arc::new(Mutex::new(Vec::new()));
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::clone(&texts),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(TtsSentence::new(0, "*sigh*", None)).expect("send");
    tx.send(TtsSentence::new(1, "next", None)).expect("send");
    drop(tx);
    let _digests = tokio::time::timeout(
        Duration::from_secs(5),
        run_speech(
            queue,
            speech_settings(),
            rx,
            output,
            CancellationToken::new(),
            Arc::new(DropSighPreparer),
        ),
    )
    .await
    .expect("speech finishes");
    assert_eq!(*texts.lock().expect("texts"), vec!["next"]);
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
    assert_eq!(
        replay_plan(&entry, |d| d == "a"),
        ReplayPlan::Speak(crate::ai::parsers::split_sentences(&entry.text))
    );

    let no_clips = HistoryEntry {
        voice_clips: Vec::new(),
        ..entry
    };
    assert_eq!(
        replay_plan(&no_clips, |_| true),
        ReplayPlan::Speak(crate::ai::parsers::split_sentences(&no_clips.text))
    );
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

#[tokio::test]
async fn close_speech_input_closes_matching_turn_only_and_lets_run_speech_finish() {
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let sink = Arc::new(RecordingSink::default());
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(TtsSentence::new(0, "one", None)).expect("send");
    tx.send(TtsSentence::new(1, "two", None)).expect("send");
    let cancel = CancellationToken::new();
    let slot = Mutex::new(Some(ActiveSpeech {
        turn_id: "t1".to_owned(),
        sentences: Some(tx),
        cancel: cancel.clone(),
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
    }));

    let task = tokio::spawn(run_speech(
        queue,
        speech_settings(),
        rx,
        output,
        cancel,
        Arc::new(PassThroughPreparer),
    ));

    close_speech_slot(&slot, "other");
    assert!(
        slot.lock()
            .expect("slot")
            .as_ref()
            .expect("active")
            .sentences
            .is_some(),
        "non-matching turn stays open"
    );

    close_speech_slot(&slot, "t1");
    assert!(
        slot.lock()
            .expect("slot")
            .as_ref()
            .expect("active")
            .sentences
            .is_none(),
        "matching turn sender dropped"
    );

    let digests = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("run_speech finishes once sender closes")
        .expect("task");
    assert_eq!(digests.len(), 2);
    assert!(!digests[0].is_empty() && !digests[1].is_empty());
    assert_ne!(digests[0], digests[1]);
}

struct BlockSecondPreparer;

impl LinePreparer for BlockSecondPreparer {
    fn prepare<'a>(
        &'a self,
        text: &'a str,
        _previous: Option<&'a str>,
        _emotion: &'a str,
    ) -> BoxFuture<'a, String> {
        let owned = text.to_owned();
        Box::pin(async move {
            if owned == "two" {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            owned
        })
    }
}

struct NotifyingSink {
    inner: RecordingSink,
    played_once: Arc<tokio::sync::Notify>,
}

impl VoiceSink for NotifyingSink {
    fn play_voice(&self, clip: Clip) -> Result<(), VoicePlayerError> {
        let result = self.inner.play_voice(clip);
        self.played_once.notify_waiters();
        result
    }

    fn stop_voice(&self) {
        self.inner.stop_voice();
    }

    fn is_voice_speaking(&self) -> bool {
        self.inner.is_voice_speaking()
    }
}

#[tokio::test]
async fn cancel_during_prepare_returns_already_played_digests() {
    let queue = SentenceTtsQueue::new(Arc::new(WavBackend {
        texts: Arc::new(Mutex::new(Vec::new())),
    }));
    let played_once = Arc::new(tokio::sync::Notify::new());
    let sink = Arc::new(NotifyingSink {
        inner: RecordingSink::default(),
        played_once: Arc::clone(&played_once),
    });
    let output = SpeechOutput {
        sink: Arc::clone(&sink) as Arc<dyn VoiceSink>,
        sample_rate: 16_000,
        fx: PlaybackFx::default(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let task = tokio::spawn(run_speech(
        queue,
        speech_settings(),
        rx,
        output,
        cancel.clone(),
        Arc::new(BlockSecondPreparer),
    ));
    tx.send(TtsSentence::new(0, "one", None)).expect("send");
    tx.send(TtsSentence::new(1, "two", None)).expect("send");

    tokio::time::timeout(Duration::from_secs(5), played_once.notified())
        .await
        .expect("first sentence plays");
    cancel.cancel();

    let digests = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancels promptly")
        .expect("task");
    assert_eq!(digests.len(), 1);
    assert!(!digests[0].is_empty());
}
