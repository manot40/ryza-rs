//! Provider wire formats: request URLs and bodies, streaming line
//! decoding, and completion extraction. Pure (no I/O), so every provider
//! shape is testable without a server.

use std::iter;

use serde_json::{Value, json};

use crate::ai::providers::ProviderKind;

use super::{ChatRequest, LlmError, Reasoning};

/// One extracted text fragment from a provider payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StreamChunk {
    /// Visible dialogue text.
    Text(String),
    /// Reasoning text from a structured field.
    Thinking(String),
}

impl StreamChunk {
    fn is_empty(&self) -> bool {
        let (Self::Text(text) | Self::Thinking(text)) = self;
        text.is_empty()
    }
}

/// What one wire line carried. The default is "nothing" (keep-alive,
/// role-only delta, ping).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Decoded {
    /// The non-empty text/reasoning fragment, if any.
    pub(super) chunk: Option<StreamChunk>,
    /// The provider signalled completion (`[DONE]`, Ollama `done: true`).
    pub(super) done: bool,
}

/// Decodes streaming response lines (SSE framing or Ollama NDJSON).
#[derive(Debug)]
pub(super) struct LineDecoder {
    kind: ProviderKind,
    /// The current SSE event's `event:` name.
    event_name: String,
}

impl LineDecoder {
    pub(super) fn new(kind: ProviderKind) -> Self {
        Self {
            kind,
            event_name: String::new(),
        }
    }

    /// Decodes one line (without its `\n`).
    ///
    /// # Errors
    ///
    /// Returns [`LlmError::InvalidResponse`] when the payload carries a
    /// provider `error` object.
    pub(super) fn decode(&mut self, line: &str) -> Result<Decoded, LlmError> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if self.kind == ProviderKind::Ollama {
            return decode_payload(self.kind, "", line);
        }
        if line.is_empty() {
            self.event_name.clear();
        } else if let Some(name) = line.strip_prefix("event:") {
            name.trim().clone_into(&mut self.event_name);
        } else if let Some(payload) = line.strip_prefix("data:") {
            return match payload.trim() {
                "[DONE]" => Ok(Decoded {
                    chunk: None,
                    done: true,
                }),
                payload => decode_payload(self.kind, &self.event_name, payload),
            };
        }
        Ok(Decoded::default())
    }
}

/// Request URL for one provider/mode. Gemini's non-streaming endpoint
/// differs from its SSE endpoint, so it is adjusted here.
pub(super) fn request_url(
    kind: ProviderKind,
    base_url: &str,
    model: &str,
    streaming: bool,
) -> String {
    let url = kind.endpoint_url(base_url, model);
    if streaming || kind != ProviderKind::Gemini {
        return url;
    }
    url.replacen(":streamGenerateContent?alt=sse", ":generateContent", 1)
}

