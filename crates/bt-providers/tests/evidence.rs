use bt_core::{
    CompletionChunk, CompletionDelta, CompletionRequest, ConnectionId, FinishReason, Message,
    MessagePart, Role, ThinkingConfig, ThinkingEffort, ToolCall, ToolCallId, ToolResultEnvelope,
    traits::Provider,
};
use bt_providers::OpenAiCompatibleProvider;
use futures_util::{StreamExt, TryStreamExt};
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
        provider_endpoint: None,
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
async fn an_expired_key_is_reported_once_without_echoing_the_response() {
    let body = br#"{"error":{"code":401,"message":"API key expired.","metadata":{"provider_name":"PRIVATE"}}}"#;
    let (provider, requests, server) = fixture_for("openrouter", body.to_vec(), 401).await;
    let mut stream = provider.stream_completion(request()).await.unwrap();
    let mut chunks = Vec::new();
    let error = loop {
        match stream.next().await.unwrap() {
            Ok(chunk) => chunks.push(chunk),
            Err(error) => break error,
        }
    };
    server.abort();
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(response_bytes(&chunks), body);
    assert_eq!(error.code(), "provider_authentication");
    assert!(!error.retryable());
    assert!(error.to_string().contains("expired"));
    assert!(!error.to_string().contains("PRIVATE"));
}

#[tokio::test]
async fn malformed_truncated_and_http_failure_bytes_survive_before_error() {
    for (body, status) in [
        (b"data: {bad json}\n\n".to_vec(), 200),
        (
            b"data: {\"choices\":[{\"delta\":{\"reasoning\":\"check\",\"content\":\"partial\"}}]}\n\n".to_vec(),
            200,
        ),
        (
            concat!(
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"one","function":{"name":"write","arguments":"{}"}},{"index":2,"id":"two"}]},"finish_reason":"tool_calls"}]}"#,
                "\n\ndata: [DONE]\n\n"
            ).as_bytes().to_vec(),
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
        assert!(!chunks.iter().flat_map(|chunk| &chunk.deltas).any(|delta|
            matches!(delta, CompletionDelta::CloseToolCall { .. })
        ));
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
                summary: false,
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
                        images: Vec::new(),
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
async fn openrouter_accepts_plain_answers_summaries_text_and_encrypted_evidence() {
    for (details, visible) in [
        (json!([]), None),
        (
            json!([{"type":"reasoning.text","text":"check"}]),
            Some(("check", false)),
        ),
        (
            json!([{"type":"reasoning.summary","summary":"overview"}]),
            Some(("overview", true)),
        ),
        (
            json!([{"type":"reasoning.encrypted","data":"signature"}]),
            None,
        ),
    ] {
        let mut delta = json!({"content":"1081"});
        if details != json!([]) {
            delta["reasoning"] = json!("mirrored header");
            delta["reasoning_details"] = details.clone();
        }
        let event = json!({"model":"lab/concrete","provider":"Observed upstream","choices":[{"delta":delta,"finish_reason":"stop"}]});
        let bytes = format!("data: {event}\n\ndata: [DONE]\n\n").into_bytes();
        let (provider, sent, server) = fixture_for("openrouter", bytes.clone(), 200).await;
        let mut req = request();
        req.thinking = None;
        let chunks: Vec<CompletionChunk> = provider
            .stream_completion(req)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert_eq!(response_bytes(&chunks), bytes);
        assert!(chunks.iter().any(
            |c| c.serving_provider.as_deref() == Some("Observed upstream")
                && c.response_model.as_deref() == Some("lab/concrete")
        ));
        assert!(sent.lock().unwrap()[0].get("provider").is_none());
        let mut displayed = Vec::new();
        for d in chunks.iter().flat_map(|c| &c.deltas) {
            if let CompletionDelta::AppendReasoning {
                text: Some(text),
                summary,
                ..
            } = d
            {
                displayed.push((text.as_str(), *summary));
            }
        }
        assert_eq!(displayed, visible.into_iter().collect::<Vec<_>>());
        assert!(
            chunks
                .iter()
                .flat_map(|c| &c.deltas)
                .any(|d| matches!(d,CompletionDelta::AppendText{text} if text=="1081"))
        );
        assert!(sent.lock().unwrap()[0].get("reasoning").is_none());
        server.abort();
    }
}

