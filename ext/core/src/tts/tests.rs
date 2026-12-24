use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::json;
use shared::AssetStore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::backend::*;
use super::emotion::*;
use super::profiles::*;
use super::providers::*;
use super::request::*;
use super::*;
use crate::state::config::TtsConfig;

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
fn asmr_lines_that_already_carry_cues_stay_whispered() {
    let asmr = |text| format_drama3_text(text, Some("happy"), Some("asmr"));
    assert_eq!(
        asmr("[sleepy] good night"),
        "[sleepy] <whisper>good night</whisper>"
    );
    assert_eq!(
        asmr("<whisper>good</whisper> night"),
        "<whisper>good</whisper> night"
    );
    assert_eq!(
        format_drama3_text("[sleepy] hi", Some("happy"), Some("chat")),
        "[sleepy] hi"
    );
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
    assert_eq!(
        qwen_default_voice("qwen3-tts-flash", "longanhuan_v3.6"),
        "Cherry"
    );
    assert_eq!(qwen_default_voice("qwen3-tts-flash", "Serena"), "Serena");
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
fn decode_base64_tolerates_line_breaks_and_rejects_garbage() {
    assert_eq!(decode_base64("UklG\r\nRg==\n").expect("decode"), b"RIFF");
    for garbage in ["!!!not-base64!!!", "abc"] {
        assert!(
            matches!(decode_base64(garbage), Err(TtsError::InvalidResponse(_))),
            "{garbage}"
        );
    }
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
                    .any(|(name, value)| *name == "Authorization" && value == "Bearer test-key")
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
                    .any(|(name, value)| *name == "model" && value == "s2.1-pro-free")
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
    let body = br#"{"data":[{"id":"irodori-tts-v5","owned_by":"engine","family":"irodori_tts_v5"},{"id":"chatterbox","owned_by":"engine"}]}"#;
    let (base, server) = serve(vec![(200, "application/json", body.to_vec())]).await;
    let result = probe_openai_tts_models(&format!("{base}/v1"), "")
        .await
        .expect("probe");
    let request = server.await.expect("server task").remove(0);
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

/// Backend that records each spoken input and answers `audio:<input>`, or
/// fails on an input of `boom`.
#[derive(Default)]
struct MockBackend {
    calls: Mutex<Vec<String>>,
}

impl TtsBackend for MockBackend {
    fn synthesize(&self, request: TtsRequest) -> BoxFuture<'_, TtsResult<Vec<u8>>> {
        Box::pin(async move {
            let TtsRequest::Http(http) = request else {
                panic!("expected HTTP request");
            };
            let text = http.body["input"].as_str().unwrap_or_default().to_owned();
            self.calls.lock().expect("calls lock").push(text.clone());
            if text == "boom" {
                return Err(TtsError::InvalidResponse(text));
            }
            Ok(format!("audio:{text}").into_bytes())
        })
    }
}

#[tokio::test]
async fn repeated_lines_are_served_from_the_disk_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let backend = Arc::new(MockBackend::default());
    let cache = Arc::new(VoiceCache::new(dir.path()));
    let synth = SpeechSynth::new(backend.clone()).with_cache(cache.clone());
    let tts = preset_config("openai");

    let first = synth
        .synthesize(&tts, "one", "en", "chat", None)
        .await
        .expect("first");
    let again = synth
        .synthesize(&tts, "one", "en", "chat", None)
        .await
        .expect("again");

    assert_eq!(first.audio, b"audio:one");
    assert_eq!(again, first);
    assert_eq!(*backend.calls.lock().expect("calls lock"), ["one"]);
    assert!(cache.contains_digest(&first.digest));
}

#[tokio::test]
async fn backend_failures_are_returned_and_not_cached() {
    let dir = tempfile::tempdir().expect("tempdir");
    let backend = Arc::new(MockBackend::default());
    let synth = SpeechSynth::new(backend.clone()).with_cache(Arc::new(VoiceCache::new(dir.path())));
    let tts = preset_config("openai");

    for _ in 0..2 {
        assert_eq!(
            synth.synthesize(&tts, "boom", "en", "chat", None).await,
            Err(TtsError::InvalidResponse("boom".to_owned()))
        );
    }
    assert_eq!(backend.calls.lock().expect("calls lock").len(), 2);
}

