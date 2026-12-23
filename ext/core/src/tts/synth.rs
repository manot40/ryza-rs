//! Cached speech synthesis for one line.

use std::sync::Arc;

use shared::AssetStore;

use crate::state::config::TtsConfig;

use super::TtsResult;
use super::backend::TtsBackend;
use super::cache::{VoiceCache, VoiceCacheKey};
use super::request::{
    ContinuationPrefix, PreparedTts, prepare_tts_request_with_prefix, resolve_tts_config,
};

/// One synthesized line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedClip {
    /// Encoded audio bytes.
    pub audio: Vec<u8>,
    /// SHA-256 disk-cache digest of the clip.
    pub digest: String,
    /// The text sent to the engine, tags included.
    pub spoken_text: String,
}

/// Synthesizes lines through a [`TtsBackend`] and an optional disk cache.
#[derive(Clone)]
pub struct SpeechSynth {
    backend: Arc<dyn TtsBackend>,
    cache: Option<Arc<VoiceCache>>,
    assets: Option<Arc<dyn AssetStore>>,
}

impl SpeechSynth {
    /// Creates a synthesizer without a cache or clone references.
    #[must_use]
    pub fn new(backend: Arc<dyn TtsBackend>) -> Self {
        Self {
            backend,
            cache: None,
            assets: None,
        }
    }

    /// Enables the SHA-256 disk cache.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<VoiceCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Supplies an asset store for clone-reference requests.
    #[must_use]
    pub fn with_assets(mut self, assets: Arc<dyn AssetStore>) -> Self {
        self.assets = Some(assets);
        self
    }

    /// The configured disk cache, if any.
    #[must_use]
    pub fn cache(&self) -> Option<&Arc<VoiceCache>> {
        self.cache.as_ref()
    }

    /// Whether the engine configured in `tts` can continue its own audio from
    /// the disk cache, so a reply may be split into beats.
    #[must_use]
    pub fn can_continue(&self, tts: &TtsConfig) -> bool {
        self.cache.is_some() && resolve_tts_config(tts).continuation().is_some()
    }

    /// Synthesizes `text`, serving it from the disk cache when possible.
    ///
    /// # Errors
    ///
    /// Propagates [`prepare_tts_request_with_prefix`], cache, and backend
    /// errors.
    pub async fn synthesize(
        &self,
        tts: &TtsConfig,
        text: &str,
        lang: &str,
        mode: &str,
        emotion: Option<&str>,
    ) -> TtsResult<SynthesizedClip> {
        self.synthesize_with_prefix(tts, text, lang, mode, emotion, None)
            .await
    }

    /// [`Self::synthesize`] for a line that continues `prefix`. When the
    /// engine rejects the continuation, tries once more without it: the
    /// earlier beat is already playing.
    ///
    /// # Errors
    ///
    /// Same as [`Self::synthesize`].
    pub async fn synthesize_with_prefix(
        &self,
        tts: &TtsConfig,
        text: &str,
        lang: &str,
        mode: &str,
        emotion: Option<&str>,
        prefix: Option<ContinuationPrefix<'_>>,
    ) -> TtsResult<SynthesizedClip> {
        let assets = self.assets.as_deref();
        let prepare = |prefix| {
            prepare_tts_request_with_prefix(tts, text, lang, mode, emotion, assets, prefix)
        };
        let prepared = prepare(prefix)?;
        let continued = prepared.continued;
        match self.run(prepared).await {
            Err(error) if continued => {
                crate::diag::log_error(
                    "tts",
                    "audio continuation failed, retrying without it",
                    &error.to_string(),
                );
                self.run(prepare(None)?).await
            }
            result => result,
        }
    }

    async fn run(&self, prepared: PreparedTts) -> TtsResult<SynthesizedClip> {
        let key = VoiceCacheKey::new(
            prepared.provider,
            &prepared.voice_id,
            &prepared.emotion_params,
            &prepared.spoken_text,
        );
        let digest = key.digest_hex();
        if let Some(cache) = &self.cache
            && let Some(audio) = cache.get(&key)?
        {
            return Ok(SynthesizedClip {
                audio,
                digest,
                spoken_text: prepared.spoken_text,
            });
        }
        let audio = self.backend.synthesize(prepared.request).await?;
        if let Some(cache) = &self.cache {
            cache.put(&key, &audio)?;
        }
        Ok(SynthesizedClip {
            audio,
            digest,
            spoken_text: prepared.spoken_text,
        })
    }
}
