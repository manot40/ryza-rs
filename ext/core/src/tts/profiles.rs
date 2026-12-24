//! Declarative per-model TTS profiles.
//!
//! Ordered table matching `(provider, model, model_family)` (plus the resolved
//! `OpenAI` wire style) to an [`EmotionStrategy`] and the `audio.cpp`
//! `/audio/speech` `options` builder, replacing the scattered model checks in
//! [`super::emotion::resolve_emotion_adaptation`] and the speech request builder.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::chunker::word_units;
use super::cues::strip_cues;
use super::emotion::{
    EmotionAdaptation, EmotionContext, combine_instruction, emotion_prompt, format_drama3_text,
    is_fish_drama3_model, is_fish_s2_model, is_irodori_model, is_minimax_model,
    is_openai_audio_family, is_qwen_family, is_voicevox_family, normalize_emotion,
    voicevox_adjustment,
};
use super::providers::{TtsWireStyle, fish_emotion, shares_our_files};
use super::request::{ContinuationPrefix, ResolvedTts};

/// How a profile adapts emotion into spoken text, instruction or payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmotionStrategy {
    /// Inline `[direction]` and ASMR `<whisper>` tags plus a natural-language
    /// emotion instruction (Fish Drama 3, Irodori-TTS v5).
    InlineTags,
    /// Short Japanese directive appended to the instruction (Irodori-TTS v4).
    IrodoriDirective,
    /// `MiniMax` `emotion` payload field plus a natural-language instruction.
    PayloadEmotion,
    /// VOICEVOX/AivisSpeech acoustic-query adjustment.
    VoicevoxQuery,
    /// `OpenAI` chat-audio system directive with a tone/emotion suffix.
    SystemDirective,
    /// Natural-language emotion instruction combined with the base hint
    /// (Qwen, Fish S2, default, speech endpoints).
    Instruction,
}

/// Match inputs for [`TTS_MODEL_PROFILES`].
#[derive(Debug, Clone, Copy)]
pub struct TtsProfileKey<'a> {
    /// Provider id (for example `openai`, `fish`, `qwen`).
    pub provider: &'a str,
    /// Resolved model id.
    pub model: &'a str,
    /// Cached model family from `/models`, empty when unknown.
    pub model_family: &'a str,
    /// Resolved `OpenAI` wire style (`Auto` outside a prepared request).
    pub wire_style: TtsWireStyle,
}

/// Inputs for a profile's `audio.cpp` `options` builder.
pub struct SpeechOptionInput<'a> {
    /// Configured style hint.
    pub style_hint: &'a str,
    /// Emotion adaptation already resolved for the profile.
    pub adaptation: &'a EmotionAdaptation,
    /// Resolved model id.
    pub model: &'a str,
}

