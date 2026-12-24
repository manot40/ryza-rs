//! Provider resolution and synthesis request building.

use std::path::Path;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use serde_json::{Map, Value, json};
use shared::AssetStore;

use crate::state::config::TtsConfig;

use super::emotion::{
    EmotionAdaptation, EmotionContext, VoicevoxAdjustment, resolve_emotion_adaptation,
};
use super::profiles::{Continuation, SpeechOptionInput, TtsProfileKey, profile_for};
use super::providers::{
    FISH_LEGACY_DEFAULT_MODEL, FISH_MODERN_DEFAULT_MODEL, FishApiStyle, QwenTtsKind, TtsWireStyle,
    fish_api_root, fish_api_style, fish_language, fish_tts_url, fish_wants_instruction,
    is_local_endpoint, is_openai_audio_endpoint, openai_url, qwen_default_voice, qwen_tts_kind,
    qwen_tts_url, qwen_wants_instructions, resolve_openai_wire_style, tts_lang_type, tts_style_for,
    voice_bank_transcript,
};
use super::voicebank::asset_rel_path;
use super::{TtsError, TtsResult};

/// Provider credentials resolved from [`TtsConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedTts {
    /// Provider id (`openai`, `qwen`, `fish`, `voicevox`, `aivis`).
    pub provider: &'static str,
    /// Base URL.
    pub base_url: String,
    /// API key (empty for local engines).
    pub api_key: String,
    /// Model id (empty for local engines).
    pub model: String,
    /// Voice / speaker id.
    pub voice: String,
    /// Resolved `OpenAI` wire style (`Auto` for non-`OpenAI` providers).
    pub wire_style: TtsWireStyle,
    /// Cached model family from `/models` (empty when unknown).
    pub model_family: String,
}

impl ResolvedTts {
    /// The key selecting this model's profile.
    #[must_use]
    pub fn profile_key(&self) -> TtsProfileKey<'_> {
        TtsProfileKey {
            provider: self.provider,
            model: &self.model,
            model_family: &self.model_family,
            wire_style: self.wire_style,
        }
    }

    /// The model's audio continuation, when this endpoint supports it.
    #[must_use]
    pub fn continuation(&self) -> Option<Continuation> {
        profile_for(&self.profile_key())
            .continuation
            .filter(|continuation| (continuation.available)(self))
    }
}

/// Resolves provider credentials from [`TtsConfig`]; empty and unknown
/// provider ids use the unified `OpenAI`-compatible settings.
#[must_use]
pub fn resolve_tts_config(tts: &TtsConfig) -> ResolvedTts {
    let trimmed = |value: &str| value.trim().to_owned();
    let or_default = |value: &str, default: &str| match value.trim() {
        "" => default.to_owned(),
        value => value.to_owned(),
    };
    match tts.provider.trim().to_ascii_lowercase().as_str() {
        "qwen" => ResolvedTts {
            provider: "qwen",
            base_url: trimmed(&tts.qwen_base_url),
            api_key: trimmed(&tts.qwen_api_key),
            model: or_default(&tts.qwen_model, "qwen3-tts-flash"),
            voice: trimmed(&tts.qwen_voice),
            ..ResolvedTts::default()
        },
        "fish" => ResolvedTts {
            provider: "fish",
            base_url: trimmed(&tts.base_url),
            api_key: trimmed(&tts.api_key),
            model: trimmed(&tts.fish_model),
            voice: trimmed(&tts.fish_voice),
            // Fish models behind an OpenAI-compatible host speak its schema.
            wire_style: if is_openai_audio_endpoint(&tts.base_url) {
                TtsWireStyle::Speech
            } else {
                TtsWireStyle::Auto
            },
            ..ResolvedTts::default()
        },
        "voicevox" => ResolvedTts {
            provider: "voicevox",
            base_url: trimmed(&tts.voicevox_base_url),
            voice: or_default(&tts.voicevox_voice, "0"),
            ..ResolvedTts::default()
        },
        "aivis" => ResolvedTts {
            provider: "aivis",
            base_url: trimmed(&tts.aivis_base_url),
            voice: or_default(&tts.aivis_voice, "0"),
            ..ResolvedTts::default()
        },
        _ => {
            let model = trimmed(&tts.model);
            let model_family = trimmed(&tts.model_family);
            let wire_style = resolve_openai_wire_style(&tts.wire_style, &model_family, &model);
            let default_voice = if wire_style == TtsWireStyle::ChatAudio {
                "Chloe"
            } else {
                ""
            };
            ResolvedTts {
                provider: "openai",
                base_url: trimmed(&tts.base_url),
                api_key: trimmed(&tts.api_key),
                model,
                voice: or_default(&tts.preset_voice, default_voice),
                wire_style,
                model_family,
            }
        }
    }
}

