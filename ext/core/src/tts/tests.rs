use super::*;
use futures_util::future::BoxFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

fn preset_config(provider: &str) -> TtsConfig {
    TtsConfig {
        provider: provider.to_owned(),
        wire_style: "auto".to_owned(),
        base_url: "http://localhost:1234/v1".to_owned(),
        api_key: "test-key".to_owned(),
        mode: "preset".to_owned(),
        model: "tts-model".to_owned(),
        model_family: String::new(),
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

fn fixture_store() -> FixtureStore {
    let mut files = BTreeMap::new();
    files.insert(
        "voice/ryza_wav/prologue_08.wav".to_owned(),
        b"RIFF".to_vec(),
    );
    FixtureStore(files)
}

fn clone_fixture_config() -> TtsConfig {
    let mut tts = preset_config("openai");
    tts.mode = "clone".to_owned();
    tts.reference = "assets/voice/ryza_wav/prologue_08.wav".to_owned();
    tts.style_hint = "warm".to_owned();
    tts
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
    assert!(is_openai_audio_family("custom", "gpt-4o-audio-preview"));
    assert!(!is_openai_audio_family("openai", "tts-1"));
    assert!(is_openai_chat_audio_model("gpt-audio-mini"));
    assert!(is_openai_chat_audio_model("openai/gpt-4o-audio-preview"));
    assert!(is_irodori_model("irodori-tts-v2"));
    assert!(is_irodori_family("irodori_tts_v5", "whatever"));
    assert!(is_irodori_family("", "irodori-tts-v5"));
    assert!(!is_irodori_family("", "tts-1"));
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
        model_family: "",
        wire_style: TtsWireStyle::Auto,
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
        model_family: "",
        wire_style: TtsWireStyle::Auto,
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
        model_family: "",
        wire_style: TtsWireStyle::Auto,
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
            provider: "openai",
            model_family: "",
            wire_style: TtsWireStyle::Auto,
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
            model_family: "",
            wire_style: TtsWireStyle::Auto,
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
            model_family: "",
            wire_style: TtsWireStyle::Auto,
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
    let mut tts = preset_config("openai");
    tts.style_hint = "base hint".to_owned();
    assert_eq!(tts_style_for("chat", &tts), "base hint");
    assert!(tts_style_for("story", &tts).starts_with("base hint 少し抑揚"));
    tts.mode_hints
        .insert("story".to_owned(), "custom".to_owned());
    assert_eq!(tts_style_for("story", &tts), "base hint custom");
}

#[test]
fn prepare_openai_speech_builds_speech_request() {
    let mut tts = preset_config("openai");
    tts.style_hint = "warm".to_owned();
    let prepared = prepare_tts_request(&tts, "Hello there", "en", "chat", Some("happy"), None)
        .expect("prepare");
    assert_eq!(prepared.provider, "openai");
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
    let mut tts = preset_config("openai");
    tts.wire_style = "chat-audio".to_owned();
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

    let mut off = preset_config("openai");
    off.mode = "off".to_owned();
    assert_eq!(
        prepare_tts_request(&off, "hi", "en", "chat", None, None),
        Err(TtsError::Disabled)
    );

    let mut missing = preset_config("openai");
    missing.api_key = String::new();
    missing.base_url = "https://api.openai.com/v1".to_owned();
    assert!(matches!(
        prepare_tts_request(&missing, "hi", "en", "chat", None, None),
        Err(TtsError::MissingApiKey(_))
    ));
}

#[test]
fn prepare_clone_mode_reads_reference_from_asset_store() {
    let store = fixture_store();
    let mut tts = preset_config("openai");
    tts.wire_style = "speech".to_owned();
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

#[test]
fn parse_openai_tts_models_detects_audio_cpp_and_standard_shapes() {
    let audio_cpp = parse_openai_tts_models(&json!({
        "data": [
            {"id": "irodori-tts-v5", "owned_by": "engine", "family": "irodori_tts_v5"},
            {"id": "chatterbox", "owned_by": "engine"},
        ]
    }));
    assert_eq!(audio_cpp.detected_wire_style, TtsWireStyle::AudioCpp);
    assert_eq!(audio_cpp.models.len(), 2);
    assert_eq!(audio_cpp.models[0].id, "irodori-tts-v5");
    assert_eq!(audio_cpp.models[0].owned_by.as_deref(), Some("engine"));
    assert_eq!(
        audio_cpp.models[0].family.as_deref(),
        Some("irodori_tts_v5")
    );
    assert_eq!(audio_cpp.models[1].owned_by.as_deref(), Some("engine"));
    assert_eq!(audio_cpp.models[1].family, None);

    let standard = parse_openai_tts_models(&json!({
        "object": "list",
        "data": [{"id": "tts-1", "object": "model", "owned_by": "openai"}]
    }));
    assert_eq!(standard.detected_wire_style, TtsWireStyle::Auto);
    assert_eq!(standard.models.len(), 1);
    assert_eq!(standard.models[0].id, "tts-1");
    assert_eq!(standard.models[0].owned_by.as_deref(), Some("openai"));
    assert_eq!(standard.models[0].family, None);

    let family_only = parse_openai_tts_models(&json!({
        "models": [{"id": "m1", "family": "irodori_tts_v5"}]
    }));
    assert_eq!(family_only.detected_wire_style, TtsWireStyle::AudioCpp);
    assert_eq!(
        family_only.models[0].family.as_deref(),
        Some("irodori_tts_v5")
    );

    let empty = parse_openai_tts_models(&json!({"data": []}));
    assert_eq!(empty.detected_wire_style, TtsWireStyle::Auto);
    assert_eq!(empty.models.len(), 0);
}

#[test]
fn auto_detection_heuristics_choose_openai_wire_style() {
    assert_eq!(
        resolve_openai_wire_style("auto", "", "irodori-tts-v5"),
        TtsWireStyle::AudioCpp
    );
    assert_eq!(
        resolve_openai_wire_style("auto", "irodori_tts_v5", "whatever"),
        TtsWireStyle::AudioCpp
    );
    assert_eq!(
        resolve_openai_wire_style("auto", "", "gpt-4o-audio-preview"),
        TtsWireStyle::ChatAudio
    );
    assert_eq!(
        resolve_openai_wire_style("auto", "", "gpt-audio"),
        TtsWireStyle::ChatAudio
    );
    assert_eq!(
        resolve_openai_wire_style("auto", "", "tts-1"),
        TtsWireStyle::Speech
    );
    assert_eq!(
        resolve_openai_wire_style("speech", "", "irodori-tts-v5"),
        TtsWireStyle::Speech,
        "an explicit wire style wins"
    );
    assert_eq!(
        resolve_openai_wire_style("chat-audio", "", "tts-1"),
        TtsWireStyle::ChatAudio
    );
}

#[test]
fn blank_api_key_is_allowed_on_local_endpoints_only() {
    assert!(is_local_endpoint("http://127.0.0.1:8080/v1"));
    assert!(is_local_endpoint("http://localhost:8080/v1"));
    assert!(is_local_endpoint("http://[::1]:8080/v1"));
    assert!(is_local_endpoint("http://ryza.local:8080/v1"));
    assert!(!is_local_endpoint("https://api.openai.com/v1"));

    for base_url in ["http://127.0.0.1:8080/v1", "http://localhost:8080/v1"] {
        let mut speech = preset_config("openai");
        speech.wire_style = "speech".to_owned();
        speech.api_key.clear();
        speech.base_url = base_url.to_owned();
        assert!(
            prepare_tts_request(&speech, "hi", "en", "chat", None, None).is_ok(),
            "speech on {base_url}"
        );
        let mut chat = speech.clone();
        chat.wire_style = "chat-audio".to_owned();
        assert!(
            prepare_tts_request(&chat, "hi", "en", "chat", None, None).is_ok(),
            "chat audio on {base_url}"
        );
    }

    let mut remote = preset_config("openai");
    remote.wire_style = "speech".to_owned();
    remote.api_key.clear();
    remote.base_url = "https://api.openai.com/v1".to_owned();
    assert!(matches!(
        prepare_tts_request(&remote, "hi", "en", "chat", None, None),
        Err(TtsError::MissingApiKey(_))
    ));
    remote.wire_style = "chat-audio".to_owned();
    assert!(matches!(
        prepare_tts_request(&remote, "hi", "en", "chat", None, None),
        Err(TtsError::MissingApiKey(_))
    ));
}

#[test]
fn model_profile_registry_matches_ordered_profiles() {
    let ids: Vec<&str> = TTS_MODEL_PROFILES
        .iter()
        .map(|profile| profile.id)
        .collect();
    assert_eq!(
        ids,
        vec![
            "higgs",
            "omnivoice",
            "irodori-v5",
            "irodori-v4",
            "fish-drama3",
            "minimax",
            "fish-s2",
            "voicevox",
            "qwen",
            "openai-chat-audio",
            "default",
        ]
    );
    let v5 = TtsProfileKey {
        provider: "openai",
        model: "anything",
        model_family: "irodori_tts_v5",
        wire_style: TtsWireStyle::AudioCpp,
    };
    assert_eq!(profile_for(&v5).id, "irodori-v5");
    let speech = TtsProfileKey {
        provider: "openai",
        model: "tts-1",
        model_family: "",
        wire_style: TtsWireStyle::Speech,
    };
    assert_eq!(profile_for(&speech).id, "default");
    let chat = TtsProfileKey {
        provider: "openai",
        model: "tts-1",
        model_family: "",
        wire_style: TtsWireStyle::ChatAudio,
    };
    assert_eq!(profile_for(&chat).id, "openai-chat-audio");
}

#[test]
fn irodori_v5_rf_request_uses_inline_tags_style_instruct_and_voice_ref() {
    let store = fixture_store();
    let mut tts = clone_fixture_config();
    tts.preset_voice.clear();
    tts.model = "irodori-tts-v5".to_owned();
    let prepared = prepare_tts_request(&tts, "say hi", "en", "asmr", Some("happy"), Some(&store))
        .expect("prepare");
    assert_eq!(prepared.provider, "openai");
    assert_eq!(prepared.voice_id, "");
    assert_eq!(
        prepared.spoken_text,
        "[cheerful and bright, upbeat tone, whispering softly, close and intimate] <whisper>say hi</whisper>"
    );
    let TtsRequest::Http(http) = prepared.request else {
        panic!("expected HTTP request");
    };
    assert_eq!(http.url, "http://localhost:1234/v1/audio/speech");
    assert!(http.body.get("voice").is_none());
    assert_eq!(http.body["input"], prepared.spoken_text);
    assert_eq!(
        http.body["voice_ref"],
        json!({"type": "base64", "data": "UklGRg=="})
    );
    let options = &http.body["options"];
    let style_instruct = options["style_instruct"].as_str().expect("style_instruct");
    assert!(style_instruct.starts_with("warm "), "{style_instruct}");
    assert!(
        style_instruct.contains("cheerfully, in an upbeat and joyful tone"),
        "{style_instruct}"
    );
    assert!(
        prepared.emotion_params.contains(style_instruct),
        "cache key must include style_instruct: {}",
        prepared.emotion_params
    );
    assert_eq!(options["num_inference_steps"], json!(40));
    assert_eq!(options["duration_scale"], json!(1.0));
    assert!(options.get("instruction").is_none());
    assert!(http.body.get("reference_text").is_none());
    assert!(http.body.get("voice_caption").is_none());
}

#[test]
fn irodori_v5_meanflow_request_uses_four_steps() {
    let mut tts = preset_config("openai");
    tts.model = "irodori-tts-v5-mf".to_owned();
    tts.model_family = "irodori_tts_v5".to_owned();
    tts.style_hint = "warm".to_owned();
    let prepared = prepare_tts_request(&tts, "hi", "ja", "chat", None, None).expect("prepare");
    let TtsRequest::Http(http) = prepared.request else {
        panic!("expected HTTP request");
    };
    assert_eq!(http.url, "http://localhost:1234/v1/audio/speech");
    assert_eq!(http.body["options"]["num_inference_steps"], json!(4));
    assert_eq!(http.body["options"]["duration_scale"], json!(1.0));
    assert_eq!(http.body["options"]["style_instruct"], "warm");
    assert!(http.body.get("reference_text").is_none());
}

#[test]
fn irodori_v4_request_keeps_legacy_audio_cpp_options() {
    let store = fixture_store();
    let mut tts = clone_fixture_config();
    tts.provider = "openai".to_owned();
    tts.wire_style = "audio-cpp".to_owned();
    tts.model = "irodori-tts-v2".to_owned();
    let prepared = prepare_tts_request(&tts, "hi", "ja", "chat", Some("happy"), Some(&store))
        .expect("prepare");
    assert_eq!(prepared.provider, "openai");
    let TtsRequest::Http(http) = prepared.request else {
        panic!("expected HTTP request");
    };
    assert_eq!(http.url, "http://localhost:1234/v1/audio/speech");
    assert_eq!(http.body["voice_ref"]["data"], "UklGRg==");
    let options = &http.body["options"];
    assert_eq!(options["instruction"], "warm 元気に");
    assert_eq!(options["duration_scale"], json!(1.05));
    assert_eq!(options["num_inference_steps"], json!(50));
    assert!(options.get("style_instruct").is_none());
    assert!(http.body.get("reference_text").is_none());
}

#[tokio::test]
async fn probe_openai_tts_models_reads_models_and_allows_local_blank_key() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buffer = vec![0_u8; 2048];
        let read = socket.read(&mut buffer).await.expect("read request");
        let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
        let body = r#"{"data":[{"id":"irodori-tts-v5","owned_by":"engine","family":"irodori_tts_v5"},{"id":"chatterbox","owned_by":"engine"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        request
    });
    let result = probe_openai_tts_models(&format!("http://{addr}/v1"), "")
        .await
        .expect("probe");
    let request = server.await.expect("server task");
    assert!(
        request.starts_with("GET /v1/models "),
        "request line: {request}"
    );
    assert!(
        !request.to_ascii_lowercase().contains("authorization"),
        "blank key sends no auth header: {request}"
    );
    assert_eq!(result.detected_wire_style, TtsWireStyle::AudioCpp);
    assert_eq!(result.models.len(), 2);
    assert_eq!(result.models[0].id, "irodori-tts-v5");
    assert_eq!(result.models[0].family.as_deref(), Some("irodori_tts_v5"));
}

