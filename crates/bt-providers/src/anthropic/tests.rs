use super::{AnthropicProvider, completion_chunks_from_sse_event, messages_to_anthropic};
use crate::SseEvent;
use axum::{
    Json, Router,
    extract::State,
    response::sse::{Event, Sse},
    routing::{get, post},
};
use bt_core::{
    CompletionDelta, CompletionRequest, ConnectionId, Message, MessagePart, Role, ThinkingConfig,
    ToolCall, ToolDisplayGroup, ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope,
    ToolRiskClass, ToolSpec, traits::Provider,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;
use url::Url;

fn sse(event: &str, data: Value) -> SseEvent {
    SseEvent {
        event: Some(event.to_owned()),
        data: data.to_string(),
    }
}

#[test]
fn thinking_stream_captures_signed_block_for_replay() {
    let mut state = super::AnthropicStreamState::default();
    let mut deltas = Vec::new();
    for event in [
        sse(
            "content_block_start",
            json!({"type":"content_block_start","index":0,
                   "content_block":{"type":"thinking","thinking":""}}),
        ),
        sse(
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,
                   "delta":{"type":"thinking_delta","thinking":"step one"}}),
        ),
        sse(
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,
                   "delta":{"type":"signature_delta","signature":"sigAAA"}}),
        ),
        sse(
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
    ] {
        for chunk in completion_chunks_from_sse_event(&event, &mut state).expect("translate") {
            deltas.extend(chunk.deltas);
        }
    }

    let opaque = deltas
        .iter()
        .find_map(|delta| match delta {
            CompletionDelta::AppendReasoning {
                opaque_replay: Some(replay),
                ..
            } => Some(replay.clone()),
            _ => None,
        })
        .expect("signed thinking block must produce a replay part");
    assert_eq!(opaque["provider"], "anthropic");
    assert_eq!(opaque["block"]["type"], "thinking");
    assert_eq!(opaque["block"]["thinking"], "step one");
    assert_eq!(opaque["block"]["signature"], "sigAAA");
    assert!(
        deltas.iter().any(|delta| matches!(delta,
            CompletionDelta::AppendReasoning { text: Some(text), opaque_replay: None, .. }
                if text == "step one")),
        "display text must still stream"
    );
}

#[test]
fn unsigned_thinking_block_produces_no_replay_part() {
    let mut state = super::AnthropicStreamState::default();
    let mut opaque_count = 0;
    for event in [
        sse(
            "content_block_start",
            json!({"type":"content_block_start","index":0,
                   "content_block":{"type":"thinking","thinking":"partial"}}),
        ),
        sse(
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
    ] {
        for chunk in completion_chunks_from_sse_event(&event, &mut state).expect("translate") {
            opaque_count += chunk
                .deltas
                .iter()
                .filter(|delta| {
                    matches!(
                        delta,
                        CompletionDelta::AppendReasoning {
                            opaque_replay: Some(_),
                            ..
                        }
                    )
                })
                .count();
        }
    }
    assert_eq!(opaque_count, 0);
}

#[test]
fn redacted_thinking_captures_opaque_data() {
    let mut state = super::AnthropicStreamState::default();
    let event = sse(
        "content_block_start",
        json!({"type":"content_block_start","index":0,
               "content_block":{"type":"redacted_thinking","data":"opaqueXYZ"}}),
    );
    let chunks = completion_chunks_from_sse_event(&event, &mut state).expect("translate");
    let replay = chunks
        .iter()
        .flat_map(|chunk| &chunk.deltas)
        .find_map(|delta| match delta {
            CompletionDelta::AppendReasoning {
                summary: false,
                redacted: true,
                opaque_replay: Some(replay),
                ..
            } => Some(replay.clone()),
            _ => None,
        })
        .expect("redacted thinking must carry replay data");
    assert_eq!(replay["block"]["type"], "redacted_thinking");
    assert_eq!(replay["block"]["data"], "opaqueXYZ");
}

#[test]
fn request_translation_merges_roles_and_maps_tools() {
    let (system, messages) = messages_to_anthropic(
        Some("system prompt".to_owned()),
        vec![
            Message::text(Role::User, "hello"),
            Message {
                participant: None,
                message_id: bt_core::MessageId::new(),
                role: Role::Assistant,
                parts: vec![MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "read".to_owned(),
                        call_id: "call-1".to_owned(),
                        arguments: json!({ "path": "src/lib.rs" }),
                    },
                }],
                created_at: time::OffsetDateTime::now_utc(),
            },
            Message {
                participant: None,
                message_id: bt_core::MessageId::new(),
                role: Role::Tool,
                parts: vec![MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        images: Vec::new(),
                        call_id: bt_core::ToolCallId::new("call-1"),
                        tool_name: "read".to_owned(),
                        is_error: false,
                        output: json!({ "content": "fn main() {}" }),
                        duration_ms: Some(1),
                    },
                }],
                created_at: time::OffsetDateTime::now_utc(),
            },
        ],
        true,
    );

    assert_eq!(system.as_deref(), Some("system prompt"));
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[0].content[0]["type"], "text");
    assert_eq!(messages[1].role, "assistant");
    assert_eq!(messages[1].content[0]["type"], "tool_use");
    assert_eq!(messages[2].role, "user");
    assert_eq!(messages[2].content[0]["type"], "tool_result");
    assert_eq!(messages[2].content[0]["tool_use_id"], "call-1");
}

