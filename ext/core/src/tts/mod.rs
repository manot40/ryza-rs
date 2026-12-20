//! TTS providers, SHA-256 cache, and recorded voicebank.
//!
//! Ports the pure logic of `legacy/src/lib/api/{tts,tts-service,tts-emotion}.ts`:
//! provider/model detection predicates, emotion-to-parameter mapping,
//! URL/payload builders, PCM-to-WAV wrapping, and an ordered concurrent
//! sentence synthesis queue (sentence `N+1` synthesizes while sentence `N`
//! plays).

pub mod cache;
pub mod cues;
pub mod prepare;
pub mod profiles;
pub mod voicebank;

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use shared::AssetStore;
use thiserror::Error;

use crate::state::config::TtsConfig;

use voicebank::asset_rel_path;

pub use cache::{VoiceCache, VoiceCacheError, VoiceCacheKey, VoiceCacheStats, normalize_text};
pub use profiles::{
    EmotionStrategy, SpeechOptionInput, TTS_MODEL_PROFILES, TtsModelProfile, TtsProfileKey,
    profile_for,
};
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

/// Default HTTP timeout for `GET /models` probing.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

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

// --- Wire styles & endpoint probing -----------------------------------------

/// Wire protocol flavor of an `OpenAI`-compatible TTS endpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TtsWireStyle {
    /// Resolve from the model id / family heuristic.
    #[default]
    Auto,
    /// `audio.cpp` server (`/audio/speech` with `options` and `voice_ref`).
    AudioCpp,
    /// Standard `OpenAI` `/audio/speech`.
    Speech,
    /// `OpenAI` chat-completions audio (`/chat/completions`).
    ChatAudio,
}

impl TtsWireStyle {
    /// Parses a configured wire-style string; blank or unknown values become
    /// [`TtsWireStyle::Auto`].
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "audio-cpp" => Self::AudioCpp,
            "speech" => Self::Speech,
            "chat-audio" => Self::ChatAudio,
            _ => Self::Auto,
        }
    }

    /// Canonical config/TSX string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::AudioCpp => "audio-cpp",
            Self::Speech => "speech",
            Self::ChatAudio => "chat-audio",
        }
    }
}

/// One model entry returned by an OpenAI-compatible `/models` endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbedTtsModel {
    /// Model id.
    pub id: String,
    /// `owned_by` reported by the server, if any.
    pub owned_by: Option<String>,
    /// Cached model family (for example `irodori_tts_v5`), if any.
    pub family: Option<String>,
}

/// Result of probing an OpenAI-compatible `/models` endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtsProbeResult {
    /// Listed models.
    pub models: Vec<ProbedTtsModel>,
    /// Detected wire style (`AudioCpp` for `audio.cpp` servers, else `Auto`).
    pub detected_wire_style: TtsWireStyle,
}

/// Whether `base_url` is a loopback/local-host endpoint that may omit an API
/// key: `localhost`, `127.0.0.1`, `[::1]` or `*.local`.
#[must_use]
pub fn is_local_endpoint(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    let authority = trimmed
        .split_once("://")
        .map_or(trimmed, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let host = host.trim().to_ascii_lowercase();
    host == "localhost" || host == "127.0.0.1" || host == "::1" || host.ends_with(".local")
}

fn non_empty_string(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

/// Parses an OpenAI-compatible `/models` response (`{ data: [...] }` or
/// `{ models: [...] }`). `detected_wire_style` is [`TtsWireStyle::AudioCpp`]
/// when any model has `owned_by == "engine"` or a non-empty `family`, else
/// [`TtsWireStyle::Auto`].
#[must_use]
pub fn parse_openai_tts_models(json: &Value) -> TtsProbeResult {
    let entries = json
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| json.get("models").and_then(Value::as_array));
    let mut models = Vec::new();
    if let Some(entries) = entries {
        for entry in entries {
            let Some(id) = entry
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| entry.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            models.push(ProbedTtsModel {
                id: id.to_owned(),
                owned_by: non_empty_string(entry.get("owned_by").and_then(Value::as_str)),
                family: non_empty_string(entry.get("family").and_then(Value::as_str)),
            });
        }
    }
    let audio_cpp = models.iter().any(|model| {
        model
            .owned_by
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case("engine"))
            || model.family.is_some()
    });
    TtsProbeResult {
        models,
        detected_wire_style: if audio_cpp {
            TtsWireStyle::AudioCpp
        } else {
            TtsWireStyle::Auto
        },
    }
}

