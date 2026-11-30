use bt_core::{
    CompletionChunk, CompletionDelta, CompletionRequest, ConnectionId, FinishReason, Message,
    MessagePart, Role, ThinkingConfig, ThinkingEffort, ToolCall, ToolCallId, ToolResultEnvelope,
    traits::Provider,
};
use bt_providers::OpenAiCompatibleProvider;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[test]
fn kimi_profile_and_readiness_do_not_depend_on_connection_name() {
    let config = bt_core::BelltowerConfig::from_embedded().unwrap();
    let mut connection = config
        .connections
        .iter()
        .find(|c| c.id.0 == "kimi")
        .unwrap()
        .clone();
    connection.id = ConnectionId::new("renamed-research-key");
    assert!(bt_providers::connection_supported(&connection));
    let provider = bt_providers::provider_for_connection(&connection, None).unwrap();
    assert_eq!(provider.provider_id(), "kimi");
    assert_eq!(connection.default_model, "kimi-k3");
}

fn request() -> CompletionRequest {
    CompletionRequest {
        connection_id: ConnectionId::new("arbitrary-name"),
        model: "kimi-k3".into(),
        system_prompt: Some("system evidence".into()),
        messages: vec![Message::text(Role::User, "23 * 47")],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: Some(4096),
        seed: None,
        temperature: Some(0.0),
        thinking: None,
    }
}

async fn fixture(
    body: Vec<u8>,
    status: u16,
) -> (
    OpenAiCompatibleProvider,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    fixture_for("kimi", body, status).await
}

