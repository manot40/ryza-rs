//! Multi-provider streaming LLM client and the NSH `RyzaAi` module.
//!
//! Ports the transport half of `legacy/src/lib/api/{llm,streaming,http}.ts`
//! to a native `reqwest` client: OpenAI-compatible SSE, Anthropic SSE,
//! Gemini `streamGenerateContent` SSE, and Ollama NDJSON all funnel into
//! [`crate::ai::parsers::StreamParser`], so TSX receives the
//! same incremental events (`ThinkingDelta`, `FirstLineTags`, `TextDelta`,
//! `SentenceReady`, `StateDelta`) the legacy AI SDK pipeline produced.
//! When a provider rejects streaming (HTTP 400/405/422) or answers with
//! plain `application/json`, the client automatically retries as a
//! non-streaming completion (legacy `streaming.ts` fallback), feeding the
//! full text through the parser in one push.
//!
//! # Threading model
//!
//! `Callback<T>` is engine-thread only (`!Send`), so streaming runs on a
//! dedicated multi-thread Tokio runtime ([`shared_runtime`]) and events
//! cross to TSX through two `tokio::sync::mpsc` hops:
//! `stream_turn` → local channel → subscriber fan-out → per-subscriber
//! channel → an `nsh_core::prelude::spawn` task on the engine thread that
//! calls `Callback::post`. `on_stream`'s [`Stop`] unregisters the
//! subscriber, which closes its channel and ends the engine task.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::state::world::WorldData;

use super::parsers::{StreamEvent, StreamParser};
use super::providers::ProviderKind;

/// Default whole-request timeout (connect + send + body read), matching
/// the legacy transport defaults in `legacy/src/lib/api/http.ts`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Sampling temperature used when a request leaves it at `0`.
pub const DEFAULT_TEMPERATURE: f64 = 0.9;

/// Output-token budget used when a request leaves it at `0`.
pub const DEFAULT_MAX_TOKENS: u32 = 400;

/// Capacity of the per-turn and per-subscriber event channels.
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// Streaming-rejection statuses that trigger the non-streaming fallback
/// (legacy `streaming.ts`: dispatch failure falls back to `chat()`).
const STREAM_FALLBACK_STATUSES: [u16; 3] = [400, 405, 422];

/// Failures of the streaming LLM client.
#[derive(Debug, Error, PartialEq)]
pub enum LlmError {
    /// The turn was cancelled through its [`CancellationToken`].
    #[error("cancelled")]
    Cancelled,
    /// The provider answered with a non-success HTTP status.
    #[error("http error {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Provider error message (or a body snippet).
        message: String,
    },
    /// Transport failure (DNS, connect, TLS, timeout, broken body).
    #[error("transport error: {0}")]
    Transport(String),
    /// The completion body did not match the provider's wire shape.
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    /// The request itself is malformed (unknown provider id, bad JSON).
    #[error("invalid request: {0}")]
    InvalidRequest(String),
}

/// One prior conversation message (`user` or `assistant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Message role (`user` or `assistant`).
    pub role: String,
    /// Message text.
    pub content: String,
}

impl ChatMessage {
    /// Builds a message from borrowed pieces.
    #[must_use]
    pub fn new(role: &str, content: &str) -> Self {
        Self {
            role: role.to_owned(),
            content: content.to_owned(),
        }
    }
}

/// One streaming chat turn, provider-agnostic.
///
/// `temperature`/`max_tokens` use `0` for "provider default" (see
/// [`ChatRequest::effective_temperature`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// Unique id for this turn (reported on every event; `abort_turn` key).
    pub turn_id: String,
    /// Wire-protocol family.
    pub kind: ProviderKind,
    /// Base URL (empty = provider default from [`ProviderKind::endpoint_url`]).
    pub base_url: String,
    /// API key (empty for local providers such as Ollama).
    pub api_key: String,
    /// Model id.
    pub model: String,
    /// Compiled system prompt (empty = no system message).
    pub system_prompt: String,
    /// Prior history, oldest first.
    pub history: Vec<ChatMessage>,
    /// Latest user message.
    pub user_text: String,
    /// Sampling temperature (`0` = [`DEFAULT_TEMPERATURE`]).
    pub temperature: f64,
    /// Max output tokens (`0` = [`DEFAULT_MAX_TOKENS`]).
    pub max_tokens: u32,
    /// Ask the provider not to think before answering (Ollama `think: false`);
    /// ignored by providers without a switch.
    pub disable_reasoning: bool,
}

impl ChatRequest {
    /// Temperature after applying the default.
    #[must_use]
    pub fn effective_temperature(&self) -> f64 {
        if self.temperature > 0.0 {
            self.temperature
        } else {
            DEFAULT_TEMPERATURE
        }
    }

    /// Output-token budget after applying the default.
    #[must_use]
    pub fn effective_max_tokens(&self) -> u32 {
        if self.max_tokens > 0 {
            self.max_tokens
        } else {
            DEFAULT_MAX_TOKENS
        }
    }
}

/// Resolves a settings-style provider id to a [`ProviderKind`], falling
/// back to URL/model detection for empty or unknown ids.
///
/// # Errors
///
/// Returns [`LlmError::InvalidRequest`] for a non-empty unknown id.
pub fn provider_kind_from_id(
    id: &str,
    base_url: &str,
    model: &str,
) -> Result<ProviderKind, LlmError> {
    match id.trim().to_ascii_lowercase().as_str() {
        "" => Ok(ProviderKind::detect(base_url, model)),
        "openai-compatible" | "openai" => Ok(ProviderKind::OpenAiCompatible),
        "anthropic" => Ok(ProviderKind::Anthropic),
        "gemini" => Ok(ProviderKind::Gemini),
        "ollama" => Ok(ProviderKind::Ollama),
        other => Err(LlmError::InvalidRequest(format!(
            "unknown provider id: {other}"
        ))),
    }
}

/// One event delivered to TSX subscribers.
///
/// A flat struct (not an enum) because NSH's `#[derive(JsObject)]` applies
/// to structs; `kind` discriminates: `thinking`, `tags`, `text`,
/// `sentence`, `state`, `done`, `error`, `cancelled`. Payload fields are
/// `null` unless the kind carries them.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct JsStreamEvent {
    /// Event discriminator (see the struct docs).
    pub kind: String,
    /// Id of the turn that produced this event.
    pub turn_id: String,
    /// Thinking chunk, dialogue chunk, or sentence text.
    pub text: Option<String>,
    /// Emotion tag (`tags` and `sentence` events).
    pub emotion: Option<String>,
    /// Attitude tag (`tags` events).
    pub attitude: Option<String>,
    /// Zero-based sentence index (`sentence` events).
    pub sentence_index: Option<u32>,
    /// Serialized `<state>` JSON delta (`state` events).
    pub state_json: Option<String>,
    /// Failure message (`error` and `cancelled` events).
    pub error: Option<String>,
}

impl JsStreamEvent {
    /// Builds a bare event of `kind` for `turn_id`.
    fn bare(kind: &str, turn_id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            turn_id: turn_id.to_owned(),
            ..Self::default()
        }
    }

    /// Projects one [`StreamEvent`] into its TS-facing shape by
    /// moving owned fields instead of cloning on the per-token path.
    fn from_stream_event(turn_id: &str, event: StreamEvent) -> Self {
        match event {
            StreamEvent::ThinkingDelta(text) => {
                let mut out = Self::bare("thinking", turn_id);
                out.text = Some(text);
                out
            }
            StreamEvent::FirstLineTags { emotion, attitude } => {
                let mut out = Self::bare("tags", turn_id);
                out.emotion = Some(emotion.to_string());
                out.attitude = Some(attitude.to_string());
                out
            }
            StreamEvent::TextDelta(text) => {
                let mut out = Self::bare("text", turn_id);
                out.text = Some(text);
                out
            }
            StreamEvent::SentenceReady {
                index,
                text,
                emotion,
            } => {
                let mut out = Self::bare("sentence", turn_id);
                out.text = Some(text);
                out.emotion = Some(emotion.to_string());
                out.sentence_index = Some(index);
                out
            }
            StreamEvent::StateDelta(delta) => {
                let mut out = Self::bare("state", turn_id);
                out.state_json = Some(delta.to_json_value().to_string());
                out
            }
        }
    }
}

/// Chat-turn parameters as passed from TSX.
///
/// The caller compiles `system_prompt` via
/// [`crate::ai::prompt::compile_system_prompt`] and packs `history_json`;
/// this struct is the transport boundary only.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct JsChatRequest {
    /// Unique turn id (`abort_turn` key; empty turns are rejected).
    pub turn_id: String,
    /// Provider id: `openai-compatible`, `anthropic`, `gemini`, `ollama`
    /// (empty = detect from `base_url`/`model`).
    pub provider: String,
    /// Base URL (empty = provider default).
    pub base_url: String,
    /// API key (empty for local providers).
    pub api_key: String,
    /// Model id.
    pub model: String,
    /// Compiled system prompt (empty = no system message).
    pub system_prompt: String,
    /// Latest user message.
    pub user_text: String,
    /// Prior history as a JSON array string:
    /// `[{"role":"user","content":"..."}]` (empty = no history).
    pub history_json: String,
    /// Sampling temperature (`0` = provider default `0.9`).
    pub temperature: f64,
    /// Max output tokens (`0` = default `400`).
    pub max_tokens: u32,
}