/// Serves one canned `(status, content type, body)` reply per connection and
/// returns the requests it saw.
async fn serve(
    replies: Vec<(u16, &'static str, Vec<u8>)>,
) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let base = format!("http://{}", listener.local_addr().expect("mock addr"));
    let own_base = base.clone();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, content_type, body) in replies {
            let (mut socket, _) = listener.accept().await.expect("accept");
            requests.push(read_request(&mut socket).await);
            // Lets a reply link back to this server.
            let body = match String::from_utf8(body) {
                Ok(text) => text.replace("{base}", &own_base).into_bytes(),
                Err(error) => error.into_bytes(),
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.expect("write head");
            socket.write_all(&body).await.expect("write body");
        }
        requests
    });
    (base, server)
}

/// Reads one request: its head and `Content-Length` body.
async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut request = String::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = socket.read(&mut buffer).await.expect("read request");
        request.push_str(&String::from_utf8_lossy(&buffer[..read]));
        let Some((head, body)) = request.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
            .unwrap_or(0);
        if read == 0 || body.len() >= length {
            return request;
        }
    }
}

async fn synthesize_over_http(tts: &TtsConfig) -> TtsResult<Vec<u8>> {
    let prepared = prepare_tts_request(tts, "hi", "en", "chat", Some("happy"), None)?;
    HttpTtsBackend::new()?.synthesize(prepared.request).await
}