async fn fixture_for(
    profile: &str,
    body: Vec<u8>,
    status: u16,
) -> (
    OpenAiCompatibleProvider,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let app = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |axum::Json(value): axum::Json<Value>| {
            captured.lock().unwrap().push(value);
            let body = body.clone();
            async move {
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    [("content-type", "text/event-stream")],
                    body,
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        OpenAiCompatibleProvider::new(profile, url, Some("must-not-be-archived".into())).unwrap(),
        requests,
        server,
    )
}

fn response_bytes(chunks: &[CompletionChunk]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for raw in chunks
        .iter()
        .filter_map(|c| c.raw.as_ref())
        .filter(|v| v["kind"] == "http_response_bytes")
    {
        assert_eq!(raw["offset"].as_u64(), Some(bytes.len() as u64));
        bytes.extend(
            raw["bytes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b.as_u64().unwrap() as u8),
        );
    }
    bytes
}

#[tokio::test]
async fn request_is_observable_before_send_and_response_bytes_are_exact() {
    let body = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"科学 🧬\",\"content\":\"1081\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n".as_bytes().to_vec();
    let (provider, requests, server) = fixture(body.clone(), 200).await;
    let mut stream = provider.stream_completion(request()).await.unwrap();
    assert!(requests.lock().unwrap().is_empty());
    let first = stream.next().await.unwrap().unwrap();
    assert!(
        requests.lock().unwrap().is_empty(),
        "request must be committed before HTTP begins"
    );
    let wire = &first.raw.as_ref().unwrap()["body"];
    assert_eq!(wire["reasoning_effort"], "max");
    assert_eq!(wire["max_completion_tokens"], 4096);
    assert!(wire.get("temperature").is_none());
    assert!(wire.get("max_tokens").is_none());
    assert_eq!(wire["stream_options"]["include_usage"], true);
    assert!(
        !serde_json::to_string(&first)
            .unwrap()
            .contains("must-not-be-archived")
    );
    let mut chunks = vec![first];
    while let Some(item) = stream.next().await {
        chunks.push(item.unwrap());
    }
    assert_eq!(response_bytes(&chunks), body);
    assert!(chunks.iter().flat_map(|c| &c.deltas).any(|d| matches!(
        d,
        CompletionDelta::Finished {
            reason: FinishReason::Stop,
            ..
        }
    )));
    assert_eq!(requests.lock().unwrap().len(), 1);
    server.abort();
}

#[tokio::test]
async fn malformed_truncated_and_http_failure_bytes_survive_before_error() {
    for (body, status) in [
        (b"data: {bad json}\n\n".to_vec(), 200),
        (
            b"data: {\"choices\":[{\"delta\":{\"reasoning\":\"check\",\"content\":\"partial\"}}]}\n\n".to_vec(),
            200,
        ),
        (b"data: [DONE]\n\n".to_vec(), 200),
        (b"data: \xff\n\n".to_vec(), 200),
        (b"data: {\"choices\":".to_vec(), 200),
        (b"quota exceeded".to_vec(), 429),
    ] {
        let (provider, _, server) = fixture(body.clone(), status).await;
        let mut stream = provider.stream_completion(request()).await.unwrap();
        let mut chunks = Vec::new();
        let mut failed = false;
        while let Some(item) = stream.next().await {
            match item {
                Ok(chunk) => chunks.push(chunk),
                Err(_) => failed = true,
            }
        }
        assert!(failed, "{body:?}");
        assert_eq!(response_bytes(&chunks), body);
        server.abort();
    }
}

#[tokio::test]
async fn kimi_efforts_reasoning_and_multiple_tool_results_are_replayed() {
    for effort in [
        ThinkingEffort::Low,
        ThinkingEffort::High,
        ThinkingEffort::Max,
    ] {
        let (provider, requests, server) = fixture(
            b"data: {\"choices\":[{\"delta\":{\"reasoning\":\"fixture check\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .to_vec(),
            200,
        )
        .await;
        let mut req = request();
        req.thinking = Some(ThinkingConfig {
            enabled: true,
            effort: Some(effort),
            budget_tokens: None,
            include_summaries: false,
        });
        req.messages.push(Message::new(
            Role::Assistant,
            vec![MessagePart::Reasoning {
                text: Some("check both facts".into()),
                redacted: false,
                opaque_replay: None,
            }],
        ));
        for id in ["one", "two"] {
            req.messages.push(Message::new(
                Role::Assistant,
                vec![MessagePart::ToolCall {
                    call: ToolCall {
                        call_id: id.into(),
                        tool_name: "lookup".into(),
                        arguments: json!({"id":id}),
                    },
                }],
            ));
            req.messages.push(Message::new(
                Role::Tool,
                vec![MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        call_id: ToolCallId::new(id),
                        tool_name: "lookup".into(),
                        is_error: false,
                        output: json!(id),
                        duration_ms: None,
                    },
                }],
            ));
        }
        // Simulate canonical export/import before continuing.
        req = serde_json::from_value(serde_json::to_value(req).unwrap()).unwrap();
        let mut stream = provider.stream_completion(req).await.unwrap();
        while let Some(chunk) = stream.next().await {
            chunk.unwrap();
        }
        let guard = requests.lock().unwrap();
        let sent = &guard[0];
        assert_eq!(
            sent["reasoning_effort"],
            serde_json::to_value(effort).unwrap()
        );
        assert_eq!(sent["messages"][2]["reasoning_content"], "check both facts");
        assert_eq!(
            sent["messages"][2]["tool_calls"].as_array().unwrap().len(),
            2
        );
        assert_eq!(sent["messages"][3]["tool_call_id"], "one");
        assert_eq!(sent["messages"][4]["tool_call_id"], "two");
        server.abort();
    }
}

