//! Declarative per-model TTS profiles.
//!
//! Ordered table matching `(provider, model, model_family)` (plus the resolved
//! `OpenAI` wire style) to an [`EmotionStrategy`] and the `audio.cpp`
//! `/audio/speech` `options` builder, replacing the scattered model checks in
//! [`super::resolve_emotion_adaptation`] and the speech request builder.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::{
    EmotionAdaptation, EmotionContext, TtsConfig, TtsWireStyle, combine_instruction,
    emotion_prompt, format_drama3_text, is_fish_drama3_model, is_fish_s2_model, is_irodori_model,
    is_minimax_model, is_openai_audio_family, is_qwen_family, is_voicevox_family,
    normalize_emotion, voicevox_adjustment,
};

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
    /// Provider settings (style hints).
    pub tts: &'a TtsConfig,
    /// Conversation mode (`chat`, `story`, `immersive`, `asmr`).
    pub mode: &'a str,
    /// Emotion context for the request.
    pub context: &'a EmotionContext<'a>,
    /// Emotion adaptation already resolved for the profile.
    pub adaptation: &'a EmotionAdaptation,
    /// Resolved model id.
    pub model: &'a str,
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
}

fn no_options(_: &SpeechOptionInput<'_>) -> Map<String, Value> {
    Map::new()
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

fn matches_fish_drama3(key: &TtsProfileKey<'_>) -> bool {
    is_fish_drama3_model(key.model)
}

fn matches_minimax(key: &TtsProfileKey<'_>) -> bool {
    is_minimax_model(key.model)
}

fn matches_fish_s2(key: &TtsProfileKey<'_>) -> bool {
    is_fish_s2_model(key.model)
}

fn matches_voicevox(key: &TtsProfileKey<'_>) -> bool {
    is_voicevox_family(key.provider)
}

fn matches_qwen(key: &TtsProfileKey<'_>) -> bool {
    is_qwen_family(key.provider, key.model)
}

fn matches_openai_chat_audio(key: &TtsProfileKey<'_>) -> bool {
    match key.wire_style {
        TtsWireStyle::ChatAudio => true,
        TtsWireStyle::Speech | TtsWireStyle::AudioCpp => false,
        TtsWireStyle::Auto => is_openai_audio_family(key.provider, key.model),
    }
}

fn matches_default(_: &TtsProfileKey<'_>) -> bool {
    true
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

fn irodori_v4_options(input: &SpeechOptionInput<'_>) -> Map<String, Value> {
    let mut options = Map::new();
    let style_hint = input.tts.style_hint.trim();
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
    matches: matches_default,
    emotion: EmotionStrategy::Instruction,
    audio_cpp_options: no_options,
    omit_reference_text: false,
    include_mode_style: false,
};

/// Ordered model profiles; the first matching row wins and `default` is last.
pub const TTS_MODEL_PROFILES: &[TtsModelProfile] = &[
    TtsModelProfile {
        id: "higgs",
        matches: matches_higgs,
        emotion: EmotionStrategy::Instruction,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "omnivoice",
        matches: matches_omnivoice,
        emotion: EmotionStrategy::Instruction,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "irodori-v5",
        matches: matches_irodori_v5,
        emotion: EmotionStrategy::InlineTags,
        audio_cpp_options: irodori_v5_options,
        omit_reference_text: true,
        include_mode_style: true,
    },
    TtsModelProfile {
        id: "irodori-v4",
        matches: matches_irodori_v4,
        emotion: EmotionStrategy::IrodoriDirective,
        audio_cpp_options: irodori_v4_options,
        omit_reference_text: true,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "fish-drama3",
        matches: matches_fish_drama3,
        emotion: EmotionStrategy::InlineTags,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "minimax",
        matches: matches_minimax,
        emotion: EmotionStrategy::PayloadEmotion,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "fish-s2",
        matches: matches_fish_s2,
        emotion: EmotionStrategy::Instruction,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "voicevox",
        matches: matches_voicevox,
        emotion: EmotionStrategy::VoicevoxQuery,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "qwen",
        matches: matches_qwen,
        emotion: EmotionStrategy::Instruction,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
    },
    TtsModelProfile {
        id: "openai-chat-audio",
        matches: matches_openai_chat_audio,
        emotion: EmotionStrategy::SystemDirective,
        audio_cpp_options: no_options,
        omit_reference_text: false,
        include_mode_style: false,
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
            let mut payload = BTreeMap::new();
            let mapped = match normalize_emotion(emotion) {
                "happy" | "laughing" => "happy",
                "tease" => "surprised",
                "sad" | "crying" => "sad",
                "angry" => "angry",
                _ => "calm",
            };
            payload.insert("emotion".to_owned(), mapped.to_owned());
            let prompt = emotion_prompt(emotion, lang);
            EmotionAdaptation {
                text: None,
                instruction: combine_instruction(base_instruction, prompt),
                payload,
                voicevox: None,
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