#[test]
fn response_translation_attaches_raw_payload_and_flushes_tool_use() {
    let mut state = super::AnthropicStreamState::default();
    let start = completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("content_block_start".to_owned()),
            data: json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "read",
                    "input": {}
                }
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("start should parse");
    assert_eq!(start.len(), 1);
    assert!(start[0].raw.is_some());

    let delta = completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("content_block_delta".to_owned()),
            data: json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": "{\"path\":\"src/lib.rs\"}"
                }
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("delta should parse");
    assert_eq!(delta.len(), 1);
    assert!(delta[0].raw.is_some());

    let stop = completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("content_block_stop".to_owned()),
            data: json!({
                "type": "content_block_stop",
                "index": 0
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("stop should parse");
    assert!(matches!(
        stop[0].deltas.as_slice(),
        [CompletionDelta::CloseToolCall { call_id }] if call_id == "toolu_1"
    ));
    assert!(stop[0].raw.is_some());
}

#[test]
fn response_translation_carries_raw_payload_through_deferred_tool_flush() {
    let mut state = super::AnthropicStreamState::default();
    completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("content_block_start".to_owned()),
            data: json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "read",
                    "input": {}
                }
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("start should parse");

    let flushed = state.flush_all();
    assert_eq!(flushed.len(), 1);
    assert!(matches!(
        flushed[0].deltas.as_slice(),
        [CompletionDelta::CloseToolCall { call_id }] if call_id == "toolu_1"
    ));
    assert!(flushed[0].raw.is_some());
}

#[test]
fn a_tool_block_without_an_identity_fails_even_after_a_valid_proposal() {
    let mut state = super::AnthropicStreamState::default();
    let valid = sse(
        "content_block_start",
        json!({"index":0,"content_block":{"type":"tool_use","id":"a","name":"read"}}),
    );
    completion_chunks_from_sse_event(&valid, &mut state).unwrap();
    let orphan = sse(
        "content_block_delta",
        json!({"index":1,"delta":{"type":"input_json_delta","partial_json":"{}"}}),
    );
    assert!(completion_chunks_from_sse_event(&orphan, &mut state).is_err());
    assert!(completion_chunks_from_sse_event(&valid, &mut state).is_err());
    let invalid = sse(
        "content_block_start",
        json!({"index":1,"content_block":{"type":"tool_use","name":"read"}}),
    );
    assert!(completion_chunks_from_sse_event(&invalid, &mut state).is_err());
}