/// How to extract audio bytes from a provider response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsResponseKind {
    /// Raw audio bytes in the response body.
    Binary,
    /// `OpenAI` chat-completions JSON with `choices[0].message.audio.data`.
    ChatAudioBase64,
    /// Qwen multimodal JSON with `output.audio.data` or `output.audio.url`.
    QwenAudio,
}

/// One single-request HTTP TTS call.
#[derive(Debug, Clone, PartialEq)]
pub struct TtsHttpRequest {
    /// Endpoint URL.
    pub url: String,
    /// Auth and provider headers (the JSON body implies `Content-Type`).
    pub headers: Vec<(&'static str, String)>,
    /// JSON request body.
    pub body: Value,
    /// Response extraction mode.
    pub response: TtsResponseKind,
}

/// Provider-agnostic synthesis request.
#[derive(Debug, Clone, PartialEq)]
pub enum TtsRequest {
    /// One POST request with a JSON body (`OpenAI`, Qwen, Fish).
    Http(TtsHttpRequest),
    /// Local VOICEVOX/AivisSpeech two-step `audio_query` + `synthesis`.
    Voicevox {
        /// Engine base URL (with trailing slash).
        base_url: String,
        /// Speaker id.
        speaker: String,
        /// Text to synthesize.
        text: String,
        /// Acoustic adjustment from the emotion strategy.
        adjustment: Option<VoicevoxAdjustment>,
    },
}

/// The beat spoken right before the one being synthesized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContinuationPrefix<'a> {
    /// Its cached audio file.
    pub path: &'a Path,
    /// Its spoken text as sent to the engine, tags included.
    pub text: &'a str,
    /// Its cache digest.
    pub digest: &'a str,
}

/// Resolved synthesis request plus cache-key metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTts {
    /// Provider id (part of the cache key).
    pub provider: &'static str,
    /// Voice/speaker id (part of the cache key).
    pub voice_id: String,
    /// Canonical emotion parameters (part of the cache key).
    pub emotion_params: String,
    /// Spoken text after emotion adaptation (hashed normalized).
    pub spoken_text: String,
    /// The request continues the previous beat's audio.
    pub continued: bool,
    /// Request to send to the backend.
    pub request: TtsRequest,
}

/// Builds the provider-specific synthesis request, emotion adaptation, and
/// cache-key metadata.
///
/// # Errors
///
/// Returns [`TtsError::Disabled`] when `tts.mode` is `off`,
/// [`TtsError::MissingApiKey`] when a cloud provider lacks a key,
/// [`TtsError::InvalidRequest`] for empty text/missing model/reference, and
/// [`TtsError::Asset`] when a clone reference cannot be read.
pub fn prepare_tts_request(
    tts: &TtsConfig,
    text: &str,
    lang: &str,
    mode: &str,
    emotion: Option<&str>,
    assets: Option<&dyn AssetStore>,
) -> TtsResult<PreparedTts> {
    prepare_tts_request_with_prefix(tts, text, lang, mode, emotion, assets, None)
}