#[tokio::test]
async fn openrouter_replays_signed_details_only_to_the_originating_model_and_route() {
    let frames = [
        json!({"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.summary","index":0,"summary":"Checked "}]}}]}),
        json!({"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.summary","index":0,"summary":"units."},{"type":"reasoning.encrypted","index":1,"id":"sig","data":"opaque"}],
           "tool_calls":[{"index":0,"id":"one","type":"function","function":{"name":"lookup","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}),
    ];
    let mut body: String = frames
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect();
    body.push_str("data: [DONE]\n\n");
    let (provider, sent, server) = fixture_for("openrouter", body.as_bytes().to_vec(), 200).await;
    let mut req = request();
    req.model = "example/model".into();
    req.provider_endpoint = Some("morph/fp4".into());
    req.thinking = Some(ThinkingConfig {
        enabled: true,
        effort: Some(ThinkingEffort::High),
        budget_tokens: None,
        include_summaries: false,
    });
    let chunks: Vec<CompletionChunk> = provider
        .stream_completion(req.clone())
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(response_bytes(&chunks), body.as_bytes());
    let mut parts = Vec::new();
    for change in chunks.into_iter().flat_map(|chunk| chunk.deltas) {
        match change {
            CompletionDelta::AppendReasoning {
                text,
                summary,
                redacted,
                opaque_replay,
            } => parts.push(MessagePart::Reasoning {
                text,
                summary,
                redacted,
                opaque_replay,
            }),
            CompletionDelta::OpenToolCall {
                call_id, tool_name, ..
            } => req.messages.push(Message::new(
                Role::Assistant,
                vec![MessagePart::ToolCall {
                    call: ToolCall {
                        call_id,
                        tool_name,
                        arguments: json!({}),
                    },
                }],
            )),
            _ => (),
        }
    }
    req.messages.insert(1, Message::new(Role::Assistant, parts));
    req.messages.push(Message::new(
        Role::Tool,
        vec![MessagePart::ToolResult {
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new("one"),
                tool_name: "lookup".into(),
                is_error: false,
                output: json!("1081"),
                duration_ms: None,
            },
        }],
    ));
    req = serde_json::from_value(serde_json::to_value(req).unwrap()).unwrap();
    for (model, tag) in [
        ("example/model", Some("morph/fp4")),
        ("example/model", Some("amazon-bedrock/global")),
        ("example/model", None),
        ("example/other", Some("morph/fp4")),
    ] {
        req.model = model.into();
        req.provider_endpoint = tag.map(str::to_owned);
        let mut stream = provider.stream_completion(req.clone()).await.unwrap();
        let first = stream.next().await.unwrap().unwrap();
        let wire = &first.raw.as_ref().unwrap()["body"];
        assert_eq!(wire["reasoning"], json!({"effort":"high"}));
        let assistant = &wire["messages"][2];
        assert_eq!(assistant["tool_calls"][0]["id"], "one");
        assert_eq!(wire["messages"][3]["tool_call_id"], "one");
        assert!(assistant.get("reasoning").is_none());
        if let Some(tag) = tag {
            assert_eq!(
                wire["provider"],
                json!({"only":[tag],"allow_fallbacks":false})
            );
        } else {
            assert!(wire.get("provider").is_none());
        }
        if model == "example/model" && tag == Some("morph/fp4") {
            assert_eq!(
                assistant["reasoning_details"],
                json!([
                    {"type":"reasoning.summary","index":0,"summary":"Checked units."},
                    {"type":"reasoning.encrypted","index":1,"id":"sig","data":"opaque"}
                ])
            );
        } else {
            assert!(assistant.get("reasoning_details").is_none());
            assert!(!wire.to_string().contains("opaque"));
        }
    }
    assert_eq!(sent.lock().unwrap().len(), 1);
    server.abort();
}

