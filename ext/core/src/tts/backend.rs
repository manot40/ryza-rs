//! HTTP transport: synthesis requests and `/models` probing.

use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use futures_util::future::BoxFuture;
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};

use crate::diag::{HttpTrace, lean_http_message, log_http_error};

use super::emotion::VoicevoxAdjustment;
use super::providers::{TtsWireStyle, is_local_endpoint, openai_url};
use super::request::{TtsHttpRequest, TtsRequest, TtsResponseKind, auth_headers};
use super::{TtsError, TtsResult};

/// Default HTTP timeout for synthesis requests (legacy uses 180 s).
pub const DEFAULT_TTS_TIMEOUT: Duration = Duration::from_secs(180);

/// Default HTTP timeout for `GET /models` probing.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Audio formats retried, in order, when a provider rejects the requested one.
const FALLBACK_FORMATS: [&str; 3] = ["mp3", "wav", "pcm"];

/// Async TTS transport abstraction so synthesis is testable without network
/// access.
pub trait TtsBackend: Send + Sync {
    /// Synthesizes `request` and returns encoded audio bytes.
    fn synthesize(&self, request: TtsRequest) -> BoxFuture<'_, TtsResult<Vec<u8>>>;
}

/// `reqwest`-backed TTS transport implementing `OpenAI`, Qwen, Fish, and
/// VOICEVOX/AivisSpeech requests.
#[derive(Debug, Clone)]
pub struct HttpTtsBackend {
    http: reqwest::Client,
}

impl TtsBackend for HttpTtsBackend {
    fn synthesize(&self, request: TtsRequest) -> BoxFuture<'_, TtsResult<Vec<u8>>> {
        Box::pin(async move {
            match request {
                TtsRequest::Http(request) => self.send_http(request).await,
                TtsRequest::Voicevox {
                    base_url,
                    speaker,
                    text,
                    adjustment,
                } => {
                    self.send_voicevox(&base_url, &speaker, &text, adjustment)
                        .await
                }
            }
        })
    }
}

impl HttpTtsBackend {
    /// Builds a backend with the default 180 s timeout.
    ///
    /// # Errors
    ///
    /// Returns [`TtsError::Transport`] when the HTTP client cannot be built.
    pub fn new() -> TtsResult<Self> {
        Self::with_timeout(DEFAULT_TTS_TIMEOUT)
    }

    /// Builds a backend with a custom request timeout.
    ///
    /// # Errors
    ///
    /// Returns [`TtsError::Transport`] when the HTTP client cannot be built.
    pub fn with_timeout(timeout: Duration) -> TtsResult<Self> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(30)))
            .build()?;
        Ok(Self { http })
    }

    /// Sends `request`, retrying other audio formats when the provider
    /// rejects the requested one.
    async fn send_http(&self, mut request: TtsHttpRequest) -> TtsResult<Vec<u8>> {
        let mut outcome = self.send_http_once(&request).await;
        if request.response != TtsResponseKind::Binary
            || !outcome.as_ref().is_err_and(is_format_rejection)
        {
            return outcome;
        }
        let rejected = audio_format(&request.body).unwrap_or_default().to_owned();
        for format in FALLBACK_FORMATS {
            if outcome.is_ok() {
                break;
            }
            if format.eq_ignore_ascii_case(&rejected) {
                continue;
            }
            let Some(field) = audio_format_field(&request.body) else {
                break;
            };
            request.body[field] = json!(format);
            outcome = self.send_http_once(&request).await;
        }
        outcome
    }

    async fn send_http_once(&self, request: &TtsHttpRequest) -> TtsResult<Vec<u8>> {
        let TtsHttpRequest {
            url, headers, body, ..
        } = request;
        let trace_headers: Vec<(&str, &str)> = [("content-type", "application/json")]
            .into_iter()
            .chain(headers.iter().map(|(name, value)| (*name, value.as_str())))
            .collect();
        let trace = HttpTrace::start_json("tts", "POST", url, &trace_headers, body);
        let builder = with_headers(self.http.post(url).json(body), headers);
        let reply = Reply::open(builder, trace)
            .await?
            .success_or(|status, raw| {
                let model = body["model"].as_str().unwrap_or("-");
                let format = audio_format(body).unwrap_or("-");
                let context = format!("model={model}, format={format}");
                log_http_error("tts", "POST", url, status, &context, raw);
                lean_http_message(raw)
            })
            .await?;
        match request.response {
            TtsResponseKind::Binary => {
                let is_pcm = reply.content_type.to_ascii_lowercase().contains("pcm")
                    || audio_format(body).is_some_and(|format| format.eq_ignore_ascii_case("pcm"));
                let bytes = reply.audio().await?;
                if is_pcm && !bytes.starts_with(b"RIFF") {
                    // OpenAI-compatible `pcm` output is 24 kHz 16-bit mono signed LE PCM.
                    return Ok(pcm_to_wav(&bytes, 24_000, 1, 16));
                }
                Ok(bytes)
            }
            TtsResponseKind::ChatAudioBase64 => {
                let reply = reply.json().await?;
                let data = text_at(&reply, "/choices/0/message/audio/data").ok_or_else(|| {
                    TtsError::InvalidResponse("missing choices[0].message.audio.data".to_owned())
                })?;
                decode_base64(data)
            }
            TtsResponseKind::QwenAudio => {
                let reply = reply.json().await?;
                if let Some(data) = text_at(&reply, "/output/audio/data") {
                    return decode_base64(data);
                }
                let url = text_at(&reply, "/output/audio/url").ok_or_else(|| {
                    TtsError::InvalidResponse("qwen response contained no audio".to_owned())
                })?;
                self.download(url, headers).await
            }
        }
    }

    /// Downloads the clip a provider answered with a link to.
    async fn download(&self, url: &str, headers: &[(&str, String)]) -> TtsResult<Vec<u8>> {
        let auth: Vec<(&str, &str)> = headers
            .iter()
            .filter(|(name, _)| *name == "Authorization")
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let trace = HttpTrace::start("tts", "GET", url, &auth, None);
        Reply::open(with_headers(self.http.get(url), &auth), trace)
            .await?
            .success_or(|_, _| "audio download failed".to_owned())
            .await?
            .audio()
            .await
    }

    /// Runs the VOICEVOX two-step protocol: `audio_query`, then `synthesis`.
    async fn send_voicevox(
        &self,
        base_url: &str,
        speaker: &str,
        text: &str,
        adjustment: Option<VoicevoxAdjustment>,
    ) -> TtsResult<Vec<u8>> {
        let url = format!("{base_url}audio_query");
        let summary = format!("query: speaker={speaker}, text={text}");
        let trace = HttpTrace::start("voicevox", "POST", &url, &[], Some(&summary));
        let builder = self
            .http
            .post(&url)
            .query(&[("text", text), ("speaker", speaker)]);
        let mut query = Reply::open(builder, trace)
            .await?
            .success_or(|_, raw| format!("voicevox audio_query failed: {raw}"))
            .await?
            .json()
            .await?;
        if let Some(adjustment) = adjustment {
            adjustment.apply_to_json(&mut query);
        }

        let url = format!("{base_url}synthesis");
        let trace = HttpTrace::start_json(
            "voicevox",
            "POST",
            &format!("{url}?speaker={speaker}"),
            &[("content-type", "application/json")],
            &query,
        );
        let builder = self
            .http
            .post(&url)
            .query(&[("speaker", speaker)])
            .json(&query);
        Reply::open(builder, trace)
            .await?
            .success_or(|_, raw| lean_http_message(raw))
            .await?
            .audio()
            .await
    }
}