/// [`prepare_tts_request`] for a line that continues `prefix`. The prefix is
/// ignored when the engine cannot continue audio or open the file.
///
/// # Errors
///
/// Same as [`prepare_tts_request`].
pub fn prepare_tts_request_with_prefix(
    tts: &TtsConfig,
    text: &str,
    lang: &str,
    mode: &str,
    emotion: Option<&str>,
    assets: Option<&dyn AssetStore>,
    prefix: Option<ContinuationPrefix<'_>>,
) -> TtsResult<PreparedTts> {
    if tts.mode == "off" {
        return Err(TtsError::Disabled);
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(TtsError::InvalidRequest("empty tts text".to_owned()));
    }
    let resolved = resolve_tts_config(tts);
    let builder = RequestBuilder {
        tts,
        resolved: &resolved,
        text,
        lang,
        mode,
        emotion,
        assets,
    };
    let mut prepared = match (resolved.provider, resolved.wire_style) {
        ("voicevox" | "aivis", _) => builder.voicevox(),
        ("qwen", _) => builder.qwen(),
        ("fish", TtsWireStyle::Auto) => builder.fish(),
        (_, TtsWireStyle::ChatAudio) => builder.openai_chat(),
        _ => builder.openai_speech(),
    }?;
    if let Some(prefix) = prefix.filter(|p| p.path.is_absolute() && p.path.is_file())
        && let Some(continuation) = resolved.continuation()
        && let TtsRequest::Http(request) = &mut prepared.request
    {
        (continuation.apply)(&mut request.body, &prefix);
        // The clip depends on what it continues, so its cache key does too.
        // `cont2`: clips keyed `cont` may lack their last words.
        prepared.emotion_params = format!("{}|cont2:{}", prepared.emotion_params, prefix.digest);
        prepared.continued = true;
    }
    Ok(prepared)
}

/// `Authorization` and `api-key` headers; none for a blank key.
pub(super) fn auth_headers(api_key: &str) -> Vec<(&'static str, String)> {
    match api_key.trim() {
        "" => Vec::new(),
        key => vec![
            ("Authorization", format!("Bearer {key}")),
            ("api-key", key.to_owned()),
        ],
    }
}

/// One line's inputs, shared by every provider's request.
struct RequestBuilder<'a> {
    tts: &'a TtsConfig,
    resolved: &'a ResolvedTts,
    text: &'a str,
    lang: &'a str,
    mode: &'a str,
    emotion: Option<&'a str>,
    assets: Option<&'a dyn AssetStore>,
}