/// Queries `GET {base_url}/models` on an OpenAI-compatible endpoint.
///
/// # Errors
///
/// Returns [`TtsError::InvalidRequest`] for an empty base URL,
/// [`TtsError::MissingApiKey`] when `api_key` is blank and the endpoint is not
/// local, [`TtsError::Transport`] on a request failure, [`TtsError::Http`] on
/// a non-success status, and [`TtsError::InvalidResponse`] when the body is
/// not JSON.
pub async fn probe_openai_tts_models(base_url: &str, api_key: &str) -> TtsResult<TtsProbeResult> {
    let base = base_url.trim();
    if base.is_empty() {
        return Err(TtsError::InvalidRequest(
            "missing base url for openai".to_owned(),
        ));
    }
    let key = api_key.trim();
    if key.is_empty() && !is_local_endpoint(base) {
        return Err(TtsError::MissingApiKey("openai".to_owned()));
    }
    let client = reqwest::Client::builder()
        .timeout(DEFAULT_PROBE_TIMEOUT)
        .build()
        .map_err(|error| TtsError::Transport(error.to_string()))?;
    let url = openai_models_url(base);
    let mut request = client.get(&url).header("Accept", "application/json");
    let bearer = (!key.is_empty()).then(|| format!("Bearer {key}"));
    let mut trace_headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
    if let Some(ref auth) = bearer {
        trace_headers.push(("Authorization", auth.as_str()));
        trace_headers.push(("api-key", key));
        request = request
            .header("Authorization", auth.as_str())
            .header("api-key", key);
    }
    let trace = crate::diag::HttpTrace::start("tts", "GET", &url, &trace_headers, None);
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            trace.finish_error(&error.to_string());
            return Err(TtsError::Transport(error.to_string()));
        }
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let raw = response.text().await.unwrap_or_default();
    trace.finish_text(status.as_u16(), &content_type, &raw);
    if !status.is_success() {
        crate::diag::log_http_error("tts", "GET", &url, status.as_u16(), "probe models", &raw);
        return Err(TtsError::Http {
            status: status.as_u16(),
            message: error_message_from_body(&raw),
        });
    }
    let body: Value =
        serde_json::from_str(&raw).map_err(|error| TtsError::InvalidResponse(error.to_string()))?;
    Ok(parse_openai_tts_models(&body))
}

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
    /// Model family cached from `/models` (empty when unknown).
    pub model_family: &'a str,
    /// Resolved wire style (`Auto` when called outside a prepared request).
    pub wire_style: TtsWireStyle,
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

/// `OpenAI` chat-completions audio model heuristic (`gpt-4o*audio*` or
/// `gpt-audio*`).
#[must_use]
pub fn is_openai_chat_audio_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    if lower.contains("gpt-audio") {
        return true;
    }
    lower
        .find("gpt-4o")
        .is_some_and(|position| lower[position + 6..].contains("audio"))
}

/// `OpenAI` chat-completions audio family (not the `/audio/speech` endpoint).
#[must_use]
pub fn is_openai_audio_family(provider: &str, model: &str) -> bool {
    if provider.eq_ignore_ascii_case("openai-chat-audio") {
        return true;
    }
    is_openai_chat_audio_model(model)
}

/// Irodori TTS (`audio.cpp` instruction option).
#[must_use]
pub fn is_irodori_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("irodori")
}

