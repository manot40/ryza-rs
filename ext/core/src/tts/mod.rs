//! TTS providers, SHA-256 cache, and recorded voicebank.
//!
//! Ports the pure logic of `legacy/src/lib/api/{tts,tts-service,tts-emotion}.ts`:
//! provider/model detection predicates, emotion-to-parameter mapping,
//! URL/payload builders, PCM-to-WAV wrapping, and an ordered concurrent
//! sentence synthesis queue (sentence `N+1` synthesizes while sentence `N`
//! plays).

pub mod cache;
pub mod voicebank;

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use shared::AssetStore;
use thiserror::Error;

use crate::state::config::TtsConfig;

use voicebank::asset_rel_path;

pub use cache::{VoiceCache, VoiceCacheError, VoiceCacheKey, normalize_text};
pub use voicebank::{
    LoadedVoiceClip, RECORDED_VOICE_LOCALES, VoiceBank, VoiceBankError, VoiceBankIndex,
    VoiceLocaleConfig, load_clip, load_envelope, parse_envelope_json, prologue_path,
    select_tap_clip, voice_locale,
};

/// Default Qwen API root.
pub const QWEN_DEFAULT_BASE: &str = "https://dashscope.aliyuncs.com";

/// Default Fish Audio legacy base URL.
pub const FISH_DEFAULT_BASE: &str = "https://fishaudio.org/api/open/v1";

/// Modern Fish Audio API root.
pub const FISH_MODERN_BASE: &str = "https://api.fish.audio";

/// Default modern Fish Audio model.
pub const FISH_MODERN_DEFAULT_MODEL: &str = "s2.1-pro-free";

/// Default legacy Fish Audio model.
pub const FISH_LEGACY_DEFAULT_MODEL: &str = "fishaudio-s21pro-flash";

/// Default HTTP timeout for synthesis requests (legacy uses 180 s).
pub const DEFAULT_TTS_TIMEOUT: Duration = Duration::from_secs(180);

/// TTS failures.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TtsError {
    /// TTS mode is set to `off`.
    #[error("tts is disabled")]
    Disabled,
    /// A provider requiring an API key has none configured.
    #[error("missing api key for provider {0}")]
    MissingApiKey(String),
    /// The provider id is not supported.
    #[error("unsupported tts provider: {0}")]
    UnsupportedProvider(String),
    /// The request could not be built (missing model/reference/etc).
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// Reading a clone reference asset failed.
    #[error("asset error: {0}")]
    Asset(String),
    /// The provider answered with a non-success status.
    #[error("http error {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Provider error message or body snippet.
        message: String,
    },
    /// Transport failure (connect, TLS, timeout, body read).
    #[error("transport error: {0}")]
    Transport(String),
    /// The provider response did not match the expected shape.
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    /// Reading or writing the voice disk cache failed.
    #[error("voice cache error: {0}")]
    Cache(String),
}

/// Result alias for TTS operations.
pub type TtsResult<T> = Result<T, TtsError>;

// --- Emotion mapping --------------------------------------------------------

/// Canonical emotion names understood by the TTS emotion strategies.
const CANONICAL_EMOTIONS: [&str; 9] = [
    "happy", "laughing", "tease", "shy", "cuddle", "sad", "crying", "angry", "neutral",
];

/// Normalizes an emotion alias to one of the nine canonical emotions
/// (`legacy/src/lib/api/tts-emotion.ts::normalizeEmotion`). Unknown values
/// become `neutral`.
#[must_use]
pub fn normalize_emotion(raw: &str) -> &'static str {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(canonical) = CANONICAL_EMOTIONS
        .iter()
        .find(|emotion| **emotion == normalized)
    {
        return canonical;
    }
    match normalized.as_str() {
        "smile" | "joy" | "cheerful" => "happy",
        "chuckle" | "giggle" => "laughing",
        "smug" | "prank" | "surprised" => "tease",
        "embarrassed" | "blush" => "shy",
        "love" | "hug" | "sweet" => "cuddle",
        "sorrow" | "gloomy" => "sad",
        "sob" | "tearful" => "crying",
        "mad" | "rage" => "angry",
        "calm" => "neutral",
        _ => "neutral",
    }
}

/// Localized natural-language emotion directive for instruction-following
/// models; `neutral` (and unknown values) yield `""`.
#[must_use]
pub fn emotion_prompt(emotion: &str, lang: &str) -> &'static str {
    let normalized = normalize_emotion(emotion);
    if normalized == "neutral" {
        return "";
    }
    let language = lang.trim().to_ascii_lowercase();
    let prefix = language.get(..2).unwrap_or("");
    match prefix {
        "zh" => match normalized {
            "happy" => "用欢快开心的语气",
            "laughing" => "带着忍不住的笑意，开怀地",
            "tease" => "带着戏谑调侃的小调皮语气",
            "shy" => "害羞腼腆、略显不好意思的语气",
            "cuddle" => "温柔撒娇、亲近柔和的语气",
            "sad" => "用悲伤难过、低落的语气",
            "crying" => "带着哭腔、委屈抽泣的语气",
            "angry" => "带着恼怒生气、微嗔略冲的语气",
            _ => "",
        },
        "en" => match normalized {
            "happy" => "cheerfully, in an upbeat and joyful tone",
            "laughing" => "with a chuckle and infectious laughter",
            "tease" => "playfully teasing, with mischievous warmth",
            "shy" => "shyly and bashfully, slightly hesitant",
            "cuddle" => "sweetly and affectionately, in a gentle warm voice",
            "sad" => "sadly, with a mournful and sorrowful voice",
            "crying" => "teary-eyed and distressed, on the verge of tears",
            "angry" => "with irritation and a firm angry tone",
            _ => "",
        },
        _ => match normalized {
            "happy" => "明るく楽しそうに、弾んだ声で",
            "laughing" => "思わず笑いがこぼれるように楽しそうに",
            "tease" => "ちょっといたずらっぽく、からかうように",
            "shy" => "照れくさそうに、少し恥ずかしそうに",
            "cuddle" => "優しく甘えるように、柔らかい声で",
            "sad" => "悲しそうに、切ない声で",
            "crying" => "泣きそうになりながら、消え入りそうな声で",
            "angry" => "少し怒りを込めて、むっとした強めの口調で",
            _ => "",
        },
    }
}

/// Context passed to [`resolve_emotion_adaptation`].
#[derive(Debug, Clone, Copy)]
pub struct EmotionContext<'a> {
    /// Raw spoken text.
    pub text: &'a str,
    /// Emotion tag from the screen tags.
    pub emotion: Option<&'a str>,
    /// Conversation mode (`chat`, `story`, `immersive`, `asmr`, ...).
    pub mode: Option<&'a str>,
    /// Speech language.
    pub lang: Option<&'a str>,
    /// Provider model id.
    pub model: &'a str,
    /// Provider id.
    pub provider: &'a str,
}

/// VOICEVOX / AivisSpeech acoustic-query adjustment for an emotion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoicevoxAdjustment {
    /// `intonationScale`.
    pub intonation_scale: f32,
    /// `speedScale`.
    pub speed_scale: f32,
    /// `pitchScale`.
    pub pitch_scale: f32,
    /// `volumeScale`.
    pub volume_scale: f32,
}

impl Default for VoicevoxAdjustment {
    fn default() -> Self {
        Self {
            intonation_scale: 1.0,
            speed_scale: 1.0,
            pitch_scale: 0.0,
            volume_scale: 1.0,
        }
    }
}

impl VoicevoxAdjustment {
    /// Writes the adjusted acoustic parameters onto a VOICEVOX-style
    /// `audio_query` JSON object.
    pub fn apply_to_json(&self, query: &mut Value) {
        if let Some(object) = query.as_object_mut() {
            object.insert("intonationScale".to_owned(), json!(self.intonation_scale));
            object.insert("speedScale".to_owned(), json!(self.speed_scale));
            object.insert("pitchScale".to_owned(), json!(self.pitch_scale));
            object.insert("volumeScale".to_owned(), json!(self.volume_scale));
        }
    }
}

