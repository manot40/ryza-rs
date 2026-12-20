//! AI pipeline: provider presets, prompt compilation, stream parsing,
//! translation, and the multi-provider streaming client.
//!
//! `providers`/`prompt`/`parsers`/`translator` are pure Rust (no NSH
//! handles, no globals) so the pipeline stays unit-testable without a
//! live engine. `llm` adds the `reqwest` streaming transport and the
//! NSH `RyzaAi` module on top of those types.

pub mod llm;
pub mod parsers;
pub mod prompt;
pub mod providers;
pub mod translator;

pub use llm::{
    ChatMessage, ChatRequest, JsChatRequest, JsStreamEvent, LlmClient, LlmError, RyzaAi,
    provider_kind_from_id,
};
pub use parsers::{ItemDelta, QuestDelta, StateDelta, StreamEvent, StreamParser};
pub use prompt::{PromptContext, ScreenTags, compile_system_prompt, scoped_stage_block};
pub use providers::{
    ModelCapabilities, ProviderKind, ProviderPreset, detect_model_capabilities,
    infer_context_window, preset, preset_for,
};
pub use translator::{
    LineTask, LlmTranslationBackend, TranslationBackend, TranslationCacheKey, TranslationError,
    TranslationFuture, TranslationRequest, Translator, shared_translator, token_quota,
};