impl JsChatRequest {
    /// Parses the TS-facing request into a transport [`ChatRequest`].
    ///
    /// # Errors
    ///
    /// Returns [`LlmError::InvalidRequest`] for an unknown provider id or
    /// malformed `history_json`.
    pub fn to_chat_request(&self) -> Result<ChatRequest, LlmError> {
        let history: Vec<ChatMessage> = if self.history_json.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(self.history_json.trim()).map_err(|error| {
                LlmError::InvalidRequest(format!("history_json is not valid JSON: {error}"))
            })?
        };
        Ok(ChatRequest {
            turn_id: self.turn_id.trim().to_owned(),
            kind: provider_kind_from_id(&self.provider, &self.base_url, &self.model)?,
            base_url: self.base_url.trim().to_owned(),
            api_key: self.api_key.trim().to_owned(),
            model: self.model.trim().to_owned(),
            system_prompt: self.system_prompt.clone(),
            history,
            user_text: self.user_text.clone(),
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            disable_reasoning: false,
        })
    }
}

/// Shared multi-provider streaming client (one `reqwest::Client`).
#[derive(Debug, Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    timeout: Duration,
}

impl LlmClient {
    /// Creates a client with the given whole-request timeout (rustls TLS,
    /// HTTP/2 + HTTP/1.1).
    ///
    /// # Errors
    ///
    /// Returns [`LlmError::Transport`] when the TLS backend cannot be
    /// initialized.
    pub fn new(timeout: Duration) -> Result<Self, LlmError> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(30)))
            .build()
            .map_err(|error| LlmError::Transport(error.to_string()))?;
        Ok(Self { http, timeout })
    }

    /// Wraps an existing `reqwest::Client` (tests, custom TLS config).
    #[must_use]
    pub fn with_http_client(http: reqwest::Client, timeout: Duration) -> Self {
        Self { http, timeout }
    }

    /// The configured whole-request timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Runs one streaming turn, forwarding projected [`JsStreamEvent`]s
    /// to `tx` as they are parsed.
    ///
    /// Falls back to a non-streaming completion when the provider rejects
    /// streaming (HTTP 400/405/422) or answers `application/json`.
    /// `world`/`sailed` feed the parser's structural validation when a
    /// world hierarchy is loaded.
    ///
    /// # Errors
    ///
    /// Returns [`LlmError::Cancelled`] when `cancel` fires mid-turn,
    /// [`LlmError::Http`] for provider rejections, and
    /// [`LlmError::Transport`]/[`LlmError::InvalidResponse`] for wire
    /// failures. An `error`/`cancelled`/`done` terminal event is sent on
    /// `tx` in every outcome.
    pub async fn stream_turn(
        &self,
        request: &ChatRequest,
        world: Option<&WorldData>,
        sailed: bool,
        cancel: &CancellationToken,
        tx: &mpsc::Sender<JsStreamEvent>,
    ) -> Result<(), LlmError> {
        if cancel.is_cancelled() {
            send_simple(tx, "cancelled", &request.turn_id, "cancelled").await;
            return Err(LlmError::Cancelled);
        }
        let mut parser = StreamParser::new();
        let mut think_open = false;
        let outcome = self
            .run_turn(
                request,
                &mut parser,
                &mut think_open,
                world,
                sailed,
                cancel,
                tx,
            )
            .await;
        match outcome {
            Ok(()) => {
                if think_open {
                    feed_text(
                        &mut parser,
                        tx,
                        &request.turn_id,
                        CLOSE_THINK,
                        world,
                        sailed,
                    )
                    .await;
                }
                let events = parser.finish_with_world(world, sailed);
                send_events(tx, &request.turn_id, events).await;
                send_simple(tx, "done", &request.turn_id, "").await;
                Ok(())
            }
            Err(LlmError::Cancelled) => {
                send_simple(tx, "cancelled", &request.turn_id, "cancelled").await;
                Err(LlmError::Cancelled)
            }
            Err(error) => {
                send_simple(tx, "error", &request.turn_id, &error.to_string()).await;
                Err(error)
            }
        }
    }

    /// Runs a non-streaming completion and returns the full reply text.
    ///
    /// # Errors
    ///
    /// Propagates the same [`LlmError`] variants as
    /// [`LlmClient::stream_turn`].
    pub async fn chat_once(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
    ) -> Result<String, LlmError> {
        let url = request_url(request.kind, &request.base_url, &request.model, false);
        let body = build_body(request, false);
        let (response, trace) = self
            .send_json(&url, request, &body, cancel, "application/json")
            .await?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned)
            .unwrap_or_default();
        let text = match read_body_text(response, cancel).await {
            Ok(text) => text,
            Err(LlmError::Cancelled) => {
                trace.finish_cancelled();
                return Err(LlmError::Cancelled);
            }
            Err(error) => {
                trace.finish_error(&error.to_string());
                return Err(error);
            }
        };
        trace.finish_text(status.as_u16(), &content_type, &text);
        if !status.is_success() {
            let ctx = format!("model={}", request.model);
            crate::diag::log_http_error("llm", "POST", &url, status.as_u16(), &ctx, &text);
            return Err(http_error(status.as_u16(), &text));
        }
        extract_non_stream_text(request.kind, &text)
    }

    /// Executes the streaming request (or its fallback) into `parser`.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal turn helper threading parser, world, cancellation, and channel"
    )]
    async fn run_turn(
        &self,
        request: &ChatRequest,
        parser: &mut StreamParser,
        think_open: &mut bool,
        world: Option<&WorldData>,
        sailed: bool,
        cancel: &CancellationToken,
        tx: &mpsc::Sender<JsStreamEvent>,
    ) -> Result<(), LlmError> {
        let url = request_url(request.kind, &request.base_url, &request.model, true);
        let body = build_body(request, true);
        let accept = if request.kind == ProviderKind::Ollama {
            "application/x-ndjson"
        } else {
            "text/event-stream"
        };
        let (response, trace) = self.send_json(&url, request, &body, cancel, accept).await?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned)
            .unwrap_or_default();
        if STREAM_FALLBACK_STATUSES.contains(&status.as_u16()) {
            trace.finish_text(status.as_u16(), &content_type, "<fallback to non-stream>");
            // Streaming rejected: retry as a plain completion (legacy
            // `streamChat` → `chat()` fallback).
            let text = self.chat_once(request, cancel).await?;
            feed_text(parser, tx, &request.turn_id, &text, world, sailed).await;
            return Ok(());
        }
        if !status.is_success() {
            let text = read_body_text(response, cancel).await?;
            trace.finish_text(status.as_u16(), &content_type, &text);
            let ctx = format!("model={}, stream=true", request.model);
            crate::diag::log_http_error("llm", "POST", &url, status.as_u16(), &ctx, &text);
            return Err(http_error(status.as_u16(), &text));
        }
        if request.kind != ProviderKind::Ollama && content_type.contains("application/json") {
            // The endpoint ignored `stream: true` (or Gemini returned a
            // non-SSE JSON array stream): extract all text from the JSON body.
            let text = read_body_text(response, cancel).await?;
            trace.finish_text(status.as_u16(), &content_type, &text);
            let reply = extract_non_stream_text(request.kind, &text)?;
            feed_text(parser, tx, &request.turn_id, &reply, world, sailed).await;
            return Ok(());
        }
        trace.finish_stream_open(status.as_u16(), &content_type);
        let received_any = match self
            .consume_stream(
                response, request, parser, think_open, world, sailed, cancel, tx, &trace,
            )
            .await
        {
            Ok(any) => any,
            Err(LlmError::Cancelled) => {
                trace.finish_cancelled();
                return Err(LlmError::Cancelled);
            }
            Err(error) => {
                trace.finish_error(&error.to_string());
                return Err(error);
            }
        };
        if !received_any {
            // 200 stream yielded no parsable chunks (legacy `streaming.ts`
            // `if (!fullText) return chat(...)` fallback parity).
            let text = self.chat_once(request, cancel).await?;
            feed_text(parser, tx, &request.turn_id, &text, world, sailed).await;
        }
        Ok(())
    }

    /// Pumps a streaming response body line-by-line into the parser,
    /// returning `true` if at least one text or thinking chunk was emitted.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal streaming loop threading parser, world, cancellation, and channel"
    )]
    async fn consume_stream(
        &self,
        response: reqwest::Response,
        request: &ChatRequest,
        parser: &mut StreamParser,
        think_open: &mut bool,
        world: Option<&WorldData>,
        sailed: bool,
        cancel: &CancellationToken,
        tx: &mpsc::Sender<JsStreamEvent>,
        trace: &crate::diag::HttpTrace,
    ) -> Result<bool, LlmError> {
        let mut stream = response.bytes_stream();
        let mut pending: Vec<u8> = Vec::new();
        let mut event_name = String::new();
        let mut received_any = false;
        let mut total_bytes: usize = 0;
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                next = stream.next() => next,
            };
            let Some(chunk) = chunk else {
                break;
            };
            let bytes = chunk.map_err(|error| transport_error(&error))?;
            total_bytes += bytes.len();
            pending.extend_from_slice(&bytes);
            let mut start = 0;
            for index in 0..pending.len() {
                if pending[index] == b'\n' {
                    let line = String::from_utf8_lossy(&pending[start..index]).into_owned();
                    start = index + 1;
                    match process_line(
                        request.kind,
                        &request.turn_id,
                        &line,
                        &mut event_name,
                        parser,
                        think_open,
                        world,
                        sailed,
                        tx,
                    )
                    .await?
                    {
                        LineOutcome::Continue => {}
                        LineOutcome::Emitted => received_any = true,
                        LineOutcome::EmittedAndDone => {
                            trace.finish_stream_done(total_bytes);
                            return Ok(true);
                        }
                        LineOutcome::Done => {
                            trace.finish_stream_done(total_bytes);
                            return Ok(received_any);
                        }
                    }
                }
            }
            pending.drain(..start);
        }
        if !pending.is_empty() {
            let line = String::from_utf8_lossy(&pending).into_owned();
            match process_line(
                request.kind,
                &request.turn_id,
                &line,
                &mut event_name,
                parser,
                think_open,
                world,
                sailed,
                tx,
            )
            .await?
            {
                LineOutcome::Emitted | LineOutcome::EmittedAndDone => received_any = true,
                LineOutcome::Continue | LineOutcome::Done => {}
            }
        }
        trace.finish_stream_done(total_bytes);
        Ok(received_any)
    }

    /// Sends one JSON POST with the provider's auth headers.
    async fn send_json(
        &self,
        url: &str,
        request: &ChatRequest,
        body: &Value,
        cancel: &CancellationToken,
        accept: &str,
    ) -> Result<(reqwest::Response, crate::diag::HttpTrace), LlmError> {
        let auth_headers = request.kind.auth_headers(&request.api_key);
        let mut trace_headers: Vec<(&str, &str)> = Vec::with_capacity(auth_headers.len() + 2);
        trace_headers.push(("accept", accept));
        trace_headers.push(("content-type", "application/json"));
        for (name, value) in &auth_headers {
            trace_headers.push((name, value.as_str()));
        }
        let trace = crate::diag::HttpTrace::start_json("llm", "POST", url, &trace_headers, body);
        let mut builder = self
            .http
            .post(url)
            .header(reqwest::header::ACCEPT, accept)
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        for (name, value) in auth_headers {
            builder = builder.header(name, value);
        }
        let pending = builder.json(body).send();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                trace.finish_cancelled();
                Err(LlmError::Cancelled)
            }
            result = pending => match result {
                Ok(response) => Ok((response, trace)),
                Err(error) => {
                    let mapped = transport_error(&error);
                    trace.finish_error(&mapped.to_string());
                    Err(mapped)
                }
            },
        }
    }
}

