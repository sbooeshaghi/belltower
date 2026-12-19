use super::request::message_to_openai;
use super::{
    OpenAiCompatibleProvider, OpenAiStreamChoice, OpenAiStreamDelta, OpenAiStreamResponse,
    OpenAiToolCallDelta, OpenAiToolCallFunctionDelta, StructuredOutputAccumulator,
    capture_structured_output_chunk, completion_chunks_from_sse_event,
};
use bt_core::{
    CompletionDelta, CompletionRequest, ConnectionId, Message, MessagePart, Role,
    StructuredOutputSpec, ThinkingConfig, ThinkingEffort, ToolDisplayGroup, ToolInterruptBehavior,
    ToolMetadata, ToolRiskClass, ToolSpec, traits::Provider,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::convert::Infallible;
use tokio::net::TcpListener;
use url::Url;

#[test]
fn in_stream_401s_distinguish_expiry_without_disclosing_provider_text() {
    for (event, expired) in [
        (
            json!({"error":{"code":401,"message":"API key expired."}}),
            true,
        ),
        (
            json!({"choices":[{"error":{"code":"401","message":"API key expired. PRIVATE"}}]}),
            false,
        ),
    ] {
        let error =
            completion_chunks_from_sse_event(&event.to_string(), &mut Default::default(), None)
                .unwrap_err();
        assert_eq!(error.code(), "provider_authentication");
        assert!(!error.retryable());
        assert_eq!(error.to_string().contains("expired"), expired);
        assert!(!error.to_string().contains("PRIVATE"));
    }
}

#[test]
fn in_stream_failures_report_only_the_status_and_never_finish_the_call() {
    for event in [
        json!({"error":{"code":502,"message":"PRIVATE"}}),
        json!({"choices":[{"error":{"code":"502","message":"PRIVATE"},"finish_reason":"error"}]}),
    ] {
        let error =
            completion_chunks_from_sse_event(&event.to_string(), &mut Default::default(), None)
                .unwrap_err()
                .to_string();
        assert!(error.contains("502") && !error.contains("PRIVATE"));
    }
    let unknown = r#"{"error":{"code":"PRIVATE"}}"#;
    let error =
        completion_chunks_from_sse_event(unknown, &mut Default::default(), None).unwrap_err();
    assert!(!error.to_string().contains("PRIVATE"));
    assert!(
        completion_chunks_from_sse_event(
            r#"{"error":null,"choices":[]}"#,
            &mut Default::default(),
            None
        )
        .is_ok()
    );
}

#[test]
fn only_openrouter_account_cost_is_a_reported_charge() {
    for (usage, expected) in [
        (
            json!({"cost": 0.02135, "cost_details": {"upstream_inference_cost": 0.07}}),
            Some(0.02135),
        ),
        (
            json!({"cost": 0, "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}),
            Some(0.0),
        ),
        (
            json!({"cost_details": {"upstream_inference_cost": 0.07}}),
            None,
        ),
        (json!({"cost": -1}), None),
        (json!({"cost": null}), None),
    ] {
        let data = json!({"choices": [], "usage": usage}).to_string();
        let mut router = super::reasoning::ReasoningDetails::default();
        let chunks =
            completion_chunks_from_sse_event(&data, &mut Default::default(), Some(&mut router))
                .unwrap();
        assert_eq!(
            chunks
                .iter()
                .filter_map(|c| c.reported_cost_usd)
                .collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
        let other = completion_chunks_from_sse_event(&data, &mut Default::default(), None).unwrap();
        assert!(other.iter().all(|c| c.reported_cost_usd.is_none()));
    }
}

#[test]
fn request_translation_keeps_messages() {
    let provider = OpenAiCompatibleProvider::new(
        "openai-compatible",
        Url::parse("http://127.0.0.1:11434/v1/").expect("url"),
        None,
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("local"),
        model: "qwen3:latest".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: Some(0.0),
        thinking: None,
    };

    let translated = provider.build_request(request);
    assert_eq!(translated.model, "qwen3:latest");
    assert_eq!(translated.messages.len(), 1);
    assert_eq!(translated.max_tokens, Some(256));
    assert_eq!(translated.max_completion_tokens, None);
    assert_eq!(translated.reasoning_effort, None);
}

#[test]
fn request_translation_sends_reasoning_effort_for_openai_reasoning_models() {
    let provider = OpenAiCompatibleProvider::new(
        "openai",
        Url::parse("https://api.openai.com/v1/").expect("url"),
        Some("secret".to_owned()),
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("openai"),
        model: "gpt-5.4".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: None,
        thinking: Some(ThinkingConfig {
            enabled: true,
            effort: Some(ThinkingEffort::High),
            budget_tokens: None,
            include_summaries: true,
        }),
    };

    let translated = provider.build_request(request);
    assert_eq!(translated.max_tokens, None);
    assert_eq!(translated.max_completion_tokens, Some(256));
    assert_eq!(translated.reasoning_effort, Some(ThinkingEffort::High));
}

#[test]
fn request_translation_preserves_an_explicit_effort() {
    let provider = OpenAiCompatibleProvider::new(
        "openai",
        Url::parse("https://api.openai.com/v1/").expect("url"),
        Some("secret".to_owned()),
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("openai"),
        model: "gpt-5.4-mini".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: None,
        thinking: Some(ThinkingConfig {
            enabled: true,
            effort: Some(ThinkingEffort::XHigh),
            budget_tokens: None,
            include_summaries: true,
        }),
    };

    let translated = provider.build_request(request);
    assert_eq!(translated.reasoning_effort, Some(ThinkingEffort::XHigh));
}

#[test]
fn request_translation_prepends_system_prompt() {
    let provider = OpenAiCompatibleProvider::new(
        "openai-compatible",
        Url::parse("http://127.0.0.1:11434/v1/").expect("url"),
        None,
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("local"),
        model: "qwen3:latest".to_owned(),
        system_prompt: Some("follow instructions".to_owned()),
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: Some(0.0),
        thinking: None,
    };

    let translated = provider.build_request(request);
    assert_eq!(translated.messages.len(), 2);
    assert_eq!(translated.messages[0].role, "system");
    assert_eq!(
        translated.messages[0].content,
        Some(json!("follow instructions"))
    );
    assert_eq!(translated.messages[1].role, "user");
}

#[test]
fn assistant_tool_call_messages_use_openai_tool_calls_field() {
    let translated = message_to_openai(
        "openai",
        "model",
        None,
        &Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Assistant,
            parts: vec![MessagePart::ToolCall {
                call: bt_core::ToolCall {
                    tool_name: "shell".to_owned(),
                    call_id: "call-1".to_owned(),
                    arguments: json!({"command": "pwd"}),
                },
            }],
            created_at: time::OffsetDateTime::now_utc(),
        },
    );

    assert_eq!(translated.role, "assistant");
    assert_eq!(translated.content, Some(json!("")));
    assert_eq!(translated.tool_call_id, None);
    let tool_calls = translated.tool_calls.expect("tool calls");
    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0].id, "call-1");
    assert_eq!(tool_calls[0].kind, "function");
    assert_eq!(tool_calls[0].function.name, "shell");
    assert_eq!(tool_calls[0].function.arguments, "{\"command\":\"pwd\"}");
}

#[test]
fn assistant_tool_call_messages_for_openai_compatible_backends_include_empty_content() {
    let translated = message_to_openai(
        "local",
        "model",
        None,
        &Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Assistant,
            parts: vec![MessagePart::ToolCall {
                call: bt_core::ToolCall {
                    tool_name: "shell".to_owned(),
                    call_id: "call-1".to_owned(),
                    arguments: json!({"command": "pwd"}),
                },
            }],
            created_at: time::OffsetDateTime::now_utc(),
        },
    );

    assert_eq!(translated.role, "assistant");
    assert_eq!(translated.content, Some(json!("")));
    assert_eq!(translated.tool_call_id, None);
    let tool_calls = translated.tool_calls.expect("tool calls");
    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0].id, "call-1");
    assert_eq!(tool_calls[0].kind, "function");
    assert_eq!(tool_calls[0].function.name, "shell");
    assert_eq!(tool_calls[0].function.arguments, "{\"command\":\"pwd\"}");
}

