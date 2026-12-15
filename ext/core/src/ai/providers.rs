//! Provider presets, auth headers, and model capability detection.
//!
//! Ported from `legacy/src/lib/api/providers.ts` and
//! `legacy/src/lib/api/model-detect.ts`, narrowed to the chat-LLM
//! providers the native pipeline talks to directly (the legacy TTS/STT
//! rows move to `ext/core/src/tts` and `audio/capture.rs` in Tasks 2.3
//! and 2.4).

use serde::{Deserialize, Serialize};

/// Anthropic Messages API version header value.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Wire-protocol family used by a chat provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    /// OpenAI Chat Completions-compatible endpoint (`OpenAI`, `OpenRouter`,
    /// LM Studio, vLLM, and most cloud gateways).
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
    /// Anthropic Messages API (`/v1/messages`).
    #[serde(rename = "anthropic")]
    Anthropic,
    /// Google Gemini `generateContent` API.
    #[serde(rename = "gemini")]
    Gemini,
    /// Ollama's local `/api/chat` endpoint.
    #[serde(rename = "ollama")]
    Ollama,
}

impl ProviderKind {
    /// Stable id used by settings and the TS boundary.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai-compatible",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
        }
    }

    /// Default base URL (includes the API-version path segment).
    #[must_use]
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::Ollama => "http://127.0.0.1:11434",
        }
    }

    /// Default model id for the provider.
    #[must_use]
    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "gpt-4.1-mini",
            Self::Anthropic => "claude-sonnet-4-5",
            Self::Gemini => "gemini-2.5-flash",
            Self::Ollama => "llama3.2",
        }
    }

    /// Whether the provider needs an API key for cloud requests.
    #[must_use]
    pub fn requires_api_key(self) -> bool {
        !matches!(self, Self::Ollama)
    }

    /// Builds the authentication headers for one request.
    ///
    /// Returns an empty list when `api_key` is blank, so local endpoints
    /// (Ollama, LM Studio) never receive an empty auth header.
    #[must_use]
    pub fn auth_headers(self, api_key: &str) -> Vec<(&'static str, String)> {
        let key = api_key.trim();
        if key.is_empty() {
            return Vec::new();
        }
        match self {
            Self::OpenAiCompatible => vec![
                ("Authorization", format!("Bearer {key}")),
                // Legacy `llm.ts` sent both headers so gateways that only
                // understand `api-key` (Azure-style) keep working.
                ("api-key", key.to_owned()),
            ],
            Self::Anthropic => vec![
                ("x-api-key", key.to_owned()),
                ("anthropic-version", ANTHROPIC_VERSION.to_owned()),
            ],
            Self::Gemini => vec![("x-goog-api-key", key.to_owned())],
            Self::Ollama => Vec::new(),
        }
    }

    /// Full request URL for `model` against `base_url`.
    ///
    /// `base_url` falls back to [`ProviderKind::default_base_url`] when
    /// blank, matching the legacy settings where the URL is optional.
    #[must_use]
    pub fn endpoint_url(self, base_url: &str, model: &str) -> String {
        let trimmed = base_url.trim();
        let base = if trimmed.is_empty() {
            self.default_base_url()
        } else {
            trimmed
        }
        .trim_end_matches('/');
        match self {
            Self::OpenAiCompatible => format!("{base}/chat/completions"),
            Self::Anthropic => format!("{base}/messages"),
            Self::Gemini => format!("{base}/models/{model}:streamGenerateContent?alt=sse"),
            Self::Ollama => format!("{base}/api/chat"),
        }
    }

    /// Infers the protocol family from a base URL and/or model id.
    #[must_use]
    pub fn detect(base_url: &str, model: &str) -> Self {
        let url = base_url.trim().to_ascii_lowercase();
        let model = model.trim().to_ascii_lowercase();
        if url.contains("anthropic") || model.starts_with("claude") {
            Self::Anthropic
        } else if url.contains("generativelanguage")
            || url.contains("gemini")
            || model.starts_with("gemini")
        {
            Self::Gemini
        } else if url.contains("ollama") || url.contains(":11434") {
            Self::Ollama
        } else {
            Self::OpenAiCompatible
        }
    }
}