/// Output of the emotion strategy for one provider/model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EmotionAdaptation {
    /// Modified spoken text when the model uses inline cues.
    pub text: Option<String>,
    /// Natural-language style instruction to merge into the request.
    pub instruction: Option<String>,
    /// Extra request payload fields (for example MiniMax `emotion`).
    pub payload: BTreeMap<String, String>,
    /// VOICEVOX/Aivis acoustic adjustments.
    pub voicevox: Option<VoicevoxAdjustment>,
}

impl EmotionAdaptation {
    /// Canonical string identifying the effective emotion parameters for
    /// cache hashing.
    #[must_use]
    pub fn cache_params(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(text) = &self.text {
            parts.push(format!("text={text}"));
        }
        if let Some(instruction) = &self.instruction {
            parts.push(format!("instruction={instruction}"));
        }
        if !self.payload.is_empty() {
            let payload = self
                .payload
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("payload={payload}"));
        }
        if let Some(adjustment) = &self.voicevox {
            parts.push(format!(
                "voicevox={:.2},{:.2},{:.2},{:.2}",
                adjustment.intonation_scale,
                adjustment.speed_scale,
                adjustment.pitch_scale,
                adjustment.volume_scale
            ));
        }
        parts.join(";")
    }
}

/// Whether `model` is a Fish Audio S2/S2.1 generation model (bounded `s2`
/// tokens, optional `.1`/`1`/`pro`).
#[must_use]
pub fn is_fish_s2_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0;
    while let Some(found) = lower[index..].find("s2") {
        let start = index + found;
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let mut end = start + 2;
        if lower[end..].starts_with(".1") {
            end += 2;
        } else if lower[end..].starts_with('1') {
            end += 1;
        }
        if lower[end..].starts_with("pro") {
            end += 3;
        }
        let after_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        index = start + 1;
    }
    false
}

/// Whether `model` is a Fish Audio Drama 3 directed-performance model.
#[must_use]
pub fn is_fish_drama3_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0;
    while let Some(found) = lower[index..].find("drama") {
        let start = index + found;
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let mut cursor = start + 5;
        if cursor < bytes.len() && matches!(bytes[cursor], b'-' | b'_' | b'.') {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'3' {
            let after = cursor + 1;
            let after_ok = after >= bytes.len() || !bytes[after].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
        index = start + 1;
    }
    false
}

/// Whether `model` is a MiniMax engine.
#[must_use]
pub fn is_minimax_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("minimax")
}

/// Fish/MiniMax family predicate.
#[must_use]
pub fn is_fish_or_minimax(_provider: &str, model: &str) -> bool {
    is_fish_s2_model(model) || is_fish_drama3_model(model) || is_minimax_model(model)
}

/// Qwen/CosyVoice/Qwen-Audio instruction-following family.
#[must_use]
pub fn is_qwen_family(provider: &str, model: &str) -> bool {
    if provider.eq_ignore_ascii_case("qwen") {
        return true;
    }
    let lower = model.to_ascii_lowercase();
    ["cosyvoice", "qwen-audio", "qwen3-tts", "qwen-tts"]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// OpenAI chat-completions audio family (not the `/audio/speech` endpoint).
#[must_use]
pub fn is_openai_audio_family(provider: &str, model: &str) -> bool {
    if provider.eq_ignore_ascii_case("openai-speech") {
        return false;
    }
    if provider.eq_ignore_ascii_case("openai") {
        return true;
    }
    let lower = model.to_ascii_lowercase();
    lower
        .find("gpt-4o")
        .is_some_and(|position| lower[position + 6..].contains("audio"))
}

/// Irodori TTS (`audio.cpp` instruction option).
#[must_use]
pub fn is_irodori_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("irodori")
}

/// VOICEVOX / AivisSpeech local engines.
#[must_use]
pub fn is_voicevox_family(provider: &str) -> bool {
    let lower = provider.to_ascii_lowercase();
    lower == "voicevox" || lower == "aivis"
}

fn combine_instruction(base: Option<&str>, addition: &str) -> Option<String> {
    let base = base.unwrap_or("").trim();
    let addition = addition.trim();
    match (base.is_empty(), addition.is_empty()) {
        (true, true) => None,
        (false, true) => Some(base.to_owned()),
        (true, false) => Some(addition.to_owned()),
        (false, false) => Some(format!("{base} {addition}")),
    }
}

fn round2(value: f32) -> f32 {
    (value * 100.0).round() / 100.0
}

fn voicevox_adjustment(emotion: &str) -> Option<VoicevoxAdjustment> {
    let normalized = normalize_emotion(emotion);
    if normalized == "neutral" {
        return None;
    }
    let mut adjustment = VoicevoxAdjustment::default();
    match normalized {
        "happy" => {
            adjustment.intonation_scale *= 1.15;
            adjustment.speed_scale *= 1.04;
        }
        "laughing" => {
            adjustment.intonation_scale *= 1.2;
            adjustment.speed_scale *= 1.05;
        }
        "tease" => {
            adjustment.intonation_scale *= 1.1;
            adjustment.pitch_scale += 0.03;
        }
        "shy" => {
            adjustment.intonation_scale *= 0.95;
            adjustment.speed_scale *= 0.96;
            adjustment.pitch_scale += 0.02;
        }
        "cuddle" => {
            adjustment.intonation_scale *= 0.92;
            adjustment.speed_scale *= 0.95;
            adjustment.pitch_scale -= 0.02;
        }
        "sad" => {
            adjustment.intonation_scale *= 0.85;
            adjustment.speed_scale *= 0.94;
            adjustment.pitch_scale -= 0.04;
        }
        "crying" => {
            adjustment.intonation_scale *= 0.8;
            adjustment.speed_scale *= 0.9;
            adjustment.pitch_scale -= 0.06;
        }
        "angry" => {
            adjustment.intonation_scale *= 1.25;
            adjustment.volume_scale *= 1.1;
            adjustment.speed_scale *= 1.04;
        }
        _ => {}
    }
    adjustment.intonation_scale = round2(adjustment.intonation_scale);
    adjustment.speed_scale = round2(adjustment.speed_scale);
    adjustment.pitch_scale = round2(adjustment.pitch_scale);
    adjustment.volume_scale = round2(adjustment.volume_scale);
    Some(adjustment)
}

fn drama3_emotion_direction(emotion: &str) -> Option<&'static str> {
    match normalize_emotion(emotion) {
        "happy" => Some("cheerful and bright, upbeat tone"),
        "laughing" => Some("laughing warmly, barely containing a giggle"),
        "tease" => Some("playfully teasing, mischievous warmth"),
        "shy" => Some("shy and flustered, speaking hesitantly"),
        "cuddle" => Some("soft, affectionate, and gentle voice"),
        "sad" => Some("sad and downcast, voice heavy with sorrow"),
        "crying" => Some("teary-eyed, barely holding it together"),
        "angry" => Some("irritated and firm, sharp edge in her voice"),
        _ => None,
    }
}

fn drama3_mode_direction(mode: &str) -> Option<&'static str> {
    match mode {
        "story" => Some("measured storyteller tempo, warm and expressive"),
        "immersive" => Some("gentle, close, lingering delivery"),
        "asmr" => Some("whispering softly, close and intimate"),
        _ => None,
    }
}