#[test]
fn captured_usage_stays_provisional_until_the_final_output_count() {
    let mut state = super::AnthropicStreamState::default();
    let mut snapshots = Vec::new();
    for line in include_str!("../fixtures/claude_stream.ndjson").lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        if row["type"] != "stream_event" {
            continue;
        }
        let event = sse("stream_event", row["event"].clone());
        for chunk in completion_chunks_from_sse_event(&event, &mut state).unwrap() {
            if let Some(usage) = chunk.usage {
                snapshots.push((
                    usage.completion_tokens,
                    usage.reported,
                    usage.reasoning_tokens,
                ));
            }
        }
    }
    assert_eq!(
        snapshots,
        [
            (4, Some(false), None),
            (58, Some(true), Some(48)),
            (58, Some(true), Some(48)),
        ]
    );
}

#[test]
fn response_translation_tracks_usage_snapshots() {
    let mut state = super::AnthropicStreamState::default();
    let start = completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("message_start".to_owned()),
            data: json!({
                "type": "message_start",
                "message": {
                    "usage": {
                        "input_tokens": 14,
                        "cache_read_input_tokens": 4
                    }
                }
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("start should parse");
    let start_usage = start[0].usage.as_ref().expect("usage chunk");
    assert_eq!(start_usage.reported, Some(false));
    assert_eq!(start_usage.prompt_tokens, 18);
    assert_eq!(start_usage.cache_read_tokens, Some(4));

    let delta = completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("message_delta".to_owned()),
            data: json!({
                "type": "message_delta",
                "usage": {
                    "output_tokens": 9,
                    "output_tokens_details": {
                        "reasoning_tokens": 7
                    }
                }
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("delta should parse");
    let usage = delta[0].usage.as_ref().expect("usage chunk");
    assert_eq!(usage.prompt_tokens, 18);
    assert_eq!(usage.completion_tokens, 9);
    assert_eq!(usage.total_tokens, 27);
    assert_eq!(usage.reasoning_tokens, Some(7));
}

#[test]
fn response_translation_emits_refusal_delta_from_stop_reason() {
    let mut state = super::AnthropicStreamState::default();
    let chunks = completion_chunks_from_sse_event(
        &SseEvent {
            event: Some("message_delta".to_owned()),
            data: json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": "refusal"
                }
            })
            .to_string(),
        },
        &mut state,
    )
    .expect("refusal delta should parse");

    assert!(chunks.iter().any(|chunk| {
        chunk.deltas.iter().any(|delta| {
            matches!(
                delta,
                CompletionDelta::AppendRefusal {
                    text: None,
                    provider_reason: Some(reason),
                    ..
                } if reason == "refusal"
            )
        })
    }));
    assert!(chunks.iter().all(|chunk| chunk.raw.is_some()));
}

#[tokio::test]
async fn provider_sends_expected_headers_and_streams_sse() {
    #[derive(Clone, Default)]
    struct Capture {
        body: Arc<Mutex<Option<Value>>>,
        headers: Arc<Mutex<Vec<(String, String)>>>,
    }

    async fn models() -> Json<Value> {
        Json(json!({ "data": [] }))
    }

    async fn messages(
        State(capture): State<Capture>,
        headers: axum::http::HeaderMap,
        body: String,
    ) -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>> {
        *capture.body.lock().expect("body lock") =
            Some(serde_json::from_str(&body).expect("request body"));
        *capture.headers.lock().expect("headers lock") = headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();

        let events = vec![
            Event::default().event("content_block_delta")
                .data(r#"{"type":"content_block_delta","index":2,"delta":{"type":"thinking_delta","thinking":"fixture check"}}"#),
            Event::default()
                .event("content_block_delta")
                .data("{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hel\"}}"),
            Event::default()
                .event("content_block_delta")
                .data("{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}"),
            Event::default()
                .event("content_block_start")
                .data("{\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read\",\"input\":{}}}"),
            Event::default()
                .event("content_block_delta")
                .data("{\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"src\"}}"),
            Event::default()
                .event("content_block_delta")
                .data("{\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"/lib.rs\\\"}\"}}"),
            Event::default()
                .event("content_block_stop")
                .data("{\"type\":\"content_block_stop\",\"index\":1}"),
            Event::default()
                .event("message_stop")
                .data("{\"type\":\"message_stop\"}"),
        ];

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let capture = Capture::default();
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/messages", post(messages))
        .with_state(capture.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    let provider = AnthropicProvider::new(
        "anthropic",
        Url::parse(&format!("http://{addr}/")).expect("url"),
        Some("secret-key".to_owned()),
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("anthropic"),
        model: "claude-sonnet-4-20250514".to_owned(),
        system_prompt: Some("system prompt".to_owned()),
        messages: vec![Message::text(Role::User, "hello")],
        tools: vec![ToolSpec {
            name: "read".to_owned(),
            description: "Read a file".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" }
                },
                "required": ["path"]
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: bt_core::ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec!["file".to_owned(), "read".to_owned()],
                display_group: ToolDisplayGroup::Codebase,
            },
        }],
        structured_output: None,
        max_tokens: Some(512),
        seed: None,
        temperature: Some(0.1),
        thinking: Some(ThinkingConfig {
            enabled: true,
            effort: None,
            budget_tokens: Some(256),
            include_summaries: true,
        }),
    };

    let mut stream = provider
        .stream_completion(request)
        .await
        .expect("stream completion");
    let mut chunks = Vec::new();
    while let Some(chunk) = stream.next().await {
        chunks.push(chunk.expect("chunk"));
    }

    server.abort();

    let body = capture
        .body
        .lock()
        .expect("body lock")
        .clone()
        .expect("request body should be captured");
    assert_eq!(body["model"], "claude-sonnet-4-20250514");
    assert_eq!(body["system"], "system prompt");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"][0]["text"], "hello");
    assert_eq!(body["tools"][0]["name"], "read");
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 256);

    let headers = capture.headers.lock().expect("headers lock").clone();
    assert!(
        headers
            .iter()
            .any(|(name, value)| name == "x-api-key" && value == "secret-key")
    );
    assert!(
        headers
            .iter()
            .any(|(name, value)| name == "anthropic-version" && value == "2023-06-01")
    );

    assert!(chunks.iter().any(|chunk| {
        chunk
            .deltas
            .iter()
            .any(|delta| matches!(delta, CompletionDelta::AppendText { text } if text == "hel"))
    }));
    assert!(chunks.iter().any(|chunk| {
        chunk
            .deltas
            .iter()
            .any(|delta| matches!(delta, CompletionDelta::AppendText { text } if text == "lo"))
    }));
    assert!(chunks.iter().any(|chunk| chunk.raw.is_some()));
    assert!(
        chunks
            .iter()
            .flat_map(|chunk| chunk.deltas.iter())
            .any(|delta| {
                matches!(
                    delta,
                    CompletionDelta::OpenToolCall {
                        tool_name,
                        call_id,
                        ..
                    } if tool_name == "read" && call_id == "toolu_1"
                )
            })
    );
    assert!(
        chunks
            .iter()
            .flat_map(|chunk| chunk.deltas.iter())
            .any(|delta| {
                matches!(
                    delta,
                    CompletionDelta::AppendToolCallArguments { partial_json, .. }
                        if partial_json.contains("src")
                )
            })
    );
    assert!(
        chunks
            .iter()
            .flat_map(|chunk| chunk.deltas.iter())
            .any(|delta| {
                matches!(delta, CompletionDelta::CloseToolCall { call_id } if call_id == "toolu_1")
            })
    );
}