/// Closing tag used to end a synthetic `<think>` span (see
/// [`feed_chunk`]).
const CLOSE_THINK: &str = "</think>";

/// One extracted text fragment from a provider payload.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StreamChunk {
    /// Visible dialogue text.
    Text(String),
    /// Reasoning text from a structured field (wrapped in synthetic
    /// `<think>` tags for the parser).
    Thinking(String),
}

/// What one raw wire line produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineOutcome {
    /// Keep reading (no text chunk emitted on this line).
    Continue,
    /// Emitted a text/thinking chunk; keep reading.
    Emitted,
    /// Emitted a text/thinking chunk and provider signalled completion.
    EmittedAndDone,
    /// Provider signalled completion (`[DONE]`, Ollama `done: true`).
    Done,
}

/// Feeds raw reply text through the parser and forwards the events.
async fn feed_text(
    parser: &mut StreamParser,
    tx: &mpsc::Sender<JsStreamEvent>,
    turn_id: &str,
    text: &str,
    world: Option<&WorldData>,
    sailed: bool,
) {
    if text.is_empty() {
        return;
    }
    let events = parser.push_with_world(text, world, sailed);
    send_events(tx, turn_id, events).await;
}

/// Feeds one extracted chunk, wrapping structured reasoning in synthetic
/// `<think>` tags (legacy `extractReasoningMiddleware` parity).
async fn feed_chunk(
    parser: &mut StreamParser,
    tx: &mpsc::Sender<JsStreamEvent>,
    turn_id: &str,
    chunk: &StreamChunk,
    think_open: &mut bool,
    world: Option<&WorldData>,
    sailed: bool,
) {
    match chunk {
        StreamChunk::Thinking(text) => {
            if !*think_open {
                feed_text(parser, tx, turn_id, "<think>", world, sailed).await;
                *think_open = true;
            }
            feed_text(parser, tx, turn_id, text, world, sailed).await;
        }
        StreamChunk::Text(text) => {
            if *think_open {
                feed_text(parser, tx, turn_id, CLOSE_THINK, world, sailed).await;
                *think_open = false;
            }
            feed_text(parser, tx, turn_id, text, world, sailed).await;
        }
    }
}

/// Sends parser events to `tx` projected as [`JsStreamEvent`]s without
/// cloning per-token strings.
async fn send_events(tx: &mpsc::Sender<JsStreamEvent>, turn_id: &str, events: Vec<StreamEvent>) {
    for event in events {
        let _ = tx
            .send(JsStreamEvent::from_stream_event(turn_id, event))
            .await;
    }
}

/// Sends a bare terminal event (`done`/`error`/`cancelled`).
async fn send_simple(tx: &mpsc::Sender<JsStreamEvent>, kind: &str, turn_id: &str, error: &str) {
    let mut event = JsStreamEvent::bare(kind, turn_id);
    if !error.is_empty() {
        event.error = Some(error.to_owned());
    }
    let _ = tx.send(event).await;
}

/// Processes one raw wire line (SSE framing or Ollama NDJSON).
#[expect(
    clippy::too_many_arguments,
    reason = "internal line parser threading provider, event name, parser, and channel"
)]
async fn process_line(
    kind: ProviderKind,
    turn_id: &str,
    line: &str,
    event_name: &mut String,
    parser: &mut StreamParser,
    think_open: &mut bool,
    world: Option<&WorldData>,
    sailed: bool,
    tx: &mpsc::Sender<JsStreamEvent>,
) -> Result<LineOutcome, LlmError> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() {
        event_name.clear();
        return Ok(LineOutcome::Continue);
    }
    if kind == ProviderKind::Ollama {
        return match extract_stream_chunk(kind, "", line)? {
            ExtractOutcome::Chunk(chunk) => {
                feed_chunk(parser, tx, turn_id, &chunk, think_open, world, sailed).await;
                Ok(LineOutcome::Emitted)
            }
            ExtractOutcome::ChunkAndDone(chunk) => {
                feed_chunk(parser, tx, turn_id, &chunk, think_open, world, sailed).await;
                Ok(LineOutcome::EmittedAndDone)
            }
            ExtractOutcome::Done => Ok(LineOutcome::Done),
            ExtractOutcome::None => Ok(LineOutcome::Continue),
        };
    }
    if let Some(value) = line.strip_prefix("event:") {
        event_name.clear();
        event_name.push_str(value.trim());
        return Ok(LineOutcome::Continue);
    }
    if let Some(payload) = line.strip_prefix("data:") {
        let payload = payload.trim();
        if payload == "[DONE]" {
            return Ok(LineOutcome::Done);
        }
        return match extract_stream_chunk(kind, event_name, payload)? {
            ExtractOutcome::Chunk(chunk) => {
                feed_chunk(parser, tx, turn_id, &chunk, think_open, world, sailed).await;
                Ok(LineOutcome::Emitted)
            }
            ExtractOutcome::ChunkAndDone(chunk) => {
                feed_chunk(parser, tx, turn_id, &chunk, think_open, world, sailed).await;
                Ok(LineOutcome::EmittedAndDone)
            }
            ExtractOutcome::Done => Ok(LineOutcome::Done),
            ExtractOutcome::None => Ok(LineOutcome::Continue),
        };
    }
    Ok(LineOutcome::Continue)
}

/// Outcome of extracting one provider payload.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExtractOutcome {
    /// A text/reasoning fragment.
    Chunk(StreamChunk),
    /// A final text/reasoning fragment accompanied by a completion marker
    /// (e.g. Ollama `done: true` with non-empty `message.content`).
    ChunkAndDone(StreamChunk),
    /// The provider signalled the final payload (Ollama `done: true`
    /// after its content).
    Done,
    /// Nothing to emit (keep-alive, role-only delta, ping).
    None,
}

