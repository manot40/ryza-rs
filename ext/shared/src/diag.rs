//! Diagnostic logging for developer consoles (`nsh dev`) and lean user-facing
//! error summarization.
//!
//! Full HTTP/transport/decode details (URL, status, sanitized request metadata,
//! and pretty-printed response bodies — never API keys) are emitted through
//! `log::error!` (the facade NSH's dev host forwards to the terminal), while
//! callers return concise one-line messages suitable for UI toasts.
//!
//! In debug builds (`nsh dev`), [`HttpTrace`] also logs every outbound HTTP
//! request and response at `log::info!(target: "js", ...)` (a target
//! prefix NSH's dev hosts forward to the terminal on every platform), with auth
//! headers redacted and JSON bodies pretty-printed. Set `RYZA_HTTP_LOG=0` to
//! silence it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Maximum length of a lean user-facing error summary returned to the UI.
const LEAN_MAX_CHARS: usize = 120;

/// String length threshold above which base64-like audio/binary JSON fields are
/// replaced with a compact placeholder in HTTP trace logs.
const BASE64_CLIP_CHARS: usize = 256;

/// String length threshold above which arbitrary JSON string fields are clipped
/// in HTTP trace logs so massive payloads stay readable in a terminal.
const MAX_TRACE_STRING_CHARS: usize = 8192;

static NEXT_HTTP_ID: AtomicU64 = AtomicU64::new(1);