/// Whether `model_family` or `model` identifies an Irodori-TTS model
/// (`audio.cpp` wire style).
#[must_use]
pub fn is_irodori_family(model_family: &str, model: &str) -> bool {
    if model_family
        .trim()
        .to_ascii_lowercase()
        .starts_with("irodori")
    {
        return true;
    }
    let lower = model.to_ascii_lowercase();
    lower.contains("irodori-tts") || lower.contains("irodori_tts")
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

pub(crate) fn drama3_emotion_direction(emotion: &str) -> Option<&'static str> {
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

pub(crate) fn has_inline_cue(line: &str) -> bool {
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

/// Resolves the emotion adaptation strategy for `context` from the ordered
/// [`TTS_MODEL_PROFILES`] registry.
#[must_use]
pub fn resolve_emotion_adaptation(
    context: &EmotionContext<'_>,
    base_instruction: Option<&str>,
) -> EmotionAdaptation {
    let key = TtsProfileKey {
        provider: context.provider,
        model: context.model,
        model_family: context.model_family,
        wire_style: context.wire_style,
    };
    let profile = profile_for(&key);
    profiles::adapt_emotion(profile.emotion, context, base_instruction)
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
    /// Provider id (`openai`, `qwen`, `fish`, `voicevox`, `aivis`).
    pub provider: String,
    /// Base URL.
    pub base_url: String,
    /// API key (empty for local engines).
    pub api_key: String,
    /// Model id (empty for local engines).
    pub model: String,
    /// Voice / speaker id.
    pub voice: String,
    /// Resolved `OpenAI` wire style (`Auto` for non-`OpenAI` providers).
    pub wire_style: TtsWireStyle,
    /// Cached model family from `/models` (empty when unknown).
    pub model_family: String,
}

/// Resolves the effective `OpenAI` wire style: an explicit `wire_style` first,
/// then the model heuristic (Irodori → `AudioCpp`,
/// `gpt-4o*audio*`/`gpt-audio*` → `ChatAudio`, else `Speech`).
#[must_use]
pub fn resolve_openai_wire_style(
    wire_style: &str,
    model_family: &str,
    model: &str,
) -> TtsWireStyle {
    let configured = TtsWireStyle::parse(wire_style);
    if configured != TtsWireStyle::Auto {
        return configured;
    }
    if is_irodori_family(model_family, model) {
        return TtsWireStyle::AudioCpp;
    }
    if is_openai_chat_audio_model(model) {
        return TtsWireStyle::ChatAudio;
    }
    TtsWireStyle::Speech
}

/// Resolves provider credentials from [`TtsConfig`].
#[must_use]
pub fn resolve_tts_config(tts: &TtsConfig) -> ResolvedTts {
    let configured = tts.provider.trim().to_ascii_lowercase();
    let model = tts.model.trim();
    let model_family = tts.model_family.trim().to_owned();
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
            wire_style: TtsWireStyle::Auto,
            model_family: String::new(),
        },
        "fish" => ResolvedTts {
            provider: "fish".to_owned(),
            base_url: tts.base_url.trim().to_owned(),
            api_key: tts.api_key.trim().to_owned(),
            model: tts.fish_model.trim().to_owned(),
            voice: tts.fish_voice.trim().to_owned(),
            wire_style: TtsWireStyle::Auto,
            model_family: String::new(),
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
            wire_style: TtsWireStyle::Auto,
            model_family: String::new(),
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
            wire_style: TtsWireStyle::Auto,
            model_family: String::new(),
        },
        // `openai`, empty, and unknown ids all resolve to the unified
        // OpenAI-compatible row.
        _ => {
            let wire_style = resolve_openai_wire_style(&tts.wire_style, &model_family, model);
            ResolvedTts {
                provider: "openai".to_owned(),
                base_url: tts.base_url.trim().to_owned(),
                api_key: tts.api_key.trim().to_owned(),
                model: model.to_owned(),
                voice: if tts.preset_voice.trim().is_empty()
                    && wire_style == TtsWireStyle::ChatAudio
                {
                    "Chloe".to_owned()
                } else {
                    tts.preset_voice.trim().to_owned()
                },
                wire_style,
                model_family,
            }
        }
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

fn normalize_openrouter_base(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("https://openrouter.ai/v1") {
        if rest.is_empty() || rest.starts_with('/') {
            return format!(
                "https://openrouter.ai/api/v1{}",
                &trimmed["https://openrouter.ai/v1".len()..]
            );
        }
    }
    trimmed.to_owned()
}

fn openai_speech_url(base_url: &str) -> String {
    let trimmed = normalize_openrouter_base(base_url);
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with("/audio/speech") {
        trimmed
    } else if lower.ends_with("/audio") {
        format!("{trimmed}/speech")
    } else {
        format!("{trimmed}/audio/speech")
    }
}

fn openai_chat_url(base_url: &str) -> String {
    let trimmed = normalize_openrouter_base(base_url);
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with("/chat/completions") {
        trimmed
    } else if lower.ends_with("/audio/speech") {
        let root = &trimmed[..trimmed.len() - "/audio/speech".len()];
        format!("{root}/chat/completions")
    } else if lower.ends_with("/audio") {
        let root = &trimmed[..trimmed.len() - "/audio".len()];
        format!("{root}/chat/completions")
    } else {
        format!("{trimmed}/chat/completions")
    }
}

fn openai_models_url(base_url: &str) -> String {
    let trimmed = normalize_openrouter_base(base_url);
    let lower = trimmed.to_ascii_lowercase();
    let root = if lower.ends_with("/audio/speech") {
        &trimmed[..trimmed.len() - "/audio/speech".len()]
    } else if lower.ends_with("/audio") {
        &trimmed[..trimmed.len() - "/audio".len()]
    } else if lower.ends_with("/chat/completions") {
        &trimmed[..trimmed.len() - "/chat/completions".len()]
    } else {
        trimmed.as_str()
    };
    format!("{root}/models")
}

fn is_openai_audio_endpoint(base_url: &str) -> bool {
    let lower = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    lower.contains("openrouter.ai") || lower.ends_with("/audio") || lower.ends_with("/audio/speech")
}

fn clone_reference_data(
    tts: &TtsConfig,
    assets: Option<&dyn AssetStore>,
    raw_base64: bool,
) -> TtsResult<String> {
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
    if raw_base64 {
        Ok(encoded)
    } else {
        Ok(format!("data:audio/wav;base64,{encoded}"))
    }
}

/// Rejects a blank API key for the unified OpenAI-compatible provider unless
/// `base_url` is a local endpoint.
fn ensure_openai_api_key(resolved: &ResolvedTts) -> TtsResult<()> {
    if resolved.api_key.trim().is_empty() && !is_local_endpoint(&resolved.base_url) {
        return Err(TtsError::MissingApiKey("openai".to_owned()));
    }
    Ok(())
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
        model_family: &resolved.model_family,
        wire_style: resolved.wire_style,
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
        "fish" => {
            if is_openai_audio_endpoint(&resolved.base_url) {
                let mut openai_resolved = resolved.clone();
                openai_resolved.wire_style = TtsWireStyle::Speech;
                build_openai_speech_request(
                    tts,
                    &openai_resolved,
                    &context,
                    trimmed_text,
                    mode,
                    assets,
                )
            } else {
                build_fish_request(tts, &resolved, &context, trimmed_text, lang, mode)
            }
        }
        "openai" => match resolved.wire_style {
            TtsWireStyle::ChatAudio => {
                build_openai_chat_request(tts, &resolved, &context, trimmed_text, mode, assets)
            }
            // `Auto` never escapes `resolve_tts_config`; treat it as `Speech`.
            TtsWireStyle::AudioCpp | TtsWireStyle::Speech | TtsWireStyle::Auto => {
                build_openai_speech_request(tts, &resolved, &context, trimmed_text, mode, assets)
            }
        },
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
    mode: &str,
    assets: Option<&dyn AssetStore>,
) -> TtsResult<PreparedTts> {
    ensure_openai_api_key(resolved)?;
    if resolved.model.is_empty() {
        return Err(TtsError::InvalidRequest("missing tts model".to_owned()));
    }
    let audio_cpp = resolved.wire_style == TtsWireStyle::AudioCpp;
    let profile_key = TtsProfileKey {
        provider: &resolved.provider,
        model: &resolved.model,
        model_family: &resolved.model_family,
        wire_style: resolved.wire_style,
    };
    let profile = profile_for(&profile_key);
    let base_owned = if profile.include_mode_style {
        tts_style_for(mode, tts)
    } else {
        tts.style_hint.trim().to_owned()
    };
    let base = (!base_owned.is_empty()).then_some(base_owned.as_str());
    let adaptation = resolve_emotion_adaptation(context, base);
    let spoken_text = adaptation.text.clone().unwrap_or_else(|| text.to_owned());

    let preferred_format = if audio_cpp || is_local_endpoint(&resolved.base_url) {
        "wav"
    } else {
        "mp3"
    };
    let mut body = Map::new();
    body.insert("model".to_owned(), Value::String(resolved.model.clone()));
    body.insert("input".to_owned(), Value::String(spoken_text.clone()));
    body.insert(
        "response_format".to_owned(),
        Value::String(preferred_format.to_owned()),
    );
    if !resolved.voice.is_empty() {
        body.insert("voice".to_owned(), Value::String(resolved.voice.clone()));
    } else if tts.mode != "clone" {
        body.insert("voice".to_owned(), Value::String("default".to_owned()));
    }
    if tts.mode == "clone" {
        let data = clone_reference_data(tts, assets, audio_cpp)?;
        if audio_cpp {
            body.insert(
                "voice_ref".to_owned(),
                json!({ "type": "base64", "data": data }),
            );
            if !profile.omit_reference_text
                && let Some(transcript) = voice_bank_transcript(tts.reference.trim())
            {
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
    if audio_cpp {
        let options = (profile.audio_cpp_options)(&SpeechOptionInput {
            tts,
            mode,
            context,
            adaptation: &adaptation,
            model: &resolved.model,
        });
        if !options.is_empty() {
            body.insert("options".to_owned(), Value::Object(options));
        }
    }
    Ok(PreparedTts {
        provider: resolved.provider.clone(),
        voice_id: resolved.voice.clone(),
        emotion_params: adaptation.cache_params(),
        spoken_text,
        request: TtsRequest::Http(TtsHttpRequest {
            url: openai_speech_url(&resolved.base_url),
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
    ensure_openai_api_key(resolved)?;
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
        clone_reference_data(tts, assets, resolved.wire_style == TtsWireStyle::AudioCpp)?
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
            url: openai_chat_url(&resolved.base_url),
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
        match self.send_http_once(&request).await {
            Ok(bytes) => Ok(bytes),
            Err(TtsError::Http { status, message })
                if request.response == TtsResponseKind::Binary
                    && matches!(status, 400 | 422)
                    && is_format_rejection(&message) =>
            {
                let mut last_err = TtsError::Http { status, message };
                for fallback in fallback_audio_formats(&request.body) {
                    let mut retry = request.clone();
                    if set_request_audio_format(&mut retry.body, fallback) {
                        match self.send_http_once(&retry).await {
                            Ok(bytes) => return Ok(bytes),
                            Err(err) => last_err = err,
                        }
                    }
                }
                Err(last_err)
            }
            Err(err) => Err(err),
        }
    }

    async fn send_http_once(&self, request: &TtsHttpRequest) -> TtsResult<Vec<u8>> {
        let auth = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value.clone());
        let mut trace_headers: Vec<(&str, &str)> = Vec::with_capacity(request.headers.len() + 1);
        trace_headers.push(("content-type", "application/json"));
        let mut builder = self.http.post(&request.url).json(&request.body);
        for (name, value) in &request.headers {
            // `.json()` already sets `Content-Type: application/json`; adding it
            // again sends a duplicate header that breaks strict JSON parsers
            // (e.g. OpenRouter's Zod body validation).
            if name.eq_ignore_ascii_case("content-type") {
                continue;
            }
            trace_headers.push((name.as_str(), value.as_str()));
            builder = builder.header(name, value);
        }
        let trace = crate::diag::HttpTrace::start_json(
            "tts",
            "POST",
            &request.url,
            &trace_headers,
            &request.body,
        );
        let response = match builder.send().await {
            Ok(response) => response,
            Err(error) => {
                trace.finish_error(&error.to_string());
                return Err(TtsError::Transport(error.to_string()));
            }
        };
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            trace.finish_text(status.as_u16(), &content_type, &body);
            let model = request
                .body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("-");
            let fmt = request_audio_format(&request.body).unwrap_or("-");
            let ctx = format!("model={model}, format={fmt}");
            crate::diag::log_http_error("tts", "POST", &request.url, status.as_u16(), &ctx, &body);
            return Err(TtsError::Http {
                status: status.as_u16(),
                message: error_message_from_body(&body),
            });
        }
        match request.response {
            TtsResponseKind::Binary => {
                let is_pcm_content = content_type.to_ascii_lowercase().contains("pcm");
                let requested_pcm = request_audio_format(&request.body)
                    .is_some_and(|fmt| fmt.eq_ignore_ascii_case("pcm"));
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|error| TtsError::Transport(error.to_string()))?;
                trace.finish_binary(status.as_u16(), &content_type, bytes.len());
                if bytes.is_empty() {
                    return Err(TtsError::InvalidResponse(
                        "empty audio response body".to_owned(),
                    ));
                }
                if (is_pcm_content || requested_pcm) && !bytes.starts_with(b"RIFF") {
                    // OpenAI-compatible `pcm` output is 24 kHz 16-bit mono signed LE PCM.
                    return Ok(pcm_to_wav(&bytes, 24_000, 1, 16));
                }
                Ok(bytes.to_vec())
            }
            TtsResponseKind::ChatAudioBase64 => {
                let raw = response
                    .text()
                    .await
                    .map_err(|error| TtsError::Transport(error.to_string()))?;
                trace.finish_text(status.as_u16(), &content_type, &raw);
                let body: Value = serde_json::from_str(&raw)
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
                let raw = response
                    .text()
                    .await
                    .map_err(|error| TtsError::Transport(error.to_string()))?;
                trace.finish_text(status.as_u16(), &content_type, &raw);
                let body: Value = serde_json::from_str(&raw)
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
                    let mut dl_headers: Vec<(&str, &str)> = Vec::new();
                    let mut download = self.http.get(url);
                    if let Some(ref auth_val) = auth {
                        dl_headers.push(("Authorization", auth_val.as_str()));
                        download = download.header("Authorization", auth_val.as_str());
                    }
                    let dl_trace =
                        crate::diag::HttpTrace::start("tts", "GET", url, &dl_headers, None);
                    let response = match download.send().await {
                        Ok(response) => response,
                        Err(error) => {
                            dl_trace.finish_error(&error.to_string());
                            return Err(TtsError::Transport(error.to_string()));
                        }
                    };
                    let dl_status = response.status();
                    let dl_ct = response
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    if !dl_status.is_success() {
                        let err_body = response.text().await.unwrap_or_default();
                        dl_trace.finish_text(dl_status.as_u16(), &dl_ct, &err_body);
                        return Err(TtsError::Http {
                            status: dl_status.as_u16(),
                            message: "audio download failed".to_owned(),
                        });
                    }
                    let bytes = response
                        .bytes()
                        .await
                        .map_err(|error| TtsError::Transport(error.to_string()))?;
                    dl_trace.finish_binary(dl_status.as_u16(), &dl_ct, bytes.len());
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
        let query_url = format!("{base}audio_query");
        let query_meta = format!("query: speaker={speaker}, text={text}");
        let query_trace =
            crate::diag::HttpTrace::start("voicevox", "POST", &query_url, &[], Some(&query_meta));
        let query_response = match self
            .http
            .post(&query_url)
            .query(&[("text", text), ("speaker", speaker)])
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                query_trace.finish_error(&error.to_string());
                return Err(TtsError::Transport(error.to_string()));
            }
        };
        let query_status = query_response.status();
        let query_ct = query_response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let query_raw = query_response.text().await.unwrap_or_default();
        query_trace.finish_text(query_status.as_u16(), &query_ct, &query_raw);
        if !query_status.is_success() {
            return Err(TtsError::Http {
                status: query_status.as_u16(),
                message: format!("voicevox audio_query failed: {query_raw}"),
            });
        }
        let mut query: Value = serde_json::from_str(&query_raw)
            .map_err(|error| TtsError::InvalidResponse(error.to_string()))?;
        if let Some(adjustment) = adjustment {
            adjustment.apply_to_json(&mut query);
        }
        let synth_url = format!("{base}synthesis?speaker={speaker}");
        let synth_trace = crate::diag::HttpTrace::start_json(
            "voicevox",
            "POST",
            &synth_url,
            &[("content-type", "application/json")],
            &query,
        );
        let synthesis_response = match self
            .http
            .post(format!("{base}synthesis"))
            .query(&[("speaker", speaker)])
            .json(&query)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                synth_trace.finish_error(&error.to_string());
                return Err(TtsError::Transport(error.to_string()));
            }
        };
        let status = synthesis_response.status();
        let synth_ct = synthesis_response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        if !status.is_success() {
            let body = synthesis_response.text().await.unwrap_or_default();
            synth_trace.finish_text(status.as_u16(), &synth_ct, &body);
            return Err(TtsError::Http {
                status: status.as_u16(),
                message: error_message_from_body(&body),
            });
        }
        let bytes = synthesis_response
            .bytes()
            .await
            .map_err(|error| TtsError::Transport(error.to_string()))?;
        synth_trace.finish_binary(status.as_u16(), &synth_ct, bytes.len());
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

fn request_audio_format(body: &Value) -> Option<&str> {
    body.get("response_format")
        .or_else(|| body.get("format"))
        .and_then(Value::as_str)
}

fn set_request_audio_format(body: &mut Value, format: &str) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    if obj.contains_key("response_format") {
        obj.insert(
            "response_format".to_owned(),
            Value::String(format.to_owned()),
        );
        true
    } else if obj.contains_key("format") {
        obj.insert("format".to_owned(), Value::String(format.to_owned()));
        true
    } else {
        false
    }
}

fn is_format_rejection(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("response_format")
        || lower.contains("format")
        || lower.contains("wav")
        || lower.contains("mp3")
        || lower.contains("pcm")
        || lower.contains("unsupported")
}

fn fallback_audio_formats(body: &Value) -> Vec<&'static str> {
    let current = request_audio_format(body).unwrap_or("");
    ["mp3", "wav", "pcm"]
        .into_iter()
        .filter(|candidate| !candidate.eq_ignore_ascii_case(current))
        .collect()
}

fn error_message_from_body(body: &str) -> String {
    crate::diag::lean_http_message(body)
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
    /// SHA-256 disk-cache digest for this clip.
    pub digest: String,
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

    /// The configured SHA-256 disk cache, if any.
    #[must_use]
    pub fn cache(&self) -> Option<&std::sync::Arc<VoiceCache>> {
        self.cache.as_ref()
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
                digest: cache_key.digest_hex(),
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
            digest: cache_key.digest_hex(),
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
mod tests;
