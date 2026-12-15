use super::*;
use futures_util::future::BoxFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

fn preset_config(provider: &str) -> TtsConfig {
    TtsConfig {
        provider: provider.to_owned(),
        provider_style: "default".to_owned(),
        base_url: "http://localhost:1234/v1".to_owned(),
        api_key: "test-key".to_owned(),
        mode: "preset".to_owned(),
        model_clone: "voice-clone-model".to_owned(),
        model_preset: "tts-model".to_owned(),
        preset_voice: "Chloe".to_owned(),
        reference: String::new(),
        style_hint: String::new(),
        mode_hints: BTreeMap::new(),
        qwen_base_url: String::new(),
        qwen_api_key: String::new(),
        qwen_model: "qwen3-tts-flash".to_owned(),
        qwen_voice: "Cherry".to_owned(),
        qwen_clone_target: String::new(),
        fish_model: "s2.1-pro-free".to_owned(),
        fish_voice: "fish-voice".to_owned(),
        voicevox_base_url: "http://127.0.0.1:50021/".to_owned(),
        voicevox_voice: "0".to_owned(),
        aivis_base_url: "http://127.0.0.1:10101/".to_owned(),
        aivis_voice: "0".to_owned(),
        lang: "auto".to_owned(),
    }
}

#[test]
fn normalize_emotion_maps_canonical_names_and_aliases() {
    assert_eq!(normalize_emotion("happy"), "happy");
    assert_eq!(normalize_emotion("  LAUGHING "), "laughing");
    assert_eq!(normalize_emotion("smile"), "happy");
    assert_eq!(normalize_emotion("chuckle"), "laughing");
    assert_eq!(normalize_emotion("smug"), "tease");
    assert_eq!(normalize_emotion("embarrassed"), "shy");
    assert_eq!(normalize_emotion("love"), "cuddle");
    assert_eq!(normalize_emotion("sorrow"), "sad");
    assert_eq!(normalize_emotion("sob"), "crying");
    assert_eq!(normalize_emotion("mad"), "angry");
    assert_eq!(normalize_emotion("calm"), "neutral");
    assert_eq!(normalize_emotion("brand-new"), "neutral");
    assert_eq!(normalize_emotion(""), "neutral");
}

#[test]
fn emotion_prompts_are_localized_and_neutral_is_empty() {
    assert_eq!(emotion_prompt("neutral", "ja"), "");
    assert_eq!(emotion_prompt("", "en"), "");
    let ja = emotion_prompt("happy", "ja");
    assert!(ja.contains("明るく"), "ja prompt: {ja}");
    let en = emotion_prompt("happy", "en-US");
    assert!(en.contains("cheerfully"), "en prompt: {en}");
    let zh = emotion_prompt("happy", "zh");
    assert!(zh.contains("欢快"), "zh prompt: {zh}");
    assert!(emotion_prompt("angry", "ja").contains("怒り"));
}

#[test]
fn model_family_predicates_match_legacy_patterns() {
    assert!(is_fish_s2_model("s2.1-pro-free"));
    assert!(is_fish_s2_model("fish-audio/s2.1-pro-free:free"));
    assert!(is_fish_s2_model("fishaudio-s21pro-flash"));
    assert!(!is_fish_s2_model("s1-pro"));
    assert!(is_fish_drama3_model("fish-audio/drama-3:free"));
    assert!(is_fish_drama3_model("drama_3"));
    assert!(!is_fish_drama3_model("drama-4"));
    assert!(is_minimax_model("minimax-speech-02"));
    assert!(is_qwen_family("qwen", "anything"));
    assert!(is_qwen_family("x", "cosyvoice-v2"));
    assert!(!is_qwen_family("fish", "s2.1-pro-free"));
    assert!(is_openai_audio_family("openai", "gpt-4o-mini-audio"));
    assert!(!is_openai_audio_family("openai-speech", "gpt-4o-audio"));
    assert!(is_openai_audio_family("custom", "gpt-4o-audio-preview"));
    assert!(is_irodori_model("irodori-tts-v2"));
    assert!(is_voicevox_family("aivis"));
    assert!(is_voicevox_family("VOICEVOX"));
}