fn has_inline_cue(line: &str) -> bool {
    if let Some(open) = line.find('[')
        && let Some(relative_close) = line[open + 1..].find(']')
        && relative_close >= 2
    {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    [
        "whisper", "emphasis", "soft", "fast", "slow", "stress", "forceful",
    ]
    .iter()
    .any(|tag| lower.contains(&format!("<{tag}>")) || lower.contains(&format!("</{tag}>")))
}

/// Formats Drama 3 speech with a pre-line `[direction]` and ASMR
/// `<whisper>…</whisper>` tags unless the line already carries cues.
#[must_use]
pub fn format_drama3_text(text: &str, emotion: Option<&str>, mode: Option<&str>) -> String {
    let line = text.trim();
    if line.is_empty() || has_inline_cue(line) {
        return line.to_owned();
    }
    let normalized = normalize_emotion(emotion.unwrap_or(""));
    let mut directions: Vec<&str> = Vec::new();
    if let Some(direction) = drama3_emotion_direction(normalized) {
        directions.push(direction);
    }
    if let Some(mode) = mode
        && let Some(direction) = drama3_mode_direction(mode)
    {
        directions.push(direction);
    }
    let body = if mode == Some("asmr") {
        format!("<whisper>{line}</whisper>")
    } else {
        line.to_owned()
    };
    if directions.is_empty() {
        body
    } else {
        format!("[{}] {body}", directions.join(", "))
    }
}

/// Resolves the emotion adaptation strategy for `context` (legacy strategy
/// order: Irodori, Fish Drama 3, MiniMax/Fish, VOICEVOX, Qwen/CosyVoice,
/// OpenAI audio, Default).
#[must_use]
pub fn resolve_emotion_adaptation(
    context: &EmotionContext<'_>,
    base_instruction: Option<&str>,
) -> EmotionAdaptation {
    let lang = context.lang.unwrap_or("ja");
    let emotion = context.emotion.unwrap_or("");

    if is_irodori_model(context.model) {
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
        return EmotionAdaptation {
            instruction: combine_instruction(base_instruction, directive),
            ..EmotionAdaptation::default()
        };
    }

    if is_fish_drama3_model(context.model) {
        let prompt = emotion_prompt(emotion, lang);
        let instruction = combine_instruction(base_instruction, prompt);
        let raw = context.text.trim();
        let directed = format_drama3_text(raw, context.emotion, context.mode);
        let text = (!raw.is_empty() && directed != raw).then_some(directed);
        return EmotionAdaptation {
            text,
            instruction,
            ..EmotionAdaptation::default()
        };
    }

    if is_fish_or_minimax(context.provider, context.model) {
        let mut payload = BTreeMap::new();
        if is_minimax_model(context.model) {
            let mapped = match normalize_emotion(emotion) {
                "happy" | "laughing" => "happy",
                "tease" => "surprised",
                "shy" | "cuddle" | "neutral" => "calm",
                "sad" | "crying" => "sad",
                "angry" => "angry",
                _ => "calm",
            };
            payload.insert("emotion".to_owned(), mapped.to_owned());
        }
        let prompt = emotion_prompt(emotion, lang);
        return EmotionAdaptation {
            text: None,
            instruction: combine_instruction(base_instruction, prompt),
            payload,
            voicevox: None,
        };
    }

    if is_voicevox_family(context.provider) {
        return EmotionAdaptation {
            voicevox: voicevox_adjustment(emotion),
            ..EmotionAdaptation::default()
        };
    }

    if is_qwen_family(context.provider, context.model) {
        let prompt = emotion_prompt(emotion, lang);
        return EmotionAdaptation {
            instruction: combine_instruction(base_instruction, prompt),
            ..EmotionAdaptation::default()
        };
    }

    if is_openai_audio_family(context.provider, context.model) {
        let prompt = emotion_prompt(emotion, lang);
        let base = base_instruction.unwrap_or(
            "You are a text-to-speech engine. Output ONLY the audio for the user input without preamble.",
        );
        let directive = if prompt.is_empty() {
            String::new()
        } else {
            format!("Tone/emotion directive: {prompt}.")
        };
        return EmotionAdaptation {
            instruction: combine_instruction(Some(base), &directive),
            ..EmotionAdaptation::default()
        };
    }

    let prompt = emotion_prompt(emotion, lang);
    EmotionAdaptation {
        instruction: combine_instruction(base_instruction, prompt),
        ..EmotionAdaptation::default()
    }
}

// --- Legacy provider helpers (`tts.ts`) -------------------------------------

/// Per-mode style instructions (legacy `MODE_TTS`).
#[must_use]
pub fn mode_tts(mode: &str) -> &'static str {
    match mode {
        "story" => "少し抑揚をつけ、語り聞かせるようなテンポで。情景が目に浮かぶように。",
        "immersive" => "今すぐそばで語りかけるように、優しくゆっくり、余韻を残す読み方で。",
        "asmr" => {
            "ASMRとして耳元でささやくように。ごく低速で、小さく、息混じりの柔らかなささやき声。文の区切りで長めに間を取る。"
        }
        _ => "",
    }
}

/// Combines the configured style hint with a mode-specific hint
/// (legacy `ttsStyleFor`).
#[must_use]
pub fn tts_style_for(mode: &str, tts: &TtsConfig) -> String {
    let base = tts.style_hint.trim();
    let over = tts
        .mode_hints
        .get(mode)
        .map(|hint| hint.trim())
        .filter(|hint| !hint.is_empty())
        .unwrap_or_else(|| mode_tts(mode));
    match (base.is_empty(), over.is_empty()) {
        (true, true) => String::new(),
        (false, true) => base.to_owned(),
        (true, false) => over.to_owned(),
        (false, false) => format!("{base} {over}"),
    }
}

/// Qwen TTS endpoint family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QwenTtsKind {
    /// Voice enrollment/design endpoint.
    Enroll,
    /// CosyVoice/Qwen-Audio speech synthesizer.
    Speech,
    /// Multimodal generation endpoint.
    Multimodal,
}

/// Classifies a Qwen TTS model id.
#[must_use]
pub fn qwen_tts_kind(model: &str) -> QwenTtsKind {
    let lower = model.to_ascii_lowercase();
    if lower.contains("voice-enrollment")
        || lower.contains("qwen-voice-enrollment")
        || lower.contains("qwen-voice-design")
    {
        return QwenTtsKind::Enroll;
    }
    if lower.contains("cosyvoice") || lower.contains("qwen-audio") {
        return QwenTtsKind::Speech;
    }
    QwenTtsKind::Multimodal
}

/// Qwen TTS endpoint path for `model`.
#[must_use]
pub fn qwen_tts_path(model: &str) -> &'static str {
    match qwen_tts_kind(model) {
        QwenTtsKind::Speech => "/api/v1/services/audio/tts/SpeechSynthesizer",
        QwenTtsKind::Enroll => "/api/v1/services/audio/tts/customization",
        QwenTtsKind::Multimodal => "/api/v1/services/aigc/multimodal-generation/generation",
    }
}

/// Normalizes a configured Qwen base URL to the API root.
#[must_use]
pub fn qwen_api_root(base_url: &str) -> String {
    let mut root = base_url.trim().to_owned();
    if root.is_empty() {
        root = QWEN_DEFAULT_BASE.to_owned();
    }
    while root.ends_with('/') {
        root.pop();
    }
    let lower = root.to_ascii_lowercase();
    if let Some(position) = lower.find("/api/v1/services/") {
        root.truncate(position);
    } else {
        for suffix in ["/compatible-mode/v1", "/compatible-mode", "/api/v1"] {
            if lower.ends_with(suffix) {
                root.truncate(root.len() - suffix.len());
                break;
            }
        }
    }
    let lower = root.to_ascii_lowercase();
    if !lower.ends_with("/api/v1") && lower.ends_with("/v1") {
        root.truncate(root.len() - 3);
    }
    while root.ends_with('/') {
        root.pop();
    }
    root
}

/// Full Qwen TTS URL for `model`.
#[must_use]
pub fn qwen_tts_url(base_url: &str, model: &str) -> String {
    format!("{}{}", qwen_api_root(base_url), qwen_tts_path(model))
}

