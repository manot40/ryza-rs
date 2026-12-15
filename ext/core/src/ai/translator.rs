//! Translation service with a 128-entry LRU cache and timeout fallback.
//!
//! Ported from `legacy/src/lib/api/translator.ts`. The backend call is
//! abstracted behind [`TranslationBackend`], so this module has no
//! dependency on Task 2.2's `reqwest`/LLM client and stays fully
//! unit-testable.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use shared::Emotion;
use thiserror::Error;

/// Default request timeout (20 s, matching the legacy service).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum cached translations.
pub const CACHE_CAPACITY: usize = 128;
/// Translation requests always reserve at least this many output tokens.
pub const MIN_TOKEN_QUOTA: u32 = 400;

/// A boxed, `Send` future used by [`TranslationBackend`].
pub type TranslationFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Translation backend failures.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TranslationError {
    /// The underlying model/HTTP call failed.
    #[error("translation backend error: {0}")]
    Backend(String),
}

/// One translation request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationRequest<'a> {
    /// Ryza's reply text.
    pub text: &'a str,
    /// Language Ryza replied in.
    pub reply_lang: &'a str,
    /// Configured TTS speech language (the translation target).
    pub speech_lang: &'a str,
    /// Emotion of the line, passed to the backend for tone hints.
    pub emotion: Emotion,
}

impl<'a> TranslationRequest<'a> {
    /// Builds a request with a neutral emotion.
    #[must_use]
    pub fn new(text: &'a str, reply_lang: &'a str, speech_lang: &'a str) -> Self {
        Self {
            text,
            reply_lang,
            speech_lang,
            emotion: Emotion::default(),
        }
    }

    /// The effective target language.
    #[must_use]
    pub fn target_lang(&self) -> &'a str {
        self.speech_lang.trim()
    }

    /// Whether translation is required.
    ///
    /// Mirrors the legacy early return: no text, no target, `auto`, or a
    /// reply already in the speech language passes through untouched.
    #[must_use]
    pub fn requires_translation(&self) -> bool {
        let target = self.target_lang();
        let reply = self.reply_lang.trim();
        !self.text.trim().is_empty()
            && !target.is_empty()
            && !target.eq_ignore_ascii_case("auto")
            && !reply.is_empty()
            && !reply.eq_ignore_ascii_case(target)
    }
}

/// Async translation call abstraction.
///
/// Implemented by Task 2.2's LLM client in production and by test doubles
/// in unit tests. The `Send` bound keeps the future usable from a Tokio
/// task; the returned box keeps the trait object-safe for `dyn`.
pub trait TranslationBackend: Send + Sync {
    /// Translates `request`, using at most `max_tokens` output tokens.
    fn translate<'a>(
        &'a self,
        request: &'a TranslationRequest<'a>,
        max_tokens: u32,
    ) -> TranslationFuture<'a, Result<String, TranslationError>>;
}

/// Cache key: trimmed text, target language, and emotion.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TranslationCacheKey {
    /// Trimmed source text.
    pub text: String,
    /// Target language code.
    pub target_lang: String,
    /// Line emotion.
    pub emotion: Emotion,
}

impl TranslationCacheKey {
    /// Builds a normalized key from a request.
    #[must_use]
    pub fn from_request(request: &TranslationRequest<'_>) -> Self {
        Self {
            text: request.text.trim().to_owned(),
            target_lang: request.target_lang().to_owned(),
            emotion: request.emotion.clone(),
        }
    }
}

/// Least-recently-used cache with a fixed capacity.
#[derive(Debug)]
struct LruCache {
    capacity: usize,
    entries: VecDeque<(TranslationCacheKey, String)>,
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

    #[cfg(test)]
    fn contains(&self, key: &TranslationCacheKey) -> bool {
        self.entries.iter().any(|(cached, _)| cached == key)
    }

    fn get(&mut self, key: &TranslationCacheKey) -> Option<&str> {
        let position = self.entries.iter().position(|(cached, _)| cached == key)?;
        let entry = self.entries.remove(position)?;
        self.entries.push_back(entry);
        self.entries.back().map(|(_, value)| value.as_str())
    }

