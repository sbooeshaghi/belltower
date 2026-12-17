use axum::{Json, Router, routing::post};
use bt_core::{BelltowerConfig, McpServerConfig, McpServerStatus, McpTransportConfig, ToolContext};
use bt_mcp::McpRegistry;
use camino::Utf8PathBuf;
use serde_json::json;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpListener;

#[tokio::test]
async fn stdio_registry_discovers_and_executes_tools() {
    let mut config = BelltowerConfig::from_embedded().expect("embedded config");
    config.mcp.servers = vec![McpServerConfig {
        name: "fixture".to_owned(),
        enabled: true,
        transport: McpTransportConfig::Stdio {
            command: env!("CARGO_BIN_EXE_fake_mcp_server").to_owned(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
        },
    }];

    let registry = McpRegistry::from_config(&config);
    let before = registry.servers().await;
    assert!(matches!(before[0].status, McpServerStatus::Configured));

    let tools = registry.registered_tools().await.expect("registered tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].descriptor.server_name, "fixture");
    assert_eq!(tools[0].descriptor.tool_name, "echo_remote");
    assert_eq!(
        tools[0].descriptor.qualified_name,
        "mcp_fixture_echo_remote"
    );

    let result = tools[0]
        .executor
        .execute(
            json!({
                "text": "hello from belltower", "call_id":"domain", "samples":[{"call_id":"nested"}]
            }),
            ToolContext::new(
                Utf8PathBuf::from("/tmp"),
                bt_core::ToolCallId::new("test-call"),
            ),
        )
        .await
        .expect("tool execution");
    assert!(!result.is_error);
    assert_eq!(result.output["echoed"], "hello from belltower");
    assert_eq!(result.call_id.0, "test-call");
    assert_eq!(
        result.output["received"],
        json!({"text":"hello from belltower","call_id":"domain","samples":[{"call_id":"nested"}]})
    );

    let after = registry.servers().await;
    assert!(matches!(after[0].status, McpServerStatus::Ready));

    registry.reload().await.expect("reload");
    let reloaded = registry
        .registered_tools()
        .await
        .expect("registered tools after reload");
    assert_eq!(
        reloaded[0].descriptor.qualified_name,
        "mcp_fixture_echo_remote"
    );
}

#[tokio::test]
async fn failing_servers_are_degraded_without_breaking_registry_listing() {
    let mut config = BelltowerConfig::from_embedded().expect("embedded config");
    config.mcp.servers = vec![McpServerConfig {
        name: "broken".to_owned(),
        enabled: true,
        transport: McpTransportConfig::Stdio {
            command: "/bin/false".to_owned(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
        },
    }];

    let registry = McpRegistry::from_config(&config);
    let tools = registry.registered_tools().await.expect("registered tools");
    assert!(tools.is_empty());

    let servers = registry.servers().await;
    assert_eq!(servers.len(), 1);
    assert!(matches!(
        servers[0].status,
        McpServerStatus::Degraded { .. }
    ));
}

#[tokio::test]
async fn stalled_stdio_discovery_is_bounded_and_recovers() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let stalls = [
        (
            "a_initializing",
            "initialize",
            temp.path().join("initialize"),
        ),
        ("b_listing", "tools/list", temp.path().join("list")),
    ];
    let server = |name: &str, args| McpServerConfig {
        name: name.to_owned(),
        enabled: true,
        transport: McpTransportConfig::Stdio {
            command: env!("CARGO_BIN_EXE_fake_mcp_server").to_owned(),
            args,
            cwd: None,
            env: BTreeMap::new(),
        },
    };
    let mut config = BelltowerConfig::from_embedded().expect("embedded config");
    config.mcp.servers = stalls
        .iter()
        .map(|(name, method, path)| {
            std::fs::write(path, "").expect("activate fixture stall");
            server(
                name,
                vec![
                    (*method).to_owned(),
                    path.to_str().expect("UTF-8 path").to_owned(),
                ],
            )
        })
        .chain([server("healthy", Vec::new())])
        .collect();

    let registry = McpRegistry::from_config(&config);
    // Both 5-second discovery deadlines must run within this window.
    let tools = tokio::time::timeout(Duration::from_secs(9), registry.registered_tools())
        .await
        .expect("tool registration must finish with stalled servers")
        .expect("registered tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].descriptor.server_name, "healthy");

    let servers = registry.servers().await;
    assert_eq!(servers.len(), 3);
    for (descriptor, (name, _, path)) in servers.iter().zip(&stalls) {
        assert_eq!(&descriptor.name, name);
        assert!(matches!(
            &descriptor.status,
            McpServerStatus::Degraded { reason } if reason.contains("discovery timed out")
        ));

        let addr: SocketAddr = std::fs::read_to_string(path)
            .expect("fixture reported its listener")
            .parse()
            .expect("fixture reached the stalled operation");
        tokio::time::timeout(Duration::from_secs(2), async {
            // The fixture keeps this port bound while the stall file is present.
            while TcpListener::bind(addr).await.is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("timed-out fixture process still holds its listener");
        std::fs::remove_file(path).expect("allow subsequent discovery to succeed");
    }

    let inventory = registry
        .inventory()
        .await
        .expect("rediscover recovered tools");
    assert_eq!(inventory.tools.len(), 3);
    assert!(
        inventory
            .servers
            .iter()
            .all(|server| matches!(server.status, McpServerStatus::Ready))
    );

    let tools = registry
        .registered_tools()
        .await
        .expect("register recovered tools");
    assert!(
        tools[0]
            .descriptor
            .qualified_name
            .starts_with("mcp__a_initializing_echo_remote_")
    );
    let outcome = tools[0]
        .executor
        .execute(
            json!({ "text": "recovered" }),
            ToolContext::new(
                Utf8PathBuf::from("/tmp"),
                bt_core::ToolCallId::new("test-call"),
            ),
        )
        .await
        .expect("call recovered server");
    assert!(!outcome.is_error);
    assert_eq!(outcome.output["echoed"], "recovered");
}

#[tokio::test]
async fn http_registry_discovers_and_executes_tools() {
    async fn rpc(Json(request): Json<serde_json::Value>) -> Json<serde_json::Value> {
        let id = request.get("id").cloned();
        let method = request
            .get("method")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "fake-http-mcp", "version": "0.1.0" }
            }),
            "tools/list" => json!({
                "tools": [{
                    "name": "echo_remote",
                    "description": "Echoes text from HTTP MCP",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string" }
                        },
                        "required": ["text"],
                        "additionalProperties": false
                    }
                }]
            }),
            "tools/call" => json!({
                "structuredContent": {
                    "echoed": request["params"]["arguments"]["text"].clone()
                },
                "isError": false
            }),
            _ => json!({}),
        };
        if let Some(id) = id {
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result,
            }))
        } else {
            Json(json!({
                "jsonrpc": "2.0",
                "result": {}
            }))
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind http mcp");
    let addr = listener.local_addr().expect("http mcp addr");
    tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/", post(rpc)))
            .await
            .expect("http mcp server");
    });

    let mut config = BelltowerConfig::from_embedded().expect("embedded config");
    config.mcp.servers = vec![McpServerConfig {
        name: "http_fixture".to_owned(),
        enabled: true,
        transport: McpTransportConfig::StreamableHttp {
            base_url: format!("http://{addr}/").parse().expect("http mcp url"),
            headers: BTreeMap::new(),
        },
    }];

    let registry = McpRegistry::from_config(&config);
    let tools = registry.registered_tools().await.expect("registered tools");
    assert_eq!(tools.len(), 1);
    assert!(
        tools[0]
            .descriptor
            .qualified_name
            .starts_with("mcp__http_fixture_echo_remote_")
    );

    let result = tools[0]
        .executor
        .execute(
            json!({
                "text": "hello over http"
            }),
            ToolContext::new(
                Utf8PathBuf::from("/tmp"),
                bt_core::ToolCallId::new("test-call"),
            ),
        )
        .await
        .expect("http tool execution");
    assert!(!result.is_error);
    assert_eq!(result.output["echoed"], "hello over http");

    let servers = registry.servers().await;
    assert!(matches!(servers[0].status, McpServerStatus::Ready));
}
