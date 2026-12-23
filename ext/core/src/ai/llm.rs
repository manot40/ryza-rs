//! Multi-provider streaming LLM client and the NSH `RyzaAi` module.
//!
//! Ports the transport half of `legacy/src/lib/api/{llm,streaming,http}.ts`
//! to a native `reqwest` client: OpenAI-compatible SSE, Anthropic SSE,
//! Gemini `streamGenerateContent` SSE, and Ollama NDJSON all funnel into
//! [`crate::ai::parsers::StreamParser`], so TSX receives the
//! same incremental events (`ThinkingDelta`, `FirstLineTags`, `TextDelta`,
//! `StateDelta`) the legacy AI SDK pipeline produced. The provider wire
//! formats live in `wire`.
//! When a provider rejects streaming (HTTP 400/405/422) or streams nothing,
//! the client retries as a non-streaming completion (legacy `streaming.ts`
//! fallback); a plain `application/json` answer is used as is. Either way
//! the full text goes through the parser in one push.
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
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::TryStreamExt;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::diag::HttpTrace;

use super::parsers::{StreamEvent, StreamParser};
use super::providers::ProviderKind;

mod wire;

use wire::{
    Decoded, LineDecoder, StreamChunk, build_body, extract_non_stream_text, http_error, request_url,
};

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

/// Tags around a synthetic reasoning span (see [`TurnFeed::push_chunk`]).
const OPEN_THINK: &str = "<think>";
const CLOSE_THINK: &str = "</think>";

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

/// Transport failures; timeouts get the legacy hint text from
/// `legacy/src/lib/api/http.ts`.
impl From<reqwest::Error> for LlmError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(if error.is_timeout() {
            format!("timed out: the endpoint never answered ({error})")
        } else {
            error.to_string()
        })
    }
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

/// How much a model may think before it answers. Providers without a switch
/// ignore it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    /// Send no reasoning setting.
    ProviderDefault,
    /// Do not think.
    Off,
    /// Think as little as possible.
    Minimal,
    /// Think briefly.
    Low,
    /// Think moderately.
    Medium,
    /// Think at length.
    High,
}

