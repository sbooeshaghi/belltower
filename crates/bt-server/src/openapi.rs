use bt_protocol::{PROTOCOL_VERSION, openapi_schema_components};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteSpec {
    pub method: HttpMethod,
    pub path: &'static str,
    pub tag: &'static str,
    pub summary: &'static str,
    pub request: Option<&'static str>,
    pub response: Option<&'static str>,
    pub auth_required: bool,
}

#[must_use]
pub const fn route_specs() -> &'static [RouteSpec] {
    ROUTES
}

#[must_use]
pub fn openapi_document() -> Value {
    let mut paths = Map::new();
    for route in route_specs() {
        let entry = paths
            .entry(route.path.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let path_item = entry.as_object_mut().expect("path item must be an object");
        path_item.insert(route.method.as_str().to_owned(), operation(route));
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Belltower Server API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Public HTTP and SSE API for Belltower clients."
        },
        "servers": [
            {
                "url": "http://127.0.0.1:7400",
                "description": "Default local Belltower server"
            }
        ],
        "paths": paths,
        "components": {
            "securitySchemes": {
                "BearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            },
            "schemas": openapi_schema_components()
        },
        "x-belltower-protocol-version": PROTOCOL_VERSION,
    })
}

#[must_use]
#[allow(dead_code)]
pub fn openapi_json_pretty() -> String {
    let mut text =
        serde_json::to_string_pretty(&openapi_document()).expect("OpenAPI document serializes");
    text.push('\n');
    text
}

fn operation(route: &RouteSpec) -> Value {
    let mut operation = Map::new();
    operation.insert("summary".to_owned(), json!(route.summary));
    operation.insert("tags".to_owned(), json!([route.tag]));
    let mut parameters = path_parameters(route.path);
    let file = route.path.ends_with("/file");
    if route.path == "/connections" {
        parameters.push(json!({"name":"refresh","in":"query","schema":{"type":"boolean","default":false},"description":"Check the signed-in account for changes to its model connections before listing them."}));
    }
    if route.path.ends_with("/chat/search") {
        parameters.push(json!({"name":"q","in":"query","required":true,"schema":{"type":"string","minLength":1,"maxLength":512}}));
        parameters.push(json!({"name":"before","in":"query","description":"Exclusive journal sequence from the preceding response","schema":{"type":"integer","format":"int64"}}));
    }
    if route.method == HttpMethod::Post
        && matches!(
            route.path,
            "/sessions/{session_id}" | "/sessions/{session_id}/message"
        )
    {
        parameters.push(json!({"name":"expected_settings_revision","in":"query","schema":{"type":"integer","minimum":0},"description":"Require this revision to update settings or admit new work. A mismatch returns 409. Previously admitted messages retain their receipts."}));
    }
    if route.path == "/sessions/{session_id}/message" {
        parameters.push(json!({"name":"auto_title","in":"query","schema":{"type":"boolean","default":false},"description":"Allow one background model call for the first message to suggest a listing title outside the conversation."}));
    }
    if route.path == "/chats" {
        parameters.push(json!({"name":"activity_for","in":"query","schema":{"type":"string"},"description":"Participant whose own messages are excluded from incoming message heads"}));
    }
    if route.path.ends_with("/subagents/stream") {
        parameters.push(json!({"name":"cursors","in":"query","required":true,"style":"form","explode":true,
            "description":"Each query key is a descendant session UUID. Its value is the last applied journal sequence for that session.",
            "schema":{"type":"object","minProperties":1,"additionalProperties":{"type":"integer","format":"int64","minimum":0}}}));
    }
    if route.path.ends_with("/chat/window") {
        parameters.push(json!({"name":"through","in":"query","description":"Inclusive upper journal sequence for backfill","schema":{"type":"integer","format":"int64"}}));
    }
    if route.path.ends_with("/endpoints") {
        parameters
            .push(json!({"name":"model","in":"query","required":true,"schema":{"type":"string"}}));
    }
    if file || route.path.ends_with("/directory") {
        parameters
            .push(json!({"name":"path","in":"query","required":file,"schema":{"type":"string"}}));
        if !file {
            parameters.push(json!({"name":"after","in":"query","schema":{"type":"string"}}));
        }
    }
    operation.insert("parameters".to_owned(), json!(parameters));
    if file && route.method == HttpMethod::Post {
        operation.insert("requestBody".into(),json!({"required":true,"content":{"application/octet-stream":{"schema":{"type":"string","format":"binary"}}}}));
    }
    if route.auth_required {
        operation.insert("security".to_owned(), json!([{ "BearerAuth": [] }]));
    }
    if let Some(request) = route.request {
        operation.insert(
            "requestBody".to_owned(),
            json!({
                "required": true,
                "content": {
                    "application/json": {
                        "schema": schema_ref(request)
                    }
                }
            }),
        );
    }
    operation.insert("responses".to_owned(), responses(route));
    Value::Object(operation)
}