/// How an engine continues speech it already generated, so that separately
/// synthesized beats sound like one take. Supporting another engine means
/// writing these two functions and setting [`TtsModelProfile::continuation`].
#[derive(Debug, Clone, Copy)]
pub struct Continuation {
    /// Whether the configured endpoint can continue audio.
    pub available: fn(&ResolvedTts) -> bool,
    /// Writes the previous beat into the request body in the engine's format.
    pub apply: fn(&mut Value, &ContinuationPrefix<'_>),
}

/// One row of the ordered TTS model profile registry.
#[derive(Debug, Clone, Copy)]
pub struct TtsModelProfile {
    /// Stable profile id (`irodori-v5`, `fish-drama3`, ...).
    pub id: &'static str,
    /// Matches `(provider, model, model_family)` (plus resolved wire style).
    pub matches: fn(&TtsProfileKey<'_>) -> bool,
    /// Emotion/text adaptation strategy.
    pub emotion: EmotionStrategy,
    /// Builds the `options` object for `audio.cpp` `/audio/speech` requests;
    /// an empty map emits no `options` field.
    pub audio_cpp_options: fn(&SpeechOptionInput<'_>) -> Map<String, Value>,
    /// Whether `reference_text` is omitted even when a transcript exists.
    pub omit_reference_text: bool,
    /// Whether `/audio/speech` emotion adaptation layers mode delivery hints
    /// (`tts_style_for(mode, tts)`) on top of `style_hint`.
    pub include_mode_style: bool,
    /// Audio continuation, when the engine has it. Replies are split into
    /// beats only then.
    pub continuation: Option<Continuation>,
}

fn matches_higgs(key: &TtsProfileKey<'_>) -> bool {
    let provider = key.provider.to_ascii_lowercase();
    let model = key.model.to_ascii_lowercase();
    provider.contains("higgs") || provider.contains("boson") || model.contains("higgs")
}

fn matches_omnivoice(key: &TtsProfileKey<'_>) -> bool {
    let provider = key.provider.to_ascii_lowercase();
    let model = key.model.to_ascii_lowercase();
    provider.contains("omnivoice") || model.contains("omnivoice")
}

fn matches_irodori_v5(key: &TtsProfileKey<'_>) -> bool {
    let family = key.model_family.trim().to_ascii_lowercase();
    let model = key.model.to_ascii_lowercase();
    family == "irodori_tts_v5"
        || model.contains("irodori-tts-v5")
        || model.contains("irodori_tts_v5")
}

fn matches_irodori_v4(key: &TtsProfileKey<'_>) -> bool {
    is_irodori_model(key.model)
        || key
            .model_family
            .trim()
            .to_ascii_lowercase()
            .contains("irodori")
}

fn matches_openai_chat_audio(key: &TtsProfileKey<'_>) -> bool {
    match key.wire_style {
        TtsWireStyle::ChatAudio => true,
        TtsWireStyle::Speech | TtsWireStyle::AudioCpp => false,
        TtsWireStyle::Auto => is_openai_audio_family(key.provider, key.model),
    }
}

fn is_irodori_meanflow(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("-mf") || lower.contains("_mf") || lower.contains("meanflow")
}

fn irodori_v5_options(input: &SpeechOptionInput<'_>) -> Map<String, Value> {
    let mut options = Map::new();
    if let Some(style_instruct) = input
        .adaptation
        .instruction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        options.insert(
            "style_instruct".to_owned(),
            Value::String(style_instruct.to_owned()),
        );
    }
    let steps = if is_irodori_meanflow(input.model) {
        4
    } else {
        40
    };
    options.insert("num_inference_steps".to_owned(), json!(steps));
    options.insert("duration_scale".to_owned(), json!(1.0));
    options
}

/// Spoken units (see [`word_units`]) Irodori v5 says per second.
const IRODORI_V5_UNITS_PER_SEC: f64 = 13.0;
/// Room for the 0.6-1.5 s pause Irodori v5 begins a continuation with.
const IRODORI_V5_JOIN_SECS: f64 = 1.2;

/// `duration_scale` for a continued clip. The engine predicts a clip's length
/// from its own words alone but also puts the pause after the previous beat
/// into it, so at `1.0` the last words fall off the end.
fn irodori_v5_continued_scale(text: &str) -> f64 {
    let units = u32::try_from(word_units(&strip_cues(text))).unwrap_or(u32::MAX);
    let speech_secs = f64::from(units.max(1)) / IRODORI_V5_UNITS_PER_SEC;
    let scale = (1.0 + IRODORI_V5_JOIN_SECS / speech_secs).min(3.0);
    (scale * 1000.0).round() / 1000.0
}

/// `audio.cpp` opens the previous clip itself, by path.
const IRODORI_V5_CONTINUATION: Continuation = Continuation {
    available: |resolved| {
        resolved.wire_style == TtsWireStyle::AudioCpp && shares_our_files(&resolved.base_url)
    },
    apply: |body, prefix| {
        body["options"]["continuation_audio"] = json!(prefix.path.to_string_lossy());
        body["options"]["continuation_text"] = json!(prefix.text);
        let scale = irodori_v5_continued_scale(body["input"].as_str().unwrap_or_default());
        body["options"]["duration_scale"] = json!(scale);
    },
};

fn irodori_v4_options(input: &SpeechOptionInput<'_>) -> Map<String, Value> {
    let mut options = Map::new();
    let style_hint = input.style_hint.trim();
    let instruction = input
        .adaptation
        .instruction
        .clone()
        .or_else(|| (!style_hint.is_empty()).then(|| style_hint.to_owned()));
    if let Some(instruction) = instruction {
        options.insert("instruction".to_owned(), Value::String(instruction));
    }
    options.insert("duration_scale".to_owned(), json!(1.05));
    options.insert("num_inference_steps".to_owned(), json!(50));
    options
}

const DEFAULT_PROFILE: TtsModelProfile = TtsModelProfile {
    id: "default",
    matches: |_| true,
    emotion: EmotionStrategy::Instruction,
    audio_cpp_options: |_| Map::new(),
    omit_reference_text: false,
    include_mode_style: false,
    continuation: None,
};

/// Ordered model profiles; the first matching row wins and `default` is last.
pub const TTS_MODEL_PROFILES: &[TtsModelProfile] = &[
    TtsModelProfile {
        id: "higgs",
        matches: matches_higgs,
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "omnivoice",
        matches: matches_omnivoice,
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "irodori-v5",
        matches: matches_irodori_v5,
        emotion: EmotionStrategy::InlineTags,
        audio_cpp_options: irodori_v5_options,
        omit_reference_text: true,
        include_mode_style: true,
        continuation: Some(IRODORI_V5_CONTINUATION),
    },
    TtsModelProfile {
        id: "irodori-v4",
        matches: matches_irodori_v4,
        emotion: EmotionStrategy::IrodoriDirective,
        audio_cpp_options: irodori_v4_options,
        omit_reference_text: true,
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "fish-drama3",
        matches: |key| is_fish_drama3_model(key.model),
        emotion: EmotionStrategy::InlineTags,
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "minimax",
        matches: |key| is_minimax_model(key.model),
        emotion: EmotionStrategy::PayloadEmotion,
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "fish-s2",
        matches: |key| is_fish_s2_model(key.model),
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "voicevox",
        matches: |key| is_voicevox_family(key.provider),
        emotion: EmotionStrategy::VoicevoxQuery,
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "qwen",
        matches: |key| is_qwen_family(key.provider, key.model),
        ..DEFAULT_PROFILE
    },
    TtsModelProfile {
        id: "openai-chat-audio",
        matches: matches_openai_chat_audio,
        emotion: EmotionStrategy::SystemDirective,
        ..DEFAULT_PROFILE
    },
    DEFAULT_PROFILE,
];

/// First profile matching `key`; the table always resolves a row.
#[must_use]
pub fn profile_for(key: &TtsProfileKey<'_>) -> &'static TtsModelProfile {
    TTS_MODEL_PROFILES
        .iter()
        .find(|profile| (profile.matches)(key))
        .unwrap_or(&DEFAULT_PROFILE)
}

/// Applies `strategy` to `context`, combining any `base_instruction`.
#[must_use]
pub fn adapt_emotion(
    strategy: EmotionStrategy,
    context: &EmotionContext<'_>,
    base_instruction: Option<&str>,
) -> EmotionAdaptation {
    let lang = context.lang.unwrap_or("ja");
    let emotion = context.emotion.unwrap_or("");
    match strategy {
        EmotionStrategy::InlineTags => {
            let prompt = emotion_prompt(emotion, lang);
            let instruction = combine_instruction(base_instruction, prompt);
            let raw = context.text.trim();
            let directed = format_drama3_text(raw, context.emotion, context.mode);
            let text = (!raw.is_empty() && directed != raw).then_some(directed);
            EmotionAdaptation {
                text,
                instruction,
                ..EmotionAdaptation::default()
            }
        }
        EmotionStrategy::IrodoriDirective => {
            let directive = match normalize_emotion(emotion) {
                "happy" => "元気に",
                "laughing" => "楽しそうに笑いながら",
                "tease" => "いたずらっぽくからかって",
                "shy" => "照れながら",
                "cuddle" => "甘えるように優しく",
                "sad" => "悲しそうに",
                "crying" => "泣きそうに",
                "angry" => "怒って",
                _ => "",
            };
            EmotionAdaptation {
                instruction: combine_instruction(base_instruction, directive),
                ..EmotionAdaptation::default()
            }
        }
        EmotionStrategy::PayloadEmotion => {
            let mapped = fish_emotion(emotion).to_owned();
            EmotionAdaptation {
                instruction: combine_instruction(base_instruction, emotion_prompt(emotion, lang)),
                payload: BTreeMap::from([("emotion".to_owned(), mapped)]),
                ..EmotionAdaptation::default()
            }
        }
        EmotionStrategy::VoicevoxQuery => EmotionAdaptation {
            voicevox: voicevox_adjustment(emotion),
            ..EmotionAdaptation::default()
        },
        EmotionStrategy::SystemDirective => {
            let prompt = emotion_prompt(emotion, lang);
            let base = base_instruction.unwrap_or(
                "You are a text-to-speech engine. Output ONLY the audio for the user input without preamble.",
            );
            let directive = if prompt.is_empty() {
                String::new()
            } else {
                format!("Tone/emotion directive: {prompt}.")
            };
            EmotionAdaptation {
                instruction: combine_instruction(Some(base), &directive),
                ..EmotionAdaptation::default()
            }
        }
        EmotionStrategy::Instruction => {
            let prompt = emotion_prompt(emotion, lang);
            EmotionAdaptation {
                instruction: combine_instruction(base_instruction, prompt),
                ..EmotionAdaptation::default()
            }
        }
    }
}