fn http_log_enabled() -> bool {
    #[cfg(debug_assertions)]
    {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| {
            std::env::var("RYZA_HTTP_LOG").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        })
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// Logs how long `label` took, next to the [`HttpTrace`] lines and behind the
/// same switch (`RYZA_HTTP_LOG=1`, debug builds only).
pub fn log_timing(scope: &str, label: &str, elapsed: Duration) {
    if http_log_enabled() {
        log::info!(target: "js", "[timing][{scope}] {label}: {} ms", elapsed.as_millis());
    }
}

/// DevTools-style request/response trace for one outbound HTTP exchange.
///
/// Emits `log::info!(target: "js", ...)` in debug builds (`nsh dev`)
/// and compiles down to a no-op in release builds.
#[derive(Debug)]
pub struct HttpTrace {
    id: u64,
    scope: &'static str,
    method: &'static str,
    url: String,
    started: Instant,
    enabled: bool,
}

impl HttpTrace {
    /// Starts tracing an HTTP request with optional preformatted text payload.
    #[must_use]
    pub fn start(
        scope: &'static str,
        method: &'static str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Self {
        let enabled = http_log_enabled();
        let id = if enabled {
            NEXT_HTTP_ID.fetch_add(1, Ordering::Relaxed)
        } else {
            0
        };
        let trace = Self {
            id,
            scope,
            method,
            url: url.to_owned(),
            started: Instant::now(),
            enabled,
        };
        if enabled {
            let hdrs = format_headers(headers);
            let body_text = body.map_or_else(String::new, format_trace_body);
            trace.emit_request(&hdrs, &body_text);
        }
        trace
    }

    /// Starts tracing an HTTP request with a JSON payload (pretty-printed only
    /// when HTTP logging is enabled).
    #[must_use]
    pub fn start_json(
        scope: &'static str,
        method: &'static str,
        url: &str,
        headers: &[(&str, &str)],
        body: &Value,
    ) -> Self {
        let enabled = http_log_enabled();
        let id = if enabled {
            NEXT_HTTP_ID.fetch_add(1, Ordering::Relaxed)
        } else {
            0
        };
        let trace = Self {
            id,
            scope,
            method,
            url: url.to_owned(),
            started: Instant::now(),
            enabled,
        };
        if enabled {
            let hdrs = format_headers(headers);
            let sanitized = sanitize_json_for_trace(body, None);
            let body_text = serde_json::to_string_pretty(&sanitized).unwrap_or_default();
            trace.emit_request(&hdrs, &body_text);
        }
        trace
    }

    fn emit_request(&self, headers: &str, body: &str) {
        let mut msg = format!(
            "[http #{}][{}] --> {} {}",
            self.id, self.scope, self.method, self.url
        );
        if !headers.is_empty() {
            msg.push_str("\n  headers: ");
            msg.push_str(headers);
        }
        if !body.is_empty() {
            msg.push_str("\n  payload:\n");
            msg.push_str(&indent_lines(body, "    "));
        }
        log::info!(target: "js", "{msg}");
    }

    /// Logs a completed text/JSON response with status, latency, and formatted body.
    pub fn finish_text(&self, status: u16, content_type: &str, body: &str) {
        if !self.enabled {
            return;
        }
        let ms = self.started.elapsed().as_millis();
        let ct = format_ct_tag(content_type);
        let formatted = format_trace_body(body);
        log::info!(
            target: "js",
            "[http #{}][{}] <-- {} ({} ms) {} {}{}\n{}",
            self.id,
            self.scope,
            status,
            ms,
            self.method,
            self.url,
            ct,
            indent_lines(&formatted, "    "),
        );
    }

    /// Logs a completed binary response (e.g., synthesized audio) without dumping raw bytes.
    pub fn finish_binary(&self, status: u16, content_type: &str, bytes: usize) {
        if !self.enabled {
            return;
        }
        let ms = self.started.elapsed().as_millis();
        let ct = format_ct_tag(content_type);
        log::info!(
            target: "js",
            "[http #{}][{}] <-- {} ({} ms) {} {}{} <binary, {} bytes>",
            self.id,
            self.scope,
            status,
            ms,
            self.method,
            self.url,
            ct,
            bytes,
        );
    }

    /// Logs that a streaming response opened (headers received).
    pub fn finish_stream_open(&self, status: u16, content_type: &str) {
        if !self.enabled {
            return;
        }
        let ms = self.started.elapsed().as_millis();
        let ct = format_ct_tag(content_type);
        log::info!(
            target: "js",
            "[http #{}][{}] <-- {} ({} ms) {} {}{} <streaming>",
            self.id,
            self.scope,
            status,
            ms,
            self.method,
            self.url,
            ct,
        );
    }

    /// Logs completion of a streaming response body.
    pub fn finish_stream_done(&self, bytes: usize) {
        if !self.enabled {
            return;
        }
        let ms = self.started.elapsed().as_millis();
        log::info!(
            target: "js",
            "[http #{}][{}] <-- stream done ({} ms) {} {} ({} bytes)",
            self.id,
            self.scope,
            ms,
            self.method,
            self.url,
            bytes,
        );
    }

    /// Logs a transport-level failure.
    pub fn finish_error(&self, error: &str) {
        if !self.enabled {
            return;
        }
        let ms = self.started.elapsed().as_millis();
        log::info!(
            target: "js",
            "[http #{}][{}] <-- ERR ({} ms) {} {}: {}",
            self.id,
            self.scope,
            ms,
            self.method,
            self.url,
            error,
        );
    }

    /// Logs a cancelled in-flight request.
    pub fn finish_cancelled(&self) {
        if !self.enabled {
            return;
        }
        let ms = self.started.elapsed().as_millis();
        log::info!(
            target: "js",
            "[http #{}][{}] <-- CANCELLED ({} ms) {} {}",
            self.id,
            self.scope,
            ms,
            self.method,
            self.url,
        );
    }
}

fn format_ct_tag(content_type: &str) -> String {
    let ct = content_type.trim();
    if ct.is_empty() {
        String::new()
    } else {
        format!(" [{ct}]")
    }
}

fn indent_lines(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|line| format!("{prefix}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Formats request headers as a single line with secrets redacted.
fn format_headers(headers: &[(&str, &str)]) -> String {
    headers
        .iter()
        .map(|(name, value)| format!("{name}={}", redact_header_value(name, value)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Redacts sensitive credential headers while preserving scheme and last 4 chars.
#[must_use]
pub fn redact_header_value(name: &str, value: &str) -> String {
    let sensitive = name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("api-key");
    if !sensitive {
        return value.to_owned();
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "<empty>".to_owned();
    }
    if let Some((scheme, secret)) = trimmed.split_once(' ')
        && (name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("proxy-authorization"))
    {
        return format!("{scheme} {}", mask_secret(secret.trim()));
    }
    mask_secret(trimmed)
}

fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() >= 8 {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("***{tail}")
    } else {
        "***".to_owned()
    }
}

fn format_trace_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "<empty body>".to_owned();
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        let sanitized = sanitize_json_for_trace(&value, None);
        if let Ok(pretty) = serde_json::to_string_pretty(&sanitized) {
            return pretty;
        }
    }
    clip_string(trimmed, MAX_TRACE_STRING_CHARS)
}

fn sanitize_json_for_trace(value: &Value, key: Option<&str>) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), sanitize_json_for_trace(v, Some(k.as_str())));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| sanitize_json_for_trace(item, None))
                .collect(),
        ),
        Value::String(text) => {
            let is_binary_field = key.is_some_and(|k| {
                k.eq_ignore_ascii_case("data")
                    || k.eq_ignore_ascii_case("b64_json")
                    || k.eq_ignore_ascii_case("audio")
            });
            if is_binary_field && text.len() > BASE64_CLIP_CHARS {
                return Value::String(format!("<base64: {} chars>", text.len()));
            }
            if text.chars().count() > MAX_TRACE_STRING_CHARS {
                return Value::String(clip_string(text, MAX_TRACE_STRING_CHARS));
            }
            Value::String(text.clone())
        }
        other => other.clone(),
    }
}

fn clip_string(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}… (truncated, {total} chars total)")
}

/// Logs a failed HTTP exchange with full pretty-printed body to the dev console.
pub fn log_http_error(
    scope: &str,
    method: &str,
    url: &str,
    status: u16,
    context: &str,
    raw_body: &str,
) {
    let formatted = format_body(raw_body);
    if context.is_empty() {
        log::error!("[ryza:{scope}] {method} {url} -> HTTP {status}\n{formatted}");
    } else {
        log::error!("[ryza:{scope}] {method} {url} ({context}) -> HTTP {status}\n{formatted}");
    }
}