impl Reasoning {
    /// Parses a settings value; unknown values mean [`Self::Low`].
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "provider-default" => Self::ProviderDefault,
            "none" => Self::Off,
            "minimal" => Self::Minimal,
            "medium" => Self::Medium,
            "high" => Self::High,
            _ => Self::Low,
        }
    }

    /// Effort name and thinking-token budget; `None` when no amount is asked for.
    pub(crate) fn effort(self) -> Option<(&'static str, u32)> {
        match self {
            Self::ProviderDefault | Self::Off => None,
            Self::Minimal => Some(("minimal", 512)),
            Self::Low => Some(("low", 1024)),
            Self::Medium => Some(("medium", 2048)),
            Self::High => Some(("high", 4096)),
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
    /// How much to think before answering.
    pub reasoning: Reasoning,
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
/// back to URL/model detection for an empty id.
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
/// `dialogue_end`, `state`, `done`, `error`, `cancelled`. Payload fields are
/// `null` unless the kind carries them. `dialogue_end` arrives once, when a
/// `<state>` block opens after dialogue or right before `done`; text may
/// still follow it.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct JsStreamEvent {
    /// Event discriminator (see the struct docs).
    pub kind: String,
    /// Id of the turn that produced this event.
    pub turn_id: String,
    /// Thinking chunk or dialogue chunk.
    pub text: Option<String>,
    /// New emotion (`tags` events); absent when the reply keeps the current one.
    pub emotion: Option<String>,
    /// New attitude (`tags` events); absent when the reply keeps the current one.
    pub attitude: Option<String>,
    /// Optional gesture (`tags` events): `auto` or a semantic gesture name.
    pub gesture: Option<String>,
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

    /// Builds the terminal event of a failed turn (`cancelled` or `error`).
    fn failure(turn_id: &str, error: &LlmError) -> Self {
        let kind = match error {
            LlmError::Cancelled => "cancelled",
            _ => "error",
        };
        Self {
            error: Some(error.to_string()),
            ..Self::bare(kind, turn_id)
        }
    }

    /// Projects one [`StreamEvent`] into its TS-facing shape by
    /// moving owned fields instead of cloning on the per-token path.
    fn from_stream_event(turn_id: &str, event: StreamEvent) -> Self {
        match event {
            StreamEvent::ThinkingDelta(text) => Self {
                text: Some(text),
                ..Self::bare("thinking", turn_id)
            },
            StreamEvent::FirstLineTags {
                emotion,
                attitude,
                gesture,
            } => Self {
                emotion: emotion.map(str::to_owned),
                attitude: attitude.map(str::to_owned),
                gesture: gesture.map(str::to_owned),
                ..Self::bare("tags", turn_id)
            },
            StreamEvent::TextDelta(text) => Self {
                text: Some(text),
                ..Self::bare("text", turn_id)
            },
            StreamEvent::DialogueEnd => Self::bare("dialogue_end", turn_id),
            StreamEvent::StateDelta(delta) => Self {
                state_json: Some(delta.to_json_value().to_string()),
                ..Self::bare("state", turn_id)
            },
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
    /// Reasoning effort (`provider-default`, `none`, `minimal`, `low`,
    /// `medium`, `high`; empty = `provider-default`).
    pub reasoning: String,
}

impl JsChatRequest {
    /// Parses the TS-facing request into a transport [`ChatRequest`].
    ///
    /// # Errors
    ///
    /// Returns [`LlmError::InvalidRequest`] for an unknown provider id or
    /// malformed `history_json`.
    pub fn into_chat_request(self) -> Result<ChatRequest, LlmError> {
        let history_json = self.history_json.trim();
        let history = if history_json.is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(history_json).map_err(|error| {
                LlmError::InvalidRequest(format!("history_json is not valid JSON: {error}"))
            })?
        };
        Ok(ChatRequest {
            turn_id: self.turn_id.trim().to_owned(),
            kind: provider_kind_from_id(&self.provider, &self.base_url, &self.model)?,
            base_url: self.base_url.trim().to_owned(),
            api_key: self.api_key.trim().to_owned(),
            model: self.model.trim().to_owned(),
            system_prompt: self.system_prompt,
            history,
            user_text: self.user_text,
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            reasoning: Reasoning::parse(&self.reasoning),
        })
    }
}

/// Shared multi-provider streaming client (one `reqwest::Client`).
#[derive(Debug, Clone)]
pub struct LlmClient {
    http: reqwest::Client,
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
            .build()?;
        Ok(Self { http })
    }

    /// Runs one streaming turn, forwarding projected [`JsStreamEvent`]s
    /// to `tx` as they are parsed.
    ///
    /// Falls back to a non-streaming completion when the provider rejects
    /// streaming (HTTP 400/405/422), and accepts a plain
    /// `application/json` answer. `<state>` deltas are only checked
    /// structurally here; `RyzaTalk.applyState` validates them against the
    /// loaded world.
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
        cancel: &CancellationToken,
        tx: &mpsc::Sender<JsStreamEvent>,
    ) -> Result<(), LlmError> {
        let mut feed = TurnFeed::new(&request.turn_id, tx);
        let outcome = self.run_turn(request, cancel, &mut feed).await;
        let terminal = match &outcome {
            Ok(()) => {
                feed.finish().await;
                JsStreamEvent::bare("done", &request.turn_id)
            }
            Err(error) => JsStreamEvent::failure(&request.turn_id, error),
        };
        // A closed channel only means nobody listens anymore.
        let _ = tx.send(terminal).await;
        outcome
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
        let body = self
            .post(request, false, cancel)
            .await?
            .read_text(cancel)
            .await?;
        extract_non_stream_text(request.kind, &body)
    }

    /// Executes the streaming request (or its fallback) into `feed`.
    async fn run_turn(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        feed: &mut TurnFeed<'_>,
    ) -> Result<(), LlmError> {
        let reply = self.post(request, true, cancel).await?;
        if STREAM_FALLBACK_STATUSES.contains(&reply.status.as_u16()) {
            reply.trace.finish_text(
                reply.status.as_u16(),
                &reply.content_type,
                "<fallback to non-stream>",
            );
        } else if !reply.status.is_success()
            || (request.kind != ProviderKind::Ollama
                && reply.content_type.contains("application/json"))
        {
            // Either a rejection (`read_text` fails), or the endpoint ignored
            // `stream: true` and answered one JSON completion.
            let body = reply.read_text(cancel).await?;
            let text = extract_non_stream_text(request.kind, &body)?;
            feed.push_text(&text).await;
            return Ok(());
        } else {
            reply.stream_into(feed, request.kind, cancel).await?;
            if feed.emitted {
                return Ok(());
            }
        }
        // Streaming was rejected, or the 200 stream had no parsable chunk:
        // retry as a plain completion (legacy `streamChat` → `chat()`).
        let text = self.chat_once(request, cancel).await?;
        feed.push_text(&text).await;
        Ok(())
    }

    /// Sends one JSON POST with the provider's auth headers and returns the
    /// open reply, whatever its status.
    async fn post(
        &self,
        request: &ChatRequest,
        streaming: bool,
        cancel: &CancellationToken,
    ) -> Result<Reply, LlmError> {
        let url = request_url(request.kind, &request.base_url, &request.model, streaming);
        let body = build_body(request, streaming);
        let accept = match request.kind {
            _ if !streaming => "application/json",
            ProviderKind::Ollama => "application/x-ndjson",
            _ => "text/event-stream",
        };
        let auth_headers = request.kind.auth_headers(&request.api_key);
        let headers: Vec<(&str, &str)> = [("accept", accept), ("content-type", "application/json")]
            .into_iter()
            .chain(
                auth_headers
                    .iter()
                    .map(|(name, value)| (*name, value.as_str())),
            )
            .collect();
        let trace = HttpTrace::start_json("llm", "POST", &url, &headers, &body);
        let builder = headers
            .iter()
            .fold(self.http.post(&url), |builder, (name, value)| {
                builder.header(*name, *value)
            });
        let response = until_cancelled(cancel, builder.json(&body).send())
            .await
            .inspect_err(|error| trace_failure(&trace, error))?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        Ok(Reply {
            status: response.status(),
            content_type,
            context: format!("model={}, stream={streaming}", request.model),
            url,
            response,
            trace,
        })
    }
}