/// One selectable provider preset shown in settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    /// Protocol family.
    pub kind: ProviderKind,
    /// Display label.
    pub label: &'static str,
    /// Suggested base URL.
    pub base_url: &'static str,
    /// Suggested model id.
    pub default_model: &'static str,
}

/// All built-in provider presets.
pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        kind: ProviderKind::OpenAiCompatible,
        label: "OpenAI-compatible",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4.1-mini",
    },
    ProviderPreset {
        kind: ProviderKind::Anthropic,
        label: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        default_model: "claude-sonnet-4-5",
    },
    ProviderPreset {
        kind: ProviderKind::Gemini,
        label: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        default_model: "gemini-2.5-flash",
    },
    ProviderPreset {
        kind: ProviderKind::Ollama,
        label: "Ollama (local)",
        base_url: "http://127.0.0.1:11434",
        default_model: "llama3.2",
    },
];

/// Preset for `kind`; unknown kinds fall back to the first preset.
#[must_use]
pub fn preset(kind: ProviderKind) -> &'static ProviderPreset {
    PROVIDER_PRESETS
        .iter()
        .find(|preset| preset.kind == kind)
        .unwrap_or(&PROVIDER_PRESETS[0])
}

/// Preset detected from a configured base URL + model.
#[must_use]
pub fn preset_for(base_url: &str, model: &str) -> &'static ProviderPreset {
    preset(ProviderKind::detect(base_url, model))
}

/// Model-family capabilities used to tune prompts and request bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelCapabilities {
    /// Best-effort context window in tokens.
    pub context_window: u32,
    /// Whether the model accepts reasoning/thinking controls.
    pub supports_reasoning: bool,
    /// Whether incremental token streaming is supported.
    pub supports_streaming: bool,
    /// Whether image inputs are supported.
    pub supports_vision: bool,
}

/// Guesses the context window for a model id.
///
/// Mirrors the ordered checks in `legacy/src/lib/api/llm.ts`
/// (`guessContext`); unknown models get a conservative 32K.
#[must_use]
pub fn infer_context_window(model: &str) -> u32 {
    let model = model.trim().to_ascii_lowercase();
    if model.contains("gpt-5")
        || model.contains("gpt-4.1")
        || model.contains("o3")
        || model.contains("o4")
        || model.contains("o1")
    {
        200_000
    } else if model.contains("gpt-4o")
        || model.contains("gpt-4-turbo")
        || model.contains("chatgpt-4o")
    {
        128_000
    } else if model.contains("gpt-3.5") {
        16_385
    } else if model.contains("claude") {
        200_000
    } else if model.contains("gemini") {
        128_000
    } else if model.contains("deepseek") {
        65_536
    } else if model.contains("qwen") {
        32_768
    } else if model.contains("llama-3.1") || model.contains("llama3.1") {
        131_072
    } else {
        32_768
    }
}