/// Builds the JSON request body for one provider/mode.
pub(super) fn build_body(request: &ChatRequest, streaming: bool) -> Value {
    let temperature = request.effective_temperature();
    let max_tokens = request.effective_max_tokens();
    let system = Some(request.system_prompt.as_str()).filter(|prompt| !prompt.trim().is_empty());
    match request.kind {
        ProviderKind::OpenAiCompatible => {
            let mut body = json!({
                "model": request.model,
                "messages": openai_messages(request, system),
                "temperature": temperature,
                "max_tokens": max_tokens,
                "stream": streaming,
            });
            let openrouter = request
                .base_url
                .to_ascii_lowercase()
                .contains("openrouter.ai");
            if openrouter {
                if request.reasoning == Reasoning::Off {
                    body["reasoning"] = json!({ "enabled": false });
                } else if let Some((effort, _)) = request.reasoning.effort() {
                    body["reasoning"] = json!({ "effort": effort });
                }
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
            if let Some(system) = system {
                body["system"] = json!(system);
            }
            body
        }
        ProviderKind::Gemini => {
            let mut body = json!({
                "contents": gemini_contents(request),
                "generationConfig": {
                    "temperature": temperature,
                    "maxOutputTokens": max_tokens,
                },
            });
            let budget = match request.reasoning {
                Reasoning::Off => Some(0),
                other => other.effort().map(|(_, tokens)| tokens),
            };
            if let Some(budget) = budget {
                body["generationConfig"]["thinkingConfig"] = json!({ "thinkingBudget": budget });
            }
            if let Some(system) = system {
                body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
            }
            body
        }
        ProviderKind::Ollama => {
            let mut body = json!({
                "model": request.model,
                "messages": openai_messages(request, system),
                "stream": streaming,
                "options": {
                    "temperature": temperature,
                    "num_predict": max_tokens,
                },
            });
            // Thinking cannot be limited here, so low efforts turn it off; the
            // rest keep the model's default, as `true` fails on models without it.
            if matches!(
                request.reasoning,
                Reasoning::Off | Reasoning::Minimal | Reasoning::Low
            ) {
                body["think"] = json!(false);
            }
            body
        }
    }
}

/// The history plus the latest user message, as `(role, content)`.
fn conversation(request: &ChatRequest) -> impl Iterator<Item = (&str, &str)> {
    request
        .history
        .iter()
        .map(|message| (message.role.as_str(), message.content.as_str()))
        .chain(iter::once(("user", request.user_text.as_str())))
}

/// OpenAI/Ollama message list, led by the system message.
fn openai_messages(request: &ChatRequest, system: Option<&str>) -> Vec<Value> {
    system
        .map(|prompt| ("system", prompt))
        .into_iter()
        .chain(conversation(request))
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect()
}

/// Anthropic message list (system is a top-level field there).
fn anthropic_messages(request: &ChatRequest) -> Vec<Value> {
    conversation(request)
        .map(|(role, content)| {
            let role = if role == "assistant" { role } else { "user" };
            json!({ "role": role, "content": content })
        })
        .collect()
}

/// Gemini `contents` list (`assistant` maps to `model`).
fn gemini_contents(request: &ChatRequest) -> Vec<Value> {
    conversation(request)
        .map(|(role, content)| {
            let role = if role == "assistant" { "model" } else { "user" };
            json!({ "role": role, "parts": [{ "text": content }] })
        })
        .collect()
}

/// Decodes one streaming JSON payload; non-JSON lines carry nothing.
fn decode_payload(
    kind: ProviderKind,
    event_name: &str,
    payload: &str,
) -> Result<Decoded, LlmError> {
    let Ok(value) = serde_json::from_str::<Value>(payload) else {
        return Ok(Decoded::default());
    };
    reject_provider_error(&value)?;
    let chunk = match kind {
        ProviderKind::OpenAiCompatible => openai_stream_chunk(&value),
        ProviderKind::Anthropic => anthropic_stream_chunk(&value, event_name),
        ProviderKind::Gemini => gemini_text(&value).map(StreamChunk::Text),
        ProviderKind::Ollama => {
            str_at(&value, "/message/content").map(|text| StreamChunk::Text(text.to_owned()))
        }
    };
    Ok(Decoded {
        chunk: chunk.filter(|chunk| !chunk.is_empty()),
        done: kind == ProviderKind::Ollama && value["done"] == true,
    })
}

/// OpenAI-compatible streaming delta (`choices[0].delta.*`), or the legacy
/// completions `choices[0].text`.
fn openai_stream_chunk(value: &Value) -> Option<StreamChunk> {
    let choice = value.pointer("/choices/0")?;
    if let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) {
        if let Some(text) = delta
            .get("content")
            .and_then(content_text)
            .filter(|text| !text.is_empty())
        {
            return Some(StreamChunk::Text(text));
        }
        // Gateways may send one of the two names as `null` beside the other.
        let reasoning = ["reasoning_content", "reasoning"]
            .into_iter()
            .filter_map(|key| delta.get(key)?.as_str())
            .find(|text| !text.is_empty());
        if let Some(reasoning) = reasoning {
            return Some(StreamChunk::Thinking(reasoning.to_owned()));
        }
    }
    str_at(choice, "/text").map(|text| StreamChunk::Text(text.to_owned()))
}