#[test]
fn voicevox_strategy_maps_emotion_to_acoustic_parameters() {
    let context = EmotionContext {
        text: "hello",
        emotion: Some("happy"),
        mode: Some("chat"),
        lang: Some("ja"),
        model: "",
        provider: "voicevox",
    };
    let adaptation = resolve_emotion_adaptation(&context, None);
    let adjustment = adaptation.voicevox.expect("voicevox adjustment");
    assert!((adjustment.intonation_scale - 1.15).abs() < 1.0e-6);
    assert!((adjustment.speed_scale - 1.04).abs() < 1.0e-6);
    assert!((adjustment.pitch_scale - 0.0).abs() < 1.0e-6);
    assert!((adjustment.volume_scale - 1.0).abs() < 1.0e-6);

    let angry = resolve_emotion_adaptation(
        &EmotionContext {
            emotion: Some("angry"),
            ..context
        },
        None,
    );
    let angry = angry.voicevox.expect("angry adjustment");
    assert!((angry.intonation_scale - 1.25).abs() < 1.0e-6);
    assert!((angry.volume_scale - 1.1).abs() < 1.0e-6);

    let neutral = resolve_emotion_adaptation(
        &EmotionContext {
            emotion: Some("neutral"),
            ..context
        },
        None,
    );
    assert!(neutral.voicevox.is_none());
}

#[test]
fn drama3_and_minimax_strategies_adapt_text_and_payload() {
    let drama_context = EmotionContext {
        text: "say hi",
        emotion: Some("happy"),
        mode: Some("asmr"),
        lang: Some("en"),
        model: "fish-audio/drama-3",
        provider: "fish",
    };
    let adaptation = resolve_emotion_adaptation(&drama_context, Some("base"));
    assert_eq!(
        adaptation.text.as_deref(),
        Some(
            "[cheerful and bright, upbeat tone, whispering softly, close and intimate] <whisper>say hi</whisper>"
        )
    );
    assert_eq!(
        adaptation.instruction.as_deref(),
        Some("base cheerfully, in an upbeat and joyful tone")
    );

    let minimax_context = EmotionContext {
        text: "hey",
        emotion: Some("tease"),
        mode: None,
        lang: Some("en"),
        model: "minimax-speech-02",
        provider: "fish",
    };
    let adaptation = resolve_emotion_adaptation(&minimax_context, None);
    assert_eq!(
        adaptation.payload.get("emotion").map(String::as_str),
        Some("surprised")
    );
    assert!(
        adaptation
            .instruction
            .as_deref()
            .is_some_and(|value| value.contains("teasing"))
    );
}

#[test]
fn irodori_qwen_and_openai_strategies_resolve_in_legacy_order() {
    let irodori = resolve_emotion_adaptation(
        &EmotionContext {
            text: "hi",
            emotion: Some("happy"),
            mode: None,
            lang: Some("ja"),
            model: "irodori-tts",
            provider: "openai-speech",
        },
        Some("base"),
    );
    assert_eq!(irodori.instruction.as_deref(), Some("base 元気に"));

    let qwen = resolve_emotion_adaptation(
        &EmotionContext {
            text: "hi",
            emotion: Some("happy"),
            mode: None,
            lang: Some("ja"),
            model: "qwen3-tts-instruct",
            provider: "qwen",
        },
        Some("style"),
    );
    assert!(
        qwen.instruction
            .as_deref()
            .is_some_and(|value| value.starts_with("style "))
    );

    let openai = resolve_emotion_adaptation(
        &EmotionContext {
            text: "hi",
            emotion: Some("happy"),
            mode: None,
            lang: Some("en"),
            model: "gpt-4o-audio-preview",
            provider: "openai",
        },
        None,
    );
    assert!(
        openai
            .instruction
            .as_deref()
            .is_some_and(|value| value.contains("Tone/emotion directive: cheerfully"))
    );
}

