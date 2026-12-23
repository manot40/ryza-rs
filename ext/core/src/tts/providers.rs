//! Provider facts: endpoint URLs, wire styles, model capabilities and style
//! hints (`legacy/src/lib/api/tts.ts`).

use crate::state::config::TtsConfig;

use super::emotion::{
    combine_instruction, is_irodori_family, is_openai_chat_audio_model, normalize_emotion,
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

/// The lowercase host of `base_url`, without credentials, port or brackets.
fn endpoint_host(base_url: &str) -> String {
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
    host.trim().to_ascii_lowercase()
}

/// Whether `base_url` is a loopback/local-host endpoint that may omit an API
/// key: `localhost`, `127.0.0.1`, `[::1]` or `*.local`.
#[must_use]
pub fn is_local_endpoint(base_url: &str) -> bool {
    let host = endpoint_host(base_url);
    host == "localhost" || host == "127.0.0.1" || host == "::1" || host.ends_with(".local")
}

/// Whether the server at `base_url` runs on this machine and so can open the
/// app's files. A `*.local` host is another machine. On Android, loopback
/// reaches at most a server that may not read the app's private files.
#[must_use]
pub fn shares_our_files(base_url: &str) -> bool {
    let host = endpoint_host(base_url);
    !cfg!(target_os = "android")
        && (host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback()))
}

/// `url` without the first of `suffixes` it ends with, ignoring ASCII case.
fn strip_any_suffix<'a>(url: &'a str, suffixes: &[&str]) -> &'a str {
    let lower = url.to_ascii_lowercase();
    suffixes
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .map_or(url, |kept| &url[..kept.len()])
}

/// Trims `base_url` and moves `OpenRouter`'s web root to its API root.
fn normalize_openrouter_base(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    match trimmed
        .to_ascii_lowercase()
        .strip_prefix("https://openrouter.ai/v1")
    {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!(
            "https://openrouter.ai/api/v1{}",
            &trimmed[trimmed.len() - rest.len()..]
        ),
        _ => trimmed.to_owned(),
    }
}

/// Full `OpenAI`-compatible URL for `endpoint` (`/audio/speech`,
/// `/chat/completions`, `/models`), whichever endpoint `base_url` already
/// names.
pub(super) fn openai_url(base_url: &str, endpoint: &str) -> String {
    let base = normalize_openrouter_base(base_url);
    let root = strip_any_suffix(&base, &["/audio/speech", "/audio", "/chat/completions"]);
    format!("{root}{endpoint}")
}

/// Whether a Fish base URL actually points at an `OpenAI`-compatible host.
pub(super) fn is_openai_audio_endpoint(base_url: &str) -> bool {
    let lower = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    lower.contains("openrouter.ai") || lower.ends_with("/audio") || lower.ends_with("/audio/speech")
}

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
    let over = tts
        .mode_hints
        .get(mode)
        .map(|hint| hint.trim())
        .filter(|hint| !hint.is_empty())
        .unwrap_or_else(|| mode_tts(mode));
    combine_instruction(Some(&tts.style_hint), over).unwrap_or_default()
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
    if lower.contains("voice-enrollment") || lower.contains("qwen-voice-design") {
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
    let base = match base_url.trim().trim_end_matches('/') {
        "" => QWEN_DEFAULT_BASE,
        base => base,
    };
    let root = match base.to_ascii_lowercase().find("/api/v1/services/") {
        Some(position) => &base[..position],
        None => strip_any_suffix(
            base,
            &["/compatible-mode/v1", "/compatible-mode", "/api/v1", "/v1"],
        ),
    };
    root.trim_end_matches('/').to_owned()
}

/// Full Qwen TTS URL for `model`.
#[must_use]
pub fn qwen_tts_url(base_url: &str, model: &str) -> String {
    format!("{}{}", qwen_api_root(base_url), qwen_tts_path(model))
}

/// Resolves the Qwen voice for `model` (legacy `qwenDefaultVoice`): blank
/// voices, and default voices of the other model family, become the family's
/// default.
#[must_use]
pub fn qwen_default_voice(model: &str, current: &str) -> String {
    const AUDIO_VOICE: &str = "longanhuan_v3.6";
    const TTS_VOICE: &str = "Cherry";
    let model = model.to_ascii_lowercase();
    let voice = current.trim();
    let lower = voice.to_ascii_lowercase();
    let resolved = if model.contains("qwen-audio") || model.contains("cosyvoice") {
        match lower.as_str() {
            "" | "cherry" => AUDIO_VOICE,
            _ => voice,
        }
    } else if voice.is_empty()
        || (lower.contains("longanhuan")
            && (model.contains("qwen3-tts") || model.contains("qwen-tts")))
    {
        TTS_VOICE
    } else {
        voice
    };
    resolved.to_owned()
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
    let root = strip_any_suffix(
        base_url.trim().trim_end_matches('/'),
        &["/speech/tts/jobs", "/speech/tts", "/v1/tts"],
    );
    let lower = root.to_ascii_lowercase();
    if lower.contains("api.fish.audio") {
        return FISH_MODERN_BASE.to_owned();
    }
    let host = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(&lower);
    if matches!(host, "" | "fishaudio.org" | "fishaudio.org/v1") {
        return FISH_DEFAULT_BASE.to_owned();
    }
    if lower.ends_with("fishaudio.org") {
        return format!("{root}/api/open/v1");
    }
    root.to_owned()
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
        "sad" | "crying" => "sad",
        "angry" => "angry",
        _ => "calm",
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