/// An open response and the trace its body must close.
struct Reply {
    status: StatusCode,
    content_type: String,
    response: reqwest::Response,
    trace: HttpTrace,
}

impl Reply {
    /// Sends `request` and waits for the response headers.
    async fn open(request: RequestBuilder, trace: HttpTrace) -> TtsResult<Self> {
        let response = request
            .send()
            .await
            .inspect_err(|error| trace.finish_error(&error.to_string()))?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        Ok(Self {
            status: response.status(),
            content_type,
            response,
            trace,
        })
    }

    /// Turns a non-success status into [`TtsError::Http`], with a message
    /// built from the status and body.
    async fn success_or(self, message: impl FnOnce(u16, &str) -> String) -> TtsResult<Self> {
        if self.status.is_success() {
            return Ok(self);
        }
        let status = self.status.as_u16();
        // The status alone already explains the failure.
        let raw = self.text().await.unwrap_or_default();
        Err(TtsError::Http {
            status,
            message: message(status, &raw),
        })
    }

    async fn text(self) -> TtsResult<String> {
        let raw = self
            .response
            .text()
            .await
            .inspect_err(|error| self.trace.finish_error(&error.to_string()))?;
        self.trace
            .finish_text(self.status.as_u16(), &self.content_type, &raw);
        Ok(raw)
    }

    async fn json(self) -> TtsResult<Value> {
        serde_json::from_str(&self.text().await?)
            .map_err(|error| TtsError::InvalidResponse(error.to_string()))
    }

    /// Reads the body as audio, rejecting an empty one.
    async fn audio(self) -> TtsResult<Vec<u8>> {
        let bytes = self
            .response
            .bytes()
            .await
            .inspect_err(|error| self.trace.finish_error(&error.to_string()))?;
        self.trace
            .finish_binary(self.status.as_u16(), &self.content_type, bytes.len());
        if bytes.is_empty() {
            return Err(TtsError::InvalidResponse(
                "empty audio response body".to_owned(),
            ));
        }
        Ok(bytes.into())
    }
}

fn with_headers(builder: RequestBuilder, headers: &[(&str, impl AsRef<str>)]) -> RequestBuilder {
    headers.iter().fold(builder, |builder, (name, value)| {
        builder.header(*name, value.as_ref())
    })
}