#[test]
fn tool_result_messages_include_tool_call_id_and_stringify_output() {
    let translated = message_to_openai(
        "openai",
        "model",
        None,
        &Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Tool,
            parts: vec![MessagePart::ToolResult {
                result: bt_core::ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: bt_core::ToolCallId::new("call-1"),
                    tool_name: "shell".to_owned(),
                    is_error: false,
                    output: json!({"stdout":"5","status":0}),
                    duration_ms: Some(5),
                },
            }],
            created_at: time::OffsetDateTime::now_utc(),
        },
    );

    assert_eq!(translated.role, "tool");
    assert_eq!(translated.tool_call_id.as_deref(), Some("call-1"));
    assert!(translated.tool_calls.is_none());
    assert_eq!(
        translated.content,
        Some(json!("{\"status\":0,\"stdout\":\"5\"}"))
    );
}

#[test]
fn local_reasoning_delta_fields_capture_reasoning() {
    for field in ["reasoning", "reasoning_content"] {
        let mut tool_calls = Default::default();
        let data = format!(
            r#"{{"choices":[{{"delta":{{"role":"assistant","content":"","{field}":"thinking about it"}}}}]}}"#
        );
        let chunks =
            completion_chunks_from_sse_event(&data, &mut tool_calls, None).expect("translate");
        let captured = chunks.iter().flat_map(|chunk| &chunk.deltas).any(|delta| {
            matches!(
                delta,
                CompletionDelta::AppendReasoning {
                    text: Some(text),
                    summary: false,
                    redacted: false,
                    opaque_replay: None,
                } if text == "thinking about it"
            )
        });
        assert!(captured, "delta.{field} must become reasoning");
    }
}