    fn insert(&mut self, key: TranslationCacheKey, value: String) {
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

/// Translates Ryza's replies into the configured speech language.
#[derive(Debug)]
pub struct Translator {
    cache: LruCache,
    max_tokens: u32,
    timeout: Duration,
}

impl Translator {
    /// Creates a translator sized from the main LLM token budget.
    #[must_use]
    pub fn new(llm_max_tokens: u32) -> Self {
        Self {
            cache: LruCache::new(CACHE_CAPACITY),
            max_tokens: llm_max_tokens,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Overrides the request timeout (tests use a short value).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Dynamic output-token quota: `max(400, llm_max_tokens / 2)`.
    #[must_use]
    pub fn token_quota(&self) -> u32 {
        token_quota(self.max_tokens)
    }

    /// Number of cached translations.
    #[must_use]
    pub fn cache_size(&self) -> usize {
        self.cache.len()
    }

    /// Drops every cached translation.
    pub fn clear_cache(&mut self) {
        self.cache.entries.clear();
    }

    /// Translates `request`, falling back to the original text on any
    /// backend error, timeout, or empty result.
    pub async fn translate<B: ?Sized + TranslationBackend>(
        &mut self,
        request: &TranslationRequest<'_>,
        backend: &B,
    ) -> String {
        let original = request.text.to_owned();
        if !request.requires_translation() {
            return original;
        }

        let key = TranslationCacheKey::from_request(request);
        if let Some(cached) = self.cache.get(&key) {
            return cached.to_owned();
        }

        let quota = self.token_quota();
        let translated =
            match tokio::time::timeout(self.timeout, backend.translate(request, quota)).await {
                Ok(Ok(text)) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        return original;
                    }
                    trimmed.replace('\n', " ")
                }
                Ok(Err(_)) | Err(_) => return original,
            };

        self.cache.insert(key, translated.clone());
        translated
    }
}

/// Dynamic output-token quota: `max(400, llm_max_tokens / 2)`.
#[must_use]
pub fn token_quota(llm_max_tokens: u32) -> u32 {
    (llm_max_tokens / 2).max(MIN_TOKEN_QUOTA)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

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

    fn request<'a>(text: &'a str, reply: &'a str, speech: &'a str) -> TranslationRequest<'a> {
        TranslationRequest::new(text, reply, speech)
    }

    #[test]
    fn token_quota_is_half_with_400_floor() {
        assert_eq!(token_quota(600), 400);
        assert_eq!(token_quota(100), 400);
        assert_eq!(token_quota(4_000), 2_000);
        assert_eq!(Translator::new(1_200).token_quota(), 600);
    }

    #[test]
    fn key_is_trimmed_text_target_and_emotion() {
        let mut req = request("  hello  ", "ja", "en");
        req.emotion = Emotion::parse("happy");
        let key = TranslationCacheKey::from_request(&req);
        assert_eq!(key.text, "hello");
        assert_eq!(key.target_lang, "en");
        assert_eq!(key.emotion.as_str(), "happy");
    }

