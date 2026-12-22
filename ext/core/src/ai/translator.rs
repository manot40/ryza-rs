//! Speech-line translation/enrichment service with a shared 128-entry LRU
//! cache, timeout fallback, and LLM backend.
//!
//! Ported from `legacy/src/lib/api/translator.ts`. The backend call is
//! abstracted behind [`TranslationBackend`], so this module stays
//! decoupled from the HTTP transport and fully unit-testable.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::ai::llm::{ChatRequest, Reasoning, shared_client};
use crate::ai::providers::ProviderKind;
use crate::state::config::Settings;

/// Default request timeout (30 s).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum cached translations.
pub const CACHE_CAPACITY: usize = 128;
/// Translation requests always reserve at least this many output tokens.
pub const MIN_TOKEN_QUOTA: u32 = 800;
/// Fewest extra output tokens for thinking, which providers count against the
/// same limit: without them a reasoning model runs out before it writes the
/// line. Kept even when reasoning is off, as some servers think anyway.
const MIN_REASONING_ROOM: u32 = 4096;
/// Sampling temperature used for speech-line preparation calls.
const TRANSLATOR_TEMPERATURE: f64 = 0.5;

/// A boxed, `Send` future used by [`TranslationBackend`].
pub type TranslationFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Translation backend failures.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TranslationError {
    /// The underlying model/HTTP call failed.
    #[error("translation backend error: {0}")]
    Backend(String),
}

/// What to do with a speech line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineTask {
    /// Translate the line into the target speech language.
    Translate,
    /// Enrich the line with delivery tags or prosody cues for an engine.
    Enrich,
}

/// One speech-line translation or enrichment request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslationRequest<'a> {
    /// System instructions sent to the backend.
    pub instructions: &'a str,
    /// User message: the line with the turn it belongs to.
    pub text: &'a str,
}

/// Async translation call abstraction.
///
/// Implemented by [`LlmTranslationBackend`] in production and by test doubles
/// in unit tests. The `Send` bound keeps the future usable from a Tokio
/// task; the returned box keeps the trait object-safe for `dyn`.
pub trait TranslationBackend: Send + Sync {
    /// Runs `request`, using at most `max_tokens` output tokens.
    fn translate<'a>(
        &'a self,
        request: &'a TranslationRequest<'a>,
        max_tokens: u32,
    ) -> TranslationFuture<'a, Result<String, TranslationError>>;
}

/// A request's `(instructions, text)`: everything its answer depends on.
type CacheKey = (String, String);

/// Least-recently-used cache with a fixed capacity.
#[derive(Debug)]
struct LruCache {
    capacity: usize,
    entries: VecDeque<(CacheKey, String)>,
}

impl LruCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: VecDeque::with_capacity(capacity),
        }
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn get(&mut self, key: &CacheKey) -> Option<&str> {
        let position = self.entries.iter().position(|(cached, _)| cached == key)?;
        let entry = self.entries.remove(position)?;
        self.entries.push_back(entry);
        self.entries.back().map(|(_, value)| value.as_str())
    }

    fn insert(&mut self, key: CacheKey, value: String) {
        if let Some(position) = self.entries.iter().position(|(cached, _)| *cached == key) {
            self.entries.remove(position);
            self.entries.push_back((key, value));
            return;
        }
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }
}

/// Shared mutex-backed LRU translator for speech-line preparation.
#[derive(Debug)]
pub struct Translator {
    cache: Mutex<LruCache>,
    timeout: Duration,
}

impl Default for Translator {
    fn default() -> Self {
        Self::new()
    }
}

impl Translator {
    /// Creates a translator with a [`CACHE_CAPACITY`]-entry LRU cache and
    /// [`DEFAULT_TIMEOUT`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(LruCache::new(CACHE_CAPACITY)),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Overrides the request timeout (tests use a short value).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn lock_cache(&self) -> MutexGuard<'_, LruCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cached or fresh model output (trimmed, newlines collapsed to spaces);
    /// returns `None` on backend error, timeout, or empty output.
    pub async fn translate<B: ?Sized + TranslationBackend>(
        &self,
        request: &TranslationRequest<'_>,
        backend: &B,
        llm_max_tokens: u32,
    ) -> Option<String> {
        let key = (request.instructions.to_owned(), request.text.to_owned());
        if let Some(cached) = self.lock_cache().get(&key).map(str::to_owned) {
            return Some(cached);
        }

        let quota = token_quota(llm_max_tokens);
        let prepared =
            match tokio::time::timeout(self.timeout, backend.translate(request, quota)).await {
                Ok(Ok(text)) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    trimmed.replace('\n', " ")
                }
                Ok(Err(error)) => {
                    crate::diag::log_error("tts", "line preparation failed", &error.to_string());
                    return None;
                }
                Err(_) => {
                    crate::diag::log_error("tts", "line preparation timed out", "");
                    return None;
                }
            };