/// Resolves the default Qwen voice for `model` (legacy `qwenDefaultVoice`).
#[must_use]
pub fn qwen_default_voice(model: &str, current: &str) -> String {
    let lower = model.to_ascii_lowercase();
    let current = current.trim();
    let audio_family = lower.contains("qwen-audio") || lower.contains("cosyvoice");
    if current.is_empty() {
        return if audio_family {
            "longanhuan_v3.6".to_owned()
        } else {
            "Cherry".to_owned()
        };
    }
    if audio_family && current.eq_ignore_ascii_case("cherry") {
        return "longanhuan_v3.6".to_owned();
    }
    if !audio_family
        && lower.contains("longanhuan")
        && (lower.contains("qwen3-tts") || lower.contains("qwen-tts"))
    {
        return "Cherry".to_owned();
    }
    current.to_owned()
}

/// Whether `model` accepts a natural-language `instructions`/`instruction`
/// field.
#[must_use]
pub fn qwen_wants_instructions(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    if lower.contains("qwen3-tts-vc") || lower.contains("qwen-tts-vc") {
        return false;
    }
    lower.contains("instruct")
        || lower.contains("qwen-audio")
        || lower.contains("cosyvoice-v3.5")
        || lower.contains("cosyvoice-v3-flash")
}

/// Fish API style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FishApiStyle {
    /// `api.fish.audio` modern API.
    Modern,
    /// `fishaudio.org` legacy API.
    Legacy,
}

/// Normalizes a configured Fish Audio base URL to the API root.
#[must_use]
pub fn fish_api_root(base_url: &str) -> String {
    let mut root = base_url.trim().to_owned();
    if root.is_empty() {
        return FISH_DEFAULT_BASE.to_owned();
    }
    while root.ends_with('/') {
        root.pop();
    }
    let lower = root.to_ascii_lowercase();
    for suffix in ["/speech/tts/jobs", "/speech/tts", "/v1/tts"] {
        if lower.ends_with(suffix) {
            root.truncate(root.len() - suffix.len());
            break;
        }
    }
    let lower = root.to_ascii_lowercase();
    if lower.contains("api.fish.audio") {
        return FISH_MODERN_BASE.to_owned();
    }
    let bare = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(&lower);
    if bare == "fishaudio.org" || bare == "fishaudio.org/v1" {
        return FISH_DEFAULT_BASE.to_owned();
    }
    if lower.contains("/api/open/v") {
        return root;
    }
    if lower.ends_with("fishaudio.org") {
        return format!("{root}/api/open/v1");
    }
    root
}

/// Detects which Fish Audio API style a root uses.
#[must_use]
pub fn fish_api_style(root: &str) -> FishApiStyle {
    if root.to_ascii_lowercase().contains("api.fish.audio") {
        FishApiStyle::Modern
    } else {
        FishApiStyle::Legacy
    }
}

/// Full Fish Audio TTS URL.
#[must_use]
pub fn fish_tts_url(base_url: &str) -> String {
    let root = fish_api_root(base_url);
    match fish_api_style(&root) {
        FishApiStyle::Modern => format!("{root}/v1/tts"),
        FishApiStyle::Legacy => format!("{root}/speech/tts"),
    }
}

/// Fish language code for a configured speech language.
#[must_use]
pub fn fish_language(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "ja" => "ja",
        "zh" => "zh",
        "zh-tw" => "zh-TW",
        "en" => "en",
        "hi" => "hi",
        "id" => "id",
        "pt-br" => "pt-BR",
        _ => "",
    }
}

/// Fish/MiniMax emotion label for an emotion tag.
#[must_use]
pub fn fish_emotion(emotion: &str) -> &'static str {
    match normalize_emotion(emotion) {
        "happy" | "laughing" => "happy",
        "tease" => "surprised",
        "shy" | "cuddle" => "calm",
        "sad" | "crying" => "sad",
        "angry" => "angry",
        "neutral" => "calm",
        _ => "",
    }
}

/// Whether a Fish model accepts an `instruction` field.
#[must_use]
pub fn fish_wants_instruction(model: &str) -> bool {
    model.to_ascii_lowercase().contains("qwen-audio")
}

/// Qwen `language_type` value (legacy `Langs.ttsLangType`).
#[must_use]
pub fn tts_lang_type(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "zh" => "Chinese",
        "ja" => "Japanese",
        "en" => "English",
        _ => "Auto",
    }
}

/// Wraps raw little-endian PCM bytes in a minimal WAV header
/// (legacy `pcmToWav`).
#[must_use]
pub fn pcm_to_wav(pcm: &[u8], sample_rate: u32, channels: u16, bit_depth: u16) -> Vec<u8> {
    let bytes_per_sample = u32::from(bit_depth / 8);
    let byte_rate = sample_rate * u32::from(channels) * bytes_per_sample;
    let block_align = channels * (bit_depth / 8);
    let data_size = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_size).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bit_depth.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes bytes as standard base64 with `=` padding.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        out.push(BASE64_TABLE[usize::from(first >> 2)] as char);
        out.push(BASE64_TABLE[usize::from(((first & 0x03) << 4) | (second >> 4))] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[usize::from(((second & 0x0f) << 2) | (third >> 6))] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[usize::from(third & 0x3f)] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decodes standard base64 (tolerating embedded whitespace).
///
/// # Errors
///
/// Returns [`TtsError::InvalidResponse`] for invalid characters or a
/// malformed length.
pub fn base64_decode(input: &str) -> TtsResult<Vec<u8>> {
    let mut values: Vec<u8> = Vec::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' => values.push(byte - b'A'),
            b'a'..=b'z' => values.push(byte - b'a' + 26),
            b'0'..=b'9' => values.push(byte - b'0' + 52),
            b'+' => values.push(62),
            b'/' => values.push(63),
            b'=' => values.push(64),
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            other => {
                return Err(TtsError::InvalidResponse(format!(
                    "invalid base64 byte: {other}"
                )));
            }
        }
    }
    if !values.len().is_multiple_of(4) {
        return Err(TtsError::InvalidResponse(
            "invalid base64 length".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(values.len() / 4 * 3);
    for chunk in values.chunks(4) {
        let padding = chunk.iter().filter(|value| **value == 64).count();
        let combined = (u32::from(chunk[0]) << 18)
            | (u32::from(chunk[1]) << 12)
            | (u32::from(chunk[2] & 0x3f) << 6)
            | u32::from(chunk[3] & 0x3f);
        out.push((combined >> 16) as u8);
        if padding < 2 {
            out.push((combined >> 8) as u8);
        }
        if padding < 1 {
            out.push(combined as u8);
        }
    }
    Ok(out)
}

/// Legacy `VOICE_BANK_TRANSCRIPT` lookup for clone references.
#[must_use]
pub fn voice_bank_transcript(reference: &str) -> Option<&'static str> {
    match reference {
        "assets/voice/ryza_wav/prologue_01.wav" => {
            Some("これは、ライザの夢の世界。あなたと作る一夏の物語。")
        }
        "assets/voice/ryza_wav/prologue_02.wav" => Some("この世界の主人公はあなた。"),
        "assets/voice/ryza_wav/prologue_03.wav" => {
            Some("決まった道も世界もなくて、あなたの言葉が、そのまま物語になるの。")
        }
        "assets/voice/ryza_wav/prologue_04.wav" => Some("例えば、"),
        "assets/voice/ryza_wav/prologue_05.wav" => Some("私と一緒にお店を始めたり、"),
        "assets/voice/ryza_wav/prologue_06.wav" => Some("いろんな人と出会い、一緒に冒険したり、"),
        "assets/voice/ryza_wav/prologue_07.wav" => {
            Some("アイテムを調合して億万長者を目指すことだって。")
        }
        "assets/voice/ryza_wav/prologue_08.wav" => Some(
            "ただ、忘れないで。ここはあたしの夢の中。あたしにも何が起こるかわからない。危険な魔物に襲われることだってあるかも。",
        ),
        "assets/voice/ryza_wav/prologue_09.wav" => {
            Some("でも大丈夫。あなたの自由な発想で、どんな困難も乗り越えられるはずだから。")
        }
        "assets/voice/ryza_wav/long.wav" => Some(
            "この退屈で何てことない光景にひめられた。どこにでもある、通街で素晴らしい一日をまた始める。ぶっ壊す？それだ！爆弾でまとめて壊した。あれ？どうしたのみんな変な顔して。",
        ),
        _ => None,
    }
}

// --- Provider resolution and request building -------------------------------

/// Provider credentials resolved from [`TtsConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTts {
    /// Provider id (`openai`, `openai-speech`, `qwen`, `fish`, `voicevox`, `aivis`).
    pub provider: String,
    /// Base URL.
    pub base_url: String,
    /// API key (empty for local engines).
    pub api_key: String,
    /// Model id (empty for local engines).
    pub model: String,
    /// Voice / speaker id.
    pub voice: String,
}