#[tokio::test]
async fn probe_rejects_blank_key_on_remote_endpoints_and_empty_base_url() {
    assert!(matches!(
        probe_openai_tts_models("https://api.openai.com/v1", "").await,
        Err(TtsError::MissingApiKey(_))
    ));
    assert!(matches!(
        probe_openai_tts_models("https://api.openai.com/v1", "   ").await,
        Err(TtsError::MissingApiKey(_))
    ));
    assert!(matches!(
        probe_openai_tts_models("   ", "key").await,
        Err(TtsError::InvalidRequest(_))
    ));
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
        tts: preset_config("openai"),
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
        tts: preset_config("openai"),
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

#[test]
fn openai_speech_url_normalizes_trailing_audio_segments() {
    for (base, expected) in [
        (
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/audio/speech",
        ),
        (
            "https://openrouter.ai/v1/audio",
            "https://openrouter.ai/api/v1/audio/speech",
        ),
        (
            "https://openrouter.ai/v1/audio/",
            "https://openrouter.ai/api/v1/audio/speech",
        ),
        (
            "https://openrouter.ai/api/v1/audio/speech",
            "https://openrouter.ai/api/v1/audio/speech",
        ),
    ] {
        let mut cfg = preset_config("openai");
        cfg.base_url = base.to_owned();
        cfg.wire_style = "speech".to_owned();
        let prepared = prepare_tts_request(&cfg, "hello", "en", "chat", None, None).expect("prep");
        match prepared.request {
            TtsRequest::Http(req) => assert_eq!(req.url, expected, "base={base}"),
            TtsRequest::Voicevox { .. } => panic!("expected http request"),
        }
    }

    // Fish provider aimed at OpenRouter routes through OpenAI speech schema.
    let mut fish_or = preset_config("fish");
    fish_or.base_url = "https://openrouter.ai/v1/audio".to_owned();
    fish_or.fish_model = "fish-audio/s2.1-pro-free:free".to_owned();
    fish_or.fish_voice.clear();
    let prepared = prepare_tts_request(&fish_or, "hello", "en", "chat", None, None).expect("prep");
    match prepared.request {
        TtsRequest::Http(req) => {
            assert_eq!(req.url, "https://openrouter.ai/api/v1/audio/speech");
            assert_eq!(req.body["model"], "fish-audio/s2.1-pro-free:free");
            assert_eq!(req.body["input"], "hello");
            assert_eq!(req.body["voice"], "default");
            assert_eq!(req.body["response_format"], "mp3");
        }
        TtsRequest::Voicevox { .. } => panic!("expected http request"),
    }
}