fn responses(route: &RouteSpec) -> Value {
    let mut responses = Map::new();
    let archive = route.path == "/sessions/{session_id}/task.bttrace";
    let file = route.path.ends_with("/file");
    let terminal = route.path == "/sessions/{session_id}/terminal";
    let success = if terminal {
        json!({"description":"Newline-delimited JSON frames: terminal ID, base64 display bytes, then close reason. Blank lines are keepalives.",
               "content":{"application/x-ndjson":{"schema":{"type":"string"}}}})
    } else if route.path.ends_with("/images/{hash}") {
        json!({"description":"Exact session image bytes","content":{"image/*":{"schema":{"type":"string","format":"binary"}}}})
    } else if file && route.method == HttpMethod::Get {
        json!({"description":"Original file bytes (up to 8 MiB)", "headers":{"X-Workspace-File-Size":{"schema":{"type":"integer"}}},"content":{"application/octet-stream":{"schema":{"type":"string","format":"binary"}}}})
    } else if archive {
        json!({"description":"Portable task archive","content":{"application/zip":{"schema":{"type":"string","format":"binary"}}}})
    } else if route.path.ends_with("/stream") {
        json!({
            "description": "Successful response",
            "content": {
                "text/event-stream": {
                    "schema": schema_ref(route.response.expect("SSE route has an envelope schema"))
                }
            }
        })
    } else {
        match route.response {
            Some(schema) => json!({
                "description": "Successful response",
                "content": {
                    "application/json": {
                        "schema": schema_ref(schema)
                    }
                }
            }),
            None => json!({ "description": "Accepted with no response body" }),
        }
    };
    let success_code = if terminal {
        "200"
    } else if file {
        if route.method == HttpMethod::Post {
            "201"
        } else {
            "200"
        }
    } else if route.path == "/sessions/{session_id}/name" {
        "204"
    } else if (!archive && route.response.is_none())
        || route.path == "/sessions/{session_id}/message"
    {
        "202"
    } else {
        "200"
    };
    responses.insert(success_code.to_owned(), success);
    responses.insert(
        "default".to_owned(),
        json!({
            "description": "Belltower error response",
            "content": {
                "application/json": {
                    "schema": schema_ref("ErrorEnvelope")
                }
            }
        }),
    );
    Value::Object(responses)
}

fn schema_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn path_parameters(path: &str) -> Vec<Value> {
    path.split('/')
        .filter_map(|segment| {
            let name = segment.strip_prefix('{')?.strip_suffix('}')?;
            Some(json!({
                "name": name,
                "in": "path",
                "required": true,
                "schema": { "type": "string" }
            }))
        })
        .collect()
}

