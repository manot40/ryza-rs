//! Emotion mapping: tag aliases, localized directives, inline cue formatting
//! and the model-family checks the profiles match on
//! (`legacy/src/lib/api/tts-emotion.ts`).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::TtsWireStyle;
use super::profiles::{TtsProfileKey, adapt_emotion, profile_for};

/// Canonical emotion names understood by the TTS emotion strategies.
pub(super) const CANONICAL_EMOTIONS: [&str; 9] = [
    "happy", "laughing", "tease", "shy", "cuddle", "sad", "crying", "angry", "neutral",
];

/// Normalizes an emotion alias to one of the nine canonical emotions
/// (`legacy/src/lib/api/tts-emotion.ts::normalizeEmotion`). Unknown values
/// become `neutral`.
#[must_use]
pub fn normalize_emotion(raw: &str) -> &'static str {
    known_emotion(raw).unwrap_or("neutral")
}

/// The canonical emotion `raw` names, directly or by a near-miss synonym models
/// like to write (`legacy/src/lib/api/tags.ts::EMOTION_ALIASES`).
#[must_use]
pub fn known_emotion(raw: &str) -> Option<&'static str> {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(canonical) = CANONICAL_EMOTIONS
        .iter()
        .find(|emotion| **emotion == normalized)
    {
        return Some(canonical);
    }
    Some(match normalized.as_str() {
        "smile" | "joy" | "cheerful" => "happy",
        "laugh" | "laughter" | "chuckle" | "giggle" => "laughing",
        "smug" | "prank" | "surprised" => "tease",
        "embarrassed" | "blush" => "shy",
        "love" | "hug" | "sweet" => "cuddle",
        "sorrow" | "gloomy" => "sad",
        "sob" | "tearful" => "crying",
        "mad" | "rage" => "angry",
        "calm" => "neutral",
        _ => return None,
    })
}

/// Localized natural-language emotion directive for instruction-following
/// models; `neutral` (and unknown values) yield `""`.
#[must_use]
pub fn emotion_prompt(emotion: &str, lang: &str) -> &'static str {
    let normalized = normalize_emotion(emotion);
    let language = lang.trim().to_ascii_lowercase();
    match language.get(..2).unwrap_or("") {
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

/// VOICEVOX / `AivisSpeech` acoustic-query adjustment for an emotion.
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
    /// Extra request payload fields (for example `MiniMax` `emotion`).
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

/// Whether `text` contains `token` as a whole word, where `suffix` consumes
/// what may follow it (`None` rejects the match).
fn has_word(text: &str, token: &str, suffix: impl Fn(&str) -> Option<&str>) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric();
    text.match_indices(token).any(|(start, _)| {
        !text[..start].ends_with(is_word)
            && suffix(&text[start + token.len()..]).is_some_and(|rest| !rest.starts_with(is_word))
    })
}

/// Whether `model` is a Fish Audio S2/S2.1 generation model (`s2` with an
/// optional `.1`/`1` and `pro`, as a whole word).
#[must_use]
pub fn is_fish_s2_model(model: &str) -> bool {
    has_word(&model.to_ascii_lowercase(), "s2", |rest| {
        let rest = rest
            .strip_prefix(".1")
            .or_else(|| rest.strip_prefix('1'))
            .unwrap_or(rest);
        Some(rest.strip_prefix("pro").unwrap_or(rest))
    })
}

/// Whether `model` is a Fish Audio Drama 3 directed-performance model.
#[must_use]
pub fn is_fish_drama3_model(model: &str) -> bool {
    has_word(&model.to_ascii_lowercase(), "drama", |rest| {
        rest.strip_prefix(['-', '_', '.'])
            .unwrap_or(rest)
            .strip_prefix('3')
    })
}