        self.lock_cache().insert(key, prepared.clone());
        Some(prepared)
    }

    /// Drops the cached answer to `request`, so the next call asks the model again.
    pub fn forget(&self, request: &TranslationRequest<'_>) {
        self.lock_cache()
            .entries
            .retain(|((instructions, text), _)| {
                instructions != request.instructions || text != request.text
            });
    }

    /// Number of cached entries.
    #[must_use]
    pub fn cache_size(&self) -> usize {
        self.lock_cache().len()
    }

    /// Drops every cached entry.
    pub fn clear_cache(&self) {
        self.lock_cache().entries.clear();
    }
}

/// Process-wide shared [`Translator`] instance.
#[must_use]
pub fn shared_translator() -> &'static Translator {
    static TRANSLATOR: LazyLock<Translator> = LazyLock::new(Translator::new);
    &TRANSLATOR
}

/// Output-token quota for the line itself: `max(800, llm_max_tokens)`.
#[must_use]
pub fn token_quota(llm_max_tokens: u32) -> u32 {
    llm_max_tokens.max(MIN_TOKEN_QUOTA)
}

fn request_max_tokens(quota: u32, reasoning: Reasoning) -> u32 {
    let thinking = reasoning.effort().map_or(0, |(_, tokens)| {
        tokens.saturating_add(1024).saturating_mul(2)
    });
    quota.saturating_add(thinking.max(MIN_REASONING_ROOM))
}

/// [`TranslationBackend`] backed by the shared [`crate::ai::llm::LlmClient`].
pub struct LlmTranslationBackend {
    kind: ProviderKind,
    base_url: String,
    api_key: String,
    model: String,
    reasoning: Reasoning,
}

impl fmt::Debug for LlmTranslationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmTranslationBackend")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .field("model", &self.model)
            .field("reasoning", &self.reasoning)
            .finish()
    }
}

impl LlmTranslationBackend {
    /// Builds a backend from `settings.translator_llm`, falling back field by
    /// field to `settings.llm`. Returns `None` when there is no usable
    /// endpoint (empty model, or a provider that requires a key and has none).
    #[must_use]
    pub fn from_settings(settings: &Settings) -> Option<Self> {
        let pick = |override_val: &str, main_val: &str| {
            let trimmed = override_val.trim();
            if trimmed.is_empty() {
                main_val.trim().to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        let base_url = pick(&settings.translator_llm.base_url, &settings.llm.base_url);
        let api_key = pick(&settings.translator_llm.api_key, &settings.llm.api_key);
        let model = pick(&settings.translator_llm.model, &settings.llm.model);
        let kind = ProviderKind::detect(&base_url, &model);
        if model.is_empty() || (kind.requires_api_key() && api_key.is_empty()) {
            return None;
        }
        Some(Self {
            kind,
            base_url,
            api_key,
            model,
            reasoning: Reasoning::parse(&settings.translator_llm.reasoning),
        })
    }

    #[cfg(test)]
    fn model(&self) -> &str {
        &self.model
    }
}

impl TranslationBackend for LlmTranslationBackend {
    fn translate<'a>(
        &'a self,
        request: &'a TranslationRequest<'a>,
        max_tokens: u32,
    ) -> TranslationFuture<'a, Result<String, TranslationError>> {
        let kind = self.kind;
        let base_url = self.base_url.clone();
        let api_key = self.api_key.clone();
        let model = self.model.clone();
        let reasoning = self.reasoning;
        let max_tokens = request_max_tokens(max_tokens, reasoning);
        let system_prompt = request.instructions.to_owned();
        let user_text = request.text.to_owned();
        Box::pin(async move {
            let client = shared_client()
                .ok_or_else(|| TranslationError::Backend("no http client".to_owned()))?;
            client
                .chat_once(
                    &ChatRequest {
                        turn_id: "speech-line".to_owned(),
                        kind,
                        base_url,
                        api_key,
                        model,
                        system_prompt,
                        history: Vec::new(),
                        user_text,
                        temperature: TRANSLATOR_TEMPERATURE,
                        max_tokens,
                        reasoning,
                    },
                    &CancellationToken::new(),
                )
                .await
                .map_err(|e| TranslationError::Backend(e.to_string()))
                .and_then(|text| without_thoughts(&text).map(str::to_owned))
        })
    }
}