/// The trimmed, non-empty string at a JSON pointer.
fn text_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Decodes padded base64, tolerating the line breaks some servers insert.
pub(super) fn decode_base64(input: &str) -> TtsResult<Vec<u8>> {
    let compact: String = input.split_ascii_whitespace().collect();
    BASE64_STANDARD
        .decode(compact)
        .map_err(|error| TtsError::InvalidResponse(format!("invalid base64 audio: {error}")))
}

fn audio_format_field(body: &Value) -> Option<&'static str> {
    ["response_format", "format"]
        .into_iter()
        .find(|field| body.get(field).is_some())
}

fn audio_format(body: &Value) -> Option<&str> {
    body.get(audio_format_field(body)?)?.as_str()
}

fn is_format_rejection(error: &TtsError) -> bool {
    let TtsError::Http {
        status: 400 | 422,
        message,
    } = error
    else {
        return false;
    };
    let message = message.to_ascii_lowercase();
    ["format", "wav", "mp3", "pcm", "unsupported"]
        .iter()
        .any(|hint| message.contains(hint))
}

/// Wraps raw little-endian PCM bytes in a minimal WAV header
/// (legacy `pcmToWav`).
#[must_use]
pub fn pcm_to_wav(pcm: &[u8], sample_rate: u32, channels: u16, bit_depth: u16) -> Vec<u8> {
    let bytes_per_sample = u32::from(bit_depth / 8);
    let byte_rate = sample_rate * u32::from(channels) * bytes_per_sample;
    let block_align = channels * (bit_depth / 8);
    let data_size = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_size).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bit_depth.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// One model entry returned by an OpenAI-compatible `/models` endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbedTtsModel {
    /// Model id.
    pub id: String,
    /// `owned_by` reported by the server, if any.
    pub owned_by: Option<String>,
    /// Cached model family (for example `irodori_tts_v5`), if any.
    pub family: Option<String>,
}

/// Result of probing an OpenAI-compatible `/models` endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtsProbeResult {
    /// Listed models.
    pub models: Vec<ProbedTtsModel>,
    /// Detected wire style (`AudioCpp` for `audio.cpp` servers, else `Auto`).
    pub detected_wire_style: TtsWireStyle,
}

/// Parses an OpenAI-compatible `/models` response (`{ data: [...] }` or
/// `{ models: [...] }`). `detected_wire_style` is [`TtsWireStyle::AudioCpp`]
/// when any model has `owned_by == "engine"` or a non-empty `family`, else
/// [`TtsWireStyle::Auto`].
#[must_use]
pub fn parse_openai_tts_models(json: &Value) -> TtsProbeResult {
    let models: Vec<ProbedTtsModel> = ["data", "models"]
        .iter()
        .find_map(|list| json.get(list)?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let text = |pointer| text_at(entry, pointer).map(str::to_owned);
            Some(ProbedTtsModel {
                id: text("/id").or_else(|| text("/name"))?,
                owned_by: text("/owned_by"),
                family: text("/family"),
            })
        })
        .collect();
    let is_audio_cpp = |model: &ProbedTtsModel| {
        model.family.is_some()
            || model
                .owned_by
                .as_deref()
                .is_some_and(|owner| owner.eq_ignore_ascii_case("engine"))
    };
    TtsProbeResult {
        detected_wire_style: if models.iter().any(is_audio_cpp) {
            TtsWireStyle::AudioCpp
        } else {
            TtsWireStyle::Auto
        },
        models,
    }
}

/// Queries `GET {base_url}/models` on an OpenAI-compatible endpoint.
///
/// # Errors
///
/// Returns [`TtsError::InvalidRequest`] for an empty base URL,
/// [`TtsError::MissingApiKey`] when `api_key` is blank and the endpoint is not
/// local, [`TtsError::Transport`] on a request failure, [`TtsError::Http`] on
/// a non-success status, and [`TtsError::InvalidResponse`] when the body is
/// not JSON.
pub async fn probe_openai_tts_models(base_url: &str, api_key: &str) -> TtsResult<TtsProbeResult> {
    let base = base_url.trim();
    if base.is_empty() {
        return Err(TtsError::InvalidRequest(
            "missing base url for openai".to_owned(),
        ));
    }
    if api_key.trim().is_empty() && !is_local_endpoint(base) {
        return Err(TtsError::MissingApiKey("openai".to_owned()));
    }
    let url = openai_url(base, "/models");
    let auth = auth_headers(api_key);
    let headers: Vec<(&str, &str)> = [("Accept", "application/json")]
        .into_iter()
        .chain(auth.iter().map(|(name, value)| (*name, value.as_str())))
        .collect();
    let trace = HttpTrace::start("tts", "GET", &url, &headers, None);
    let client = HttpTtsBackend::with_timeout(DEFAULT_PROBE_TIMEOUT)?.http;
    let body = Reply::open(with_headers(client.get(&url), &headers), trace)
        .await?
        .success_or(|status, raw| {
            log_http_error("tts", "GET", &url, status, "probe models", raw);
            lean_http_message(raw)
        })
        .await?
        .json()
        .await?;
    Ok(parse_openai_tts_models(&body))
}