    #[test]
    fn lru_cache_hits_move_the_entry_to_the_front() {
        let mut cache = LruCache::new(2);
        let key_a = TranslationCacheKey {
            text: "a".to_owned(),
            target_lang: "en".to_owned(),
            emotion: Emotion::default(),
        };
        let key_b = TranslationCacheKey {
            text: "b".to_owned(),
            target_lang: "en".to_owned(),
            emotion: Emotion::default(),
        };
        let key_c = TranslationCacheKey {
            text: "c".to_owned(),
            target_lang: "en".to_owned(),
            emotion: Emotion::default(),
        };
        cache.insert(key_a.clone(), "A".to_owned());
        cache.insert(key_b.clone(), "B".to_owned());
        assert_eq!(cache.get(&key_a), Some("A"));
        cache.insert(key_c.clone(), "C".to_owned());

        assert!(cache.contains(&key_a), "recently used entry must survive");
        assert!(
            !cache.contains(&key_b),
            "least recently used entry is evicted"
        );
        assert!(cache.contains(&key_c));
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn lru_cache_evicts_at_128_entries() {
        let mut cache = LruCache::new(CACHE_CAPACITY);
        let key = |index: usize| TranslationCacheKey {
            text: format!("text {index}"),
            target_lang: "en".to_owned(),
            emotion: Emotion::default(),
        };
        for index in 0..CACHE_CAPACITY {
            cache.insert(key(index), format!("value {index}"));
        }
        assert_eq!(cache.len(), CACHE_CAPACITY);
        assert_eq!(cache.get(&key(0)), Some("value 0"));
        cache.insert(key(CACHE_CAPACITY), "overflow".to_owned());

        assert_eq!(cache.len(), CACHE_CAPACITY);
        assert!(cache.contains(&key(0)));
        assert!(!cache.contains(&key(1)));
        assert!(cache.contains(&key(CACHE_CAPACITY)));
    }

    #[tokio::test]
    async fn same_language_passes_through_without_a_backend_call() {
        let backend = CountingBackend::new("translated");
        let mut translator = Translator::new(600);
        let text = translator
            .translate(&request("こんにちは", "ja", "ja"), &backend)
            .await;
        assert_eq!(text, "こんにちは");
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(translator.cache_size(), 0);
    }

    #[tokio::test]
    async fn auto_target_and_empty_text_pass_through() {
        let backend = CountingBackend::new("translated");
        let mut translator = Translator::new(600);
        assert_eq!(
            translator
                .translate(&request("hello", "ja", "auto"), &backend)
                .await,
            "hello"
        );
        assert_eq!(
            translator
                .translate(&request("  ", "ja", "en"), &backend)
                .await,
            "  "
        );
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cache_hit_avoids_a_second_backend_call() {
        let backend = CountingBackend::new("Hello there");
        let mut translator = Translator::new(600);
        let single = TranslationRequest::new("こんにちは", "ja", "en");

        assert_eq!(translator.translate(&single, &backend).await, "Hello there");
        assert_eq!(translator.translate(&single, &backend).await, "Hello there");
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        assert_eq!(translator.cache_size(), 1);
    }

    #[tokio::test]
    async fn timeout_falls_back_to_original_text() {
        let backend = CountingBackend {
            calls: Arc::new(AtomicUsize::new(0)),
            delay: Duration::from_millis(500),
            result: Ok("late"),
        };
        let mut translator = Translator::new(600).with_timeout(Duration::from_millis(20));
        let text = translator
            .translate(&request("こんにちは", "ja", "en"), &backend)
            .await;
        assert_eq!(text, "こんにちは");
        assert_eq!(translator.cache_size(), 0);
    }

    #[tokio::test]
    async fn backend_error_falls_back_to_original_text() {
        let backend = CountingBackend {
            calls: Arc::new(AtomicUsize::new(0)),
            delay: Duration::ZERO,
            result: Err(()),
        };
        let mut translator = Translator::new(600);
        let text = translator
            .translate(&request("こんにちは", "ja", "en"), &backend)
            .await;
        assert_eq!(text, "こんにちは");
        assert_eq!(translator.cache_size(), 0);
    }

    #[tokio::test]
    async fn empty_backend_output_falls_back_to_original_text() {
        let backend = CountingBackend::new("   ");
        let mut translator = Translator::new(600);
        let text = translator
            .translate(&request("こんにちは", "ja", "en"), &backend)
            .await;
        assert_eq!(text, "こんにちは");
        assert_eq!(translator.cache_size(), 0);
    }

    #[tokio::test]
    async fn newlines_are_collapsed_and_clear_cache_empties_lru() {
        let backend = CountingBackend::new("Hello\nthere");
        let mut translator = Translator::new(600);
        let text = translator
            .translate(&request("こんにちは", "ja", "en"), &backend)
            .await;
        assert_eq!(text, "Hello there");
        assert_eq!(translator.cache_size(), 1);
        translator.clear_cache();
        assert_eq!(translator.cache_size(), 0);
    }
}