#[tokio::test]
async fn kimi_rejects_unsupported_effort_instead_of_silently_ignoring_it() {
    let (provider, requests, server) = fixture(Vec::new(), 200).await;
    let mut req = request();
    req.thinking = Some(ThinkingConfig {
        enabled: true,
        effort: Some(ThinkingEffort::Medium),
        budget_tokens: None,
        include_summaries: false,
    });
    assert!(provider.stream_completion(req).await.is_err());
    assert!(requests.lock().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn token_limit_and_measured_zero_usage_are_explicit() {
    let body = b"data: {\"choices\":[{\"delta\":{\"reasoning\":\"check\",\"content\":\"partial\"},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":0,\"completion_tokens\":0,\"total_tokens\":0}}\n\ndata: [DONE]\n\n";
    let (provider, _, server) = fixture(body.to_vec(), 200).await;
    let mut stream = provider.stream_completion(request()).await.unwrap();
    let mut chunks = Vec::new();
    while let Some(chunk) = stream.next().await {
        chunks.push(chunk.unwrap());
    }
    assert!(chunks.iter().flat_map(|c| &c.deltas).any(|d| matches!(
        d,
        CompletionDelta::Finished {
            reason: FinishReason::MaxTokens,
            ..
        }
    )));
    let usage = chunks.iter().find_map(|c| c.usage.as_ref()).unwrap();
    assert_eq!(usage.reported, Some(true));
    assert_eq!(usage.total_tokens, 0);
    assert_ne!(usage, &bt_core::TokenUsage::unavailable());
    server.abort();
}

#[tokio::test]
async fn explicit_ollama_seed_is_in_wire_evidence_and_unsupported_profiles_reject_it() {
    let provider =
        OpenAiCompatibleProvider::new("ollama", "http://127.0.0.1:1/v1".parse().unwrap(), None)
            .unwrap();
    let mut seeded = request();
    seeded.model = "fixture".into();
    seeded.seed = Some(42);
    let mut stream = provider.stream_completion(seeded.clone()).await.unwrap();
    // First evidence item is produced before HTTP send; it is the exact body sent next.
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.raw.unwrap()["body"]["seed"], 42);
    for profile in ["kimi", "openai", "openai-compatible"] {
        let provider =
            OpenAiCompatibleProvider::new(profile, "http://127.0.0.1:1/v1".parse().unwrap(), None)
                .unwrap();
        assert!(provider.stream_completion(seeded.clone()).await.is_err());
    }
}

#[tokio::test]
async fn answer_without_reasoning_fails_after_preserving_evidence() {
    let body = b"data: {\"choices\":[{\"delta\":{\"content\":\"1081\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (provider, _, server) = fixture(body.to_vec(), 200).await;
    let mut stream = provider.stream_completion(request()).await.unwrap();
    let mut captured = Vec::new();
    let mut failure = None;
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => captured.push(chunk),
            Err(error) => failure = Some(error),
        }
    }
    assert!(matches!(
        failure,
        Some(bt_core::BelltowerError::MissingReasoning(_))
    ));
    assert_eq!(response_bytes(&captured), body);
    server.abort();
}

#[tokio::test]
async fn openrouter_requests_and_requires_disclosed_text() {
    for (kind, accepted) in [
        ("reasoning.text", true),
        ("reasoning.summary", false),
        ("reasoning.encrypted", false),
    ] {
        let mut detail = json!({"type":kind});
        detail[if accepted { "text" } else { "summary" }] = json!("fixture evidence");
        let data = json!({"choices":[{"delta":{"reasoning":"gateway display", "reasoning_details":[detail], "content":"1081"},"finish_reason":"stop"}]});
        let body = format!("data: {data}\n\ndata: [DONE]\n\n").into_bytes();
        let (provider, sent, server) = fixture_for("openrouter", body.clone(), 200).await;
        let mut req = request();
        req.model = "deepseek/deepseek-v3.2".into();
        let mut chunks = Vec::new();
        let mut stream = provider.stream_completion(req).await.unwrap();
        let mut failed = false;
        while let Some(result) = stream.next().await {
            match result {
                Ok(chunk) => chunks.push(chunk),
                Err(bt_core::BelltowerError::MissingReasoning(_)) => failed = true,
                Err(e) => panic!("{e}"),
            }
        }
        assert_eq!(failed, !accepted);
        assert_eq!(response_bytes(&chunks), body);
        assert_eq!(sent.lock().unwrap()[0]["reasoning"]["enabled"], true);
        server.abort();
    }
}