/// Resolves provider credentials from the modernized [`TtsConfig`]
/// (legacy `Providers.credentials` + `openai-speech` special case).
#[must_use]
pub fn resolve_tts_config(tts: &TtsConfig) -> ResolvedTts {
    let configured = tts.provider.trim().to_ascii_lowercase();
    let model_for_mode = if tts.mode == "clone" {
        tts.model_clone.trim()
    } else {
        tts.model_preset.trim()
    };
    match configured.as_str() {
        "qwen" => ResolvedTts {
            provider: "qwen".to_owned(),
            base_url: tts.qwen_base_url.trim().to_owned(),
            api_key: tts.qwen_api_key.trim().to_owned(),
            model: if tts.qwen_model.trim().is_empty() {
                "qwen3-tts-flash".to_owned()
            } else {
                tts.qwen_model.trim().to_owned()
            },
            voice: tts.qwen_voice.trim().to_owned(),
        },
        "fish" => ResolvedTts {
            provider: "fish".to_owned(),
            base_url: tts.base_url.trim().to_owned(),
            api_key: tts.api_key.trim().to_owned(),
            model: tts.fish_model.trim().to_owned(),
            voice: tts.fish_voice.trim().to_owned(),
        },
        "voicevox" => ResolvedTts {
            provider: "voicevox".to_owned(),
            base_url: tts.voicevox_base_url.trim().to_owned(),
            api_key: String::new(),
            model: String::new(),
            voice: if tts.voicevox_voice.trim().is_empty() {
                "0".to_owned()
            } else {
                tts.voicevox_voice.trim().to_owned()
            },
        },
        "aivis" => ResolvedTts {
            provider: "aivis".to_owned(),
            base_url: tts.aivis_base_url.trim().to_owned(),
            api_key: String::new(),
            model: String::new(),
            voice: if tts.aivis_voice.trim().is_empty() {
                "0".to_owned()
            } else {
                tts.aivis_voice.trim().to_owned()
            },
        },
        "openai-speech" => ResolvedTts {
            provider: "openai-speech".to_owned(),
            base_url: tts.base_url.trim().to_owned(),
            api_key: tts.api_key.trim().to_owned(),
            model: model_for_mode.to_owned(),
            voice: tts.preset_voice.trim().to_owned(),
        },
        // `openai`, empty, and unknown ids fall back to the OpenAI row.
        _ => ResolvedTts {
            provider: "openai".to_owned(),
            base_url: tts.base_url.trim().to_owned(),
            api_key: tts.api_key.trim().to_owned(),
            model: model_for_mode.to_owned(),
            voice: if tts.preset_voice.trim().is_empty() {
                "Chloe".to_owned()
            } else {
                tts.preset_voice.trim().to_owned()
            },
        },
    }
}

/// How to extract audio bytes from a provider response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsResponseKind {
    /// Raw audio bytes in the response body.
    Binary,
    /// OpenAI chat-completions JSON with `choices[0].message.audio.data`.
    ChatAudioBase64,
    /// Qwen multimodal JSON with `output.audio.data` or `output.audio.url`.
    QwenAudio,
}

/// One single-request HTTP TTS call.
#[derive(Debug, Clone, PartialEq)]
pub struct TtsHttpRequest {
    /// Endpoint URL.
    pub url: String,
    /// Request headers (including `Content-Type` and auth).
    pub headers: Vec<(String, String)>,
    /// JSON request body.
    pub body: Value,
    /// Response extraction mode.
    pub response: TtsResponseKind,
}

/// Provider-agnostic synthesis request.
#[derive(Debug, Clone, PartialEq)]
pub enum TtsRequest {
    /// One POST request with a JSON body (OpenAI, Qwen, Fish).
    Http(TtsHttpRequest),
    /// Local VOICEVOX/AivisSpeech two-step `audio_query` + `synthesis`.
    Voicevox {
        /// Engine base URL (with trailing slash).
        base_url: String,
        /// Speaker id.
        speaker: String,
        /// Text to synthesize.
        text: String,
        /// Acoustic adjustment from the emotion strategy.
        adjustment: Option<VoicevoxAdjustment>,
    },
}

/// Resolved synthesis request plus cache-key metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTts {
    /// Provider id (part of the cache key).
    pub provider: String,
    /// Voice/speaker id (part of the cache key).
    pub voice_id: String,
    /// Canonical emotion parameters (part of the cache key).
    pub emotion_params: String,
    /// Spoken text after emotion adaptation (hashed normalized).
    pub spoken_text: String,
    /// Request to send to the backend.
    pub request: TtsRequest,
}

fn json_auth_headers(api_key: &str) -> Vec<(String, String)> {
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    let key = api_key.trim();
    if !key.is_empty() {
        headers.push(("Authorization".to_owned(), format!("Bearer {key}")));
        headers.push(("api-key".to_owned(), key.to_owned()));
    }
    headers
}