/// An open provider response and the trace its body must close.
struct Reply {
    url: String,
    /// Request details for the HTTP error log.
    context: String,
    status: reqwest::StatusCode,
    content_type: String,
    response: reqwest::Response,
    trace: HttpTrace,
}

impl Reply {
    /// Reads the whole body; a non-success status becomes [`LlmError::Http`].
    async fn read_text(self, cancel: &CancellationToken) -> Result<String, LlmError> {
        let body = until_cancelled(cancel, self.response.text())
            .await
            .inspect_err(|error| trace_failure(&self.trace, error))?;
        let status = self.status.as_u16();
        self.trace.finish_text(status, &self.content_type, &body);
        if !self.status.is_success() {
            crate::diag::log_http_error("llm", "POST", &self.url, status, &self.context, &body);
            return Err(http_error(status, &body));
        }
        Ok(body)
    }

    /// Streams the body into `feed` until the provider signals completion.
    async fn stream_into(
        self,
        feed: &mut TurnFeed<'_>,
        kind: ProviderKind,
        cancel: &CancellationToken,
    ) -> Result<(), LlmError> {
        self.trace
            .finish_stream_open(self.status.as_u16(), &self.content_type);
        let bytes = pump_lines(self.response, feed, kind, cancel)
            .await
            .inspect_err(|error| trace_failure(&self.trace, error))?;
        self.trace.finish_stream_done(bytes);
        Ok(())
    }
}

/// Pumps a streaming body line by line into `feed`; returns the bytes read.
async fn pump_lines(
    response: reqwest::Response,
    feed: &mut TurnFeed<'_>,
    kind: ProviderKind,
    cancel: &CancellationToken,
) -> Result<usize, LlmError> {
    let mut stream = response.bytes_stream();
    let mut decoder = LineDecoder::new(kind);
    // Bytes, not `String`: a chunk may end inside a UTF-8 sequence.
    let mut pending: Vec<u8> = Vec::new();
    let mut total_bytes = 0;
    while let Some(bytes) = until_cancelled(cancel, stream.try_next()).await? {
        total_bytes += bytes.len();
        pending.extend_from_slice(&bytes);
        let mut start = 0;
        while let Some(length) = pending[start..].iter().position(|&byte| byte == b'\n') {
            let line = String::from_utf8_lossy(&pending[start..start + length]);
            start += length + 1;
            if feed.push_line(decoder.decode(&line)?).await {
                return Ok(total_bytes);
            }
        }
        pending.drain(..start);
    }
    // The last line may lack its newline.
    let line = String::from_utf8_lossy(&pending);
    feed.push_line(decoder.decode(&line)?).await;
    Ok(total_bytes)
}

/// Awaits a `reqwest` operation unless `cancel` fires first.
async fn until_cancelled<T>(
    cancel: &CancellationToken,
    operation: impl Future<Output = reqwest::Result<T>>,
) -> Result<T, LlmError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(LlmError::Cancelled),
        result = operation => Ok(result?),
    }
}

/// Closes `trace` with the failure that ended its request.
fn trace_failure(trace: &HttpTrace, error: &LlmError) {
    match error {
        LlmError::Cancelled => trace.finish_cancelled(),
        error => trace.finish_error(&error.to_string()),
    }
}

