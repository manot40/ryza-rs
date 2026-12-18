//! Diagnostic logging for developer consoles (`nsh dev`) and lean user-facing
//! error summarization.
//!
//! Full HTTP/transport/decode details (URL, status, sanitized request metadata,
//! and pretty-printed response bodies — never API keys) are emitted through
//! `log::error!` (the facade NSH's dev host forwards to the terminal), while
//! callers return concise one-line messages suitable for UI toasts.

use serde_json::Value;

/// Maximum length of a lean user-facing error summary returned to the UI.
const LEAN_MAX_CHARS: usize = 120;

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
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| {
                        p.as_str()
                            .map(str::to_owned)
                            .or_else(|| p.as_u64().map(|n| n.to_string()))
                    })
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .unwrap_or_default();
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
}