/// Detects prompt/request capabilities for a model id.
#[must_use]
pub fn detect_model_capabilities(model: &str) -> ModelCapabilities {
    let id = model.trim().to_ascii_lowercase();
    let embedding_or_speech = id.contains("whisper")
        || id.contains("tts")
        || id.contains("embed")
        || id.contains("rerank");
    ModelCapabilities {
        context_window: infer_context_window(&id),
        supports_reasoning: id.contains("gpt-5")
            || id.contains("o1")
            || id.contains("o3")
            || id.contains("o4")
            || id.contains("deepseek-r1")
            || id.contains("qwq")
            || id.contains("reasoner")
            || id.contains("thinking"),
        supports_streaming: !embedding_or_speech,
        supports_vision: id.contains("gpt-4o")
            || id.contains("gpt-4.1")
            || id.contains("gpt-5")
            || id.contains("claude-3")
            || id.contains("claude-4")
            || id.contains("claude-sonnet-4")
            || id.contains("gemini")
            || id.contains("vision")
            || id.contains("qwen-vl"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_all_four_protocol_families() {
        assert_eq!(PROVIDER_PRESETS.len(), 4);
        let kinds: Vec<ProviderKind> = PROVIDER_PRESETS.iter().map(|p| p.kind).collect();
        assert!(kinds.contains(&ProviderKind::OpenAiCompatible));
        assert!(kinds.contains(&ProviderKind::Anthropic));
        assert!(kinds.contains(&ProviderKind::Gemini));
        assert!(kinds.contains(&ProviderKind::Ollama));
        assert!(!ProviderKind::Ollama.requires_api_key());
        assert!(ProviderKind::Anthropic.requires_api_key());
    }

    #[test]
    fn auth_headers_match_each_protocol() {
        let openai = ProviderKind::OpenAiCompatible.auth_headers("sk-test");
        assert!(openai.contains(&("Authorization", "Bearer sk-test".to_owned())));
        assert!(openai.contains(&("api-key", "sk-test".to_owned())));

        let anthropic = ProviderKind::Anthropic.auth_headers("sk-ant");
        assert!(anthropic.contains(&("x-api-key", "sk-ant".to_owned())));
        assert!(anthropic.contains(&("anthropic-version", ANTHROPIC_VERSION.to_owned())));

        let gemini = ProviderKind::Gemini.auth_headers("g-key");
        assert_eq!(gemini, vec![("x-goog-api-key", "g-key".to_owned())]);

        assert!(ProviderKind::Ollama.auth_headers("ignored").is_empty());
        assert!(
            ProviderKind::OpenAiCompatible
                .auth_headers("   ")
                .is_empty()
        );
    }

    #[test]
    fn endpoint_urls_append_protocol_paths() {
        assert_eq!(
            ProviderKind::OpenAiCompatible.endpoint_url("https://api.example/v1/", "m"),
            "https://api.example/v1/chat/completions"
        );
        assert_eq!(
            ProviderKind::Anthropic.endpoint_url("", "claude"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            ProviderKind::Gemini.endpoint_url("https://g/v1beta", "gemini-2.5-flash"),
            "https://g/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            ProviderKind::Ollama.endpoint_url("http://127.0.0.1:11434/", "llama3.2"),
            "http://127.0.0.1:11434/api/chat"
        );
    }

    #[test]
    fn detect_uses_url_then_model_family() {
        assert_eq!(
            ProviderKind::detect("https://api.anthropic.com/v1", "any"),
            ProviderKind::Anthropic
        );
        assert_eq!(
            ProviderKind::detect("", "claude-sonnet-4-5"),
            ProviderKind::Anthropic
        );
        assert_eq!(
            ProviderKind::detect("https://generativelanguage.googleapis.com/v1beta", ""),
            ProviderKind::Gemini
        );
        assert_eq!(
            ProviderKind::detect("http://192.168.1.2:11434", "llama3.2"),
            ProviderKind::Ollama
        );
        assert_eq!(
            ProviderKind::detect("https://openrouter.ai/api/v1", "openai/gpt-4.1"),
            ProviderKind::OpenAiCompatible
        );
        assert_eq!(
            preset_for("http://127.0.0.1:11434", "llama3.2").kind,
            ProviderKind::Ollama
        );
    }

    #[test]
    fn context_window_guesses_follow_legacy_order() {
        assert_eq!(infer_context_window("gpt-4.1-mini"), 200_000);
        assert_eq!(infer_context_window("gpt-4o-mini"), 128_000);
        assert_eq!(infer_context_window("claude-sonnet-4-5"), 200_000);
        assert_eq!(infer_context_window("gemini-2.5-flash"), 128_000);
        assert_eq!(infer_context_window("deepseek-v3"), 65_536);
        assert_eq!(infer_context_window("llama-3.1-70b"), 131_072);
        assert_eq!(infer_context_window("some-local-model"), 32_768);
    }

    #[test]
    fn capability_detection_flags_reasoning_and_vision() {
        let o3 = detect_model_capabilities("o3-mini");
        assert!(o3.supports_reasoning);
        assert_eq!(o3.context_window, 200_000);

        let vision = detect_model_capabilities("gpt-4o");
        assert!(vision.supports_vision);
        assert!(!vision.supports_reasoning);

        let whisper = detect_model_capabilities("whisper-1");
        assert!(!whisper.supports_streaming);
        assert!(!whisper.supports_vision);
    }
}
