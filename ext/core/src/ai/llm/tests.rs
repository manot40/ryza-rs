use super::*;
use serde_json::{Value, json};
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
                .unwrap_or_else(PoisonError::into_inner)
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
        reasoning: Reasoning::ProviderDefault,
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
        client.stream_turn(&request, &cancel, &tx),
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
    let state = events
        .iter()
        .find(|event| event.kind == "state")
        .expect("state");
    let state_json: Value =
        serde_json::from_str(state.state_json.as_deref().expect("state_json")).expect("state json");
    assert_eq!(state_json["stamina_delta"], -2);
    let order = kinds(&events);
    let at = |kind: &str| order.iter().position(|k| *k == kind);
    assert!(at("dialogue_end").is_some(), "{order:?}");
    assert!(at("dialogue_end") < at("state"), "{order:?}");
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
        client.stream_turn(&request, &cancel, &tx),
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
        client.stream_turn(&request, &cancel, &tx),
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
        client.stream_turn(&request, &cancel, &tx),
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
    let turn = tokio::spawn(async move { client.stream_turn(&request, &token, &tx).await });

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
        client.stream_turn(&request, &cancel, &tx),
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
        client.stream_turn(&request, &cancel, &tx),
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
        reasoning: "high".to_owned(),
    };
    let parsed = js.clone().into_chat_request().expect("parse");
    assert_eq!(parsed.kind, ProviderKind::Ollama);
    assert_eq!(parsed.history.len(), 2);
    assert_eq!(parsed.history[1].content, "b");
    assert_eq!(parsed.effective_temperature(), DEFAULT_TEMPERATURE);
    assert_eq!(parsed.effective_max_tokens(), DEFAULT_MAX_TOKENS);
    assert_eq!(parsed.reasoning, Reasoning::High);

    let bad_history = JsChatRequest {
        history_json: "not json".to_owned(),
        ..js.clone()
    };
    assert!(matches!(
        bad_history.into_chat_request(),
        Err(LlmError::InvalidRequest(_))
    ));

    let mut bad_provider = js;
    bad_provider.provider = "carrier-pigeon".to_owned();
    assert!(matches!(
        bad_provider.into_chat_request(),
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

fn decode(kind: ProviderKind, line: &str) -> Decoded {
    LineDecoder::new(kind).decode(line).expect("decode")
}

fn chunk(chunk: StreamChunk) -> Decoded {
    Decoded {
        chunk: Some(chunk),
        done: false,
    }
}

#[test]
fn openai_structured_reasoning_decodes_as_thinking() {
    let line = r#"data: {"choices":[{"delta":{"reasoning_content":"deep thought"}}]}"#;
    assert_eq!(
        decode(ProviderKind::OpenAiCompatible, line),
        chunk(StreamChunk::Thinking("deep thought".to_owned()))
    );
}

#[test]
fn openai_reasoning_is_read_beside_a_null_reasoning_content() {
    let line = r#"data: {"choices":[{"delta":{"content":null,"reasoning_content":null,"reasoning":"hmm"}}]}"#;
    assert_eq!(
        decode(ProviderKind::OpenAiCompatible, line),
        chunk(StreamChunk::Thinking("hmm".to_owned()))
    );
}

#[test]
fn openai_legacy_completion_text_decodes_without_a_delta() {
    let line = r#"data: {"choices":[{"text":"plain"}]}"#;
    assert_eq!(
        decode(ProviderKind::OpenAiCompatible, line),
        chunk(StreamChunk::Text("plain".to_owned()))
    );
}

#[test]
fn ollama_final_line_signals_done_with_or_without_text() {
    assert_eq!(
        decode(
            ProviderKind::Ollama,
            r#"{"message":{"content":""},"done":true}"#
        ),
        Decoded {
            chunk: None,
            done: true
        }
    );
    assert_eq!(
        decode(
            ProviderKind::Ollama,
            r#"{"message":{"content":"final"},"done":true}"#
        ),
        Decoded {
            chunk: Some(StreamChunk::Text("final".to_owned())),
            done: true
        }
    );
}

#[test]
fn keep_alives_pings_and_non_json_lines_carry_nothing() {
    for line in [
        "",
        ": keep-alive",
        "event: ping",
        "data: {\"type\":\"ping\"}",
        "data: oops",
    ] {
        assert_eq!(
            decode(ProviderKind::Anthropic, line),
            Decoded::default(),
            "{line}"
        );
    }
}

#[test]
fn provider_error_in_a_stream_line_fails_the_turn() {
    let outcome = LineDecoder::new(ProviderKind::OpenAiCompatible)
        .decode(r#"data: {"error":{"message":"overloaded","code":"busy"}}"#);
    assert_eq!(
        outcome,
        Err(LlmError::InvalidResponse("busy: overloaded".to_owned()))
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
    let fallback_body =
        r#"{"choices":[{"message":{"content":"[emotion:happy attitude:agree]\nFallback ok!"}}]}"#;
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
        .stream_turn(&req, &cancel, &tx)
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
fn reasoning_sets_provider_switches_and_leaves_generic_openai_alone() {
    let mut request = request_for(ProviderKind::Ollama, "http://localhost:11434");
    request.reasoning = Reasoning::Off;
    assert_eq!(build_body(&request, false)["think"], json!(false));
    request.reasoning = Reasoning::ProviderDefault;
    assert!(
        build_body(&request, false).get("think").is_none(),
        "no think key by default"
    );

    let mut openrouter = request_for(
        ProviderKind::OpenAiCompatible,
        "https://openrouter.ai/api/v1",
    );
    openrouter.reasoning = Reasoning::Off;
    assert_eq!(
        build_body(&openrouter, false)["reasoning"],
        json!({ "enabled": false })
    );
    openrouter.reasoning = Reasoning::ProviderDefault;
    assert!(
        build_body(&openrouter, false).get("reasoning").is_none(),
        "no reasoning key by default"
    );

    let mut gemini = request_for(
        ProviderKind::Gemini,
        "https://generativelanguage.googleapis.com",
    );
    gemini.reasoning = Reasoning::Off;
    assert_eq!(
        build_body(&gemini, false)["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        json!(0)
    );

    for request in [&mut request, &mut openrouter, &mut gemini] {
        request.reasoning = Reasoning::Low;
    }
    assert_eq!(build_body(&request, false)["think"], json!(false));
    assert_eq!(
        build_body(&openrouter, false)["reasoning"],
        json!({ "effort": "low" })
    );
    assert_eq!(
        build_body(&gemini, false)["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        json!(1024)
    );
    for request in [&mut request, &mut openrouter] {
        request.reasoning = Reasoning::parse("high");
    }
    assert!(build_body(&request, false).get("think").is_none());
    assert_eq!(
        build_body(&openrouter, false)["reasoning"],
        json!({ "effort": "high" })
    );

    let mut openai = request_for(ProviderKind::OpenAiCompatible, "http://localhost:1234/v1");
    openai.reasoning = Reasoning::Off;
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