const ROUTES: &[RouteSpec] = &[
    RouteSpec {
        method: HttpMethod::Get,
        path: "/health",
        tag: "server",
        summary: "Health check and protocol version.",
        request: None,
        response: Some("HealthResponse"),
        auth_required: false,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/server/info",
        tag: "server",
        summary: "Server version and capability metadata.",
        request: None,
        response: Some("ServerInfoResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions",
        tag: "sessions",
        summary: "List sessions.",
        request: None,
        response: Some("ListSessionsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions",
        tag: "sessions",
        summary: "Create a session.",
        request: Some("CreateSessionRequest"),
        response: Some("CreateSessionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}",
        tag: "sessions",
        summary: "Inspect a session.",
        request: None,
        response: Some("SessionInspectionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}",
        tag: "sessions",
        summary: "Update session settings with explicit branch provenance.",
        request: Some("UpdateSessionRequest"),
        response: Some("CreateSessionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/name",
        tag: "sessions",
        summary: "Rename a chat and record the change.",
        request: Some("RenameSessionRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/directory",
        tag: "sessions",
        summary: "Browse one directory of the shared workspace.",
        request: None,
        response: Some("WorkspaceDirectoryResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/file",
        tag: "sessions",
        summary: "Preview up to 8 MiB or use download=file or download=folder to retrieve a complete file or ZIP.",
        request: None,
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/file",
        tag: "sessions",
        summary: "Create a shared workspace file without replacing existing contents.",
        request: None,
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/files",
        tag: "sessions",
        summary: "Preview files visible in the session project directory.",
        request: None,
        response: Some("ProjectFilesResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/budget",
        tag: "control",
        summary: "Configure session budget limits with explicit branch provenance.",
        request: Some("UpdateSessionBudgetRequest"),
        response: Some("SessionInspectionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/{branch_id}/chat/window",
        tag: "transcript",
        summary: "Read bounded private branch messages and operator commands.",
        request: None,
        response: Some("ChatWindowResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/chat/window",
        tag: "sessions",
        summary: "Read a bounded display window with continuation context.",
        request: None,
        response: Some("ChatWindowResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/chat/events/{event_id}",
        tag: "sessions",
        summary: "Read the original journal envelope for one displayable chat event.",
        request: None,
        response: Some("EventEnvelope"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/chats",
        tag: "sessions",
        summary: "List root conversations. Optional activity_for includes the latest incoming message sequence for each chat.",
        request: None,
        response: Some("ListSessionsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/chat/search",
        tag: "sessions",
        summary: "Find literal text in chat messages and tool activity with q and an optional exclusive before sequence.",
        request: None,
        response: Some("ChatSearchResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/chat/history",
        tag: "sessions",
        summary: "Read recent chat activity, or an older page through an inclusive sequence.",
        request: None,
        response: Some("ChatHistoryResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/usage",
        tag: "sessions",
        summary: "Read this session's model requests, costs, tools, tokens, and timings.",
        request: None,
        response: Some("SessionUsageSummary"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/task-usage",
        tag: "sessions",
        summary: "Read task-wide usage and the contribution of each session in the task.",
        request: None,
        response: Some("TaskUsage"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/images/{hash}",
        tag: "sessions",
        summary: "Read a recorded session image by its prefixed SHA-256 digest.",
        request: None,
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/chat",
        tag: "sessions",
        summary: "Post an attributed message to the conversation without starting an agent turn.",
        request: Some("PostChatRequest"),
        response: Some("PostChatResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/message",
        tag: "sessions",
        summary: "Send or queue a user message.",
        request: Some("SendMessageRequest"),
        response: Some("SendMessageResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/spawn",
        tag: "sessions",
        summary: "Spawn a child session.",
        request: Some("SpawnSessionRequest"),
        response: Some("SpawnSessionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/approval-mode",
        tag: "control",
        summary: "Read chat automatic approval mode.",
        request: None,
        response: Some("ChatApprovalMode"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/approval-mode",
        tag: "control",
        summary: "Set automatic tool approval for this chat.",
        request: Some("ChatApprovalModeRequest"),
        response: Some("ChatApprovalMode"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/approve",
        tag: "control",
        summary: "Resolve a pending tool approval.",
        request: Some("ApproveToolRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/answer",
        tag: "control",
        summary: "Answer a pending operator question.",
        request: Some("AnswerToolRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches",
        tag: "branches",
        summary: "List session branches.",
        request: None,
        response: Some("BranchesResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/branches",
        tag: "branches",
        summary: "Create a session branch.",
        request: Some("CreateBranchRequest"),
        response: Some("CreateBranchResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/compact",
        tag: "branches",
        summary: "Compact branch context.",
        request: Some("CompactSessionRequest"),
        response: Some("CompactSessionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/inspect",
        tag: "branches",
        summary: "Inspect session branches.",
        request: None,
        response: Some("SessionBranchInspectionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/branches/{branch_id}/activate",
        tag: "branches",
        summary: "Activate a branch.",
        request: Some("ActivateBranchRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/{branch_id}/messages",
        tag: "transcript",
        summary: "Read branch messages.",
        request: None,
        response: Some("SessionMessagesResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/{branch_id}/messages/page",
        tag: "transcript",
        summary: "Page branch messages.",
        request: None,
        response: Some("BranchMessagesPageResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/{branch_id}/commands",
        tag: "operator",
        summary: "Read branch operator commands.",
        request: None,
        response: Some("BranchOperatorCommandsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/{branch_id}/commands/page",
        tag: "operator",
        summary: "Page branch operator commands.",
        request: None,
        response: Some("BranchOperatorCommandsPageResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/raw_chunks",
        tag: "telemetry",
        summary: "List raw provider chunks for a session.",
        request: None,
        response: Some("SessionRawChunksResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/branches/{branch_id}/turns/{turn_id}/raw_chunks/page",
        tag: "telemetry",
        summary: "Page raw provider chunks for a turn.",
        request: None,
        response: Some("TurnRawChunksPageResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/task.bttrace",
        tag: "exports",
        summary: "Download the root and its descendants as a verified .bttrace ZIP.",
        request: None,
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/export/{format}",
        tag: "exports",
        summary: "Export a session.",
        request: None,
        response: Some("SessionExportResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/export/otlp/push",
        tag: "exports",
        summary: "Push an OTLP export to a collector.",
        request: Some("PushOtlpExportRequest"),
        response: Some("PushOtlpExportResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/events",
        tag: "events",
        summary: "Replay stored session events.",
        request: None,
        response: Some("SessionEventsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/events/stream",
        tag: "events",
        summary: "Subscribe to session events as SSE.",
        request: None,
        response: Some("RawSseEnvelope"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/subagents/stream",
        tag: "events",
        summary: "Subscribe to the requested subagents of this root chat with an independent cursor per session.",
        request: None,
        response: Some("RawSseEnvelope"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/turns",
        tag: "inspection",
        summary: "Inspect session turns.",
        request: None,
        response: Some("SessionTurnsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/execution",
        tag: "inspection",
        summary: "Inspect live and replayable execution state.",
        request: None,
        response: Some("SessionExecutionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/queue/{event_id}/dispatch",
        tag: "sessions",
        summary: "Dispatch the specified pending queue head when the session is idle.",
        request: None,
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/queue",
        tag: "control",
        summary: "Inspect pending control-plane state.",
        request: None,
        response: Some("SessionQueueResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/queue/clear",
        tag: "control",
        summary: "Clear queued user messages.",
        request: None,
        response: Some("SessionQueueClearResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/tool-calls/{call_id}",
        tag: "tools",
        summary: "Inspect a tool call.",
        request: None,
        response: Some("SessionToolCallResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/search",
        tag: "inspection",
        summary: "Search canonical session history.",
        request: None,
        response: Some("SessionSearchResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/lineage",
        tag: "inspection",
        summary: "Inspect session lineage.",
        request: None,
        response: Some("SessionLineageResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/location",
        tag: "sessions",
        summary: "Find the root chat and active branch for workspace authorization.",
        request: None,
        response: Some("SessionLocation"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/approvals",
        tag: "sessions",
        summary: "List pending human tool approval events for this session and its descendants.",
        request: None,
        response: Some("TaskApprovalEvents"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/workflow",
        tag: "inspection",
        summary: "Inspect workflow state.",
        request: None,
        response: Some("SessionWorkflowResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/tree",
        tag: "inspection",
        summary: "Inspect session tree.",
        request: None,
        response: Some("SessionTreeResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/sessions/{session_id}/messages",
        tag: "transcript",
        summary: "Read active branch messages.",
        request: None,
        response: Some("SessionMessagesResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/cancel",
        tag: "control",
        summary: "Request cancellation for a session branch.",
        request: Some("CancelSessionRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/steer",
        tag: "control",
        summary: "Queue steering input for a session branch.",
        request: Some("SteerSessionRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/commands",
        tag: "operator",
        summary: "Record a durable operator command on a branch.",
        request: Some("RecordOperatorCommandRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/commands/shell",
        tag: "operator",
        summary: "Run and record an operator shell command on a branch.",
        request: Some("RunShellCommandRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/terminal",
        tag: "operator",
        summary: "Open a workspace PTY and stream its recorded display.",
        request: Some("OpenTerminalRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/sessions/{session_id}/terminal/{terminal_id}",
        tag: "operator",
        summary: "Send input, resize or close the operator's workspace PTY.",
        request: Some("ControlTerminalRequest"),
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/storage",
        tag: "operator",
        summary: "Inspect the current isolated folder's usage and the host reserve.",
        request: None,
        response: Some("StorageStatus"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/storage",
        tag: "operator",
        summary: "Set the current isolated folder limit and host free-space reserve.",
        request: Some("StorageLimits"),
        response: Some("StorageStatus"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/connections",
        tag: "providers",
        summary: "List configured connections.",
        request: None,
        response: Some("ConnectionsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/status/inspect",
        tag: "providers",
        summary: "Inspect readiness status.",
        request: None,
        response: Some("StatusInspectionResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/mcp",
        tag: "mcp",
        summary: "Inspect MCP inventory.",
        request: None,
        response: Some("McpInventoryResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/mcp/servers",
        tag: "mcp",
        summary: "List MCP servers.",
        request: None,
        response: Some("McpServersResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/mcp/tools",
        tag: "mcp",
        summary: "List MCP tools.",
        request: None,
        response: Some("McpToolsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Post,
        path: "/mcp/reload",
        tag: "mcp",
        summary: "Reload MCP configuration.",
        request: None,
        response: None,
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/models/backends",
        tag: "models",
        summary: "List model backends.",
        request: None,
        response: Some("ModelBackendsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/models/connections",
        tag: "models",
        summary: "List models by connection.",
        request: None,
        response: Some("ConnectionModelsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/models/connections/{connection_id}",
        tag: "models",
        summary: "Inspect model availability for one connection.",
        request: None,
        response: Some("ConnectionModelsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/models/connections/{connection_id}/endpoints",
        tag: "models",
        summary: "List serving endpoints and advertised parameters for a model.",
        request: None,
        response: Some("ModelEndpointsResponse"),
        auth_required: true,
    },
    RouteSpec {
        method: HttpMethod::Get,
        path: "/models/recommendations",
        tag: "models",
        summary: "List model recommendations.",
        request: None,
        response: Some("ModelRecommendationsResponse"),
        auth_required: true,
    },
];