#[test]
fn declared_tools_request_auto_tool_choice() {
    let provider = OpenAiCompatibleProvider::new(
        "openai-compatible",
        Url::parse("http://127.0.0.1:11434/v1/").expect("url"),
        None,
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("local"),
        model: "qwen3:latest".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "count directories")],
        tools: vec![ToolSpec {
            name: "list".to_owned(),
            description: "List files and directories under the project root.".to_owned(),
            parameters_schema: json!({"type":"object"}),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: bt_core::ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec!["files".to_owned()],
                display_group: ToolDisplayGroup::Codebase,
            },
        }],
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: Some(0.0),
        thinking: None,
    };

    let translated = provider.build_request(request);
    assert_eq!(translated.tool_choice.as_deref(), Some("auto"));
    assert_eq!(translated.tools.as_ref().map(Vec::len), Some(1));
}

#[test]
fn openai_reasoning_models_use_max_completion_tokens() {
    let provider = OpenAiCompatibleProvider::new(
        "openai",
        Url::parse("https://api.openai.com/v1/").expect("url"),
        Some("test-key".to_owned()),
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("openai"),
        model: "o4-mini".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: None,
        thinking: None,
    };

    let translated = provider.build_request(request);
    assert_eq!(translated.max_tokens, None);
    assert_eq!(translated.max_completion_tokens, Some(256));
}

#[test]
fn hosted_openai_requests_enable_stream_usage() {
    let provider = OpenAiCompatibleProvider::new(
        "openai",
        Url::parse("https://api.openai.com/v1/").expect("url"),
        Some("test-key".to_owned()),
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("openai"),
        model: "o4-mini".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: None,
        thinking: None,
    };

    let translated = provider.build_request(request);
    assert!(translated.stream_options.is_some());
}

#[test]
fn hosted_openai_requests_attach_structured_output_response_format() {
    let provider = OpenAiCompatibleProvider::new(
        "openai",
        Url::parse("https://api.openai.com/v1/").expect("url"),
        Some("test-key".to_owned()),
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("openai"),
        model: "gpt-5.1".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "return json")],
        tools: Vec::new(),
        structured_output: Some(StructuredOutputSpec {
            schema_name: Some("demo_output".to_owned()),
            schema: json!({
                "type": "object",
                "properties": {
                    "answer": { "type": "string" }
                },
                "required": ["answer"],
                "additionalProperties": false
            }),
        }),
        max_tokens: Some(256),
        seed: None,
        temperature: None,
        thinking: None,
    };

    let translated = provider.build_request(request);
    let body = serde_json::to_value(translated).expect("serialize request");
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(
        body["response_format"]["json_schema"]["name"],
        "demo_output"
    );
    assert_eq!(
        body["response_format"]["json_schema"]["schema"]["type"],
        "object"
    );
    assert_eq!(body["response_format"]["json_schema"]["strict"], true);
}