#[tokio::test]
async fn a_rejected_audio_format_is_retried_until_one_is_accepted() {
    let (base, server) = serve(vec![
        (
            400,
            "text/plain",
            b"unsupported response_format wav".to_vec(),
        ),
        (
            422,
            "text/plain",
            b"unsupported response_format mp3".to_vec(),
        ),
        (200, "audio/pcm", vec![1, 0, 2, 0]),
    ])
    .await;
    let mut tts = preset_config("openai");
    tts.base_url = base;

    let audio = synthesize_over_http(&tts).await.expect("audio");

    assert_eq!(audio, pcm_to_wav(&[1, 0, 2, 0], 24_000, 1, 16));
    let requests = server.await.expect("server");
    for (request, format) in requests.iter().zip(["wav", "mp3", "pcm"]) {
        let field = format!(r#""response_format":"{format}""#);
        assert!(request.contains(&field), "{request}");
        let content_types = request
            .to_ascii_lowercase()
            .matches("content-type:")
            .count();
        assert_eq!(content_types, 1, "{request}");
    }
}

#[tokio::test]
async fn other_rejections_are_not_retried() {
    let (base, server) = serve(vec![(401, "text/plain", b"bad format of key".to_vec())]).await;
    let mut tts = preset_config("openai");
    tts.base_url = base;

    let error = synthesize_over_http(&tts).await.expect_err("rejected");

    assert!(
        matches!(error, TtsError::Http { status: 401, .. }),
        "{error}"
    );
    assert_eq!(server.await.expect("server").len(), 1);
}

#[tokio::test]
async fn an_empty_audio_body_is_an_error() {
    let (base, _server) = serve(vec![(200, "audio/wav", Vec::new())]).await;
    let mut tts = preset_config("openai");
    tts.base_url = base;

    assert!(matches!(
        synthesize_over_http(&tts).await,
        Err(TtsError::InvalidResponse(_))
    ));
}

#[tokio::test]
async fn chat_audio_replies_are_decoded_from_base64() {
    let body = br#"{"choices":[{"message":{"audio":{"data":"UklGRg=="}}}]}"#;
    let (base, _server) = serve(vec![(200, "application/json", body.to_vec())]).await;
    let mut tts = preset_config("openai");
    tts.base_url = base;
    tts.wire_style = "chat-audio".to_owned();

    assert_eq!(synthesize_over_http(&tts).await, Ok(b"RIFF".to_vec()));
}

#[tokio::test]
async fn qwen_replies_with_a_link_are_downloaded() {
    let body = br#"{"output":{"audio":{"data":"","url":"{base}/clip.wav"}}}"#;
    let (base, server) = serve(vec![
        (200, "application/json", body.to_vec()),
        (200, "audio/wav", b"RIFF".to_vec()),
    ])
    .await;
    let mut tts = preset_config("qwen");
    tts.qwen_api_key = "key".to_owned();
    tts.qwen_base_url = base;

    assert_eq!(synthesize_over_http(&tts).await, Ok(b"RIFF".to_vec()));
    let requests = server.await.expect("server");
    assert!(requests[1].starts_with("GET /clip.wav "), "{}", requests[1]);
}

#[tokio::test]
async fn voicevox_sends_the_adjusted_query_to_synthesis() {
    let (base, server) = serve(vec![
        (200, "application/json", br#"{"speedScale":1.0}"#.to_vec()),
        (200, "audio/wav", b"RIFF".to_vec()),
    ])
    .await;
    let mut tts = preset_config("voicevox");
    tts.voicevox_base_url = base;

    assert_eq!(synthesize_over_http(&tts).await, Ok(b"RIFF".to_vec()));
    let requests = server.await.expect("server");
    assert!(
        requests[0].starts_with("POST /audio_query?text=hi&speaker=0 "),
        "{}",
        requests[0]
    );
    assert!(
        requests[1].starts_with("POST /synthesis?speaker=0 "),
        "{}",
        requests[1]
    );
    assert!(
        requests[1].contains(r#""speedScale":1.03999"#),
        "{}",
        requests[1]
    );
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
        (
            "https://openrouter.ai/api/v1/chat/completions",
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

/// The one setup that can continue its own audio: Irodori v5 on a local
/// `audio.cpp` server.
fn irodori_v5_config() -> TtsConfig {
    let mut tts = preset_config("openai");
    tts.model = "irodori-tts-v5-small".to_owned();
    tts.wire_style = "audio-cpp".to_owned();
    tts.base_url = "http://127.0.0.1:12111/v1".to_owned();
    tts
}

fn http_body(prepared: &PreparedTts) -> &serde_json::Value {
    match &prepared.request {
        TtsRequest::Http(request) => &request.body,
        TtsRequest::Voicevox { .. } => panic!("expected http request"),
    }
}

#[test]
fn irodori_v5_sends_the_continuation_options_and_keys_the_clip_by_its_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("beat0.audio");
    std::fs::write(&path, b"RIFF").expect("write prefix");
    let tts = irodori_v5_config();
    let prepare = |prefix| {
        prepare_tts_request_with_prefix(&tts, "next", "ja", "chat", None, None, prefix)
            .expect("prepare")
    };
    let prefix = |digest| ContinuationPrefix {
        path: &path,
        text: "[sad] first",
        digest,
    };

    let continued = prepare(Some(prefix("d0")));
    let options = &http_body(&continued)["options"];
    assert_eq!(options["continuation_audio"], json!(path.to_str()));
    assert_eq!(options["continuation_text"], "[sad] first");
    assert_eq!(
        options["num_inference_steps"],
        json!(40),
        "options are kept"
    );

    let plain = prepare(None);
    assert!(
        http_body(&plain)["options"]
            .get("continuation_audio")
            .is_none()
    );
    let other = prepare(Some(prefix("d1")));
    assert_ne!(continued.emotion_params, plain.emotion_params);
    assert_ne!(continued.emotion_params, other.emotion_params);
}

#[test]
fn a_continued_clip_gets_room_for_the_pause_before_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("beat0.audio");
    std::fs::write(&path, b"RIFF").expect("write prefix");
    let tts = irodori_v5_config();
    let scale = |text: &str, continued: bool| {
        let prefix = continued.then_some(ContinuationPrefix {
            path: &path,
            text: "first",
            digest: "d0",
        });
        let prepared =
            prepare_tts_request_with_prefix(&tts, text, "ja", "chat", None, None, prefix)
                .expect("prepare");
        http_body(&prepared)["options"]["duration_scale"]
            .as_f64()
            .expect("duration_scale")
    };
    // Lengths at which the local server spoke these lines to the end; at 1.0
    // it dropped `何してたの？`.
    let line = "ま、あたしらしいでしょ？で、あんたはさ、今日は何してたの？";
    let cued = format!("[cheerful and bright, upbeat tone]{line}");
    assert!(
        (scale(line, true) - 1.325).abs() < 0.01,
        "{}",
        scale(line, true)
    );
    assert!(
        (scale(&cued, true) - scale(line, true)).abs() < 1e-9,
        "cues are not spoken"
    );
    assert!((scale(line, false) - 1.0).abs() < 1e-9);
    // The pause is as long before a short line, so that needs a larger share.
    assert!(scale("ねえ、君はどうだった？", true) > 1.8);
    assert!(scale("ね", true) <= 3.0);
}

#[test]
fn a_prefix_the_engine_cannot_open_gives_the_plain_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let existing = dir.path().join("beat0.audio");
    std::fs::write(&existing, b"RIFF").expect("write prefix");
    let mut fish = irodori_v5_config();
    fish.model = "tts-1".to_owned();
    for (tts, path) in [
        (irodori_v5_config(), dir.path().join("missing.audio")),
        (irodori_v5_config(), std::path::PathBuf::from("Cargo.toml")),
        (fish, existing),
    ] {
        let prepare = |prefix| {
            prepare_tts_request_with_prefix(&tts, "next", "ja", "chat", None, None, prefix)
                .expect("prepare")
        };
        let prefix = ContinuationPrefix {
            path: &path,
            text: "first",
            digest: "d0",
        };
        assert_eq!(prepare(Some(prefix)), prepare(None), "{}", path.display());
    }
}

#[test]
fn can_continue_only_where_the_engine_can_read_the_clip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let backend = Arc::new(RejectingBackend::default());
    let uncached = SpeechSynth::new(backend);
    let synth = uncached
        .clone()
        .with_cache(Arc::new(VoiceCache::new(dir.path())));
    let at = |base_url: &str| {
        let mut tts = irodori_v5_config();
        tts.base_url = base_url.to_owned();
        tts
    };
    for base in [
        "http://127.0.0.1:12111/v1",
        "http://localhost:12111/v1",
        "http://[::1]:12111/v1",
    ] {
        assert!(synth.can_continue(&at(base)), "{base}");
        assert!(!uncached.can_continue(&at(base)), "{base} without a cache");
    }
    for base in [
        "http://192.168.1.20:12111/v1",
        "http://gpu-box.local:12111/v1",
        "https://127.0.0.1.example.com/v1",
        "",
    ] {
        assert!(!synth.can_continue(&at(base)), "{base}");
    }
    let mut speech = irodori_v5_config();
    speech.wire_style = "speech".to_owned();
    assert!(!synth.can_continue(&speech), "another wire style");
    for profile in TTS_MODEL_PROFILES {
        assert_eq!(profile.continuation.is_some(), profile.id == "irodori-v5");
    }
}

/// Rejects continued requests (every request when `always`), counting calls.
#[derive(Default)]
struct RejectingBackend {
    always: bool,
    continued: Mutex<Vec<bool>>,
}

impl TtsBackend for RejectingBackend {
    fn synthesize(&self, request: TtsRequest) -> BoxFuture<'_, TtsResult<Vec<u8>>> {
        let TtsRequest::Http(request) = request else {
            panic!("expected http request");
        };
        let continued = request.body["options"].get("continuation_audio").is_some();
        self.continued.lock().expect("calls").push(continued);
        let result = if continued || self.always {
            Err(TtsError::Http {
                status: 400,
                message: "unknown option".to_owned(),
            })
        } else {
            Ok(b"RIFF".to_vec())
        };
        Box::pin(async move { result })
    }
}

