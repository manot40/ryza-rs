//! TTS providers, SHA-256 cache, and recorded voicebank.
//!
//! One spoken line goes through [`prepare`] (translate or add cues),
//! [`request`] (provider wire format, styled by [`emotion`] and
//! [`profiles`]), [`backend`] (HTTP) and [`cache`]; [`synth`] ties the last
//! three together.

pub mod backend;
pub mod cache;
pub mod chunker;
pub mod cues;
pub mod emotion;
pub mod prepare;
pub mod profiles;
pub mod providers;
pub mod request;
pub mod synth;
pub mod voicebank;

use thiserror::Error;

pub use backend::{
    HttpTtsBackend, ProbedTtsModel, TtsBackend, TtsProbeResult, probe_openai_tts_models,
};
pub use cache::{VoiceCache, VoiceCacheKey};
pub use profiles::TTS_MODEL_PROFILES;
pub use providers::{TtsWireStyle, is_local_endpoint};
pub use request::{
    ContinuationPrefix, TtsRequest, prepare_tts_request, prepare_tts_request_with_prefix,
};
pub use synth::SpeechSynth;

/// TTS failures.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TtsError {
    /// TTS mode is set to `off`.
    #[error("tts is disabled")]
    Disabled,
    /// A provider requiring an API key has none configured.
    #[error("missing api key for provider {0}")]
    MissingApiKey(String),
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

impl From<reqwest::Error> for TtsError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error.to_string())
    }
}

impl From<cache::VoiceCacheError> for TtsError {
    fn from(error: cache::VoiceCacheError) -> Self {
        Self::Cache(error.to_string())
    }
}

#[cfg(test)]
mod tests;