/// Request URL for one provider/mode. Gemini's non-streaming endpoint
/// differs from its SSE endpoint, so it is adjusted here.
fn request_url(kind: ProviderKind, base_url: &str, model: &str, streaming: bool) -> String {
    let url = kind.endpoint_url(base_url, model);
    if streaming || kind != ProviderKind::Gemini {
        return url;
    }
    url.replacen(":streamGenerateContent?alt=sse", ":generateContent", 1)
}

/// Builds the JSON request body for one provider/mode.
fn build_body(request: &ChatRequest, streaming: bool) -> Value {
    let temperature = request.effective_temperature();
    let max_tokens = request.effective_max_tokens();
    match request.kind {
        ProviderKind::OpenAiCompatible => {
            let mut messages = openai_messages(request);
            if !request.system_prompt.trim().is_empty() {
                messages.insert(
                    0,
                    json!({ "role": "system", "content": request.system_prompt }),
                );
            }
            let mut body = json!({
                "model": request.model,
                "messages": messages,
                "temperature": temperature,
                "max_tokens": max_tokens,
                "stream": streaming,
            });
            if request.disable_reasoning
                && request
                    .base_url
                    .to_ascii_lowercase()
                    .contains("openrouter.ai")
            {
                body["reasoning"] = json!({ "enabled": false });
            }
            body
        }
        ProviderKind::Anthropic => {
            let mut body = json!({
                "model": request.model,
                "max_tokens": max_tokens,
                "temperature": temperature,
                "stream": streaming,
                "messages": anthropic_messages(request),
            });
            if !request.system_prompt.trim().is_empty() {
                body["system"] = json!(request.system_prompt);
            }
            body
        }
        ProviderKind::Gemini => {
            let mut generation_config = json!({
                "temperature": temperature,
                "maxOutputTokens": max_tokens,
            });
            if request.disable_reasoning {
                generation_config["thinkingConfig"] = json!({ "thinkingBudget": 0 });
            }
            let mut body = json!({
                "contents": gemini_contents(request),
                "generationConfig": generation_config,
            });
            if !request.system_prompt.trim().is_empty() {
                body["systemInstruction"] = json!({ "parts": [{ "text": request.system_prompt }] });
            }
            body
        }
        ProviderKind::Ollama => {
            let mut messages = openai_messages(request);
            if !request.system_prompt.trim().is_empty() {
                messages.insert(
                    0,
                    json!({ "role": "system", "content": request.system_prompt }),
                );
            }
            let mut body = json!({
                "model": request.model,
                "messages": messages,
                "stream": streaming,
                "options": {
                    "temperature": temperature,
                    "num_predict": max_tokens,
                },
            });
            if request.disable_reasoning {
                body["think"] = json!(false);
            }
            body
        }
    }
}

/// OpenAI/Ollama message list (system inserted by the caller).
fn openai_messages(request: &ChatRequest) -> Vec<Value> {
    let mut messages: Vec<Value> = request
        .history
        .iter()
        .map(|message| json!({ "role": message.role, "content": message.content }))
        .collect();
    messages.push(json!({ "role": "user", "content": request.user_text }));
    messages
}

/// Anthropic message list (system is a top-level field there).
fn anthropic_messages(request: &ChatRequest) -> Vec<Value> {
    let mut messages: Vec<Value> = request
        .history
        .iter()
        .map(|message| {
            json!({
                "role": if message.role == "assistant" { "assistant" } else { "user" },
                "content": message.content,
            })
        })
        .collect();
    messages.push(json!({ "role": "user", "content": request.user_text }));
    messages
}

/// Gemini `contents` list (`assistant` maps to `model`).
fn gemini_contents(request: &ChatRequest) -> Vec<Value> {
    let mut contents: Vec<Value> = request
        .history
        .iter()
        .map(|message| {
            json!({
                "role": if message.role == "assistant" { "model" } else { "user" },
                "parts": [{ "text": message.content }],
            })
        })
        .collect();
    contents.push(json!({
        "role": "user",
        "parts": [{ "text": request.user_text }],
    }));
    contents
}

/// Extracts the text fragment (if any) from one streaming payload.
///
/// # Errors
///
/// Returns [`LlmError::InvalidResponse`] when the payload carries a
/// provider `error` object.
fn extract_stream_chunk(
    kind: ProviderKind,
    event_name: &str,
    payload: &str,
) -> Result<ExtractOutcome, LlmError> {
    let value: Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(_) => return Ok(ExtractOutcome::None),
    };
    if let Some(message) = provider_error_message(&value) {
        return Err(LlmError::InvalidResponse(message));
    }
    let chunk = match kind {
        ProviderKind::OpenAiCompatible => openai_stream_chunk(&value),
        ProviderKind::Anthropic => anthropic_stream_chunk(&value, event_name),
        ProviderKind::Gemini => gemini_text(&value).map(StreamChunk::Text),
        ProviderKind::Ollama => ollama_stream_chunk(&value),
    };
    let ollama_done =
        kind == ProviderKind::Ollama && value.get("done").and_then(Value::as_bool) == Some(true);
    Ok(match chunk {
        Some(StreamChunk::Text(text)) if text.is_empty() => {
            if ollama_done {
                ExtractOutcome::Done
            } else {
                ExtractOutcome::None
            }
        }
        Some(StreamChunk::Thinking(text)) if text.is_empty() => {
            if ollama_done {
                ExtractOutcome::Done
            } else {
                ExtractOutcome::None
            }
        }
        Some(chunk) if ollama_done => ExtractOutcome::ChunkAndDone(chunk),
        Some(chunk) => ExtractOutcome::Chunk(chunk),
        None => {
            if ollama_done {
                ExtractOutcome::Done
            } else {
                ExtractOutcome::None
            }
        }
    })
}

/// OpenAI-compatible streaming delta (`choices[0].delta.*`).
fn openai_stream_chunk(value: &Value) -> Option<StreamChunk> {
    let delta = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("delta").or_else(|| choice.get("message")))?;
    if let Some(content) = delta.get("content")
        && let Some(text) = content_text(content)
        && !text.is_empty()
    {
        return Some(StreamChunk::Text(text));
    }
    let reasoning = delta
        .get("reasoning_content")
        .or_else(|| delta.get("reasoning"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !reasoning.is_empty() {
        return Some(StreamChunk::Thinking(reasoning.to_owned()));
    }
    value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("text"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(|text| StreamChunk::Text(text.to_owned()))
}

/// Anthropic streaming delta (`content_block_delta` text/thinking).
fn anthropic_stream_chunk(value: &Value, event_name: &str) -> Option<StreamChunk> {
    let payload_type = value.get("type").and_then(Value::as_str).unwrap_or("");
    if payload_type != "content_block_delta" && event_name != "content_block_delta" {
        return None;
    }
    let delta = value.get("delta")?;
    if let Some(text) = delta.get("text").and_then(Value::as_str) {
        return Some(StreamChunk::Text(text.to_owned()));
    }
    if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
        return Some(StreamChunk::Thinking(thinking.to_owned()));
    }
    None
}

/// Ollama NDJSON chunk (`message.content` until `done: true`).
fn ollama_stream_chunk(value: &Value) -> Option<StreamChunk> {
    let text = value
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if text.is_empty() {
        return None;
    }
    Some(StreamChunk::Text(text.to_owned()))
}

/// Gemini candidate text (`candidates[0].content.parts[].text`).
fn gemini_text(value: &Value) -> Option<String> {
    let parts = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)?;
    let mut text = String::new();
    for part in parts {
        if let Some(fragment) = part.get("text").and_then(Value::as_str) {
            text.push_str(fragment);
        }
    }
    (!text.is_empty()).then_some(text)
}

/// String content or the text parts of a content-part array.
fn content_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    let parts = value.as_array()?;
    let mut text = String::new();
    for part in parts {
        if let Some(fragment) = part.get("text").and_then(Value::as_str) {
            text.push_str(fragment);
        }
    }
    Some(text)
}