#[tokio::test]
async fn images_are_encoded_in_order_for_each_native_endpoint() {
    let url: url::Url = "http://127.0.0.1:1/".parse().unwrap();
    let providers: Vec<(&str, Box<dyn Provider>)> = vec![
        (
            "chat",
            Box::new(OpenAiCompatibleProvider::new("openrouter", url.clone(), None).unwrap()),
        ),
        (
            "responses",
            Box::new(OpenAiCompatibleProvider::new("openai", url.clone(), None).unwrap()),
        ),
        (
            "messages",
            Box::new(
                bt_providers::AnthropicProvider::new("anthropic", url, Some("fixture".into()))
                    .unwrap(),
            ),
        ),
    ];
    let image =
        bt_core::ImageInput::from_bytes(include_bytes!("../../../fixtures/images/pixel.gif"))
            .unwrap();
    for (endpoint, provider) in providers {
        let mut req = request();
        req.model = if endpoint == "responses" {
            "gpt-6-astra"
        } else {
            "vision"
        }
        .into();
        req.thinking = None;
        req.temperature = None;
        req.seed = None;
        req.messages = vec![Message::new(
            Role::User,
            vec![
                MessagePart::Text {
                    text: "before".into(),
                },
                MessagePart::Image {
                    image: image.clone(),
                },
                MessagePart::Text {
                    text: "after".into(),
                },
            ],
        )];
        req.messages.push(Message::new(
            Role::Assistant,
            ["first", "second"]
                .map(|id| MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "read".into(),
                        call_id: id.into(),
                        arguments: json!({"path":"chart.gif"}),
                    },
                })
                .into(),
        ));
        for id in ["first", "second"] {
            req.messages.push(Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        call_id: ToolCallId::new(id),
                        tool_name: "read".into(),
                        output: json!({"path":"chart.gif"}),
                        duration_ms: None,
                        is_error: false,
                        images: vec![image.clone()],
                    },
                },
            ));
        }
        let mut projected = req.clone();
        projected.omit_unsupported_images();
        let mut stream = provider.stream_completion(projected).await.unwrap();
        let raw = stream.next().await.unwrap().unwrap().raw.unwrap();
        let body = raw["body"].to_string();
        assert!(!body.contains(image.data.as_deref().unwrap()));
        assert!(body.contains(image.hash.as_str()));
        assert!(body.contains("does not accept image input"));
        assert!(body.contains("images_omitted"));

        // The first stream item is the exact, pre-transport HTTP request evidence.
        let mut response = provider.stream_completion(req).await.unwrap();
        let raw = response.next().await.unwrap().unwrap().raw.unwrap();
        let body = &raw["body"];
        match endpoint {
            "chat" => {
                let m = body["messages"].as_array().unwrap();
                let user = m.iter().position(|v| v["role"] == "user").unwrap();
                assert_eq!(
                    m[user]["content"][1]["image_url"]["url"],
                    image.data_url().unwrap()
                );
                assert_eq!(m[user + 2]["tool_call_id"], "first");
                assert_eq!(m[user + 3]["tool_call_id"], "second");
                assert_eq!(
                    m[user + 4]["content"][3]["image_url"]["url"],
                    image.data_url().unwrap()
                );
            }
            "responses" => {
                let m = &body["input"];
                assert_eq!(m[0]["content"][1]["image_url"], image.data_url().unwrap());
                assert_eq!(m[0]["content"][2]["text"], "after");
                assert_eq!(m[4]["output"][1]["image_url"], image.data_url().unwrap());
            }
            _ => {
                let m = &body["messages"];
                assert_eq!(
                    m[0]["content"][1]["source"]["data"],
                    image.data.as_deref().unwrap()
                );
                assert_eq!(m[2]["content"][1]["tool_use_id"], "second");
                assert_eq!(
                    m[2]["content"][1]["content"][1]["source"]["data"],
                    image.data.as_deref().unwrap()
                );
            }
        }
    }
}