/// Whether `model` is a `MiniMax` engine.
#[must_use]
pub fn is_minimax_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("minimax")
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
    provider.eq_ignore_ascii_case("openai-chat-audio") || is_openai_chat_audio_model(model)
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
    let model = model.to_ascii_lowercase();
    model_family
        .trim()
        .to_ascii_lowercase()
        .starts_with("irodori")
        || model.contains("irodori-tts")
        || model.contains("irodori_tts")
}

/// VOICEVOX / `AivisSpeech` local engines.
#[must_use]
pub fn is_voicevox_family(provider: &str) -> bool {
    provider.eq_ignore_ascii_case("voicevox") || provider.eq_ignore_ascii_case("aivis")
}

/// Joins two style hints with a space; `None` when both are blank.
pub(super) fn combine_instruction(base: Option<&str>, addition: &str) -> Option<String> {
    match (base.unwrap_or_default().trim(), addition.trim()) {
        ("", "") => None,
        (only, "") | ("", only) => Some(only.to_owned()),
        (base, addition) => Some(format!("{base} {addition}")),
    }
}

/// Acoustic adjustment for an emotion; `None` leaves the query untouched.
pub(super) fn voicevox_adjustment(emotion: &str) -> Option<VoicevoxAdjustment> {
    let (intonation_scale, speed_scale, pitch_scale, volume_scale) =
        match normalize_emotion(emotion) {
            "happy" => (1.15, 1.04, 0.0, 1.0),
            "laughing" => (1.2, 1.05, 0.0, 1.0),
            "tease" => (1.1, 1.0, 0.03, 1.0),
            "shy" => (0.95, 0.96, 0.02, 1.0),
            "cuddle" => (0.92, 0.95, -0.02, 1.0),
            "sad" => (0.85, 0.94, -0.04, 1.0),
            "crying" => (0.8, 0.9, -0.06, 1.0),
            "angry" => (1.25, 1.04, 0.0, 1.1),
            _ => return None,
        };
    Some(VoicevoxAdjustment {
        intonation_scale,
        speed_scale,
        pitch_scale,
        volume_scale,
    })
}

pub(super) fn drama3_emotion_direction(emotion: &str) -> Option<&'static str> {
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

pub(super) fn drama3_mode_direction(mode: &str) -> Option<&'static str> {
    match mode {
        "story" => Some("measured storyteller tempo, warm and expressive"),
        "immersive" => Some("gentle, close, lingering delivery"),
        "asmr" => Some("whispering softly, close and intimate"),
        _ => None,
    }
}

pub(super) fn has_inline_cue(line: &str) -> bool {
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
/// `<whisper>…</whisper>` tags; a line that already carries cues keeps them.
#[must_use]
pub fn format_drama3_text(text: &str, emotion: Option<&str>, mode: Option<&str>) -> String {
    let line = text.trim();
    if line.is_empty() {
        return String::new();
    }
    if has_inline_cue(line) {
        // ASMR stays whispered when the line preparer placed its own cues.
        if mode != Some("asmr") || line.contains("<whisper>") {
            return line.to_owned();
        }
        let (direction, body) = match line.split_once(']') {
            Some((direction, body)) if line.starts_with('[') => (direction, body.trim_start()),
            _ => return format!("<whisper>{line}</whisper>"),
        };
        return format!("{direction}] <whisper>{body}</whisper>");
    }
    let directions: Vec<&str> = emotion
        .and_then(drama3_emotion_direction)
        .into_iter()
        .chain(mode.and_then(drama3_mode_direction))
        .collect();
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
/// [`TTS_MODEL_PROFILES`](super::TTS_MODEL_PROFILES) registry.
#[must_use]
pub fn resolve_emotion_adaptation(
    context: &EmotionContext<'_>,
    base_instruction: Option<&str>,
) -> EmotionAdaptation {
    let profile = profile_for(&TtsProfileKey {
        provider: context.provider,
        model: context.model,
        model_family: context.model_family,
        wire_style: context.wire_style,
    });
    adapt_emotion(profile.emotion, context, base_instruction)
}
