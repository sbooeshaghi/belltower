use super::super::OpenAiCompatibleProvider;
use super::*;
use bt_core::{
    ConnectionId, Message, MessagePart, Role, SessionExecutionConfig, ThinkingEffort, ToolCall,
    ToolCallId, ToolResultEnvelope, traits::Provider,
};

fn astra() -> CompletionRequest {
    CompletionRequest {
        connection_id: ConnectionId::new("solver"),
        provider_endpoint: None,
        model: "gpt-6-astra".into(),
        system_prompt: Some("Read the source.".into()),
        messages: vec![Message::text(Role::User, "Read the abstract.")],
        tools: vec![],
        max_tokens: Some(512),
        seed: None,
        temperature: None,
        structured_output: None,
        thinking: SessionExecutionConfig {
            reasoning_effort: Some(ThinkingEffort::Medium),
            ..Default::default()
        }
        .thinking(),
    }
}

#[test]
fn streamed_content_and_terminal_items_are_delivered_once_with_usage() {
    let mut stream = ResponseStream::default();
    let partial = json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"Reading"});
    let first = stream
        .decode(&partial, "gpt-6-astra", "solver")
        .unwrap()
        .unwrap();
    assert!(
        matches!(&first.deltas[..], [CompletionDelta::AppendReasoning { text:Some(s), summary:true,.. }] if s=="Reading")
    );
    let final_event = json!({"type":"response.completed","response":{"output":[
        {"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Reading source"}],"encrypted_content":"opaque"},
        {"type":"function_call","call_id":"call_1","name":"read","arguments":"{\"path\":\"a.xml\"}"}
    ],"usage":{"input_tokens":26,"output_tokens":7,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":3}}}});
    let final_chunk = stream
        .decode(&final_event, "gpt-6-astra", "solver")
        .unwrap()
        .unwrap();
    let usage = final_chunk.usage.unwrap();
    assert_eq!(
        (
            usage.total_tokens,
            usage.cache_read_tokens,
            usage.reasoning_tokens
        ),
        (33, Some(2), Some(3))
    );
    let [
        CompletionDelta::AppendReasoning {
            text: Some(tail), ..
        },
        CompletionDelta::AppendReasoning {
            opaque_replay: Some(replay),
            ..
        },
        CompletionDelta::OpenToolCall {
            call_id,
            tool_name,
            arguments: Some(args),
        },
        CompletionDelta::CloseToolCall { call_id: closed },
        CompletionDelta::Finished {
            reason: FinishReason::ToolUse,
            ..
        },
    ] = &final_chunk.deltas[..]
    else {
        panic!("unexpected deltas")
    };
    assert_eq!(tail, " source");
    assert_eq!((call_id.as_str(), tool_name.as_str()), ("call_1", "read"));
    assert_eq!(closed, call_id);
    assert_eq!(args["path"], "a.xml");

    let mut request = astra();
    let mut assistant = Message::text(Role::Assistant, "");
    assistant.parts = vec![
        MessagePart::Reasoning {
            text: None,
            summary: false,
            redacted: true,
            opaque_replay: Some(replay.clone()),
        },
        MessagePart::ToolCall {
            call: ToolCall {
                call_id: call_id.clone(),
                tool_name: tool_name.clone(),
                arguments: args.clone(),
            },
        },
    ];
    let mut result = Message::text(Role::Tool, "");
    result.parts = vec![MessagePart::ToolResult {
        result: ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new(call_id.clone()),
            tool_name: tool_name.clone(),
            is_error: false,
            output: json!({"body":"<p>46%</p>"}),
            duration_ms: None,
        },
    }];
    request.messages.extend([assistant, result]);
    let body = request::body(&request).unwrap();
    assert_eq!(body["reasoning"]["effort"], "medium");
    assert_eq!(body["max_output_tokens"], 512);
    assert_eq!(body["store"], false);
    assert_eq!(body["input"][1]["encrypted_content"], "opaque");
    assert_eq!(body["input"][2]["call_id"], body["input"][3]["call_id"]);
    assert_eq!(body["input"][3]["output"], r#"{"body":"<p>46%</p>"}"#);
    request.connection_id = ConnectionId::new("another");
    assert_eq!(
        request::body(&request).unwrap()["input"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    request.connection_id = ConnectionId::new("solver");
    request.model = "gpt-5.4".into();
    assert_eq!(
        request::body(&request).unwrap()["input"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_capped_response_preserves_text_without_executing_partial_calls() {
    let mut stream = ResponseStream::default();
    let event = json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"output":[
        {"type":"message","content":[{"type":"output_text","text":"part"}]},
        {"type":"function_call","arguments":"{"}]}});
    let chunk = stream.decode(&event, "m", "c").unwrap().unwrap();
    assert!(
        matches!(&chunk.deltas[..], [CompletionDelta::AppendText{text},CompletionDelta::Finished{reason:FinishReason::MaxTokens,..}] if text=="part")
    );
    assert!(stream.decode(&event, "m", "c").is_err());
    let failed = json!({"type":"response.failed","response":{"error":{"message":"failed"}}});
    assert!(ResponseStream::default().decode(&failed, "m", "c").is_err());
}

#[tokio::test]
async fn native_route_preserves_request_and_truncated_wire_evidence() {
    use axum::{Router, routing::post};
    const BODY: &str = "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"partial\"}\n\n";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let app = Router::new().route("/v1/responses", post(|| async { BODY }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = OpenAiCompatibleProvider::new("openai", url, None).unwrap();
    let mut chunks = provider.stream_completion(astra()).await.unwrap();
    let mut bytes: Vec<u8> = vec![];
    let mut partial = false;
    let mut failed = false;
    while let Some(item) = chunks.next().await {
        match item {
            Ok(chunk) => {
                if let Some(raw) = chunk.raw {
                    match raw["kind"].as_str() {
                        Some("http_request") => {
                            assert!(raw["url"].as_str().unwrap().ends_with("/v1/responses"));
                            assert_eq!(raw["body"]["reasoning"]["effort"], "medium");
                        }
                        Some("http_response_bytes") => bytes.extend(
                            serde_json::from_value::<Vec<u8>>(raw["bytes"].clone()).unwrap(),
                        ),
                        _ => {}
                    }
                }
                partial |= matches!(&chunk.deltas[..],[CompletionDelta::AppendText{text}] if text=="partial");
            }
            Err(e) => {
                assert!(e.to_string().contains("before a terminal response"));
                failed = true;
            }
        }
    }
    server.abort();
    assert!(failed && partial);
    assert_eq!(bytes, BODY.as_bytes());
}