#[test]
fn provider_url_helpers_match_legacy_tts_ts() {
    assert_eq!(
        qwen_api_root("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        "https://dashscope.aliyuncs.com"
    );
    assert_eq!(
        qwen_api_root("https://dashscope.aliyuncs.com/api/v1/services/audio/tts/SpeechSynthesizer"),
        "https://dashscope.aliyuncs.com"
    );
    assert_eq!(
        qwen_tts_url("https://dashscope.aliyuncs.com", "qwen3-tts-flash"),
        "https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation"
    );
    assert_eq!(
        qwen_default_voice("cosyvoice-v2", "Cherry"),
        "longanhuan_v3.6"
    );
    assert_eq!(qwen_default_voice("qwen3-tts-flash", ""), "Cherry");
    assert!(!qwen_wants_instructions("qwen3-tts-flash"));
    assert!(qwen_wants_instructions("qwen3-tts-instruct-flash"));

    assert_eq!(fish_api_root(""), FISH_DEFAULT_BASE);
    assert_eq!(
        fish_api_root("https://api.fish.audio/v1/tts"),
        FISH_MODERN_BASE
    );
    assert_eq!(fish_api_style(FISH_MODERN_BASE), FishApiStyle::Modern);
    assert_eq!(
        fish_tts_url("https://api.fish.audio"),
        "https://api.fish.audio/v1/tts"
    );
    assert_eq!(
        fish_tts_url("https://fishaudio.org"),
        "https://fishaudio.org/api/open/v1/speech/tts"
    );
    assert_eq!(fish_language("ja"), "ja");
    assert_eq!(fish_language("zh-tw"), "zh-TW");
    assert_eq!(fish_language("xx"), "");
    assert_eq!(fish_emotion("laughing"), "happy");
    assert_eq!(fish_emotion("tease"), "surprised");
}

#[test]
fn pcm_to_wav_writes_valid_header() {
    let pcm = vec![0_u8, 1, 2, 3];
    let wav = pcm_to_wav(&pcm, 24_000, 1, 16);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[12..16], b"fmt ");
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1);
    assert_eq!(
        u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
        24_000
    );
    assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 4);
    assert_eq!(&wav[44..], &pcm[..]);
}

#[test]
fn base64_roundtrips_various_lengths_and_rejects_garbage() {
    for payload in [
        b"".as_slice(),
        b"a".as_slice(),
        b"ab".as_slice(),
        b"abc".as_slice(),
        b"hello world".as_slice(),
    ] {
        let encoded = base64_encode(payload);
        assert_eq!(base64_decode(&encoded).expect("decode"), payload);
    }
    assert_eq!(base64_encode(b"Man"), "TWFu");
    assert!(matches!(
        base64_decode("!!!not-base64!!!"),
        Err(TtsError::InvalidResponse(_))
    ));
    assert!(matches!(
        base64_decode("abc"),
        Err(TtsError::InvalidResponse(_))
    ));
}

#[test]
fn tts_style_for_combines_base_and_mode_hint() {
    let mut tts = preset_config("openai-speech");
    tts.style_hint = "base hint".to_owned();
    assert_eq!(tts_style_for("chat", &tts), "base hint");
    assert!(tts_style_for("story", &tts).starts_with("base hint 少し抑揚"));
    tts.mode_hints
        .insert("story".to_owned(), "custom".to_owned());
    assert_eq!(tts_style_for("story", &tts), "base hint custom");
}