/// Extracts the full reply text from a non-streaming completion body.
///
/// # Errors
///
/// Returns [`LlmError::InvalidResponse`] for provider `error` payloads
/// or bodies without extractable text.
fn extract_non_stream_text(kind: ProviderKind, body: &str) -> Result<String, LlmError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| LlmError::InvalidResponse(format!("not JSON: {error}")))?;
    if let Some(message) = provider_error_message(&value) {
        return Err(LlmError::InvalidResponse(message));
    }
    let text = match kind {
        ProviderKind::OpenAiCompatible => value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| {
                // Never fall back to `reasoning` / `reasoning_content`: when a
                // reasoning model hits `max_tokens` during thinking, `content`
                // is null and returning the chain-of-thought would leak raw
                // internal reasoning into spoken TTS lines.
                message
                    .get("content")
                    .and_then(content_text)
                    .filter(|text| !text.trim().is_empty())
            })
            .or_else(|| {
                value
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|choices| choices.first())
                    .and_then(|choice| choice.get("text"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            }),
        ProviderKind::Anthropic => value
            .get("content")
            .and_then(Value::as_array)
            .map(|blocks| {
                let mut text = String::new();
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(fragment) = block.get("text").and_then(Value::as_str)
                    {
                        text.push_str(fragment);
                    }
                }
                text
            })
            .filter(|text| !text.is_empty()),
        ProviderKind::Gemini => {
            if let Some(items) = value.as_array() {
                // Gemini `streamGenerateContent` without `alt=sse` returns a
                // JSON array of candidate objects.
                let mut combined = String::new();
                for item in items {
                    if let Some(message) = provider_error_message(item) {
                        return Err(LlmError::InvalidResponse(message));
                    }
                    if let Some(fragment) = gemini_text(item) {
                        combined.push_str(&fragment);
                    }
                }
                (!combined.is_empty()).then_some(combined)
            } else {
                gemini_text(&value)
            }
        }
        ProviderKind::Ollama => value
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                value
                    .get("response")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .filter(|text| !text.is_empty()),
    };
    text.ok_or_else(|| LlmError::InvalidResponse("completion contained no text".to_owned()))
}

/// Provider error message from a JSON body, legacy `apiErrorMessage` parity
/// (`legacy/src/lib/api/http.ts`).
fn provider_error_message(value: &Value) -> Option<String> {
    let error = value.get("error")?;
    if let Some(text) = error.as_str() {
        if !text.is_empty() {
            return Some(text.to_owned());
        }
        return None;
    }
    let message = error
        .get("message")
        .or_else(|| error.get("msg"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let code = error
        .get("code")
        .or_else(|| error.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if message.is_empty() {
        None
    } else if code.is_empty() {
        Some(message.to_owned())
    } else {
        Some(format!("{code}: {message}"))
    }
}

/// Builds an [`LlmError::Http`] from a status + raw body.
fn http_error(status: u16, body: &str) -> LlmError {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| provider_error_message(&value))
        .map(|msg| crate::diag::summarize_message(&msg))
        .unwrap_or_else(|| {
            let snippet = crate::diag::lean_http_message(body);
            if snippet.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {snippet}")
            }
        });
    LlmError::Http { status, message }
}

/// Maps a `reqwest` failure to [`LlmError::Transport`] (timeouts get the
/// legacy hint text from `legacy/src/lib/api/http.ts`).
fn transport_error(error: &reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::Transport(format!("timed out: the endpoint never answered ({error})"))
    } else {
        LlmError::Transport(error.to_string())
    }
}

/// Reads a response body to text, honouring cancellation.
async fn read_body_text(
    response: reqwest::Response,
    cancel: &CancellationToken,
) -> Result<String, LlmError> {
    let pending = response.text();
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(LlmError::Cancelled),
        result = pending => result.map_err(|error| transport_error(&error)),
    }
}

// --- Turn registry + subscriber fan-out -------------------------------------

/// In-flight turn tokens by turn id, with a generation counter so a
/// restarted turn is not unregistered by its predecessor's cleanup.
static TURN_TOKENS: std::sync::LazyLock<Mutex<HashMap<String, (CancellationToken, u64)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
/// Next turn generation.
static NEXT_TURN_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Registers `turn_id` as in-flight and returns its cancellation token.
fn register_turn(turn_id: &str) -> (CancellationToken, u64) {
    let generation = NEXT_TURN_GENERATION.fetch_add(1, Ordering::Relaxed);
    let token = CancellationToken::new();
    lock_turn_tokens().insert(turn_id.to_owned(), (token.clone(), generation));
    (token, generation)
}

/// Cancels the in-flight turn `turn_id`; `false` when none is active.
fn cancel_turn(turn_id: &str) -> bool {
    match lock_turn_tokens().get(turn_id) {
        Some((token, _)) => {
            token.cancel();
            true
        }
        None => false,
    }
}

/// Unregisters `turn_id` when its generation still matches.
fn unregister_turn(turn_id: &str, generation: u64) {
    let mut tokens = lock_turn_tokens();
    if matches!(tokens.get(turn_id), Some((_, current)) if *current == generation) {
        tokens.remove(turn_id);
    }
}

/// Locks the turn registry, recovering from a poisoned lock (records are
/// plain tokens; a panic elsewhere must not wedge every later turn).
fn lock_turn_tokens() -> std::sync::MutexGuard<'static, HashMap<String, (CancellationToken, u64)>> {
    match TURN_TOKENS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Live `on_stream` subscribers: `(id, sender)`.
static SUBSCRIBERS: Mutex<Vec<(u64, mpsc::Sender<JsStreamEvent>)>> = Mutex::new(Vec::new());
/// Next subscriber id.
static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);

/// Locks the subscriber list (poison-recovering, see
/// [`lock_turn_tokens`]).
fn lock_subscribers() -> std::sync::MutexGuard<'static, Vec<(u64, mpsc::Sender<JsStreamEvent>)>> {
    match SUBSCRIBERS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Removes one subscriber (its channel closes, ending its engine task).
fn remove_subscriber(id: u64) {
    lock_subscribers().retain(|(existing, _)| *existing != id);
}

/// Fans one event out to every subscriber, awaiting queue space
/// (backpressure belongs to the background turn task, never the engine).
/// Moves the event to the last subscriber so the common single-subscriber
/// path performs zero event clones.
async fn broadcast(event: JsStreamEvent) {
    let senders: Vec<mpsc::Sender<JsStreamEvent>> = lock_subscribers()
        .iter()
        .map(|(_, tx)| tx.clone())
        .collect();
    if let Some((last, rest)) = senders.split_last() {
        for tx in rest {
            let _ = tx.send(event.clone()).await;
        }
        let _ = last.send(event).await;
    }
}

/// Best-effort fan-out from synchronous contexts (errors detected before
/// a turn task could spawn). Moves the event to the last subscriber.
fn broadcast_sync(event: JsStreamEvent) {
    let senders: Vec<mpsc::Sender<JsStreamEvent>> = lock_subscribers()
        .iter()
        .map(|(_, tx)| tx.clone())
        .collect();
    if let Some((last, rest)) = senders.split_last() {
        for tx in rest {
            let _ = tx.try_send(event.clone());
        }
        let _ = last.try_send(event);
    }
}

/// The shared Tokio runtime streaming tasks run on. Lazily built on first
/// turn so `nsh check` describe builds never spawn threads.
pub(crate) fn shared_runtime() -> Option<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
}

/// The shared [`LlmClient`] used by the NSH module.
pub(crate) fn shared_client() -> Option<&'static LlmClient> {
    static CLIENT: OnceLock<Option<LlmClient>> = OnceLock::new();
    CLIENT
        .get_or_init(|| LlmClient::new(DEFAULT_TIMEOUT).ok())
        .as_ref()
}

/// Starts one turn from a TS request: registers its cancellation token,
/// spawns the streaming task on the shared runtime, and forwards events
/// to `on_stream` subscribers. Returns `false` (after broadcasting an
/// `error` event) when the request cannot start.
pub(crate) fn start_turn_inner(request: JsChatRequest) -> bool {
    let turn_id = request.turn_id.trim().to_owned();
    if turn_id.is_empty() {
        return false;
    }
    let (token, generation) = register_turn(&turn_id);
    let fail = |message: &str| {
        unregister_turn(&turn_id, generation);
        let mut event = JsStreamEvent::bare("error", &turn_id);
        event.error = Some(message.to_owned());
        broadcast_sync(event);
        false
    };
    let chat_request = match request.to_chat_request() {
        Ok(parsed) => parsed,
        Err(error) => return fail(&error.to_string()),
    };
    let (Some(runtime), Some(client)) = (shared_runtime(), shared_client()) else {
        return fail("LLM runtime unavailable");
    };
    let client = client.clone();
    let (tx, mut rx) = mpsc::channel::<JsStreamEvent>(EVENT_CHANNEL_CAPACITY);
    let stream_turn_id = turn_id.clone();
    runtime.spawn(async move {
        let _ = client
            .stream_turn(&chat_request, None, false, &token, &tx)
            .await;
        unregister_turn(&stream_turn_id, generation);
    });
    runtime.spawn(async move {
        while let Some(event) = rx.recv().await {
            broadcast(event).await;
        }
    });
    true
}

/// Streaming LLM turns for the chat UI: subscribe with [`RyzaAi::on_stream`],
/// start turns with [`RyzaAi::start_turn`], cancel with
/// [`RyzaAi::abort_turn`].
#[module]
pub struct RyzaAi;