fn join_url(base_url: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn clone_reference_data(tts: &TtsConfig, assets: Option<&dyn AssetStore>) -> TtsResult<String> {
    let reference = tts.reference.trim();
    if reference.is_empty() {
        return Err(TtsError::InvalidRequest(
            "clone mode requires a reference audio path".to_owned(),
        ));
    }
    let assets = assets
        .ok_or_else(|| TtsError::InvalidRequest("clone mode requires an asset store".to_owned()))?;
    let bytes = assets
        .read(asset_rel_path(reference))
        .map_err(|error| TtsError::Asset(error.to_string()))?;
    let encoded = base64_encode(&bytes);
    if tts.provider_style == "audio.cpp" {
        Ok(encoded)
    } else {
        Ok(format!("data:audio/wav;base64,{encoded}"))
    }
}

fn apply_payload(body: &mut Map<String, Value>, adaptation: &EmotionAdaptation) {
    for (key, value) in &adaptation.payload {
        body.insert(key.clone(), Value::String(value.clone()));
    }
}

/// Builds the provider-specific synthesis request, emotion adaptation, and
/// cache-key metadata.
///
/// # Errors
///
/// Returns [`TtsError::Disabled`] when `tts.mode` is `off`,
/// [`TtsError::MissingApiKey`] when a cloud provider lacks a key,
/// [`TtsError::InvalidRequest`] for empty text/missing model/reference, and
/// [`TtsError::Asset`] when a clone reference cannot be read.
pub fn prepare_tts_request(
    tts: &TtsConfig,
    text: &str,
    lang: &str,
    mode: &str,
    emotion: Option<&str>,
    assets: Option<&dyn AssetStore>,
) -> TtsResult<PreparedTts> {
    if tts.mode == "off" {
        return Err(TtsError::Disabled);
    }
    let trimmed_text = text.trim();
    if trimmed_text.is_empty() {
        return Err(TtsError::InvalidRequest("empty tts text".to_owned()));
    }
    let resolved = resolve_tts_config(tts);
    let context = EmotionContext {
        text: trimmed_text,
        emotion,
        mode: Some(mode),
        lang: Some(lang),
        model: &resolved.model,
        provider: &resolved.provider,
    };

    match resolved.provider.as_str() {
        "voicevox" | "aivis" => {
            if resolved.base_url.is_empty() {
                return Err(TtsError::InvalidRequest(format!(
                    "missing base url for {}",
                    resolved.provider
                )));
            }
            let adaptation = resolve_emotion_adaptation(&context, None);
            let base_url = format!("{}/", resolved.base_url.trim_end_matches('/'));
            Ok(PreparedTts {
                provider: resolved.provider,
                voice_id: resolved.voice.clone(),
                emotion_params: adaptation.cache_params(),
                spoken_text: trimmed_text.to_owned(),
                request: TtsRequest::Voicevox {
                    base_url,
                    speaker: resolved.voice,
                    text: trimmed_text.to_owned(),
                    adjustment: adaptation.voicevox,
                },
            })
        }
        "qwen" => build_qwen_request(tts, &resolved, &context, trimmed_text, lang, mode),
        "fish" => build_fish_request(tts, &resolved, &context, trimmed_text, lang, mode),
        "openai-speech" => {
            build_openai_speech_request(tts, &resolved, &context, trimmed_text, assets)
        }
        "openai" => build_openai_chat_request(tts, &resolved, &context, trimmed_text, mode, assets),
        other => Err(TtsError::UnsupportedProvider(other.to_owned())),
    }
}

fn build_qwen_request(
    tts: &TtsConfig,
    resolved: &ResolvedTts,
    context: &EmotionContext<'_>,
    text: &str,
    lang: &str,
    mode: &str,
) -> TtsResult<PreparedTts> {
    if resolved.api_key.is_empty() {
        return Err(TtsError::MissingApiKey("qwen".to_owned()));
    }
    let model = if resolved.model.is_empty() {
        "qwen3-tts-flash".to_owned()
    } else {
        resolved.model.clone()
    };
    let kind = qwen_tts_kind(&model);
    let voice = qwen_default_voice(&model, &resolved.voice);
    let mut input = Map::new();
    input.insert("text".to_owned(), Value::String(text.to_owned()));
    input.insert("voice".to_owned(), Value::String(voice.clone()));
    if kind == QwenTtsKind::Speech {
        input.insert("format".to_owned(), Value::String("wav".to_owned()));
        input.insert("sample_rate".to_owned(), json!(24_000));
        if model.to_ascii_lowercase().contains("qwen-audio") {
            input.insert(
                "language_type".to_owned(),
                Value::String(tts_lang_type(lang).to_owned()),
            );
        }
    } else {
        input.insert(
            "language_type".to_owned(),
            Value::String(tts_lang_type(lang).to_owned()),
        );
    }
    let mut emotion_params = String::new();
    if qwen_wants_instructions(&model) {
        let style = tts_style_for(mode, tts);
        let adaptation = resolve_emotion_adaptation(context, Some(&style));
        let final_style = adaptation
            .instruction
            .clone()
            .filter(|instruction| !instruction.is_empty())
            .unwrap_or(style);
        if !final_style.is_empty() {
            let key = if kind == QwenTtsKind::Speech {
                "instruction"
            } else {
                "instructions"
            };
            input.insert(key.to_owned(), Value::String(final_style));
        }
        emotion_params = adaptation.cache_params();
    }
    let body = json!({
        "model": model,
        "input": Value::Object(input),
    });
    Ok(PreparedTts {
        provider: resolved.provider.clone(),
        voice_id: voice,
        emotion_params,
        spoken_text: text.to_owned(),
        request: TtsRequest::Http(TtsHttpRequest {
            url: qwen_tts_url(&resolved.base_url, &model),
            headers: json_auth_headers(&resolved.api_key),
            body,
            response: TtsResponseKind::QwenAudio,
        }),
    })
}

fn build_fish_request(
    tts: &TtsConfig,
    resolved: &ResolvedTts,
    context: &EmotionContext<'_>,
    text: &str,
    lang: &str,
    mode: &str,
) -> TtsResult<PreparedTts> {
    if resolved.api_key.is_empty() {
        return Err(TtsError::MissingApiKey("fish".to_owned()));
    }
    let root = fish_api_root(&resolved.base_url);
    let api_style = fish_api_style(&root);
    let model = if resolved.model.is_empty() {
        match api_style {
            FishApiStyle::Modern => FISH_MODERN_DEFAULT_MODEL.to_owned(),
            FishApiStyle::Legacy => FISH_LEGACY_DEFAULT_MODEL.to_owned(),
        }
    } else {
        resolved.model.clone()
    };
    let base_style = tts_style_for(mode, tts);
    let adaptation = match api_style {
        FishApiStyle::Modern => resolve_emotion_adaptation(context, Some(&base_style)),
        FishApiStyle::Legacy => resolve_emotion_adaptation(
            context,
            fish_wants_instruction(&model).then_some(base_style.as_str()),
        ),
    };
    let spoken_text = adaptation.text.clone().unwrap_or_else(|| text.to_owned());

    let mut body = Map::new();
    body.insert("format".to_owned(), Value::String("wav".to_owned()));
    match api_style {
        FishApiStyle::Modern => {
            body.insert("text".to_owned(), Value::String(spoken_text.clone()));
            if !resolved.voice.is_empty() {
                body.insert(
                    "reference_id".to_owned(),
                    Value::String(resolved.voice.clone()),
                );
            }
            body.insert("model".to_owned(), Value::String(model.clone()));
        }
        FishApiStyle::Legacy => {
            body.insert("text".to_owned(), Value::String(spoken_text.clone()));
            body.insert("voiceId".to_owned(), Value::String(resolved.voice.clone()));
            body.insert(
                "reference_id".to_owned(),
                Value::String(resolved.voice.clone()),
            );
            body.insert("modelId".to_owned(), Value::String(model.clone()));
            let language = fish_language(lang);
            if !language.is_empty() {
                body.insert("language".to_owned(), Value::String(language.to_owned()));
            }
        }
    }
    apply_payload(&mut body, &adaptation);
    if api_style == FishApiStyle::Legacy
        && fish_wants_instruction(&model)
        && let Some(instruction) = adaptation.instruction.as_deref()
        && !instruction.is_empty()
    {
        body.insert(
            "instruction".to_owned(),
            Value::String(instruction.to_owned()),
        );
    }
    let mut headers = json_auth_headers(&resolved.api_key);
    if api_style == FishApiStyle::Modern {
        headers.push(("model".to_owned(), model));
    }
    Ok(PreparedTts {
        provider: resolved.provider.clone(),
        voice_id: resolved.voice.clone(),
        emotion_params: adaptation.cache_params(),
        spoken_text,
        request: TtsRequest::Http(TtsHttpRequest {
            url: fish_tts_url(&resolved.base_url),
            headers,
            body: Value::Object(body),
            response: TtsResponseKind::Binary,
        }),
    })
}

fn build_openai_speech_request(
    tts: &TtsConfig,
    resolved: &ResolvedTts,
    context: &EmotionContext<'_>,
    text: &str,
    assets: Option<&dyn AssetStore>,
) -> TtsResult<PreparedTts> {
    if resolved.api_key.is_empty() {
        return Err(TtsError::MissingApiKey("openai-speech".to_owned()));
    }
    if resolved.model.is_empty() {
        return Err(TtsError::InvalidRequest("missing tts model".to_owned()));
    }
    let style_hint = tts.style_hint.trim();
    let base = (!style_hint.is_empty()).then_some(style_hint);
    let adaptation = resolve_emotion_adaptation(context, base);
    let spoken_text = adaptation.text.clone().unwrap_or_else(|| text.to_owned());

    let mut body = Map::new();
    body.insert("model".to_owned(), Value::String(resolved.model.clone()));
    body.insert("input".to_owned(), Value::String(spoken_text.clone()));
    body.insert(
        "response_format".to_owned(),
        Value::String("wav".to_owned()),
    );
    if !resolved.voice.is_empty() {
        body.insert("voice".to_owned(), Value::String(resolved.voice.clone()));
    }
    if tts.mode == "clone" {
        let audio_cpp = tts.provider_style == "audio.cpp";
        let data = clone_reference_data(tts, assets)?;
        if audio_cpp {
            body.insert(
                "voice_ref".to_owned(),
                json!({ "type": "base64", "data": data }),
            );
            let is_irodori = tts
                .model_clone
                .trim()
                .to_ascii_lowercase()
                .starts_with("irodori-tts");
            if is_irodori {
                let adaptation = resolve_emotion_adaptation(context, base);
                let mut options = Map::new();
                let instruction = adaptation
                    .instruction
                    .or_else(|| (!style_hint.is_empty()).then(|| style_hint.to_owned()));
                if let Some(instruction) = instruction {
                    options.insert("instruction".to_owned(), Value::String(instruction));
                }
                options.insert("duration_scale".to_owned(), json!(1.05));
                options.insert("num_inference_steps".to_owned(), json!(50));
                body.insert("options".to_owned(), Value::Object(options));
            }
            if !is_irodori && let Some(transcript) = voice_bank_transcript(tts.reference.trim()) {
                body.insert(
                    "reference_text".to_owned(),
                    Value::String(transcript.to_owned()),
                );
            }
        } else {
            let mut references = vec![json!({
                "type": "input_audio",
                "input_audio": { "data": data },
            })];
            if let Some(transcript) = voice_bank_transcript(tts.reference.trim()) {
                references.push(json!({ "type": "text", "text": transcript }));
            }
            body.insert("input_references".to_owned(), Value::Array(references));
        }
    }
    Ok(PreparedTts {
        provider: resolved.provider.clone(),
        voice_id: resolved.voice.clone(),
        emotion_params: adaptation.cache_params(),
        spoken_text,
        request: TtsRequest::Http(TtsHttpRequest {
            url: join_url(&resolved.base_url, "/audio/speech"),
            headers: json_auth_headers(&resolved.api_key),
            body: Value::Object(body),
            response: TtsResponseKind::Binary,
        }),
    })
}

fn build_openai_chat_request(
    tts: &TtsConfig,
    resolved: &ResolvedTts,
    context: &EmotionContext<'_>,
    text: &str,
    mode: &str,
    assets: Option<&dyn AssetStore>,
) -> TtsResult<PreparedTts> {
    if resolved.api_key.is_empty() {
        return Err(TtsError::MissingApiKey("openai".to_owned()));
    }
    if resolved.model.is_empty() {
        return Err(TtsError::InvalidRequest("missing tts model".to_owned()));
    }
    let style_hint = tts_style_for(mode, tts);
    let adaptation = resolve_emotion_adaptation(context, Some(&style_hint));
    let final_style = adaptation
        .instruction
        .clone()
        .unwrap_or_else(|| style_hint.clone());
    let spoken_text = adaptation.text.clone().unwrap_or_else(|| text.to_owned());

    let voice_field = if tts.mode == "clone" {
        clone_reference_data(tts, assets)?
    } else {
        resolved.voice.clone()
    };
    let body = json!({
        "model": resolved.model,
        "messages": [
            { "role": "user", "content": final_style },
            { "role": "assistant", "content": spoken_text },
        ],
        "audio": {
            "format": "wav",
            "voice": voice_field,
        },
    });
    Ok(PreparedTts {
        provider: resolved.provider.clone(),
        voice_id: resolved.voice.clone(),
        emotion_params: adaptation.cache_params(),
        spoken_text,
        request: TtsRequest::Http(TtsHttpRequest {
            url: join_url(&resolved.base_url, "/chat/completions"),
            headers: json_auth_headers(&resolved.api_key),
            body,
            response: TtsResponseKind::ChatAudioBase64,
        }),
    })
}

// --- HTTP backend -----------------------------------------------------------

/// Async TTS transport abstraction so the synthesis queue is testable
/// without network access.
pub trait TtsBackend: Send + Sync {
    /// Synthesizes `request` and returns encoded audio bytes.
    fn synthesize<'a>(&'a self, request: TtsRequest) -> BoxFuture<'a, Result<Vec<u8>, TtsError>>;
}