impl RequestBuilder<'_> {
    fn voicevox(&self) -> TtsResult<PreparedTts> {
        let ResolvedTts {
            provider,
            base_url,
            voice,
            ..
        } = self.resolved;
        if base_url.is_empty() {
            return Err(TtsError::InvalidRequest(format!(
                "missing base url for {provider}"
            )));
        }
        let adaptation = self.adapt(None);
        let request = TtsRequest::Voicevox {
            base_url: format!("{}/", base_url.trim_end_matches('/')),
            speaker: voice.clone(),
            text: self.text.to_owned(),
            adjustment: adaptation.voicevox,
        };
        Ok(self.prepared(&adaptation, self.text.to_owned(), request))
    }

    fn qwen(&self) -> TtsResult<PreparedTts> {
        self.require_api_key()?;
        let model = &self.resolved.model;
        let speech = qwen_tts_kind(model) == QwenTtsKind::Speech;
        let voice = qwen_default_voice(model, &self.resolved.voice);
        let mut input = json!({ "text": self.text, "voice": voice });
        if speech {
            input["format"] = json!("wav");
            input["sample_rate"] = json!(24_000);
        }
        if !speech || model.to_ascii_lowercase().contains("qwen-audio") {
            input["language_type"] = json!(tts_lang_type(self.lang));
        }
        let mut adaptation = EmotionAdaptation::default();
        if qwen_wants_instructions(model) {
            adaptation = self.adapt(Some(&tts_style_for(self.mode, self.tts)));
            if let Some(instruction) = &adaptation.instruction {
                let field = if speech {
                    "instruction"
                } else {
                    "instructions"
                };
                input[field] = json!(instruction);
            }
        }
        let request = TtsRequest::Http(TtsHttpRequest {
            url: qwen_tts_url(&self.resolved.base_url, model),
            headers: auth_headers(&self.resolved.api_key),
            body: json!({ "model": model, "input": input }),
            response: TtsResponseKind::QwenAudio,
        });
        Ok(PreparedTts {
            voice_id: voice,
            ..self.prepared(&adaptation, self.text.to_owned(), request)
        })
    }

    fn fish(&self) -> TtsResult<PreparedTts> {
        self.require_api_key()?;
        let ResolvedTts {
            base_url,
            api_key,
            model,
            voice,
            ..
        } = self.resolved;
        let api_style = fish_api_style(&fish_api_root(base_url));
        let model = match (model.as_str(), api_style) {
            ("", FishApiStyle::Modern) => FISH_MODERN_DEFAULT_MODEL,
            ("", FishApiStyle::Legacy) => FISH_LEGACY_DEFAULT_MODEL,
            (model, _) => model,
        };
        let style = tts_style_for(self.mode, self.tts);
        let wants_instruction = fish_wants_instruction(model);
        let adaptation = self.adapt(
            (api_style == FishApiStyle::Modern || wants_instruction).then_some(style.as_str()),
        );
        let spoken_text = self.spoken_text(&adaptation);

        let mut headers = auth_headers(api_key);
        let mut body = json!({ "format": "wav", "text": spoken_text });
        match api_style {
            FishApiStyle::Modern => {
                headers.push(("model", model.to_owned()));
                body["model"] = json!(model);
                if !voice.is_empty() {
                    body["reference_id"] = json!(voice);
                }
            }
            FishApiStyle::Legacy => {
                body["modelId"] = json!(model);
                body["voiceId"] = json!(voice);
                body["reference_id"] = json!(voice);
                let language = fish_language(self.lang);
                if !language.is_empty() {
                    body["language"] = json!(language);
                }
                if wants_instruction && let Some(instruction) = &adaptation.instruction {
                    body["instruction"] = json!(instruction);
                }
            }
        }
        for (field, value) in &adaptation.payload {
            body[field] = json!(value);
        }
        let request = TtsRequest::Http(TtsHttpRequest {
            url: fish_tts_url(base_url),
            headers,
            body,
            response: TtsResponseKind::Binary,
        });
        Ok(self.prepared(&adaptation, spoken_text, request))
    }

    fn openai_speech(&self) -> TtsResult<PreparedTts> {
        self.require_openai_model()?;
        let ResolvedTts {
            base_url,
            model,
            voice,
            ..
        } = self.resolved;
        let audio_cpp = self.resolved.wire_style == TtsWireStyle::AudioCpp;
        let cloning = self.tts.mode == "clone";
        let profile = profile_for(&self.resolved.profile_key());
        let style = if profile.include_mode_style {
            tts_style_for(self.mode, self.tts)
        } else {
            self.tts.style_hint.trim().to_owned()
        };
        let adaptation = self.adapt((!style.is_empty()).then_some(style.as_str()));
        let spoken_text = self.spoken_text(&adaptation);

        let format = if audio_cpp || is_local_endpoint(base_url) {
            "wav"
        } else {
            "mp3"
        };
        let mut body = json!({
            "model": model,
            "input": spoken_text,
            "response_format": format,
        });
        if !voice.is_empty() {
            body["voice"] = json!(voice);
        } else if !cloning {
            body["voice"] = json!("default");
        }
        if cloning {
            let data = self.clone_reference()?;
            let transcript = voice_bank_transcript(self.tts.reference.trim());
            if audio_cpp {
                body["voice_ref"] = json!({ "type": "base64", "data": data });
                if !profile.omit_reference_text
                    && let Some(transcript) = transcript
                {
                    body["reference_text"] = json!(transcript);
                }
            } else {
                let audio = json!({
                    "type": "input_audio",
                    "input_audio": { "data": wav_data_url(&data) },
                });
                let text = transcript.map(|text| json!({ "type": "text", "text": text }));
                body["input_references"] = std::iter::once(audio).chain(text).collect();
            }
        }
        if audio_cpp {
            let options: Map<String, Value> = (profile.audio_cpp_options)(&SpeechOptionInput {
                style_hint: &self.tts.style_hint,
                adaptation: &adaptation,
                model,
            });
            if !options.is_empty() {
                body["options"] = Value::Object(options);
            }
        }
        let request = self.openai_request("/audio/speech", body, TtsResponseKind::Binary);
        Ok(self.prepared(&adaptation, spoken_text, request))
    }

    fn openai_chat(&self) -> TtsResult<PreparedTts> {
        self.require_openai_model()?;
        let adaptation = self.adapt(Some(&tts_style_for(self.mode, self.tts)));
        let spoken_text = self.spoken_text(&adaptation);
        let voice = if self.tts.mode == "clone" {
            wav_data_url(&self.clone_reference()?)
        } else {
            self.resolved.voice.clone()
        };
        let body = json!({
            "model": self.resolved.model,
            "messages": [
                {
                    "role": "user",
                    "content": adaptation.instruction.as_deref().unwrap_or_default(),
                },
                { "role": "assistant", "content": spoken_text },
            ],
            "audio": { "format": "wav", "voice": voice },
        });
        let request =
            self.openai_request("/chat/completions", body, TtsResponseKind::ChatAudioBase64);
        Ok(self.prepared(&adaptation, spoken_text, request))
    }

    fn openai_request(&self, endpoint: &str, body: Value, response: TtsResponseKind) -> TtsRequest {
        TtsRequest::Http(TtsHttpRequest {
            url: openai_url(&self.resolved.base_url, endpoint),
            headers: auth_headers(&self.resolved.api_key),
            body,
            response,
        })
    }

    fn adapt(&self, base_instruction: Option<&str>) -> EmotionAdaptation {
        let context = EmotionContext {
            text: self.text,
            emotion: self.emotion,
            mode: Some(self.mode),
            lang: Some(self.lang),
            model: &self.resolved.model,
            provider: self.resolved.provider,
            model_family: &self.resolved.model_family,
            wire_style: self.resolved.wire_style,
        };
        resolve_emotion_adaptation(&context, base_instruction)
    }

    fn spoken_text(&self, adaptation: &EmotionAdaptation) -> String {
        adaptation.text.as_deref().unwrap_or(self.text).to_owned()
    }

    fn prepared(
        &self,
        adaptation: &EmotionAdaptation,
        spoken_text: String,
        request: TtsRequest,
    ) -> PreparedTts {
        PreparedTts {
            provider: self.resolved.provider,
            voice_id: self.resolved.voice.clone(),
            emotion_params: adaptation.cache_params(),
            spoken_text,
            continued: false,
            request,
        }
    }

    fn require_api_key(&self) -> TtsResult<()> {
        if self.resolved.api_key.is_empty() {
            return Err(TtsError::MissingApiKey(self.resolved.provider.to_owned()));
        }
        Ok(())
    }

    /// Requires a model, and a key unless the endpoint is local.
    fn require_openai_model(&self) -> TtsResult<()> {
        if self.resolved.api_key.is_empty() && !is_local_endpoint(&self.resolved.base_url) {
            return Err(TtsError::MissingApiKey("openai".to_owned()));
        }
        if self.resolved.model.is_empty() {
            return Err(TtsError::InvalidRequest("missing tts model".to_owned()));
        }
        Ok(())
    }

    /// Reads the clone reference clip as base64.
    fn clone_reference(&self) -> TtsResult<String> {
        let reference = self.tts.reference.trim();
        if reference.is_empty() {
            return Err(TtsError::InvalidRequest(
                "clone mode requires a reference audio path".to_owned(),
            ));
        }
        let assets = self.assets.ok_or_else(|| {
            TtsError::InvalidRequest("clone mode requires an asset store".to_owned())
        })?;
        let bytes = assets
            .read(asset_rel_path(reference))
            .map_err(|error| TtsError::Asset(error.to_string()))?;
        Ok(BASE64_STANDARD.encode(bytes))
    }
}

fn wav_data_url(base64: &str) -> String {
    format!("data:audio/wav;base64,{base64}")
}