#[tokio::test]
async fn openrouter_recovers_interrupted_generation_before_returning_stream_error() {
    use axum::{
        Router,
        extract::Query,
        routing::{get, post},
    };
    use std::collections::HashMap;
    let app = Router::new()
        .route("/v1/chat/completions", post(|| async {
            ([("x-generation-id","gen-cut"),("x-request-id","wrong-tracking-id")],
                "data: {\"id\":\"gen-cut\",\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n")
        }))
        .route("/v1/generation", get(|Query(query): Query<HashMap<String,String>>, headers: axum::http::HeaderMap| async move {
            assert_eq!(query.get("id").map(String::as_str),Some("gen-cut"));
            assert_eq!(headers["authorization"],"Bearer fixture-key");
            r#"{"data":{"id":"gen-cut","upstream_inference_cost":8,"total_cost":0.01234567890123456789123}}"#
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider =
        OpenAiCompatibleProvider::new("openrouter", base, Some("fixture-key".into())).unwrap();
    let mut stream = provider.stream_completion(request()).await.unwrap();
    let mut reader = bt_core::billing_receipt::OpenRouterReceiptReader::default();
    let mut outcomes = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                if let Some(raw) = chunk.raw {
                    reader.observe(&raw);
                    if raw["kind"] == "http_response" {
                        assert_eq!(raw["generation_id"], "gen-cut");
                    }
                    if raw["kind"] == "openrouter_generation_receipt" {
                        assert!(chunk.reported_cost_usd.is_some());
                        outcomes.push("receipt");
                    }
                    assert!(!raw.to_string().contains("fixture-key"));
                }
            }
            Err(error) => {
                assert!(
                    error
                        .to_string()
                        .contains("without both finish_reason and [DONE]")
                );
                outcomes.push("error");
            }
        }
    }
    assert_eq!(outcomes, ["receipt", "error"]);
    let (_, attempt) = reader.attempts().next().unwrap();
    assert_eq!(attempt.receipt(), Some("0.01234567890123456789123"));
    server.abort();
}

#[tokio::test]
async fn openrouter_history_uses_recorded_url_and_requires_exact_generation_match() {
    use axum::{Router, extract::Query, http::StatusCode, routing::get};
    use std::collections::HashMap;
    let app = Router::new().route(
        "/api/v1/generation",
        get(|Query(query): Query<HashMap<String, String>>| async move {
            match query["id"].as_str() {
                "gen-late" => (StatusCode::NOT_FOUND, ""),
                "gen-zero" => (
                    StatusCode::OK,
                    r#"{"data":{"id":"gen-zero","total_cost":0,"upstream_inference_cost":3}}"#,
                ),
                "gen-other" => (
                    StatusCode::OK,
                    r#"{"data":{"id":"gen-unrelated","total_cost":0}}"#,
                ),
                _ => panic!("unexpected generation"),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut conn = bt_core::BelltowerConfig::from_embedded()
        .unwrap()
        .connections
        .into_iter()
        .find(|c| c.provider == "openrouter")
        .unwrap();
    conn.base_url = base.parse().unwrap();
    let url = format!("{base}/chat/completions");
    let lookup = |id| bt_providers::openrouter_generation_receipt(&conn, None, &url, id);
    assert!(lookup("gen-late").await.unwrap().is_none());
    assert_eq!(
        lookup("gen-zero").await.unwrap().unwrap()["total_cost"],
        "0"
    );
    assert!(lookup("gen-other").await.is_err());
    assert!(
        bt_providers::openrouter_generation_receipt(
            &conn,
            None,
            "https://other.example/api/v1/chat/completions",
            "gen-zero"
        )
        .await
        .is_err()
    );
    server.abort();
}

#[tokio::test]
async fn terminal_receipt_avoids_lookup_and_delayed_receipt_preserves_the_completion() {
    use axum::{
        Router,
        http::StatusCode,
        routing::{get, post},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    for cost in [Some(0), None] {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new()
            .route(
                "/chat/completions",
                post(move || async move {
                    let stop =
                        json!({"id":"gen-live","choices":[{"delta":{},"finish_reason":"stop"}]});
                    let mut usage = stop.clone();
                    usage["usage"] = json!({"cost":cost,"prompt_tokens":1,"completion_tokens":1});
                    format!("data: {stop}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
                }),
            )
            .route(
                "/generation",
                get(move || {
                    let counter = counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NOT_FOUND
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider = OpenAiCompatibleProvider::new("openrouter", base, None).unwrap();
        let chunks: Vec<_> = provider
            .stream_completion(request())
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), usize::from(cost.is_none()));
        assert_eq!(
            chunks.iter().find_map(|c| c.reported_cost_usd),
            cost.map(f64::from)
        );
        server.abort();
    }
}