#[module]
impl RyzaAi {
    /// Subscribes to streaming turn events.
    ///
    /// The callback receives `thinking`/`tags`/`text`/`sentence`/`state`
    /// events live, then a terminal `done`/`error`/`cancelled` event per
    /// turn. Returns a function that stops listening; it also runs when
    /// the subscribing component unmounts or the module reloads (HMR).
    pub fn on_stream(#[args(event)] cb: Callback<JsStreamEvent>, _cx: &mut ModuleCx) -> Stop {
        let (tx, mut rx) = mpsc::channel::<JsStreamEvent>(EVENT_CHANNEL_CAPACITY);
        let id = NEXT_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
        lock_subscribers().push((id, tx));
        // `spawn` runs on the engine thread, the only place `post` is
        // legal; the Tokio tasks feed it through the channel. The
        // `Spawned` handle must outlive the subscription (dropping it
        // cancels the task), so it lives in the `Stop` closure: calling
        // the returned stop function (or unmount/HMR cleanup running it)
        // unregisters the subscriber and cancels the forwarder.
        let stop_forwarder = std::rc::Rc::new(std::cell::RefCell::new(Some(spawn(async move {
            while let Some(event) = rx.recv().await {
                cb.post(event);
            }
        }))));
        Stop::new(move || {
            remove_subscriber(id);
            if let Some(task) = stop_forwarder.borrow_mut().take() {
                task.cancel();
            }
        })
    }

    /// Starts a streaming turn for `request`.
    ///
    /// The turn's events go to every [`RyzaAi::on_stream`] subscriber.
    /// Resolves `true` when the turn was accepted, `false` when it could
    /// not start (empty turn id or malformed request; subscribers still
    /// receive an `error` event in the latter case).
    pub fn start_turn(request: JsChatRequest, _cx: &mut ModuleCx) -> bool {
        start_turn_inner(request)
    }

    /// Alias of [`RyzaAi::start_turn`], named for `streamChat` parity.
    pub fn chat_stream(request: JsChatRequest, _cx: &mut ModuleCx) -> bool {
        start_turn_inner(request)
    }

    /// Cancels the in-flight turn `turn_id`, if any.
    ///
    /// The turn's subscribers receive a `cancelled` terminal event.
    /// Resolves `true` when a turn was cancelled.
    pub fn abort_turn(turn_id: String, _cx: &mut ModuleCx) -> bool {
        cancel_turn(&turn_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::{Duration, timeout};

    /// One scripted HTTP response: body chunks are flushed one by one,
    /// with `delay_before_last` slept before the final chunk (cancellation
    /// tests use it to hold the stream open).
    #[derive(Clone)]
    struct MockResponse {
        status: u16,
        content_type: &'static str,
        chunks: Vec<String>,
        delay_before_last: Duration,
    }

    impl MockResponse {
        fn new(status: u16, content_type: &'static str, chunks: Vec<String>) -> Self {
            Self {
                status,
                content_type,
                chunks,
                delay_before_last: Duration::ZERO,
            }
        }

        fn text_response(status: u16, content_type: &'static str, body: &str) -> Self {
            Self::new(status, content_type, vec![body.to_owned()])
        }
    }

    /// Starts a mock HTTP server answering `responses` in order.
    /// Returns `(base_url, recorded_requests, server_task)`.
    async fn start_mock_server(
        responses: Vec<MockResponse>,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let requests: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let recorded = requests.clone();
        let handle = tokio::spawn(async move {
            for response in responses {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let request = read_http_request(&mut socket).await;
                recorded
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(request);
                write_response(&mut socket, &response).await;
            }
        });
        (format!("http://{addr}"), requests, handle)
    }

    /// Reads one HTTP request (headers + `Content-Length` body).
    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            if read == 0 {
                break buf.len();
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(position) = find_subsequence(&buf, b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end.min(buf.len())]).into_owned();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_length {
            let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    /// Writes a close-delimited HTTP/1.1 response, chunk by chunk.
    async fn write_response(socket: &mut tokio::net::TcpStream, response: &MockResponse) {
        let reason = if response.status == 200 {
            "OK"
        } else {
            "Error"
        };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\n\r\n",
            response.status, reason, response.content_type
        );
        let _ = socket.write_all(head.as_bytes()).await;
        let last = response.chunks.len().saturating_sub(1);
        for (index, chunk) in response.chunks.iter().enumerate() {
            if index == last && response.delay_before_last > Duration::ZERO {
                tokio::time::sleep(response.delay_before_last).await;
            }
            let _ = socket.write_all(chunk.as_bytes()).await;
            let _ = socket.flush().await;
        }
        let _ = socket.shutdown().await;
    }

    /// A short-timeout client for mock tests.
    fn test_client() -> LlmClient {
        LlmClient::new(Duration::from_secs(10)).expect("client")
    }

    fn request_for(kind: ProviderKind, base_url: &str) -> ChatRequest {
        ChatRequest {
            turn_id: "turn-1".to_owned(),
            kind,
            base_url: base_url.to_owned(),
            api_key: "test-key".to_owned(),
            model: "test-model".to_owned(),
            system_prompt: "You are Ryza.".to_owned(),
            history: vec![ChatMessage::new("user", "hello")],
            user_text: "hi Ryza".to_owned(),
            temperature: 0.7,
            max_tokens: 128,
            disable_reasoning: false,
        }
    }

    /// Drains events until the terminal `done` event (with a guard timeout).
    async fn collect_until_done(rx: &mut mpsc::Receiver<JsStreamEvent>) -> Vec<JsStreamEvent> {
        let mut events = Vec::new();
        loop {
            let event = timeout(Duration::from_secs(10), rx.recv())
                .await
                .expect("event timeout")
                .expect("channel closed before done");
            let done = event.kind == "done";
            events.push(event);
            if done {
                return events;
            }
        }
    }

    fn kinds(events: &[JsStreamEvent]) -> Vec<&str> {
        events.iter().map(|event| event.kind.as_str()).collect()
    }

    fn joined_text(events: &[JsStreamEvent], kind: &str) -> String {
        events
            .iter()
            .filter(|event| event.kind == kind)
            .filter_map(|event| event.text.as_deref())
            .collect()
    }

    #[tokio::test]
    async fn openai_sse_streams_think_tags_text_sentence_and_state() {
        // The reply text is split mid-tag/mid-sentence across SSE events to
        // prove incremental parsing (legacy `streaming.ts` + `tags.ts`).
        let pieces = [
            "<think>plan",
            "ning</think>\n[emotion:happy|att",
            "itude:agree]\nHello there. ",
            "Second sentence here!<state>{\"stamina_delta\":-2}</state>",
        ];
        let sse: Vec<String> = pieces
            .iter()
            .map(|piece| {
                format!(
                    "data: {}\n\n",
                    json!({ "choices": [{ "delta": { "content": piece } }] })
                )
            })
            .collect();
        let mut chunks = sse;
        chunks.push("data: [DONE]\n\n".to_owned());
        let (base, requests, server) =
            start_mock_server(vec![MockResponse::new(200, "text/event-stream", chunks)]).await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let request = request_for(ProviderKind::OpenAiCompatible, &base);
        let cancel = CancellationToken::new();
        let outcome = timeout(
            Duration::from_secs(10),
            client.stream_turn(&request, None, false, &cancel, &tx),
        )
        .await
        .expect("turn timeout");
        assert_eq!(outcome, Ok(()));
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");

        assert_eq!(joined_text(&events, "thinking"), "planning");
        let tags = events
            .iter()
            .find(|event| event.kind == "tags")
            .expect("tags");
        assert_eq!(tags.emotion.as_deref(), Some("happy"));
        assert_eq!(tags.attitude.as_deref(), Some("agree"));
        assert_eq!(
            joined_text(&events, "text"),
            "Hello there. Second sentence here!"
        );
        let sentences: Vec<_> = events
            .iter()
            .filter(|event| event.kind == "sentence")
            .collect();
        assert_eq!(sentences.len(), 2, "events: {events:?}");
        assert_eq!(sentences[0].sentence_index, Some(0));
        assert_eq!(sentences[0].text.as_deref(), Some("Hello there."));
        assert_eq!(sentences[1].text.as_deref(), Some("Second sentence here!"));
        let state = events
            .iter()
            .find(|event| event.kind == "state")
            .expect("state");
        let state_json: Value =
            serde_json::from_str(state.state_json.as_deref().expect("state_json"))
                .expect("state json");
        assert_eq!(state_json["stamina_delta"], -2);
        assert!(events.iter().all(|event| event.turn_id == "turn-1"));
        assert_eq!(events.last().map(|event| event.kind.as_str()), Some("done"));

        let recorded = requests.lock().expect("requests");
        assert_eq!(recorded.len(), 1);
        assert!(recorded[0].contains("/chat/completions"), "{}", recorded[0]);
        assert!(recorded[0].contains("\"stream\":true"), "{}", recorded[0]);
        assert!(recorded[0].contains("Bearer test-key"), "{}", recorded[0]);
    }

    #[tokio::test]
    async fn anthropic_sse_streams_content_block_deltas() {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\"}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"ponder\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"[emotion:shy attitude:question]\\n\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Ehm, hello!\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let (base, requests, server) = start_mock_server(vec![MockResponse::text_response(
            200,
            "text/event-stream",
            body,
        )])
        .await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let request = request_for(ProviderKind::Anthropic, &base);
        let cancel = CancellationToken::new();
        let outcome = timeout(
            Duration::from_secs(10),
            client.stream_turn(&request, None, false, &cancel, &tx),
        )
        .await
        .expect("turn timeout");
        assert_eq!(outcome, Ok(()));
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");