/// `reqwest`-backed TTS transport implementing OpenAI, Qwen, Fish, and
/// VOICEVOX/AivisSpeech requests.
#[derive(Debug, Clone)]
pub struct HttpTtsBackend {
    http: reqwest::Client,
    timeout: Duration,
}

impl HttpTtsBackend {
    /// Builds a backend with the default 180 s timeout.
    ///
    /// # Errors
    ///
    /// Returns [`TtsError::Transport`] when the HTTP client cannot be built.
    pub fn new() -> TtsResult<Self> {
        Self::with_timeout(DEFAULT_TTS_TIMEOUT)
    }

    /// Builds a backend with a custom request timeout.
    ///
    /// # Errors
    ///
    /// Returns [`TtsError::Transport`] when the HTTP client cannot be built.
    pub fn with_timeout(timeout: Duration) -> TtsResult<Self> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(30)))
            .build()
            .map_err(|error| TtsError::Transport(error.to_string()))?;
        Ok(Self { http, timeout })
    }

    /// Wraps an existing `reqwest::Client`.
    #[must_use]
    pub fn with_client(http: reqwest::Client, timeout: Duration) -> Self {
        Self { http, timeout }
    }

    /// Configured request timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    async fn synthesize_inner(&self, request: TtsRequest) -> TtsResult<Vec<u8>> {
        match request {
            TtsRequest::Http(http_request) => self.send_http(http_request).await,
            TtsRequest::Voicevox {
                base_url,
                speaker,
                text,
                adjustment,
            } => {
                self.send_voicevox(&base_url, &speaker, &text, adjustment)
                    .await
            }
        }
    }

    async fn send_http(&self, request: TtsHttpRequest) -> TtsResult<Vec<u8>> {
        let auth = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value.clone());
        let mut builder = self.http.post(&request.url).json(&request.body);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| TtsError::Transport(error.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(TtsError::Http {
                status: status.as_u16(),
                message: error_message_from_body(&body),
            });
        }
        match request.response {
            TtsResponseKind::Binary => {
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|error| TtsError::Transport(error.to_string()))?;
                if bytes.is_empty() {
                    return Err(TtsError::InvalidResponse(
                        "empty audio response body".to_owned(),
                    ));
                }
                Ok(bytes.to_vec())
            }
            TtsResponseKind::ChatAudioBase64 => {
                let body: Value = response
                    .json()
                    .await
                    .map_err(|error| TtsError::InvalidResponse(error.to_string()))?;
                let data = body
                    .pointer("/choices/0/message/audio/data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        TtsError::InvalidResponse(
                            "missing choices[0].message.audio.data".to_owned(),
                        )
                    })?;
                base64_decode(data)
            }
            TtsResponseKind::QwenAudio => {
                let body: Value = response
                    .json()
                    .await
                    .map_err(|error| TtsError::InvalidResponse(error.to_string()))?;
                if let Some(data) = body
                    .pointer("/output/audio/data")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|data| !data.is_empty())
                {
                    return base64_decode(data);
                }
                if let Some(url) = body
                    .pointer("/output/audio/url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                {
                    let mut download = self.http.get(url);
                    if let Some(auth) = auth {
                        download = download.header("Authorization", auth);
                    }
                    let response = download
                        .send()
                        .await
                        .map_err(|error| TtsError::Transport(error.to_string()))?;
                    if !response.status().is_success() {
                        return Err(TtsError::Http {
                            status: response.status().as_u16(),
                            message: "audio download failed".to_owned(),
                        });
                    }
                    let bytes = response
                        .bytes()
                        .await
                        .map_err(|error| TtsError::Transport(error.to_string()))?;
                    return Ok(bytes.to_vec());
                }
                Err(TtsError::InvalidResponse(
                    "qwen response contained no audio".to_owned(),
                ))
            }
        }
    }

    async fn send_voicevox(
        &self,
        base_url: &str,
        speaker: &str,
        text: &str,
        adjustment: Option<VoicevoxAdjustment>,
    ) -> TtsResult<Vec<u8>> {
        let base = format!("{}/", base_url.trim_end_matches('/'));
        let query_response = self
            .http
            .post(format!("{base}audio_query"))
            .query(&[("text", text), ("speaker", speaker)])
            .send()
            .await
            .map_err(|error| TtsError::Transport(error.to_string()))?;
        if !query_response.status().is_success() {
            let status = query_response.status().as_u16();
            let body = query_response.text().await.unwrap_or_default();
            return Err(TtsError::Http {
                status,
                message: format!("voicevox audio_query failed: {body}"),
            });
        }
        let mut query: Value = query_response
            .json()
            .await
            .map_err(|error| TtsError::InvalidResponse(error.to_string()))?;
        if let Some(adjustment) = adjustment {
            adjustment.apply_to_json(&mut query);
        }
        let synthesis_response = self
            .http
            .post(format!("{base}synthesis"))
            .query(&[("speaker", speaker)])
            .json(&query)
            .send()
            .await
            .map_err(|error| TtsError::Transport(error.to_string()))?;
        let status = synthesis_response.status();
        if !status.is_success() {
            let body = synthesis_response.text().await.unwrap_or_default();
            return Err(TtsError::Http {
                status: status.as_u16(),
                message: error_message_from_body(&body),
            });
        }
        let bytes = synthesis_response
            .bytes()
            .await
            .map_err(|error| TtsError::Transport(error.to_string()))?;
        if bytes.is_empty() {
            return Err(TtsError::InvalidResponse(
                "empty voicevox audio body".to_owned(),
            ));
        }
        Ok(bytes.to_vec())
    }
}