#[test]
fn prepare_openai_speech_builds_speech_request() {
    let mut tts = preset_config("openai-speech");
    tts.style_hint = "warm".to_owned();
    let prepared = prepare_tts_request(&tts, "Hello there", "en", "chat", Some("happy"), None)
        .expect("prepare");
    assert_eq!(prepared.provider, "openai-speech");
    assert_eq!(prepared.voice_id, "Chloe");
    assert_eq!(prepared.spoken_text, "Hello there");
    assert!(
        prepared
            .emotion_params
            .contains("cheerfully, in an upbeat and joyful tone")
    );
    match prepared.request {
        TtsRequest::Http(http) => {
            assert_eq!(http.url, "http://localhost:1234/v1/audio/speech");
            assert_eq!(http.response, TtsResponseKind::Binary);
            assert_eq!(http.body["model"], "tts-model");
            assert_eq!(http.body["input"], "Hello there");
            assert_eq!(http.body["voice"], "Chloe");
            assert_eq!(http.body["response_format"], "wav");
            assert!(
                http.headers
                    .iter()
                    .any(|(name, value)| name == "Authorization" && value == "Bearer test-key")
            );
        }
        other => panic!("expected HTTP request, got {other:?}"),
    }
}

#[test]
fn prepare_openai_chat_audio_request() {
    let tts = preset_config("openai");
    let prepared = prepare_tts_request(&tts, "Hi", "en", "chat", None, None).expect("prepare");
    match prepared.request {
        TtsRequest::Http(http) => {
            assert_eq!(http.url, "http://localhost:1234/v1/chat/completions");
            assert_eq!(http.response, TtsResponseKind::ChatAudioBase64);
            assert_eq!(http.body["audio"]["voice"], "Chloe");
            assert_eq!(http.body["audio"]["format"], "wav");
            assert_eq!(http.body["messages"][1]["content"], "Hi");
        }
        other => panic!("expected HTTP request, got {other:?}"),
    }
}

#[test]
fn prepare_qwen_and_fish_requests() {
    let mut qwen = preset_config("qwen");
    qwen.qwen_api_key = "qwen-key".to_owned();
    qwen.qwen_base_url = "https://dashscope.aliyuncs.com".to_owned();
    let prepared =
        prepare_tts_request(&qwen, "こんにちは", "ja", "chat", None, None).expect("qwen prepare");
    match prepared.request {
        TtsRequest::Http(http) => {
            assert_eq!(
                http.url,
                "https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation"
            );
            assert_eq!(http.response, TtsResponseKind::QwenAudio);
            assert_eq!(http.body["model"], "qwen3-tts-flash");
            assert_eq!(http.body["input"]["text"], "こんにちは");
            assert_eq!(http.body["input"]["voice"], "Cherry");
            assert_eq!(http.body["input"]["language_type"], "Japanese");
        }
        other => panic!("expected HTTP request, got {other:?}"),
    }

    let mut fish = preset_config("fish");
    fish.base_url = "https://api.fish.audio".to_owned();
    let prepared = prepare_tts_request(&fish, "Hello", "en", "chat", Some("happy"), None)
        .expect("fish modern");
    match prepared.request {
        TtsRequest::Http(http) => {
            assert_eq!(http.url, "https://api.fish.audio/v1/tts");
            assert_eq!(http.response, TtsResponseKind::Binary);
            assert_eq!(http.body["model"], "s2.1-pro-free");
            assert_eq!(http.body["reference_id"], "fish-voice");
            assert!(
                http.headers
                    .iter()
                    .any(|(name, value)| name == "model" && value == "s2.1-pro-free")
            );
        }
        other => panic!("expected HTTP request, got {other:?}"),
    }

    fish.base_url = "https://fishaudio.org".to_owned();
    let prepared =
        prepare_tts_request(&fish, "Hello", "en", "chat", None, None).expect("fish legacy");
    match prepared.request {
        TtsRequest::Http(http) => {
            assert_eq!(http.url, "https://fishaudio.org/api/open/v1/speech/tts");
            assert_eq!(http.body["voiceId"], "fish-voice");
            assert_eq!(http.body["language"], "en");
        }
        other => panic!("expected HTTP request, got {other:?}"),
    }
}

