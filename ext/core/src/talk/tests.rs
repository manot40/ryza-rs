use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;

use crate::audio::voice_player::VoicePlayerError;
use crate::state::config::TtsConfig;
use crate::state::session::HistoryEntry;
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
    let request = build_chat_request(&snapshot, None, " turn-1 ", "  hello  ").expect("request");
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
        build_chat_request(&snapshot, None, "t", "hi"),
        Err(TalkError::NoApiKey)
    );
}

#[test]
fn build_chat_request_rejects_an_unaffordable_turn() {
    let mut snapshot = ready_snapshot();
    snapshot.game.stamina = 0;
    assert_eq!(
        build_chat_request(&snapshot, None, "t", "hi"),
        Err(TalkError::NoStamina)
    );
}

#[test]
fn build_chat_request_rejects_blank_text() {
    let snapshot = ready_snapshot();
    assert_eq!(
        build_chat_request(&snapshot, None, "t", "   "),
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
            voice_key: None,
            favorite: false,
        });
    }
    let request = build_chat_request(&snapshot, None, "t", "next").expect("request");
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
fn talk_error_codes_are_stable_for_the_tsx_loop() {
    assert_eq!(String::from(TalkError::NoApiKey), "no-key");
    assert_eq!(String::from(TalkError::NoStamina), "no-stamina");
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
}

impl VoiceSink for RecordingSink {
    fn play_voice(&self, clip: Clip) -> Result<(), VoicePlayerError> {
        self.played.lock().expect("played").push(clip.frames());
        Ok(())
    }

    fn stop_voice(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn is_voice_speaking(&self) -> bool {
        false
    }
}

fn speech_settings() -> SpeechSettings {
    SpeechSettings {
        tts: TtsConfig {
            provider: "openai-speech".to_owned(),
            base_url: "http://localhost:1234/v1".to_owned(),
            api_key: "test-key".to_owned(),
            mode: "preset".to_owned(),
            model_preset: "tts-model".to_owned(),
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
    tokio::time::timeout(
        Duration::from_secs(5),
        run_speech(
            queue,
            speech_settings(),
            rx,
            output,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("speech finishes");
    assert_eq!(*texts.lock().expect("texts"), vec!["one", "two"]);
    assert_eq!(sink.played.lock().expect("played").len(), 2);
    assert!(!sink.stopped.load(Ordering::SeqCst), "not cancelled");
}

#[tokio::test]
async fn run_speech_stops_the_voice_bus_when_cancelled() {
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
    ));
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("speech stops")
        .expect("task");
    assert!(sink.stopped.load(Ordering::SeqCst), "voice bus silenced");
}

#[test]
fn speech_lang_prefers_the_voice_locale_then_the_reply_language() {
    let mut settings = Settings::default();
    settings.voice.lang = "auto".to_owned();
    settings.llm.lang = "en".to_owned();
    assert_eq!(speech_lang(&settings), "en");
    settings.voice.lang = "ja".to_owned();
    assert_eq!(speech_lang(&settings), "ja");
}
