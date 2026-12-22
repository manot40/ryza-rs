//! Cached speech synthesis for one line.

use std::sync::Arc;

use shared::AssetStore;

use crate::state::config::TtsConfig;

use super::TtsResult;
use super::backend::TtsBackend;
use super::cache::{VoiceCache, VoiceCacheKey};
use super::request::prepare_tts_request;

/// One synthesized line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedClip {
    /// Encoded audio bytes.
    pub audio: Vec<u8>,
    /// SHA-256 disk-cache digest of the clip.
    pub digest: String,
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

    /// Synthesizes `text`, serving it from the disk cache when possible.
    ///
    /// # Errors
    ///
    /// Propagates [`prepare_tts_request`], cache, and backend errors.
    pub async fn synthesize(
        &self,
        tts: &TtsConfig,
        text: &str,
        lang: &str,
        mode: &str,
        emotion: Option<&str>,
    ) -> TtsResult<SynthesizedClip> {
        let prepared = prepare_tts_request(tts, text, lang, mode, emotion, self.assets.as_deref())?;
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
            return Ok(SynthesizedClip { audio, digest });
        }
        let audio = self.backend.synthesize(prepared.request).await?;
        if let Some(cache) = &self.cache {
            cache.put(&key, &audio)?;
        }
        Ok(SynthesizedClip { audio, digest })
    }
}