/// Anthropic streaming delta (`content_block_delta` text/thinking).
fn anthropic_stream_chunk(value: &Value, event_name: &str) -> Option<StreamChunk> {
    const DELTA: &str = "content_block_delta";
    if str_at(value, "/type") != Some(DELTA) && event_name != DELTA {
        return None;
    }
    let delta = value.get("delta")?;
    if let Some(text) = str_at(delta, "/text") {
        return Some(StreamChunk::Text(text.to_owned()));
    }
    str_at(delta, "/thinking").map(|text| StreamChunk::Thinking(text.to_owned()))
}

/// Gemini candidate text (`candidates[0].content.parts[].text`).
fn gemini_text(value: &Value) -> Option<String> {
    value
        .pointer("/candidates/0/content/parts")?
        .as_array()
        .map(joined_text)
}

/// String content or the text parts of a content-part array.
fn content_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(joined_text(parts)),
        _ => None,
    }
}

/// Concatenates the `text` fields of `parts`.
fn joined_text<'a>(parts: impl IntoIterator<Item = &'a Value>) -> String {
    parts
        .into_iter()
        .filter_map(|part| str_at(part, "/text"))
        .collect()
}

/// The string at a JSON pointer.
fn str_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer)?.as_str()
}

/// Extracts the full reply text from a non-streaming completion body.
///
/// # Errors
///
/// Returns [`LlmError::InvalidResponse`] for provider `error` payloads
/// or bodies without extractable text.
pub(super) fn extract_non_stream_text(kind: ProviderKind, body: &str) -> Result<String, LlmError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| LlmError::InvalidResponse(format!("not JSON: {error}")))?;
    reject_provider_error(&value)?;
    let text = match kind {
        // Never fall back to `reasoning` / `reasoning_content`: when a
        // reasoning model hits `max_tokens` during thinking, `content` is
        // null and returning the chain-of-thought would leak raw internal
        // reasoning into spoken TTS lines.
        ProviderKind::OpenAiCompatible => value
            .pointer("/choices/0/message/content")
            .and_then(content_text)
            .filter(|text| !text.trim().is_empty())
            .or_else(|| str_at(&value, "/choices/0/text").map(ToOwned::to_owned)),
        ProviderKind::Anthropic => value["content"].as_array().map(|blocks| {
            joined_text(
                blocks
                    .iter()
                    .filter(|block| str_at(block, "/type") == Some("text")),
            )
        }),
        ProviderKind::Gemini => match value.as_array() {
            // Gemini `streamGenerateContent` without `alt=sse` returns a
            // JSON array of candidate objects.
            Some(items) => {
                let mut combined = String::new();
                for item in items {
                    reject_provider_error(item)?;
                    combined.extend(gemini_text(item));
                }
                Some(combined)
            }
            None => gemini_text(&value),
        },
        ProviderKind::Ollama => str_at(&value, "/message/content")
            .or_else(|| str_at(&value, "/response"))
            .map(ToOwned::to_owned),
    };
    text.filter(|text| !text.is_empty())
        .ok_or_else(|| LlmError::InvalidResponse("completion contained no text".to_owned()))
}

/// Fails when a JSON body carries a provider `error`.
fn reject_provider_error(value: &Value) -> Result<(), LlmError> {
    provider_error_message(value).map_or(Ok(()), |message| Err(LlmError::InvalidResponse(message)))
}

/// Provider error message from a JSON body, legacy `apiErrorMessage` parity
/// (`legacy/src/lib/api/http.ts`).
fn provider_error_message(value: &Value) -> Option<String> {
    let error = value.get("error")?;
    if let Some(text) = error.as_str() {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    let field = |name: &str, fallback: &str| {
        error
            .get(name)
            .or_else(|| error.get(fallback))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let message = field("message", "msg")?;
    Some(match field("code", "type") {
        Some(code) => format!("{code}: {message}"),
        None => message.to_owned(),
    })
}

/// Builds an [`LlmError::Http`] from a status + raw body.
pub(super) fn http_error(status: u16, body: &str) -> LlmError {
    let provider_message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| provider_error_message(&value));
    let message = if let Some(message) = provider_message {
        crate::diag::summarize_message(&message)
    } else {
        let snippet = crate::diag::lean_http_message(body);
        if snippet.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {snippet}")
        }
    };
    LlmError::Http { status, message }
}