#[test]
fn prepare_voicevox_and_disabled_and_missing_key_errors() {
    let voicevox = preset_config("voicevox");
    let prepared = prepare_tts_request(&voicevox, "hello", "ja", "chat", Some("happy"), None)
        .expect("voicevox prepare");
    assert_eq!(prepared.provider, "voicevox");
    assert_eq!(prepared.voice_id, "0");
    match prepared.request {
        TtsRequest::Voicevox {
            base_url,
            speaker,
            text,
            adjustment,
        } => {
            assert_eq!(base_url, "http://127.0.0.1:50021/");
            assert_eq!(speaker, "0");
            assert_eq!(text, "hello");
            let adjustment = adjustment.expect("adjustment");
            assert!((adjustment.intonation_scale - 1.15).abs() < 1.0e-6);
        }
        other => panic!("expected Voicevox request, got {other:?}"),
    }

    let mut off = preset_config("openai-speech");
    off.mode = "off".to_owned();
    assert_eq!(
        prepare_tts_request(&off, "hi", "en", "chat", None, None),
        Err(TtsError::Disabled)
    );

    let mut missing = preset_config("openai-speech");
    missing.api_key = String::new();
    assert!(matches!(
        prepare_tts_request(&missing, "hi", "en", "chat", None, None),
        Err(TtsError::MissingApiKey(_))
    ));
}

#[test]
fn prepare_clone_mode_reads_reference_from_asset_store() {
    struct FixtureStore(BTreeMap<String, Vec<u8>>);
    impl AssetStore for FixtureStore {
        fn read(&self, rel: &str) -> shared::AssetResult<Vec<u8>> {
            self.0
                .get(rel)
                .cloned()
                .ok_or_else(|| shared::AssetError::NotFound(rel.to_owned()))
        }
        fn resolve(&self, rel: &str) -> shared::AssetResult<std::path::PathBuf> {
            if self.0.contains_key(rel) {
                Ok(std::path::PathBuf::from(rel))
            } else {
                Err(shared::AssetError::NotFound(rel.to_owned()))
            }
        }
    }
    let mut files = BTreeMap::new();
    files.insert(
        "voice/ryza_wav/prologue_08.wav".to_owned(),
        b"RIFF".to_vec(),
    );
    let store = FixtureStore(files);
    let mut tts = preset_config("openai-speech");
    tts.mode = "clone".to_owned();
    tts.reference = "assets/voice/ryza_wav/prologue_08.wav".to_owned();
    let prepared =
        prepare_tts_request(&tts, "hi", "ja", "chat", None, Some(&store)).expect("clone");
    match prepared.request {
        TtsRequest::Http(http) => {
            assert_eq!(
                http.body["input_references"][0]["input_audio"]["data"],
                "data:audio/wav;base64,UklGRg=="
            );
            assert!(
                http.body["input_references"][1]["text"]
                    .as_str()
                    .is_some_and(|value| value.contains("夢の中"))
            );
        }
        other => panic!("expected HTTP request, got {other:?}"),
    }
}

/// Mock backend emitting a start notification for each sentence and
/// returning deterministic pseudo-audio bytes.
struct MockBackend {
    calls: Arc<Mutex<Vec<String>>>,
    started: mpsc::UnboundedSender<String>,
}

impl TtsBackend for MockBackend {
    fn synthesize<'a>(&'a self, request: TtsRequest) -> BoxFuture<'a, Result<Vec<u8>, TtsError>> {
        Box::pin(async move {
            let text = match request {
                TtsRequest::Http(http) => http
                    .body
                    .get("input")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        http.body
                            .pointer("/messages/1/content")
                            .and_then(Value::as_str)
                    })
                    .unwrap_or_default()
                    .to_owned(),
                TtsRequest::Voicevox { text, .. } => text,
            };
            let _ = self.started.send(text.clone());
            self.calls.lock().expect("calls lock").push(text.clone());
            Ok(format!("audio:{text}").into_bytes())
        })
    }
}