#[tokio::test]
async fn a_rejected_continuation_retries_once_as_a_plain_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("beat0.audio");
    std::fs::write(&path, b"RIFF").expect("write prefix");
    let tts = irodori_v5_config();
    let prefix = ContinuationPrefix {
        path: &path,
        text: "first",
        digest: "d0",
    };

    let backend = Arc::new(RejectingBackend::default());
    let synth = SpeechSynth::new(Arc::clone(&backend) as Arc<dyn TtsBackend>);
    let clip = synth
        .synthesize_with_prefix(&tts, "next", "ja", "chat", None, Some(prefix))
        .await
        .expect("plain retry");
    assert_eq!(*backend.continued.lock().expect("calls"), [true, false]);
    let plain = synth
        .synthesize(&tts, "next", "ja", "chat", None)
        .await
        .expect("plain");
    assert_eq!(clip, plain, "stored under the plain key");
    assert_eq!(clip.spoken_text, "next");

    let backend = Arc::new(RejectingBackend {
        always: true,
        ..RejectingBackend::default()
    });
    let synth = SpeechSynth::new(Arc::clone(&backend) as Arc<dyn TtsBackend>);
    let failed = synth
        .synthesize_with_prefix(&tts, "next", "ja", "chat", None, Some(prefix))
        .await;
    assert!(matches!(failed, Err(TtsError::Http { status: 400, .. })));
    assert_eq!(*backend.continued.lock().expect("calls"), [true, false]);
}