/// One turn's parser and the channel its events go to.
struct TurnFeed<'a> {
    turn_id: &'a str,
    tx: &'a mpsc::Sender<JsStreamEvent>,
    parser: StreamParser,
    /// A synthetic `<think>` span is open.
    think_open: bool,
    /// At least one streamed chunk arrived.
    emitted: bool,
}

impl<'a> TurnFeed<'a> {
    fn new(turn_id: &'a str, tx: &'a mpsc::Sender<JsStreamEvent>) -> Self {
        Self {
            turn_id,
            tx,
            parser: StreamParser::new(),
            think_open: false,
            emitted: false,
        }
    }

    /// Feeds one decoded line; `true` when it completed the stream.
    async fn push_line(&mut self, line: Decoded) -> bool {
        if let Some(chunk) = line.chunk {
            self.push_chunk(&chunk).await;
        }
        line.done
    }

    /// Feeds one chunk, wrapping structured reasoning in synthetic `<think>`
    /// tags (legacy `extractReasoningMiddleware` parity).
    async fn push_chunk(&mut self, chunk: &StreamChunk) {
        let (text, thinking) = match chunk {
            StreamChunk::Text(text) => (text, false),
            StreamChunk::Thinking(text) => (text, true),
        };
        if thinking != self.think_open {
            self.think_open = thinking;
            self.push_text(if thinking { OPEN_THINK } else { CLOSE_THINK })
                .await;
        }
        self.push_text(text).await;
        self.emitted = true;
    }

    /// Feeds raw reply text through the parser and forwards its events.
    async fn push_text(&mut self, text: &str) {
        let events = self.parser.push(text);
        self.send(events).await;
    }

    /// Closes an open `<think>` span and flushes the parser.
    async fn finish(mut self) {
        if self.think_open {
            self.push_text(CLOSE_THINK).await;
        }
        let events = self.parser.finish();
        self.send(events).await;
    }

    async fn send(&self, events: Vec<StreamEvent>) {
        for event in events {
            // A closed channel only means nobody listens anymore.
            let _ = self
                .tx
                .send(JsStreamEvent::from_stream_event(self.turn_id, event))
                .await;
        }
    }
}

// --- Turn registry + subscriber fan-out -------------------------------------

/// In-flight turn tokens by turn id, with a generation counter so a
/// restarted turn is not unregistered by its predecessor's cleanup.
static TURN_TOKENS: LazyLock<Mutex<HashMap<String, (CancellationToken, u64)>>> =
    LazyLock::new(Mutex::default);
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
fn lock_turn_tokens() -> MutexGuard<'static, HashMap<String, (CancellationToken, u64)>> {
    TURN_TOKENS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Live `on_stream` subscribers: `(id, sender)`.
static SUBSCRIBERS: Mutex<Vec<(u64, mpsc::Sender<JsStreamEvent>)>> = Mutex::new(Vec::new());
/// Next subscriber id.
static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);

/// Locks the subscriber list (poison-recovering, see
/// [`lock_turn_tokens`]).
fn lock_subscribers() -> MutexGuard<'static, Vec<(u64, mpsc::Sender<JsStreamEvent>)>> {
    SUBSCRIBERS.lock().unwrap_or_else(PoisonError::into_inner)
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
    static RUNTIME: LazyLock<Option<tokio::runtime::Runtime>> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .ok()
    });
    RUNTIME.as_ref()
}

/// The shared [`LlmClient`] used by the NSH module.
pub(crate) fn shared_client() -> Option<&'static LlmClient> {
    static CLIENT: LazyLock<Option<LlmClient>> =
        LazyLock::new(|| LlmClient::new(DEFAULT_TIMEOUT).ok());
    CLIENT.as_ref()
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
    let fail = |message: String| {
        unregister_turn(&turn_id, generation);
        broadcast_sync(JsStreamEvent {
            error: Some(message),
            ..JsStreamEvent::bare("error", &turn_id)
        });
        false
    };
    let chat_request = match request.into_chat_request() {
        Ok(parsed) => parsed,
        Err(error) => return fail(error.to_string()),
    };
    let (Some(runtime), Some(client)) = (shared_runtime(), shared_client()) else {
        return fail("LLM runtime unavailable".to_owned());
    };
    let (tx, mut rx) = mpsc::channel::<JsStreamEvent>(EVENT_CHANNEL_CAPACITY);
    runtime.spawn(async move {
        // The outcome already reached subscribers as the terminal event.
        let _ = client.stream_turn(&chat_request, &token, &tx).await;
        unregister_turn(&turn_id, generation);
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
    /// The callback receives `thinking`/`tags`/`text`/`state`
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
mod tests;