/// Logs a non-HTTP failure (transport, decode, audio, storage) to the dev console.
pub fn log_error(scope: &str, summary: &str, detail: &str) {
    if detail.is_empty() || detail == summary {
        log::error!("[ryza:{scope}] {summary}");
    } else {
        log::error!("[ryza:{scope}] {summary}\n{detail}");
    }
}

/// Pretty-prints JSON bodies (including nested JSON-encoded `error.message`
/// strings like Zod validation arrays) so console output is immediately readable.
fn format_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "<empty body>".to_owned();
    }
    if let Ok(mut value) = serde_json::from_str::<Value>(trimmed) {
        // Expand stringified JSON inside `/error/message` (e.g. OpenRouter ZodError).
        if let Some(msg) = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            && let Some(err_obj) = value.get_mut("error").and_then(Value::as_object_mut)
        {
            err_obj.insert("message".to_owned(), msg);
        }
        if let Ok(pretty) = serde_json::to_string_pretty(&value) {
            return pretty;
        }
    }
    trimmed.to_owned()
}

/// Extracts a concise single-line summary from an HTTP error body for UI toasts.
///
/// Handles standard `{ "error": { "message": "..." } }`, `{ "message": "..." }`,
/// Zod-style stringified JSON arrays inside `error.message`, and plain text/HTML.
#[must_use]
pub fn lean_http_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(raw_msg) = value
            .pointer("/error/message")
            .or_else(|| value.pointer("/message"))
            .and_then(Value::as_str)
    {
        return summarize_message(raw_msg);
    }
    compact_clip(body, LEAN_MAX_CHARS)
}

/// Summarizes an extracted error message string, collapsing Zod-like JSON arrays
/// into `"<path>: <message>"` (plus remaining count) instead of raw JSON.
#[must_use]
pub fn summarize_message(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('[')
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed)
        && let Some(first) = items.first()
    {
        let path = first
            .get("path")
            .and_then(Value::as_array)
            .map_or_default(|parts| {
                parts
                    .iter()
                    .filter_map(|p| {
                        p.as_str()
                            .map(str::to_owned)
                            .or_else(|| p.as_u64().map(|n| n.to_string()))
                    })
                    .collect::<Vec<_>>()
                    .join(".")
            });
        let msg = first
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("validation error");
        let extra = if items.len() > 1 {
            format!(" (+{} more)", items.len() - 1)
        } else {
            String::new()
        };
        let combined = if path.is_empty() {
            format!("{msg}{extra}")
        } else {
            format!("{path}: {msg}{extra}")
        };
        return compact_clip(&combined, LEAN_MAX_CHARS);
    }
    compact_clip(trimmed, LEAN_MAX_CHARS)
}

fn compact_clip(raw: &str, max_chars: usize) -> String {
    let compact: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lean_http_message_summarizes_zod_validation_arrays() {
        let body = r#"{"success":false,"error":{"name":"ZodError","message":"[{\"path\":[\"model\"],\"message\":\"Invalid input: expected string, received undefined\"},{\"path\":[\"input\"],\"message\":\"Invalid input\"}]"}}"#;
        let lean = lean_http_message(body);
        assert_eq!(
            lean,
            "model: Invalid input: expected string, received undefined (+1 more)"
        );
    }

    #[test]
    fn lean_http_message_keeps_plain_json_error_concise() {
        let body = r#"{"error":{"message":"Unsupported response_format: wav"}}"#;
        assert_eq!(lean_http_message(body), "Unsupported response_format: wav");
    }

    #[test]
    fn format_body_expands_nested_zod_json_for_console() {
        let body = r#"{"error":{"message":"[{\"path\":[\"model\"],\"message\":\"required\"}]"}}"#;
        let pretty = format_body(body);
        assert!(pretty.contains("\"path\": ["), "{pretty}");
        assert!(pretty.contains("\"model\""), "{pretty}");
    }

    #[test]
    fn redact_header_value_masks_auth_and_api_keys_only() {
        assert_eq!(
            redact_header_value("Authorization", "Bearer sk-1234567890abcd"),
            "Bearer ***abcd"
        );
        assert_eq!(
            redact_header_value("Authorization", "Bearer short"),
            "Bearer ***"
        );
        assert_eq!(
            redact_header_value("x-api-key", "secret-key-9876"),
            "***9876"
        );
        assert_eq!(redact_header_value("api-key", "abc"), "***");
        assert_eq!(
            redact_header_value("Content-Type", "application/json"),
            "application/json"
        );
    }

    #[test]
    fn format_trace_body_truncates_large_base64_audio_fields() {
        let blob = "A".repeat(400);
        let body = format!(r#"{{"output":{{"audio":{{"data":"{blob}"}}}}}}"#);
        let formatted = format_trace_body(&body);
        assert!(formatted.contains("<base64: 400 chars>"), "{formatted}");
        assert!(!formatted.contains(&blob));
    }
}
