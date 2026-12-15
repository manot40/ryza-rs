//! AI pipeline: provider presets, prompt compilation, stream parsing,
//! and translation.
//!
//! The modules here are pure Rust (no NSH handles, no globals) so the
//! whole pipeline is unit-testable without a live engine. Task 2.2 adds
//! `llm.rs` on top of these types and exports the NSH `RyzaAi` module.

pub mod parsers;
pub mod prompt;
pub mod providers;
pub mod translator;

pub use parsers::{ItemDelta, QuestDelta, StateDelta, StreamEvent, StreamParser};
pub use prompt::{PromptContext, ScreenTags, compile_system_prompt, scoped_stage_block};
pub use providers::{
    ModelCapabilities, ProviderKind, ProviderPreset, detect_model_capabilities,
    infer_context_window, preset, preset_for,
};
pub use translator::{
    TranslationBackend, TranslationCacheKey, TranslationError, TranslationFuture,
    TranslationRequest, Translator, token_quota,
};