#[tokio::test]
async fn sentence_queue_synthesizes_next_while_previous_plays_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (started_tx, mut started_rx) = mpsc::unbounded_channel();
    let backend = Arc::new(MockBackend {
        calls: Arc::clone(&calls),
        started: started_tx,
    });
    let queue = SentenceTtsQueue::new(backend).with_cache(cache);
    let turn = TtsTurn {
        tts: preset_config("openai-speech"),
        lang: "en".to_owned(),
        mode: "chat".to_owned(),
        sentences: vec![
            TtsSentence::new(0, "one", None),
            TtsSentence::new(1, "two", Some("happy")),
            TtsSentence::new(2, "three", None),
        ],
    };

    let mut rx = queue.clone().spawn(turn.clone(), 2);
    let first = rx.recv().await.expect("channel open").expect("sentence 0");
    assert_eq!(first.index, 0);
    assert_eq!(first.audio, b"audio:one");
    assert!(!first.from_cache);

    // While sentence 0 is "playing" (we hold off consuming sentence 1),
    // the queue must already have started synthesizing sentence 1.
    let started_one = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("started timeout")
        .expect("started channel");
    assert_eq!(started_one, "one");
    let started_two = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("started timeout")
        .expect("started channel");
    assert_eq!(started_two, "two");

    let second = rx.recv().await.expect("open").expect("sentence 1");
    assert_eq!(second.index, 1);
    assert_eq!(second.audio, b"audio:two");
    let third = rx.recv().await.expect("open").expect("sentence 2");
    assert_eq!(third.index, 2);
    assert_eq!(third.audio, b"audio:three");
    assert!(
        rx.recv().await.is_none(),
        "queue closes after last sentence"
    );
    drop(started_rx);

    assert_eq!(
        *calls.lock().expect("calls lock"),
        vec!["one", "two", "three"]
    );

    // A second identical turn is served entirely from the SHA-256 cache.
    let mut cached_rx = queue.spawn(turn, 2);
    let mut cached = Vec::new();
    while let Some(item) = cached_rx.recv().await {
        cached.push(item.expect("cached sentence"));
    }
    assert_eq!(cached.len(), 3);
    assert!(cached.iter().all(|item| item.from_cache));
    assert_eq!(cached[0].audio, b"audio:one");
    assert_eq!(cached[2].audio, b"audio:three");
    assert_eq!(
        calls.lock().expect("calls lock").len(),
        3,
        "cache hits must not call the backend"
    );
}

#[tokio::test]
async fn sentence_queue_surfaces_errors_in_order() {
    struct FailingBackend {
        counter: AtomicUsize,
    }
    impl TtsBackend for FailingBackend {
        fn synthesize<'a>(
            &'a self,
            _request: TtsRequest,
        ) -> BoxFuture<'a, Result<Vec<u8>, TtsError>> {
            Box::pin(async move {
                let call = self.counter.fetch_add(1, Ordering::Relaxed);
                if call == 1 {
                    Err(TtsError::InvalidResponse("boom".to_owned()))
                } else {
                    Ok(format!("audio:{call}").into_bytes())
                }
            })
        }
    }
    let backend = Arc::new(FailingBackend {
        counter: AtomicUsize::new(0),
    });
    let queue = SentenceTtsQueue::new(backend);
    let turn = TtsTurn {
        tts: preset_config("openai-speech"),
        lang: "en".to_owned(),
        mode: "chat".to_owned(),
        sentences: vec![
            TtsSentence::new(0, "zero", None),
            TtsSentence::new(1, "one", None),
            TtsSentence::new(2, "two", None),
        ],
    };
    let mut rx = queue.spawn(turn, 2);
    let first = rx.recv().await.expect("open").expect("sentence 0");
    assert_eq!(first.index, 0);
    let second = rx.recv().await.expect("open");
    assert!(matches!(second, Err(TtsError::InvalidResponse(_))));
    let third = rx.recv().await.expect("open").expect("sentence 2");
    assert_eq!(third.index, 2);
    assert_eq!(third.audio, b"audio:2");
}