impl TtsBackend for HttpTtsBackend {
    fn synthesize<'a>(&'a self, request: TtsRequest) -> BoxFuture<'a, Result<Vec<u8>, TtsError>> {
        Box::pin(async move { self.synthesize_inner(request).await })
    }
}

fn error_message_from_body(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(message) = value
            .pointer("/error/message")
            .or_else(|| value.pointer("/message"))
            .and_then(Value::as_str)
    {
        return message.to_owned();
    }
    let snippet: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    snippet.chars().take(180).collect()
}

// --- Ordered concurrent sentence queue --------------------------------------

/// One sentence to synthesize in a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsSentence {
    /// Zero-based sentence index within the turn.
    pub index: u32,
    /// Spoken text.
    pub text: String,
    /// Emotion tag attached to the sentence.
    pub emotion: Option<String>,
}

impl TtsSentence {
    /// Builds a sentence from borrowed parts.
    #[must_use]
    pub fn new(index: u32, text: impl Into<String>, emotion: Option<&str>) -> Self {
        Self {
            index,
            text: text.into(),
            emotion: emotion.map(ToOwned::to_owned),
        }
    }
}

/// One full turn of ordered sentences to synthesize.
#[derive(Debug, Clone)]
pub struct TtsTurn {
    /// Provider settings snapshot.
    pub tts: TtsConfig,
    /// Speech language.
    pub lang: String,
    /// Conversation mode (`chat`, `story`, `immersive`, `asmr`).
    pub mode: String,
    /// Ordered sentences.
    pub sentences: Vec<TtsSentence>,
}

/// One synthesized sentence yielded in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedSentence {
    /// Sentence index within the turn.
    pub index: u32,
    /// Spoken text after emotion adaptation.
    pub text: String,
    /// Canonical emotion parameters used for this clip.
    pub emotion_params: String,
    /// Encoded audio bytes.
    pub audio: Vec<u8>,
    /// True when served from the disk cache.
    pub from_cache: bool,
}

/// Ordered sentence synthesis queue with optional SHA-256 disk cache.
///
/// Sentence `N+1` synthesizes as soon as sentence `N` is enqueued, so it
/// overlaps with playback of `N` by the consumer.
#[derive(Clone)]
pub struct SentenceTtsQueue {
    backend: std::sync::Arc<dyn TtsBackend>,
    cache: Option<std::sync::Arc<VoiceCache>>,
    assets: Option<std::sync::Arc<dyn AssetStore>>,
}

impl SentenceTtsQueue {
    /// Creates a queue backed by `backend`.
    #[must_use]
    pub fn new(backend: std::sync::Arc<dyn TtsBackend>) -> Self {
        Self {
            backend,
            cache: None,
            assets: None,
        }
    }

    /// Enables the SHA-256 disk cache.
    #[must_use]
    pub fn with_cache(mut self, cache: std::sync::Arc<VoiceCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Supplies an asset store for clone-reference requests.
    #[must_use]
    pub fn with_assets(mut self, assets: std::sync::Arc<dyn AssetStore>) -> Self {
        self.assets = Some(assets);
        self
    }

    /// Synthesizes one sentence, using the disk cache when configured.
    ///
    /// # Errors
    ///
    /// Propagates [`prepare_tts_request`], cache, and backend errors.
    pub async fn synthesize_sentence(
        &self,
        tts: &TtsConfig,
        lang: &str,
        mode: &str,
        sentence: &TtsSentence,
    ) -> TtsResult<SynthesizedSentence> {
        let prepared = prepare_tts_request(
            tts,
            &sentence.text,
            lang,
            mode,
            sentence.emotion.as_deref(),
            self.assets.as_deref(),
        )?;
        let cache_key = VoiceCacheKey::new(
            &prepared.provider,
            &prepared.voice_id,
            &prepared.emotion_params,
            &prepared.spoken_text,
        );
        if let Some(cache) = &self.cache
            && let Some(audio) = cache
                .get(&cache_key)
                .map_err(|error| TtsError::Cache(error.to_string()))?
        {
            return Ok(SynthesizedSentence {
                index: sentence.index,
                text: prepared.spoken_text,
                emotion_params: prepared.emotion_params,
                audio,
                from_cache: true,
            });
        }
        let audio = self.backend.synthesize(prepared.request).await?;
        if let Some(cache) = &self.cache {
            cache
                .put(&cache_key, &audio)
                .map_err(|error| TtsError::Cache(error.to_string()))?;
        }
        Ok(SynthesizedSentence {
            index: sentence.index,
            text: prepared.spoken_text,
            emotion_params: prepared.emotion_params,
            audio,
            from_cache: false,
        })
    }

    /// Runs the ordered synthesis loop for `turn`, sending each result in
    /// order into `sender` (backpressured by the channel capacity).
    pub async fn run(
        self,
        turn: TtsTurn,
        sender: tokio::sync::mpsc::Sender<Result<SynthesizedSentence, TtsError>>,
    ) {
        for sentence in turn.sentences {
            let result = self
                .synthesize_sentence(&turn.tts, &turn.lang, &turn.mode, &sentence)
                .await;
            if sender.send(result).await.is_err() {
                return;
            }
        }
    }

    /// Spawns [`SentenceTtsQueue::run`] on the current Tokio runtime and
    /// returns the ordered receiver.
    #[must_use]
    pub fn spawn(
        self,
        turn: TtsTurn,
        capacity: usize,
    ) -> tokio::sync::mpsc::Receiver<Result<SynthesizedSentence, TtsError>> {
        let (tx, rx) = tokio::sync::mpsc::channel(capacity.max(1));
        tokio::spawn(async move {
            self.run(turn, tx).await;
        });
        rx
    }
}

#[cfg(test)]
mod tests {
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
            qwen_api_root(
                "https://dashscope.aliyuncs.com/api/v1/services/audio/tts/SpeechSynthesizer"
            ),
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
        let prepared = prepare_tts_request(&qwen, "こんにちは", "ja", "chat", None, None)
            .expect("qwen prepare");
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
        fn synthesize<'a>(
            &'a self,
            request: TtsRequest,
        ) -> BoxFuture<'a, Result<Vec<u8>, TtsError>> {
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
}