#[test]
fn structured_output_capture_suppresses_text_deltas_and_emits_final_value() {
    let mut structured_output = StructuredOutputAccumulator::new(StructuredOutputSpec {
        schema_name: Some("demo_output".to_owned()),
        schema: json!({"type":"object"}),
    });

    let first = capture_structured_output_chunk(
        bt_core::CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "{\"answer\":".to_owned(),
            }],
            usage: None,
            raw: Some(json!({"id":"chunk-1"})),
        },
        &mut structured_output,
    )
    .expect("first chunk should capture")
    .expect("raw chunk should be retained");
    assert!(first.deltas.is_empty());
    assert_eq!(first.raw, Some(json!({"id":"chunk-1"})));

    let second = capture_structured_output_chunk(
        bt_core::CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "\"hello\"}".to_owned(),
            }],
            usage: Some(bt_core::TokenUsage {
                reported: Some(true),
                prompt_tokens: 1,
                completion_tokens: 2,
                total_tokens: 3,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            }),
            raw: Some(json!({"id":"chunk-2"})),
        },
        &mut structured_output,
    )
    .expect("second chunk should capture")
    .expect("usage chunk should be retained");
    assert!(second.deltas.is_empty());
    assert_eq!(
        second.usage.as_ref().map(|usage| usage.total_tokens),
        Some(3)
    );

    let usage_only = capture_structured_output_chunk(
        bt_core::CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: Vec::new(),
            usage: Some(bt_core::TokenUsage {
                reported: Some(true),
                prompt_tokens: 2,
                completion_tokens: 3,
                total_tokens: 5,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            }),
            raw: Some(json!({"id":"usage"})),
        },
        &mut structured_output,
    )
    .expect("usage-only chunk should capture")
    .expect("usage-only chunk should be retained");
    assert!(usage_only.deltas.is_empty());

    let final_chunk = structured_output
        .finish()
        .expect("structured output should parse")
        .expect("final structured delta");
    assert_eq!(final_chunk.raw, Some(json!({"id":"chunk-2"})));
    assert!(matches!(
        final_chunk.deltas.as_slice(),
        [CompletionDelta::SetStructuredOutput {
            schema_name: Some(name),
            value
        }] if name == "demo_output" && value == &json!({"answer":"hello"})
    ));
}

#[test]
fn structured_output_capture_does_not_emit_value_after_refusal() {
    let mut structured_output = StructuredOutputAccumulator::new(StructuredOutputSpec {
        schema_name: Some("demo_output".to_owned()),
        schema: json!({"type":"object"}),
    });

    let chunk = capture_structured_output_chunk(
        bt_core::CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: vec![CompletionDelta::AppendRefusal {
                text: Some("I can't comply.".to_owned()),
                provider_reason: Some("refusal".to_owned()),
                opaque_metadata: Some(Value::Null),
            }],
            usage: None,
            raw: None,
        },
        &mut structured_output,
    )
    .expect("refusal should capture")
    .expect("refusal chunk should still be emitted");
    assert!(matches!(
        chunk.deltas.as_slice(),
        [CompletionDelta::AppendRefusal { .. }]
    ));
    assert!(structured_output.finish().expect("finish").is_none());
}

#[test]
fn response_translation_attaches_raw_payload_to_a_chunk() {
    let mut tool_calls = Default::default();
    let response = serde_json::to_string(&OpenAiStreamResponse {
        choices: vec![OpenAiStreamChoice {
            delta: OpenAiStreamDelta {
                reasoning: None,
                reasoning_content: None,
                reasoning_details: None,
                content: Some("hello".to_owned()),
                refusal: None,
                tool_calls: Some(vec![OpenAiToolCallDelta {
                    index: 0,
                    id: Some("call-1".to_owned()),
                    function: Some(OpenAiToolCallFunctionDelta {
                        name: Some("read".to_owned()),
                        arguments: Some("{\"path\":\"src/lib.rs\"}".to_owned()),
                    }),
                }]),
            },
            finish_reason: Some("tool_calls".to_owned()),
        }],
        usage: None,
    })
    .expect("serialize");

    let chunks =
        completion_chunks_from_sse_event(&response, &mut tool_calls, None).expect("chunks");
    assert_eq!(chunks.len(), 5);
    assert!(chunks.iter().all(|chunk| chunk.raw.is_some()));
}