        assert_eq!(joined_text(&events, "thinking"), "ponder");
        assert_eq!(joined_text(&events, "text"), "Ehm, hello!");
        let tags = events
            .iter()
            .find(|event| event.kind == "tags")
            .expect("tags");
        assert_eq!(tags.emotion.as_deref(), Some("shy"));

        let recorded = requests.lock().expect("requests");
        let sent = &recorded[0];
        assert!(sent.contains("/messages"), "{sent}");
        assert!(sent.contains("x-api-key: test-key"), "{sent}");
        assert!(sent.contains("anthropic-version: 2023-06-01"), "{sent}");
        // Anthropic carries the system prompt as a top-level field.
        assert!(sent.contains("\"system\":\"You are Ryza.\""), "{sent}");
        assert!(sent.contains("\"stream\":true"), "{sent}");
    }

    #[tokio::test]
    async fn gemini_sse_streams_candidate_parts() {
        let body = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"[emotion:happy attitude:agree]\\n\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Gemini says hi.\"}]}}]}\n\n",
        );
        let (base, requests, server) = start_mock_server(vec![MockResponse::text_response(
            200,
            "text/event-stream",
            body,
        )])
        .await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let mut request = request_for(ProviderKind::Gemini, &base);
        request
            .history
            .push(ChatMessage::new("assistant", "previous reply"));
        let cancel = CancellationToken::new();
        let outcome = timeout(
            Duration::from_secs(10),
            client.stream_turn(&request, None, false, &cancel, &tx),
        )
        .await
        .expect("turn timeout");
        assert_eq!(outcome, Ok(()));
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");

        assert_eq!(joined_text(&events, "text"), "Gemini says hi.");
        assert!(kinds(&events).contains(&"tags"));

        let recorded = requests.lock().expect("requests");
        let sent = &recorded[0];
        assert!(
            sent.contains("/models/test-model:streamGenerateContent?alt=sse"),
            "{sent}"
        );
        assert!(sent.contains("x-goog-api-key: test-key"), "{sent}");
        assert!(sent.contains("\"role\":\"model\""), "{sent}");
        assert!(sent.contains("\"systemInstruction\""), "{sent}");
    }

    #[tokio::test]
    async fn ollama_ndjson_streams_message_content() {
        let body = concat!(
            "{\"model\":\"test-model\",\"message\":{\"role\":\"assistant\",\"content\":\"[emotion:laughing attitude:agree]\\n\"},\"done\":false}\n",
            "{\"model\":\"test-model\",\"message\":{\"role\":\"assistant\",\"content\":\"Ollama reply.\"},\"done\":false}\n",
            "{\"model\":\"test-model\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n",
        );
        let (base, requests, server) = start_mock_server(vec![MockResponse::text_response(
            200,
            "application/x-ndjson",
            body,
        )])
        .await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let request = request_for(ProviderKind::Ollama, &base);
        let cancel = CancellationToken::new();
        let outcome = timeout(
            Duration::from_secs(10),
            client.stream_turn(&request, None, false, &cancel, &tx),
        )
        .await
        .expect("turn timeout");
        assert_eq!(outcome, Ok(()));
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");

        assert_eq!(joined_text(&events, "text"), "Ollama reply.");
        let tags = events
            .iter()
            .find(|event| event.kind == "tags")
            .expect("tags");
        assert_eq!(tags.emotion.as_deref(), Some("laughing"));

        let recorded = requests.lock().expect("requests");
        let sent = &recorded[0];
        assert!(sent.contains("/api/chat"), "{sent}");
        assert!(sent.contains("\"stream\":true"), "{sent}");
    }

    #[tokio::test]
    async fn cancellation_mid_stream_stops_the_turn_promptly() {
        // First chunk arrives, then the server holds the stream open; the
        // registry token cancels the turn (the `abort_turn` path).
        let first = format!(
            "data: {}\n\n",
            json!({ "choices": [{ "delta": { "content": "[emotion:happy attitude:agree]\nFirst bit. " } }] })
        );
        let mut response = MockResponse::new(
            200,
            "text/event-stream",
            vec![first, "data: [DONE]\n\n".to_owned()],
        );
        response.delay_before_last = Duration::from_secs(60);
        let (base, _requests, server) = start_mock_server(vec![response]).await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let request = request_for(ProviderKind::OpenAiCompatible, &base);
        let (token, generation) = register_turn("turn-1");
        let turn =
            tokio::spawn(
                async move { client.stream_turn(&request, None, false, &token, &tx).await },
            );

        // Wait until the first dialogue chunk landed, then abort.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut saw_text = false;
        while tokio::time::Instant::now() < deadline {
            let event = timeout(Duration::from_secs(10), rx.recv())
                .await
                .expect("recv timeout")
                .expect("channel closed early");
            if event.kind == "text" {
                saw_text = true;
                break;
            }
        }
        assert!(saw_text, "first text chunk should arrive before abort");

        assert!(cancel_turn("turn-1"), "turn should be registered");
        let outcome = timeout(Duration::from_secs(5), turn)
            .await
            .expect("turn did not stop after cancel")
            .expect("turn task panicked");
        assert!(
            matches!(outcome, Err(LlmError::Cancelled)),
            "expected Cancelled, got {outcome:?}"
        );
        unregister_turn("turn-1", generation);

        // A cancelled terminal event follows, never `done`.
        let mut saw_cancelled = false;
        while let Ok(Some(event)) = timeout(Duration::from_secs(2), rx.recv()).await {
            if event.kind == "cancelled" {
                saw_cancelled = true;
            }
            assert_ne!(event.kind, "done");
        }
        assert!(saw_cancelled, "cancelled terminal event expected");
        server.abort();
    }

    #[tokio::test]
    async fn streaming_rejection_falls_back_to_non_streaming_completion() {
        let rejection = MockResponse::text_response(
            400,
            "application/json",
            "{\"error\":{\"message\":\"stream not supported\",\"code\":\"bad_request\"}}",
        );
        let completion = "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"[emotion:happy attitude:agree]\\nFallback reply.\"}}]}";
        let (base, requests, server) = start_mock_server(vec![
            rejection,
            MockResponse::text_response(200, "application/json", completion),
        ])
        .await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let request = request_for(ProviderKind::OpenAiCompatible, &base);
        let cancel = CancellationToken::new();
        let outcome = timeout(
            Duration::from_secs(10),
            client.stream_turn(&request, None, false, &cancel, &tx),
        )
        .await
        .expect("turn timeout");
        assert_eq!(outcome, Ok(()));
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");

        assert_eq!(joined_text(&events, "text"), "Fallback reply.");
        assert!(kinds(&events).contains(&"tags"));
        assert_eq!(events.last().map(|event| event.kind.as_str()), Some("done"));

        let recorded = requests.lock().expect("requests");
        assert_eq!(recorded.len(), 2, "stream attempt + fallback: {recorded:?}");
        assert!(recorded[0].contains("\"stream\":true"), "{}", recorded[0]);
        assert!(recorded[1].contains("\"stream\":false"), "{}", recorded[1]);
    }

    #[tokio::test]
    async fn json_response_to_streaming_request_is_treated_as_completion() {
        // Some compatible endpoints ignore `stream: true` and answer plain
        // JSON; the client must still produce the full reply (legacy
        // `handleStreamingResponse` fallback parity).
        let completion = "{\"choices\":[{\"message\":{\"content\":\"[emotion:neutral attitude:agree]\\nPlain JSON.\"}}]}";
        let (base, requests, server) = start_mock_server(vec![MockResponse::text_response(
            200,
            "application/json",
            completion,
        )])
        .await;

        let (tx, mut rx) = mpsc::channel(64);
        let client = test_client();
        let request = request_for(ProviderKind::OpenAiCompatible, &base);
        let cancel = CancellationToken::new();
        let outcome = timeout(
            Duration::from_secs(10),
            client.stream_turn(&request, None, false, &cancel, &tx),
        )
        .await
        .expect("turn timeout");
        assert_eq!(outcome, Ok(()));
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");

        assert_eq!(joined_text(&events, "text"), "Plain JSON.");
        let recorded = requests.lock().expect("requests");
        assert_eq!(recorded.len(), 1, "no second request needed: {recorded:?}");
    }

    #[test]
    fn request_urls_match_each_provider_mode() {
        assert_eq!(
            request_url(
                ProviderKind::Gemini,
                "https://g/v1beta/",
                "gemini-2.5-flash",
                true
            ),
            "https://g/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            request_url(
                ProviderKind::Gemini,
                "https://g/v1beta/",
                "gemini-2.5-flash",
                false
            ),
            "https://g/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert_eq!(
            request_url(
                ProviderKind::Ollama,
                "http://127.0.0.1:11434/",
                "llama3.2",
                false
            ),
            "http://127.0.0.1:11434/api/chat"
        );
    }

    #[test]
    fn non_stream_extraction_covers_all_provider_shapes() {
        let openai = extract_non_stream_text(
            ProviderKind::OpenAiCompatible,
            "{\"choices\":[{\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"hi\"}]}}]}",
        )
        .expect("openai extract");
        assert_eq!(openai, "hi");

        let anthropic = extract_non_stream_text(
            ProviderKind::Anthropic,
            "{\"content\":[{\"type\":\"thinking\",\"thinking\":\"x\"},{\"type\":\"text\",\"text\":\"yo\"}]}",
        )
        .expect("anthropic extract");
        assert_eq!(anthropic, "yo");

        let gemini = extract_non_stream_text(
            ProviderKind::Gemini,
            "{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"g\"},{\"text\":\"m\"}]}}]}",
        )
        .expect("gemini extract");
        assert_eq!(gemini, "gm");

        let ollama = extract_non_stream_text(
            ProviderKind::Ollama,
            "{\"message\":{\"content\":\"ol\"},\"done\":true}",
        )
        .expect("ollama extract");
        assert_eq!(ollama, "ol");

        let rejected = extract_non_stream_text(
            ProviderKind::OpenAiCompatible,
            "{\"error\":{\"message\":\"nope\",\"code\":\"x\"}}",
        );
        assert!(matches!(rejected, Err(LlmError::InvalidResponse(_))));
    }

    #[test]
    fn js_request_parses_history_and_detects_provider() {
        let js = JsChatRequest {
            turn_id: "t-9".to_owned(),
            provider: String::new(),
            base_url: "http://127.0.0.1:11434".to_owned(),
            api_key: String::new(),
            model: "llama3.2".to_owned(),
            system_prompt: "sys".to_owned(),
            user_text: "hey".to_owned(),
            history_json:
                "[{\"role\":\"user\",\"content\":\"a\"},{\"role\":\"assistant\",\"content\":\"b\"}]"
                    .to_owned(),
            temperature: 0.0,
            max_tokens: 0,
        };
        let parsed = js.to_chat_request().expect("parse");
        assert_eq!(parsed.kind, ProviderKind::Ollama);
        assert_eq!(parsed.history.len(), 2);
        assert_eq!(parsed.history[1].content, "b");
        assert_eq!(parsed.effective_temperature(), DEFAULT_TEMPERATURE);
        assert_eq!(parsed.effective_max_tokens(), DEFAULT_MAX_TOKENS);

        let bad_history = JsChatRequest {
            history_json: "not json".to_owned(),
            ..js.clone()
        };
        assert!(matches!(
            bad_history.to_chat_request(),
            Err(LlmError::InvalidRequest(_))
        ));

        let mut bad_provider = js;
        bad_provider.provider = "carrier-pigeon".to_owned();
        assert!(matches!(
            bad_provider.to_chat_request(),
            Err(LlmError::InvalidRequest(_))
        ));
    }

    #[test]
    fn turn_registry_registers_cancels_and_unregisters() {
        let (token, generation) = register_turn("registry-turn");
        assert!(!token.is_cancelled());
        assert!(cancel_turn("registry-turn"));
        assert!(token.is_cancelled());
        unregister_turn("registry-turn", generation);
        assert!(!cancel_turn("registry-turn"));
    }

    #[test]
    fn stream_extraction_handles_reasoning_and_done() {
        let reasoning = extract_stream_chunk(
            ProviderKind::OpenAiCompatible,
            "",
            "{\"choices\":[{\"delta\":{\"reasoning_content\":\"deep thought\"}}]}",
        )
        .expect("extract");
        assert_eq!(
            reasoning,
            ExtractOutcome::Chunk(StreamChunk::Thinking("deep thought".to_owned()))
        );

        let ollama_done = extract_stream_chunk(
            ProviderKind::Ollama,
            "",
            "{\"message\":{\"content\":\"\"},\"done\":true}",
        )
        .expect("extract");
        assert_eq!(ollama_done, ExtractOutcome::Done);

        let ping = extract_stream_chunk(ProviderKind::Anthropic, "ping", "{\"type\":\"ping\"}")
            .expect("extract");
        assert_eq!(ping, ExtractOutcome::None);

        let ollama_chunk_done = extract_stream_chunk(
            ProviderKind::Ollama,
            "",
            "{\"message\":{\"content\":\"final\"},\"done\":true}",
        )
        .expect("extract");
        assert_eq!(
            ollama_chunk_done,
            ExtractOutcome::ChunkAndDone(StreamChunk::Text("final".to_owned()))
        );
    }

    #[test]
    fn gemini_non_sse_json_array_stream_extracts_all_candidates() {
        let body = r#"[
            {"candidates":[{"content":{"parts":[{"text":"[emotion:happy attitude:agree]\nHello "}]}}]},
            {"candidates":[{"content":{"parts":[{"text":"Kurken!"}]}}]}
        ]"#;
        let text = extract_non_stream_text(ProviderKind::Gemini, body).expect("extract");
        assert_eq!(text, "[emotion:happy attitude:agree]\nHello Kurken!");
    }

    #[tokio::test]
    async fn empty_200_stream_falls_back_to_chat_once() {
        let fallback_body = r#"{"choices":[{"message":{"content":"[emotion:happy attitude:agree]\nFallback ok!"}}]}"#;
        let (base, requests, server) = start_mock_server(vec![
            MockResponse::text_response(200, "text/event-stream", "data: [DONE]\n\n"),
            MockResponse::text_response(200, "application/json", fallback_body),
        ])
        .await;

        let client = test_client();
        let mut req = request_for(ProviderKind::OpenAiCompatible, &base);
        req.turn_id = "empty-stream-fallback".to_owned();
        let (tx, mut rx) = mpsc::channel(32);
        let cancel = CancellationToken::new();

        client
            .stream_turn(&req, None, false, &cancel, &tx)
            .await
            .expect("fallback succeeds");
        let events = collect_until_done(&mut rx).await;
        server.await.expect("server");
        assert_eq!(joined_text(&events, "text"), "Fallback ok!");
        assert_eq!(events.last().map(|ev| ev.kind.as_str()), Some("done"));
        let recorded = requests.lock().expect("requests");
        assert_eq!(recorded.len(), 2);
        assert!(recorded[1].contains("\"stream\":false"), "{}", recorded[1]);
    }

    #[test]
    fn disable_reasoning_sets_provider_switches_and_leaves_generic_openai_alone() {
        let mut request = request_for(ProviderKind::Ollama, "http://localhost:11434");
        request.disable_reasoning = true;
        assert_eq!(
            build_body(&request, false)["think"],
            serde_json::json!(false)
        );
        request.disable_reasoning = false;
        assert!(
            build_body(&request, false).get("think").is_none(),
            "no think key by default"
        );

        let mut openrouter = request_for(
            ProviderKind::OpenAiCompatible,
            "https://openrouter.ai/api/v1",
        );
        openrouter.disable_reasoning = true;
        assert_eq!(
            build_body(&openrouter, false)["reasoning"],
            serde_json::json!({ "enabled": false })
        );
        openrouter.disable_reasoning = false;
        assert!(
            build_body(&openrouter, false).get("reasoning").is_none(),
            "no reasoning key by default"
        );

        let mut gemini = request_for(
            ProviderKind::Gemini,
            "https://generativelanguage.googleapis.com",
        );
        gemini.disable_reasoning = true;
        assert_eq!(
            build_body(&gemini, false)["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            serde_json::json!(0)
        );

        let mut openai = request_for(ProviderKind::OpenAiCompatible, "http://localhost:1234/v1");
        openai.disable_reasoning = true;
        assert!(
            build_body(&openai, false).get("think").is_none(),
            "generic OpenAI bodies unchanged"
        );
        assert!(
            build_body(&openai, false).get("reasoning").is_none(),
            "generic OpenAI bodies omit OpenRouter reasoning object"
        );
    }

    #[test]
    fn non_stream_extract_never_returns_reasoning_when_content_is_null() {
        let body = r#"{"choices":[{"finish_reason":"length","message":{"content":null,"reasoning":"internal chain of thought"}}]}"#;
        let err = extract_non_stream_text(ProviderKind::OpenAiCompatible, body)
            .expect_err("null content with reasoning must not leak reasoning");
        assert!(matches!(err, LlmError::InvalidResponse(_)));
    }
}