/// Drops inline `<think>` text that some local servers leave in the reply, so
/// it is never spoken; fails when the thought was cut off.
fn without_thoughts(text: &str) -> Result<&str, TranslationError> {
    let answer = text.rsplit_once("</think>").map_or(text, |(_, rest)| rest);
    if answer.contains("<think>") {
        return Err(TranslationError::Backend(
            "output ended while still thinking".to_owned(),
        ));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::state::config::Settings;

    struct CountingBackend {
        calls: Arc<AtomicUsize>,
        delay: Duration,
        result: Result<&'static str, ()>,
    }

    impl CountingBackend {
        fn new(result: &'static str) -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                delay: Duration::ZERO,
                result: Ok(result),
            }
        }
    }

    impl TranslationBackend for CountingBackend {
        fn translate<'a>(
            &'a self,
            _request: &'a TranslationRequest<'a>,
            _max_tokens: u32,
        ) -> TranslationFuture<'a, Result<String, TranslationError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let delay = self.delay;
            let result = self.result;
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                result
                    .map(str::to_owned)
                    .map_err(|()| TranslationError::Backend("mock failure".to_owned()))
            })
        }
    }

    fn request(text: &str) -> TranslationRequest<'_> {
        TranslationRequest {
            instructions: "translate",
            text,
        }
    }

    #[tokio::test]
    async fn a_cache_hit_skips_the_backend() {
        let backend = CountingBackend::new("こんにちは");
        let translator = Translator::new();
        let req = request("hello");

        assert_eq!(
            translator.translate(&req, &backend, 600).await.as_deref(),
            Some("こんにちは")
        );
        assert_eq!(
            translator.translate(&req, &backend, 600).await.as_deref(),
            Some("こんにちは")
        );
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        assert_eq!(translator.cache_size(), 1);
    }

    #[tokio::test]
    async fn the_instructions_are_part_of_the_cache_key() {
        let backend = CountingBackend::new("こんにちは");
        let translator = Translator::new();
        let other = TranslationRequest {
            instructions: "enrich",
            ..request("hello")
        };

        let _ = translator.translate(&request("hello"), &backend, 600).await;
        let _ = translator.translate(&other, &backend, 600).await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
        assert_eq!(translator.cache_size(), 2);
    }

    #[tokio::test]
    async fn backend_errors_and_empty_output_return_none() {
        let err_backend = CountingBackend {
            calls: Arc::new(AtomicUsize::new(0)),
            delay: Duration::ZERO,
            result: Err(()),
        };
        let empty_backend = CountingBackend::new("   ");
        let translator = Translator::new();
        let req = request("hello");

        assert_eq!(translator.translate(&req, &err_backend, 600).await, None);
        assert_eq!(translator.translate(&req, &empty_backend, 600).await, None);
        assert_eq!(translator.cache_size(), 0);
    }

    #[tokio::test]
    async fn a_slow_backend_times_out_to_none() {
        let backend = CountingBackend {
            calls: Arc::new(AtomicUsize::new(0)),
            delay: Duration::from_millis(200),
            result: Ok("late"),
        };
        let translator = Translator::new().with_timeout(Duration::from_millis(20));
        let req = request("hello");

        assert_eq!(translator.translate(&req, &backend, 600).await, None);
        assert_eq!(translator.cache_size(), 0);
    }

    #[tokio::test]
    async fn newlines_are_collapsed_to_spaces() {
        let backend = CountingBackend::new("a\nb\n");
        let translator = Translator::new();
        let req = request("hello");

        assert_eq!(
            translator.translate(&req, &backend, 600).await.as_deref(),
            Some("a b")
        );
    }

    #[tokio::test]
    async fn the_cache_evicts_the_least_recently_used_entry_at_capacity() {
        let backend = CountingBackend::new("ok");
        let translator = Translator::new();

        for i in 0..=CACHE_CAPACITY {
            let text = format!("line-{i}");
            let req = request(&text);
            let _ = translator.translate(&req, &backend, 600).await;
        }
        assert_eq!(translator.cache_size(), CACHE_CAPACITY);

        let req_zero = request("line-0");
        let _ = translator.translate(&req_zero, &backend, 600).await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), CACHE_CAPACITY + 2);
    }

    #[test]
    fn token_quota_matches_the_main_budget_with_an_800_floor() {
        assert_eq!(token_quota(100), 800);
        assert_eq!(token_quota(2000), 2000);
    }

    #[test]
    fn request_max_tokens_doubles_reasoning_room() {
        assert_eq!(request_max_tokens(800, Reasoning::Off), 800 + 4096);
        assert_eq!(request_max_tokens(800, Reasoning::Low), 800 + 4096);
        assert_eq!(request_max_tokens(800, Reasoning::Medium), 800 + 6144);
        assert_eq!(request_max_tokens(800, Reasoning::High), 800 + 10240);
    }

    #[test]
    fn inline_thoughts_are_never_spoken() {
        assert_eq!(without_thoughts("<think>hm</think>sad|Hi"), Ok("sad|Hi"));
        assert_eq!(without_thoughts("sad|Hi"), Ok("sad|Hi"));
        assert!(without_thoughts("<think>hm").is_err());
    }

    #[test]
    fn llm_backend_falls_back_to_the_main_llm_fields() {
        let mut settings = Settings::default();
        settings.llm.base_url = "https://api.openai.com/v1".to_owned();
        settings.llm.api_key = "k".to_owned();
        settings.llm.model = "gpt-x".to_owned();

        let backend = LlmTranslationBackend::from_settings(&settings).expect("fallback backend");
        assert_eq!(backend.model(), "gpt-x");

        settings.llm.api_key.clear();
        assert!(LlmTranslationBackend::from_settings(&settings).is_none());

        settings.translator_llm.api_key = "t".to_owned();
        assert!(LlmTranslationBackend::from_settings(&settings).is_some());

        settings.translator_llm.model = "gpt-translator".to_owned();
        let overridden =
            LlmTranslationBackend::from_settings(&settings).expect("override model backend");
        assert_eq!(overridden.model(), "gpt-translator");
    }
}