#[test]
fn sparse_tool_batches_require_an_identity_for_every_proposal() {
    let first = json!({"index":2, "id":"one", "function":{"name":"read","arguments":"{}"}});
    for invalid in [
        json!({"index":5,"function":{"name":"read"}}),
        json!({"index":5,"id":"two","function":{"arguments":"{}"}}),
        json!({"index":5,"id":" ","function":{"name":"read"}}),
        json!({"index":5,"id":"two","function":{"name":""}}),
    ] {
        let data = json!({"choices":[{"delta":{"tool_calls":[first, invalid]},"finish_reason":"tool_calls"}]});
        let error =
            completion_chunks_from_sse_event(&data.to_string(), &mut Default::default(), None)
                .unwrap_err();
        assert!(error.to_string().contains("index 5"));
    }

    let mut calls = Default::default();
    let data = json!({"choices":[{"delta":{"tool_calls":[first, {"index":5,"function":{"arguments":"{}"}}]}}]});
    completion_chunks_from_sse_event(&data.to_string(), &mut calls, None).unwrap();
    let complete = json!({"choices":[{"delta":{"tool_calls":[{"index":5,"id":"two","function":{"name":"read"}}]},"finish_reason":"tool_calls"}]});
    let chunks = completion_chunks_from_sse_event(&complete.to_string(), &mut calls, None).unwrap();
    let closed: Vec<_> = chunks
        .iter()
        .flat_map(|chunk| &chunk.deltas)
        .filter_map(|delta| match delta {
            CompletionDelta::CloseToolCall { call_id } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(closed, ["one", "two"]);
}

#[test]
fn a_token_limit_discards_incomplete_proposals_before_done() {
    let mut calls = Default::default();
    let data = json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"partial"}]},"finish_reason":"length"}]});
    let chunks = completion_chunks_from_sse_event(&data.to_string(), &mut calls, None).unwrap();
    assert!(matches!(
        chunks[0].deltas.as_slice(),
        [CompletionDelta::Finished {
            reason: bt_core::FinishReason::MaxTokens,
            ..
        }]
    ));
    assert!(
        completion_chunks_from_sse_event("[DONE]", &mut calls, None)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn response_translation_extracts_usage_chunks() {
    let mut tool_calls = Default::default();
    let response = json!({
        "choices": [],
        "usage": {
            "prompt_tokens": 12,
            "completion_tokens": 7,
            "total_tokens": 19,
            "prompt_tokens_details": {
                "cached_tokens": 3
            },
            "completion_tokens_details": {
                "reasoning_tokens": 2
            }
        }
    })
    .to_string();

    let chunks =
        completion_chunks_from_sse_event(&response, &mut tool_calls, None).expect("chunks");
    assert_eq!(chunks.len(), 1);
    let usage = chunks[0].usage.as_ref().expect("usage chunk");
    assert_eq!(usage.prompt_tokens, 12);
    assert_eq!(usage.completion_tokens, 7);
    assert_eq!(usage.total_tokens, 19);
    assert_eq!(usage.cache_read_tokens, Some(3));
    assert_eq!(usage.reasoning_tokens, Some(2));
    assert!(chunks[0].raw.is_some());
}

#[test]
fn response_translation_drops_empty_text_deltas() {
    let mut tool_calls = Default::default();
    let response = json!({
        "choices": [
            {
                "delta": {
                    "content": ""
                },
                "finish_reason": null
            }
        ]
    })
    .to_string();

    let chunks =
        completion_chunks_from_sse_event(&response, &mut tool_calls, None).expect("chunks");
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].deltas.is_empty());
    assert!(chunks[0].raw.is_some());
}

#[tokio::test]
async fn provider_streams_sse_incrementally_and_assembles_tool_calls() {
    use axum::Router;
    use axum::response::sse::{Event, Sse};
    use axum::routing::{get, post};
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions()
    -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>> {
        let events = vec![
            Event::default().data("{\"choices\":[{\"delta\":{\"reasoning\":\"fixture check\",\"content\":\"hel\"},\"finish_reason\":null}]}"),
            Event::default().data("{\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":null}]}"),
            Event::default().data("{\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"src\"}}]},\"finish_reason\":null}]}"),
            Event::default().data("{\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"/lib.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}"),
            Event::default().data("[DONE]"),
        ];
        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    let provider = OpenAiCompatibleProvider::new(
        "openai-compatible",
        Url::parse(&format!("http://{addr}/v1/")).expect("url"),
        None,
    )
    .expect("provider");

    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: ConnectionId::new("local"),
        model: "qwen3:latest".to_owned(),
        system_prompt: None,
        messages: vec![Message::text(Role::User, "hello")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(256),
        seed: None,
        temperature: Some(0.0),
        thinking: None,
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
    assert!(
        chunks
            .iter()
            .filter(|chunk| !chunk.deltas.is_empty())
            .all(|chunk| chunk.raw.is_none())
    );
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
                    } if tool_name == "read" && call_id == "call-1"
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
                matches!(delta, CompletionDelta::CloseToolCall { call_id } if call_id == "call-1")
            })
    );
}
