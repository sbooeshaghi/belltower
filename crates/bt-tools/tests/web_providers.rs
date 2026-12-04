use axum::{Json, Router, http::HeaderMap, routing::post};
use bt_core::{BelltowerConfig, SessionToolMode, ToolContext, ToolResultEnvelope};
use bt_tools::{BuiltInToolRegistry, WebSearchCredential};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn registry(app: Router, search: &str, fetch: &str) -> BuiltInToolRegistry {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let mut config = BelltowerConfig::from_embedded().unwrap();
    config.web.search_backend = Some(search.into());
    config.web.fetch_backend = fetch.into();
    let mut keys = Vec::new();
    for backend in &mut config.web.backends {
        backend.base_url = url.parse().unwrap();
        keys.push(WebSearchCredential {
            backend_id: backend.id.clone(),
            api_key: format!("test-{}", backend.id),
        });
    }
    BuiltInToolRegistry::new_with_config_and_web_credentials(
        SessionToolMode::Extended,
        &config,
        keys,
    )
}

async fn call(tools: &BuiltInToolRegistry, name: &str, args: Value) -> ToolResultEnvelope {
    tools
        .get(name)
        .unwrap()
        .execute(args, ToolContext::new(".".into()))
        .await
        .unwrap()
}

#[tokio::test]
async fn openai_uses_hosted_search_and_preserves_only_structured_sources() {
    async fn respond(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer test-openai");
        assert!(!headers.contains_key("x-api-key"));
        assert_eq!(body["input"], "paper");
        assert_eq!(body["model"], "gpt-5-mini");
        assert_eq!(body["store"], false);
        assert_eq!(body["tool_choice"], "required");
        assert_eq!(
            body["tools"],
            json!([{
                "type": "web_search", "filters": {"allowed_domains": ["example.org"]}
            }])
        );
        assert_eq!(body["include"], json!(["web_search_call.action.sources"]));
        let search = json!({
            "type": "web_search_call",
            "status": "completed",
            "action": {"type": "search", "sources": [
                {"type": "url", "url": "https://example.org/also-consulted"},
                {"type": "url", "url": "https://example.org/paper"},
                {"type": "url", "url": "https://example.org/beyond-limit"}
            ]}
        });
        let message = json!({"type": "message", "content": [{
            "type": "output_text", "text": "Uncited https://example.org/invented",
            "annotations": [{"type": "url_citation", "url": "https://example.org/paper", "title": "The paper"}]
        }]});
        Json(json!({"status": "completed", "output": [search, message]}))
    }
    let app = Router::new().route("/v1/responses", post(respond));
    let tools = registry(app, "openai", "direct_http").await;
    let specs: Vec<_> = tools
        .specs()
        .into_iter()
        .filter(|s| s.name.starts_with("web_"))
        .collect();
    assert_eq!(specs.len(), 2);
    for spec in &specs {
        assert!(
            !spec.parameters_schema["properties"]
                .as_object()
                .unwrap()
                .contains_key("backend")
        );
    }
    let result = call(
        &tools,
        "web_search",
        json!({"query":"paper","site":"https://example.org","max_results":2,"call_id":"s"}),
    )
    .await;
    assert_eq!(
        result.output,
        json!({"backend":"openai","query":"paper","result_count":2,"results":[
        {"source":"openai","url":"https://example.org/paper","title":"The paper"},
        {"source":"openai","url":"https://example.org/also-consulted"}]})
    );
}

#[tokio::test]
async fn openai_text_without_a_completed_search_is_an_attributed_error() {
    let app = Router::new().route(
        "/v1/responses",
        post(|| async {
            Json(json!({"status":"completed","output":[{"type":"message","content":[]}] }))
        }),
    );
    let tools = registry(app, "openai", "direct_http").await;
    let result = call(&tools, "web_search", json!({"query":"paper","call_id":"s"})).await;
    assert!(result.is_error);
    assert_eq!(result.output["backend"], "openai");
    assert!(
        result.output["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no completed web search")
    );
}

#[tokio::test]
async fn exa_fetch_records_bounded_extracted_text_and_honors_request_semantics() {
    const URL: &str = "https://1.1.1.1/paper";
    // An extractor can describe a file signature as ordinary text.
    const HEADER: &str = "%PDF-1.7 in a file header.\n";
    fn excerpt() -> String {
        HEADER.to_owned() + &"x".repeat(1023 - HEADER.len())
    }
    async fn respond(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(headers["x-api-key"], "test-exa");
        assert!(!headers.contains_key("authorization"));
        assert_eq!(
            body,
            json!({"urls": [URL], "text": {"maxCharacters": 1025}})
        );
        Json(json!({
            "statuses": [{"status": "success", "id": URL}],
            "results": [{"title": "Paper", "url": URL, "text": excerpt() + "δtail"}]
        }))
    }
    let app = Router::new().route("/v1/contents", post(respond));
    let tools = registry(app, "openai", "exa").await;
    let result = call(
        &tools,
        "web_fetch",
        json!({"url":URL,"max_bytes":1024,"call_id":"f"}),
    )
    .await;
    assert!(!result.is_error);
    assert_eq!(result.output["backend"], "exa");
    assert_eq!(result.output["body"], excerpt());
    assert_eq!(result.output["bytes"], 1023);
    assert_eq!(result.output["truncated"], true);
    assert_eq!(result.output["source_url"], URL);
    assert!(result.output.get("status").is_none() && result.output.get("final_url").is_none());
    for input in [
        json!({"url":URL,"format":"raw","call_id":"raw"}),
        json!({"url":"http://127.0.0.1/","call_id":"private"}),
    ] {
        let rejected = call(&tools, "web_fetch", input).await;
        assert!(rejected.is_error);
        assert_eq!(rejected.output["backend"], "exa");
    }
}

#[tokio::test]
async fn exa_renders_the_requested_format_from_the_same_provider_excerpt() {
    const SOURCE: &str = "## Results\n\n[Table 1](/table) shows **three** groups.";
    let app = Router::new().route(
        "/v1/contents",
        post(|| async {
            Json(json!({"results": [{"url":"https://1.1.1.1/paper", "text":SOURCE}]}))
        }),
    );
    let tools = registry(app, "openai", "exa").await;
    let mut digests = Vec::new();
    for (format, expected) in [
        ("text", "Results\nTable 1 shows three groups."),
        ("markdown", SOURCE),
    ] {
        let response = call(
            &tools,
            "web_fetch",
            json!({"call_id": format, "url": "https://1.1.1.1/paper", "format": format}),
        )
        .await;
        assert!(!response.is_error);
        assert_eq!(response.output["body"], expected);
        assert_eq!(response.output["format"], format);
        assert_eq!(response.output["truncated"], false);
        digests.push(response.output["content_digest"].clone());
    }
    assert_eq!(digests[0], digests[1]);
}
