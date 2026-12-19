//! Tests for bt-server HTTP contracts, SSE replay, exports, prompts, and helper behavior.

mod approval_batch;
mod terminal;
mod turn_watchdog;
mod upload;

use super::{
    AppState, build_app, build_tool_registry, queue_message_input, raw_sse_payload,
    status_for_error, write_auth_token,
};
use axum::response::sse::{Event, Sse};
use axum::routing::{get, post};
use axum::{Json, Router, extract::State};
use base64::Engine;
use bt_client::{BelltowerClient, ClientError};
use bt_core::{
    ApprovalDecision, ApprovalDecisionSource, ApprovalScope, BelltowerConfig, BelltowerError,
    BudgetConfig, CompletionDelta, CompletionSummary, ConnectionDescriptor, ConnectionId,
    ContextCompactionPhase, ContextCompactionStatus, ContextCompactionTrigger, CostBreakdown,
    ErrorClass, EventEnvelope, EventPayload, FinishReason, McpServerConfig, McpServerStatus,
    McpTransportConfig, Message, MessagePart, ModelBackendStatus, Role, SessionId,
    SessionRuntimeState, SessionToolMode, TokenUsage, ToolCall, ToolCallId, ToolOperationInitiator,
    ToolResultEnvelope, TurnId, TurnStartSource,
};
use bt_protocol::{
    ActivateBranchRequest, AnswerToolRequest, ApproveToolRequest, BranchMessagesPageResponse,
    BranchOperatorCommandsPageResponse, BranchOperatorCommandsResponse, BranchesResponse,
    CancelSessionRequest, CompactSessionRequest, CompactSessionResponse, ConnectionModelsResponse,
    CreateBranchRequest, CreateBranchResponse, CreateSessionRequest, CreateSessionResponse,
    ErrorEnvelope, ExportFormat, McpInventoryResponse, McpServersResponse, McpToolsResponse,
    ModelBackendsResponse, ModelRecommendationsResponse, PROTOCOL_HEADER, PROTOCOL_VERSION,
    PushOtlpExportRequest, PushOtlpExportResponse, RawSseEnvelope, RecordOperatorCommandRequest,
    RunShellCommandRequest, SendMessageOutcome, SendMessageRequest, SendMessageResponse,
    ServerInfoResponse, SessionBranchInspectionResponse, SessionEventsResponse,
    SessionExecutionResponse, SessionExportResponse, SessionInspectionResponse,
    SessionMessagesResponse, SessionQueueClearResponse, SessionQueueResponse,
    SessionRawChunksResponse, SessionToolCallResponse, SessionTreeResponse, SessionTurnsResponse,
    SessionWorkflowResponse, SpawnSessionRequest, SpawnSessionResponse, SteerSessionRequest,
    TurnRawChunksPageResponse, UpdateSessionBudgetRequest, UpdateSessionRequest,
};
use bt_providers::SseParser;
use bt_runtime::BelltowerRuntime;
use opentelemetry_proto::tonic::collector::trace::v1::{
    ExportTracePartialSuccess, ExportTraceServiceRequest, ExportTraceServiceResponse,
};
use prost::Message as _;
use reqwest::{Client, Method, Response, StatusCode};
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

struct TestServer {
    project_root: String,
    base_url: String,
    token: String,
    runtime: Arc<BelltowerRuntime>,
    _temp_dir: Option<TempDir>,
    handle: JoinHandle<()>,
    process: Option<(
        tokio::sync::oneshot::Sender<()>,
        std::thread::JoinHandle<()>,
    )>,
}

impl TestServer {
    fn approval_seq(&self, session_id: SessionId) -> i64 {
        let pending = self.runtime.pending_approvals(session_id).unwrap();
        assert_eq!(pending.len(), 1);
        pending[0].request_seq
    }

    fn input_seq(&self, session_id: SessionId) -> i64 {
        let pending = self.runtime.pending_inputs(session_id).unwrap();
        assert_eq!(pending.len(), 1);
        pending[0].request_seq
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn request(&self, client: &Client, method: Method, path: &str) -> reqwest::RequestBuilder {
        client
            .request(method, self.url(path))
            .bearer_auth(&self.token)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
    }
}

fn api_client(server: &TestServer) -> BelltowerClient {
    BelltowerClient::new_with_auth_token(
        server.base_url.parse().expect("server base url"),
        server.token.clone(),
    )
    .expect("api client")
}

/// Message dispatch is asynchronous: send/approve/answer return 202 once the
/// turn is durably admitted, before the turn runs. Tests call this after any
/// dispatching POST to wait until the runtime settles (no running turn, no
/// queued messages) before observing messages/events/turns/exports.
async fn settle(api: &BelltowerClient, session_id: SessionId) -> SessionRuntimeState {
    api.wait_for_session_settle(session_id, std::time::Duration::from_secs(15))
        .await
        .expect("session settles")
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
        if let Some((stop, thread)) = self.process.take() {
            drop(stop);
            thread.join().expect("test server stopped");
        }
    }
}

struct MockProvider {
    base_url: String,
    handle: JoinHandle<()>,
    requests: Option<Arc<Mutex<Vec<Value>>>>,
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct ControlledStreamProvider {
    base_url: String,
    request_seen: tokio::sync::watch::Receiver<bool>,
    release_stream: tokio::sync::watch::Sender<bool>,
    handle: JoinHandle<()>,
}

impl Drop for ControlledStreamProvider {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Clone)]
struct ControlledStreamProviderState {
    request_seen: tokio::sync::watch::Sender<bool>,
    release_stream: tokio::sync::watch::Sender<bool>,
}

#[derive(Clone)]
struct CapturedOtlpRequest {
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

#[derive(Clone)]
struct MockOtlpCollectorResponse {
    status: StatusCode,
    content_type: Option<String>,
    body: Vec<u8>,
}

impl MockOtlpCollectorResponse {
    fn empty_ok() -> Self {
        Self {
            status: StatusCode::OK,
            content_type: None,
            body: Vec::new(),
        }
    }

    fn protobuf_ok(body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::OK,
            content_type: Some("application/x-protobuf".to_owned()),
            body,
        }
    }

    fn json_ok(body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::OK,
            content_type: Some("application/json".to_owned()),
            body,
        }
    }
}

#[test]
fn write_auth_token_creates_parent_directories() {
    let temp_dir = TempDir::new().expect("temp dir");
    let token_path = temp_dir
        .path()
        .join("server-auth/http_127_0_0_1_7400.token");

    write_auth_token(&token_path, "test-token").expect("write auth token");

    assert_eq!(
        std::fs::read_to_string(&token_path).expect("read token"),
        "test-token"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&token_path)
                .expect("token metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[cfg(unix)]
#[test]
fn write_auth_token_atomically_replaces_a_permissive_file_as_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let temp_dir = TempDir::new().expect("temp dir");
    let token_path = temp_dir.path().join("server-auth.token");
    std::fs::write(&token_path, "old-token").expect("seed token");
    std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o644))
        .expect("make seed permissive");

    write_auth_token(&token_path, "replacement-token").expect("replace auth token");

    assert_eq!(
        std::fs::read_to_string(&token_path).expect("read replacement"),
        "replacement-token"
    );
    assert_eq!(
        std::fs::metadata(&token_path)
            .expect("replacement metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

struct MockOtlpCollector {
    base_url: String,
    captured: Arc<Mutex<Option<CapturedOtlpRequest>>>,
    handle: JoinHandle<()>,
}

impl Drop for MockOtlpCollector {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct SseReader {
    response: Response,
    parser: SseParser,
    buffered: VecDeque<bt_providers::SseEvent>,
}

impl SseReader {
    fn new(response: Response) -> Self {
        Self {
            response,
            parser: SseParser::new(),
            buffered: VecDeque::new(),
        }
    }

    async fn next(&mut self) -> RawSseEnvelope {
        loop {
            if let Some(event) = self.buffered.pop_front() {
                return serde_json::from_str(&event.data).expect("valid raw sse envelope");
            }

            let chunk = self
                .response
                .chunk()
                .await
                .expect("stream chunk")
                .expect("stream should stay open");
            self.buffered
                .extend(self.parser.push(chunk.as_ref()).expect("valid SSE"));
        }
    }
}

async fn assert_error_response(
    response: Response,
    status: StatusCode,
    class: ErrorClass,
) -> ErrorEnvelope {
    assert_eq!(response.status(), status);
    assert_eq!(
        response
            .headers()
            .get(PROTOCOL_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_VERSION)
    );
    let envelope: ErrorEnvelope = response.json().await.expect("error envelope");
    assert_eq!(envelope.class, class);
    assert!(!envelope.code.is_empty());
    envelope
}

fn assert_client_api_error(error: ClientError, status: StatusCode, class: ErrorClass) {
    match error {
        ClientError::Api {
            status: actual_status,
            class: actual_class,
            code,
            message,
            ..
        } => {
            assert_eq!(actual_status, status);
            assert_eq!(actual_class, class);
            assert!(code.as_deref().is_some_and(|value| !value.is_empty()));
            assert!(!message.is_empty());
        }
        other => panic!("unexpected client error: {other:?}"),
    }
}

#[tokio::test]
async fn health_is_public_and_protected_routes_require_auth() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let health = client
        .get(server.url("health"))
        .send()
        .await
        .expect("health request");
    assert_eq!(health.status(), StatusCode::OK);

    let protected = client
        .get(server.url("sessions"))
        .send()
        .await
        .expect("protected request");
    assert_eq!(protected.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        protected
            .headers()
            .get(PROTOCOL_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_VERSION)
    );
    let envelope: ErrorEnvelope = protected.json().await.expect("auth envelope");
    assert_eq!(envelope.class, ErrorClass::Auth);
    assert_eq!(envelope.code, "unauthorized");

    let metadata = client
        .get(server.url("server/info"))
        .send()
        .await
        .expect("server info request");
    assert_eq!(metadata.status(), StatusCode::UNAUTHORIZED);

    let bad_token = client
        .get(server.url("sessions"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .expect("bad token request");
    assert_eq!(bad_token.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        bad_token
            .headers()
            .get(PROTOCOL_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_VERSION)
    );

    let with_auth = client
        .get(server.url("sessions"))
        .bearer_auth(&server.token)
        .send()
        .await
        .expect("authorized request");
    assert_eq!(with_auth.status(), StatusCode::OK);
}

#[tokio::test]
async fn server_info_reports_versions_and_capabilities() {
    let mut config = BelltowerConfig::from_embedded().expect("config");
    config.defaults.default_connection = ConnectionId::new("local");
    let server = spawn_server(config).await;
    let connections = api_client(&server).connections().await.unwrap();
    assert_eq!(connections.default_connection, ConnectionId::new("local"));
    let client = Client::new();

    let info: ServerInfoResponse = server
        .request(&client, Method::GET, "server/info")
        .send()
        .await
        .expect("server info request")
        .json()
        .await
        .expect("server info body");
    assert_eq!(info.workspace_root, None);
    assert_eq!(info.server_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.protocol_version, PROTOCOL_VERSION);
    assert_eq!(
        info.supported_protocol_versions,
        vec![PROTOCOL_VERSION.to_owned()]
    );
    assert!(info.capabilities.approvals);
    assert!(info.capabilities.pending_input);
    assert!(info.capabilities.session_queue);
    assert!(info.capabilities.workflow_inspection);
    assert!(info.capabilities.lineage_inspection);
    assert!(info.capabilities.raw_chunk_paging);
    assert!(info.capabilities.exports);
    assert!(info.capabilities.mcp_inventory);
    assert!(info.capabilities.mcp_reload);
    assert!(info.capabilities.spawn_session);
}

#[test]
fn api_error_status_tracks_error_class() {
    assert_eq!(
        status_for_error(&BelltowerError::Config("bad config".to_owned())),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status_for_error(&BelltowerError::Auth("bad auth".to_owned())),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_for_error(&BelltowerError::Provider("provider down".to_owned())),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        status_for_error(&BelltowerError::Protocol("bad request".to_owned())),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status_for_error(&BelltowerError::Tool("bad tool args".to_owned())),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status_for_error(&BelltowerError::Storage("disk full".to_owned())),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        status_for_error(&BelltowerError::NotFound("missing".to_owned())),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn protocol_negotiation_accepts_current_or_missing_version_and_rejects_unknown() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let missing_version = client
        .get(server.url("sessions"))
        .bearer_auth(&server.token)
        .send()
        .await
        .expect("missing protocol header request");
    assert_eq!(missing_version.status(), StatusCode::OK);

    let current_version = client
        .get(server.url("sessions"))
        .bearer_auth(&server.token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
        .send()
        .await
        .expect("current protocol header request");
    assert_eq!(current_version.status(), StatusCode::OK);

    let unsupported = client
        .get(server.url("sessions"))
        .bearer_auth(&server.token)
        .header(PROTOCOL_HEADER, "belltower.v999")
        .send()
        .await
        .expect("unsupported protocol request");
    assert_eq!(unsupported.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        unsupported
            .headers()
            .get(PROTOCOL_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_VERSION)
    );
    let envelope: ErrorEnvelope = unsupported.json().await.expect("protocol envelope");
    assert_eq!(envelope.class, ErrorClass::Protocol);
    assert_eq!(envelope.code, "unsupported_protocol_version");
}

#[tokio::test]
async fn api_errors_include_protocol_header_and_typed_envelope() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let response = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}", SessionId::new()),
        )
        .send()
        .await
        .expect("api error response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response
            .headers()
            .get(PROTOCOL_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_VERSION)
    );
    let envelope: ErrorEnvelope = response.json().await.expect("api error envelope");
    assert_eq!(envelope.class, ErrorClass::NotFound);
    assert_eq!(envelope.code, "not_found");
}

// 5.4 scenario -> ErrorClass mapping:
// bad auth -> Auth; missing session -> NotFound; malformed request -> Protocol;
// protocol-version mismatch -> Protocol; storage-unavailable simulation -> Storage.
// Storage failures during a dispatched turn are observed durably (session.error
// event + failed turn) rather than as an HTTP status on the send POST.
#[tokio::test]
async fn error_envelope_matrix_pins_client_visible_error_classes() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let api = api_client(&server);

    let bad_auth_client =
        BelltowerClient::new_with_auth_token(server.base_url.parse().expect("url"), "bad-token")
            .expect("bad auth client");
    assert_client_api_error(
        bad_auth_client
            .list_sessions()
            .await
            .expect_err("bad auth should fail"),
        StatusCode::UNAUTHORIZED,
        ErrorClass::Auth,
    );

    assert_client_api_error(
        api.inspect_session(SessionId::new())
            .await
            .expect_err("missing session should fail"),
        StatusCode::NOT_FOUND,
        ErrorClass::NotFound,
    );

    let malformed_request = client
        .post(server.url("sessions"))
        .bearer_auth(&server.token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{")
        .send()
        .await
        .expect("malformed request");
    assert_error_response(
        malformed_request,
        StatusCode::BAD_REQUEST,
        ErrorClass::Protocol,
    )
    .await;

    let protocol_mismatch = client
        .get(server.url("sessions"))
        .bearer_auth(&server.token)
        .header(PROTOCOL_HEADER, "belltower.v999")
        .send()
        .await
        .expect("protocol mismatch request");
    assert_error_response(
        protocol_mismatch,
        StatusCode::BAD_REQUEST,
        ErrorClass::Protocol,
    )
    .await;

    let mock_provider = spawn_controlled_stream_provider().await;
    let storage_server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let storage_api = api_client(&storage_server);
    let created = storage_api
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: storage_server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("error-matrix-storage".to_owned()),
            objective: None,
            budget: None,
        })
        .await
        .expect("create storage session");

    let sent = storage_api
        .send_message(
            created.session.session_id,
            &SendMessageRequest {
                branch_id: created.branch.branch_id,
                message: Message::text(Role::User, "hello"),
            },
        )
        .await
        .expect("send message");
    assert_eq!(sent.outcome, SendMessageOutcome::Dispatched);

    let mut request_seen = mock_provider.request_seen.clone();
    while !*request_seen.borrow_and_update() {
        request_seen
            .changed()
            .await
            .expect("provider request starts");
    }

    storage_server
        .runtime
        .inject_next_store_append_error_for_test("matrix storage failure");
    mock_provider
        .release_stream
        .send(true)
        .expect("release provider stream");

    settle(&storage_api, created.session.session_id).await;
    let turns = storage_api
        .session_turns(created.session.session_id)
        .await
        .expect("session turns");
    assert_eq!(
        turns.turns.last().and_then(|turn| turn.status.as_deref()),
        Some("failed")
    );
    let events = storage_api
        .session_events(created.session.session_id, None)
        .await
        .expect("session events");
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionError { class, code, .. }
            if *class == ErrorClass::Storage && code == "storage_error"
    )));
}

#[tokio::test]
async fn native_admission_binds_an_existing_directory_before_creating_the_chat() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let client = Client::new();
    let root = std::path::Path::new(&server.project_root);
    let file = root.join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let create = |path: &std::path::Path| {
        server.request(&client, Method::POST, "sessions")
        .json(&json!({"project_root": path, "connection_id": "local", "display_name": "Experiment"})).send()
    };
    for invalid in [
        std::path::Path::new("."),
        file.as_path(),
        &root.join("missing"),
    ] {
        assert_error_response(
            create(invalid).await.unwrap(),
            StatusCode::BAD_REQUEST,
            ErrorClass::Protocol,
        )
        .await;
    }
    assert!(server.runtime.list_chats().unwrap().is_empty());
    let created: CreateSessionResponse = create(&root.join("."))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        created.session.project_root.as_std_path(),
        root.canonicalize().unwrap()
    );
}

#[tokio::test]
async fn private_creation_retries_survive_concurrent_delivery_and_restart() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("chat.sqlite");
    let open = || spawn_server_with_database_path(BelltowerConfig::from_embedded().unwrap(), &db);
    let server = open().await;
    let api = api_client(&server);
    let request_id = uuid::Uuid::new_v4();
    let request: CreateSessionRequest = serde_json::from_value(json!({
        "request_id": request_id, "project_root": server.project_root,
        "connection_id": "local", "approval_mode": "auto"
    }))
    .unwrap();
    let (a, b) = tokio::join!(api.create_session(&request), api.create_session(&request));
    let first = a.unwrap();
    let other = b.unwrap();
    let id = first.session.session_id;
    assert_ne!(id.0, request_id);
    assert_eq!(other.session.session_id, id);
    assert_eq!(other.branch.branch_id, first.branch.branch_id);
    assert!(server.runtime.session_approval_is_auto(id));
    let active = server
        .runtime
        .create_branch(id, first.branch.branch_id, None, true, None)
        .unwrap();
    let history = api.session_events(id, None).await.unwrap().events;
    drop(server);

    let server = open().await;
    let api = api_client(&server);
    let retry = api.create_session(&request).await.unwrap();
    assert_eq!(retry.session.session_id, id);
    assert_eq!(retry.branch.branch_id, first.branch.branch_id);
    assert_eq!(
        server
            .runtime
            .default_branch(id)
            .unwrap()
            .unwrap()
            .branch_id,
        active.branch_id
    );
    assert!(!server.runtime.session_approval_is_auto(id));
    assert_eq!(api.session_events(id, None).await.unwrap().events, history);
    let client = Client::new();
    for (field, value) in [
        ("project_root", json!(tmp.path())),
        ("approval_mode", json!("prompt")),
        ("model_id", json!("changed")),
    ] {
        let mut changed = serde_json::to_value(&request).unwrap();
        changed[field] = value;
        let response = server
            .request(&client, Method::POST, "sessions")
            .json(&changed)
            .send()
            .await
            .unwrap();
        let error =
            assert_error_response(response, StatusCode::CONFLICT, ErrorClass::Protocol).await;
        assert_eq!(error.code, "chat_request_conflict");
    }
    assert_eq!(server.runtime.list_chats().unwrap().len(), 1);
}

#[tokio::test]
async fn unnamed_chats_share_project_files_and_rename_without_changing_identity() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("measurements.csv"), "signal\n2\n4\n9\n").unwrap();
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let api = api_client(&server);
    let request = CreateSessionRequest {
        request_id: None,
        execution: None,
        approval_mode: None,
        project_root: project.path().to_str().unwrap().into(),
        connection_id: ConnectionId::new("local"),
        model_id: None,
        tool_mode: None,
        display_name: None,
        objective: None,
        budget: None,
    };
    let a = api.create_session(&request).await.unwrap();
    let b = api.create_session(&request).await.unwrap();
    for chat in [&a, &b] {
        let preview = api.project_files(chat.session.session_id).await.unwrap();
        assert_eq!(preview.files, ["measurements.csv"]);
        assert!(!preview.limited);
    }
    let id = a.session.session_id;
    let mut rename = bt_protocol::RenameSessionRequest {
        branch_id: a.branch.branch_id,
        display_name: "QC".into(),
    };
    api.rename_session(id, &rename).await.unwrap();
    rename.display_name = "   ".into();
    assert!(api.rename_session(id, &rename).await.is_err());
    let listed = api.list_chats().await.unwrap();
    assert!(
        listed
            .sessions
            .iter()
            .any(|s| s.session_id == id && s.display_name.as_deref() == Some("QC"))
    );
    let journal = api.session_events(id, None).await.unwrap();
    assert_eq!(journal.events.iter().filter(|e| matches!(&e.payload,
        EventPayload::OperatorCommandRecorded { command_type, output, .. } if command_type == "rename" && output == "QC")).count(), 1);
}

#[tokio::test]
async fn truncated_title_keeps_trailing_usage_but_never_renames_chat() {
    let provider = spawn_mock_interrupt_provider(0, &["Truncated", "Truncated"]).await;
    let server = spawn_server(config_for_mock_provider(&provider.base_url)).await;
    let api = api_client(&server);
    let text = "My question";
    let created = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root":server.project_root, "connection_id":"local",
                "model_id":"limited-title", "display_name":text
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = created.session.session_id;
    server
        .request(
            &Client::new(),
            Method::POST,
            &format!("sessions/{id}/message?auto_title=true"),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, text),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    settle(&api, id).await;
    tokio::time::timeout(std::time::Duration::from_secs(4), async {
        while api
            .task_usage(id)
            .await
            .unwrap()
            .title_usage
            .and_then(|t| t.tokens)
            != Some(15)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        api.list_chats().await.unwrap().sessions[0]
            .display_name
            .as_deref(),
        Some(text)
    );
    assert_eq!(provider.requests.as_ref().unwrap().lock().unwrap().len(), 2);
}

#[tokio::test]
async fn suggested_chat_title_is_once_only_and_stays_out_of_the_journal() {
    let answers = ["First title", "Second title"];
    let provider = spawn_mock_interrupt_provider(0, &answers).await;
    let mut config = config_for_mock_provider(&provider.base_url);
    config.billing_rates.push(bt_core::BillingRate {
        connection: ConnectionId::new("local"),
        model: "chosen-model".into(),
        input: 1.into(),
        output: 2.into(),
        cache_read: None,
        cache_write: None,
        reasoning: None,
    });
    let server = spawn_server(config).await;
    let api = api_client(&server);
    let project = TempDir::new().unwrap();
    let text = "Can you compare the two counts?";
    let created = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root":project.path(), "connection_id":"local",
                "model_id":"chosen-model", "display_name":text
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = created.session.session_id;
    let branch_id = created.branch.branch_id;
    let first = SendMessageRequest {
        branch_id,
        message: Message::text(Role::User, text),
    };
    let client = Client::new();
    for _ in 0..2 {
        let response = server
            .request(
                &client,
                Method::POST,
                &format!("sessions/{id}/message?auto_title=true"),
            )
            .json(&first)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
    }
    settle(&api, id).await;
    let title = tokio::time::timeout(std::time::Duration::from_secs(4), async {
        loop {
            let row = api.list_chats().await.unwrap().sessions.remove(0);
            if row.display_name.as_deref() != Some(text) {
                break row.display_name.unwrap();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    {
        let requests = provider.requests.as_ref().unwrap().lock().unwrap();
        assert_eq!(requests.len(), 2);
        let index = requests
            .iter()
            .position(|r| {
                r["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("short chat title")
            })
            .unwrap();
        assert_eq!(title, answers[index]);
        let req = &requests[index];
        assert_eq!(req["model"], "chosen-model");
        assert_eq!(req["messages"].as_array().unwrap().len(), 2);
        assert_eq!(req["messages"][1]["content"], text);
        assert!(req.get("tools").is_none_or(|tools| tools == &json!([])));
    }
    let usage = api.task_usage(id).await.unwrap();
    let receipt = usage.title_usage.unwrap();
    assert_eq!(receipt.model, "chosen-model");
    assert_eq!(receipt.tokens, Some(15));
    assert_eq!(receipt.cost.usd.to_string(), "0.00002");
    assert_eq!(receipt.cost.settled_calls, 1);
    assert_eq!(usage.total.calls, 1);
    assert_eq!(usage.total.tokens, 0);
    let events = api.session_events(id, None).await.unwrap().events;
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains(&title) && !serialized.contains("short chat title"));
    let bytes = server
        .request(&client, Method::GET, &format!("sessions/{id}/task.bttrace"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let path = project.path().join("review.bttrace");
    std::fs::write(&path, bytes).unwrap();
    let archive = serde_json::to_string(&bt_recorder::ingest(&path).unwrap()).unwrap();
    assert!(archive.contains(text));
    assert!(!archive.contains(&title) && !archive.contains("short chat title"));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::CompletionRequested { .. }))
            .count(),
        1
    );
    assert_eq!(
        server
            .runtime
            .load_session(id)
            .unwrap()
            .unwrap()
            .display_name
            .as_deref(),
        Some(text)
    );
    assert!(
        !server
            .runtime
            .claim_chat_title(id, bt_core::MessageId::new(), text)
            .unwrap()
    );
    api.rename_session(
        id,
        &bt_protocol::RenameSessionRequest {
            branch_id,
            display_name: "My analysis".into(),
        },
    )
    .await
    .unwrap();
    server.runtime.finish_chat_title(id, "Late answer").unwrap();
    assert_eq!(api.task_usage(id).await.unwrap().title_usage, Some(receipt));
    assert_eq!(
        api.list_chats().await.unwrap().sessions[0]
            .display_name
            .as_deref(),
        Some("My analysis")
    );
}

#[tokio::test]
async fn shared_chat_posts_are_attributed_and_retryable_without_starting_a_turn() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let api = api_client(&server);
    let created = api
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("Readings".into()),
            objective: None,
            budget: None,
        })
        .await
        .unwrap();
    let session = created.session.session_id;
    assert_eq!(
        api.list_chats().await.unwrap().sessions[0].session_id,
        session
    );
    assert!(api.list_sessions().await.unwrap().sessions.is_empty());
    let ada = "Ada".to_owned().try_into().unwrap();
    let lin: bt_core::ParticipantName = "Lin".to_owned().try_into().unwrap();
    let post = bt_protocol::PostChatRequest {
        branch_id: created.branch.branch_id,
        message_id: bt_core::MessageId::new(),
        participant: ada,
        text: "First reading: 8".into(),
        images: Vec::new(),
    };
    let (first, retry) = tokio::join!(api.post_chat(session, &post), api.post_chat(session, &post));
    assert_eq!(first.unwrap(), retry.unwrap());
    let mut second = bt_protocol::PostChatRequest {
        message_id: bt_core::MessageId::new(),
        text: "Second reading: 12".into(),
        ..post.clone()
    };
    let collaborator = api_client(&server).with_participant(lin.clone());
    collaborator.post_chat(session, &second).await.unwrap();
    second.text = "altered reading".into();
    assert!(collaborator.post_chat(session, &second).await.is_err());
    second.message_id = bt_core::MessageId::new();
    second.text = "  ".into();
    assert!(api.post_chat(session, &second).await.is_err());
    second.text = "wrong branch".into();
    second.branch_id = bt_core::BranchId::new();
    assert!(api.post_chat(session, &second).await.is_err());
    let events = api.session_events(session, None).await.unwrap();
    let posts: Vec<_> = events
        .events
        .iter()
        .filter_map(|event| {
            if let EventPayload::MessageAppended { message } = &event.payload {
                assert!(event.turn_id.is_none());
                return message.participant.as_ref().map(ToString::to_string);
            }
            None
        })
        .collect();
    assert_eq!(posts, ["Ada", "Lin"]);
    let client = Client::new();
    let get = |suffix: &str| {
        server.request(
            &client,
            Method::GET,
            &format!("sessions/{session}/chat/{suffix}"),
        )
    };
    let hits: bt_protocol::ChatSearchResponse = get("search?q=reading")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hits.results.len(), 2);
    assert_eq!(hits.older, None);
    let hit = &hits.results[0];
    assert_eq!(hit.snippet, "Second reading: 12");
    let source: EventEnvelope = get(&format!("events/{}", hit.event_id))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        Some(&source),
        events
            .events
            .iter()
            .find(|event| event.event_id == hit.event_id)
    );
    assert_eq!(
        get("search?q=%20").send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert!(api.session_turns(session).await.unwrap().turns.is_empty());
}

#[tokio::test]
async fn missing_session_read_routes_return_not_found() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let missing_session_id = SessionId::new();

    let paths = vec![
        format!("sessions/{missing_session_id}"),
        format!("sessions/{missing_session_id}/chat/window"),
        format!("sessions/{missing_session_id}/chat/search?q=reading"),
        format!(
            "sessions/{missing_session_id}/chat/events/{}",
            bt_core::EventId::new()
        ),
        format!("sessions/{missing_session_id}/events"),
        format!("sessions/{missing_session_id}/turns"),
        format!("sessions/{missing_session_id}/messages"),
        format!("sessions/{missing_session_id}/raw_chunks"),
        format!("sessions/{missing_session_id}/export/legacy-bundle"),
        format!("sessions/{missing_session_id}/export/bundle"),
    ];

    for path in paths {
        let response = server
            .request(&client, Method::GET, &path)
            .send()
            .await
            .unwrap_or_else(|error| panic!("request {path} failed: {error}"));
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        let envelope: ErrorEnvelope = response.json().await.expect("error envelope");
        assert_eq!(envelope.class, ErrorClass::NotFound, "{path}");
        assert_eq!(envelope.code, "not_found", "{path}");
    }
}

#[tokio::test]
async fn approve_missing_tool_call_returns_not_found() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("openai"),
            model_id: None,
            tool_mode: None,
            display_name: Some("approve-missing".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: ToolCallId::new("missing-call"),
            tool_name: "shell".to_owned(),
            request_seq: 1,
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::UNIX_EPOCH,
                decided_by: "tester".to_owned(),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve request");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let envelope: ErrorEnvelope = response.json().await.expect("approve error");
    assert_eq!(envelope.class, ErrorClass::NotFound);
    assert_eq!(envelope.code, "not_found");
}

#[tokio::test]
async fn approve_with_wrong_tool_name_returns_not_found_and_keeps_pending_approval() {
    let mock_provider = spawn_mock_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("approve-wrong-tool".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "run a command"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    assert_eq!(
        settle(&api_client(&server), created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: ToolCallId::new("call-approval"),
            tool_name: "read".to_owned(),
            request_seq: server.approval_seq(created.session.session_id),
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::UNIX_EPOCH,
                decided_by: "tester".to_owned(),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve request");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let queue: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert_eq!(queue.inspection.pending_approvals.len(), 1);
    assert_eq!(queue.inspection.pending_approvals[0].tool_name, "shell");
}

#[tokio::test]
async fn route_inventory_sanity_covers_current_release_candidate_surface() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("openai"),
            model_id: None,
            tool_mode: None,
            display_name: Some("route-sanity".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let session_id = created.session.session_id;
    let branch_id = created.branch.branch_id;

    let checks = vec![
        (Method::GET, "sessions".to_owned()),
        (Method::GET, "server/info".to_owned()),
        (Method::GET, format!("sessions/{session_id}")),
        (Method::POST, format!("sessions/{session_id}/budget")),
        (Method::GET, format!("sessions/{session_id}/events")),
        (Method::GET, format!("sessions/{session_id}/turns")),
        (Method::GET, format!("sessions/{session_id}/execution")),
        (Method::GET, format!("sessions/{session_id}/queue")),
        (Method::POST, format!("sessions/{session_id}/queue/clear")),
        (Method::GET, format!("sessions/{session_id}/lineage")),
        (Method::GET, format!("sessions/{session_id}/workflow")),
        (Method::GET, format!("sessions/{session_id}/tree")),
        (Method::GET, format!("sessions/{session_id}/messages")),
        (
            Method::GET,
            format!("sessions/{session_id}/branches/{branch_id}/messages"),
        ),
        (
            Method::GET,
            format!("sessions/{session_id}/branches/{branch_id}/commands"),
        ),
        (Method::GET, "connections".to_owned()),
        (Method::GET, "status/inspect".to_owned()),
        (Method::GET, "mcp".to_owned()),
        (Method::GET, "mcp/servers".to_owned()),
        (Method::GET, "mcp/tools".to_owned()),
        (Method::POST, "mcp/reload".to_owned()),
        (Method::GET, "models/backends".to_owned()),
        (Method::GET, "models/connections".to_owned()),
        (Method::GET, "models/recommendations".to_owned()),
    ];

    for (method, path) in checks {
        let response = server
            .request(&client, method.clone(), &path)
            .send()
            .await
            .unwrap_or_else(|error| panic!("request {method} {path} failed: {error}"));
        assert_ne!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
        assert_ne!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}"
        );
    }
}

#[test]
fn openapi_document_is_generated_from_server_routes_and_protocol_schemas() {
    let document = super::openapi::openapi_document();
    assert_eq!(document["openapi"], "3.1.0");

    let paths = document["paths"].as_object().expect("paths object");
    let route_pairs: BTreeSet<_> = super::openapi::route_specs()
        .iter()
        .map(|route| {
            (
                route.path.to_owned(),
                route.method.as_str().to_owned(),
                route.request.map(str::to_owned),
                route.response.map(str::to_owned),
            )
        })
        .collect();
    let document_pairs: BTreeSet<_> = paths
        .iter()
        .flat_map(|(path, methods)| {
            methods
                .as_object()
                .expect("path item object")
                .keys()
                .map(|method| {
                    let operation = &methods[method];
                    let request = operation
                        .get("requestBody")
                        .and_then(|request| {
                            request.pointer("/content/application~1json/schema/$ref")
                        })
                        .and_then(Value::as_str)
                        .map(schema_name_from_ref);
                    let response = operation
                        .get("responses")
                        .and_then(|responses| {
                            responses
                                .get("200")
                                .or_else(|| responses.get("202"))
                                .and_then(|response| {
                                    response
                                        .pointer("/content/application~1json/schema/$ref")
                                        .or_else(|| {
                                            response
                                                .pointer("/content/text~1event-stream/schema/$ref")
                                        })
                                })
                        })
                        .and_then(Value::as_str)
                        .map(schema_name_from_ref);
                    (path.clone(), method.clone(), request, response)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(document_pairs, route_pairs);

    let schemas = document
        .pointer("/components/schemas")
        .and_then(Value::as_object)
        .expect("schema components");
    let mut refs = Vec::new();
    collect_schema_refs(&document, &mut refs);
    for reference in refs {
        let Some(name) = reference.strip_prefix("#/components/schemas/") else {
            panic!("unexpected external schema ref: {reference}");
        };
        assert!(
            schemas.contains_key(name),
            "missing OpenAPI schema component for {name}"
        );
    }

    assert!(
        document
            .pointer("/paths/~1sessions~1{session_id}~1message/post/responses/202/content/application~1json/schema/$ref")
            .is_some()
    );
    assert!(
        document
            .pointer("/paths/~1sessions~1{session_id}~1events~1stream/get/responses/200/content/text~1event-stream/schema/$ref")
            .is_some()
    );
}

#[test]
fn openapi_exposes_the_published_journal_schema_in_history_and_sse() {
    let document = super::openapi::openapi_document();
    let components = &document["components"]["schemas"];
    let published = include_str!("../../../schema/belltower-event-v3.schema.json")
        .replace("#/$defs/", "#/components/schemas/");
    let mut event: Value = serde_json::from_str(&published).unwrap();
    let root = event.as_object_mut().unwrap();
    let definitions = root.remove("$defs").unwrap();
    for key in ["$schema", "$id", "title", "description"] {
        root.remove(key);
    }
    assert_eq!(components["EventEnvelope"], event);
    for (name, definition) in definitions.as_object().unwrap() {
        assert_eq!(&components[name], definition, "{name}");
    }
    let event_ref = json!({"$ref": "#/components/schemas/EventEnvelope"});
    for response in [
        "SessionEventsResponse",
        "ChatHistoryResponse",
        "BranchOperatorCommandsResponse",
    ] {
        assert_eq!(
            components[response]["properties"]["events"]["items"],
            event_ref
        );
    }
    let stream = &components["RawSseEnvelope"];
    assert_eq!(stream["if"]["properties"]["event"]["const"], "error");
    assert_eq!(
        stream["then"]["properties"]["data"]["$ref"],
        "#/components/schemas/ErrorEnvelope"
    );
    assert_eq!(stream["else"]["properties"]["data"], event_ref);
}

fn schema_name_from_ref(reference: &str) -> String {
    reference
        .strip_prefix("#/components/schemas/")
        .unwrap_or(reference)
        .to_owned()
}

fn collect_schema_refs(value: &Value, refs: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                refs.push(reference.to_owned());
            }
            for child in map.values() {
                collect_schema_refs(child, refs);
            }
        }
        Value::Array(values) => {
            for child in values {
                collect_schema_refs(child, refs);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

#[tokio::test]
async fn mcp_routes_report_configured_servers() {
    let mut config = BelltowerConfig::from_embedded().expect("config");
    config.mcp.servers = vec![McpServerConfig {
        name: "fixture".to_owned(),
        enabled: false,
        transport: McpTransportConfig::Stdio {
            command: "/bin/false".to_owned(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
        },
    }];
    let server = spawn_server(config).await;
    let client = Client::new();

    let listed: McpServersResponse = server
        .request(&client, Method::GET, "mcp/servers")
        .send()
        .await
        .expect("mcp servers")
        .json()
        .await
        .expect("mcp servers body");
    assert_eq!(listed.servers.len(), 1);
    assert_eq!(listed.servers[0].name, "fixture");
    assert!(matches!(
        listed.servers[0].status,
        McpServerStatus::Configured
    ));

    let inventory: McpInventoryResponse = server
        .request(&client, Method::GET, "mcp")
        .send()
        .await
        .expect("mcp inventory")
        .json()
        .await
        .expect("mcp inventory body");
    assert_eq!(inventory.servers.len(), 1);
    assert!(matches!(
        inventory.servers[0].status,
        McpServerStatus::Configured
    ));
    assert!(inventory.tools.is_empty());

    let tools: McpToolsResponse = server
        .request(&client, Method::GET, "mcp/tools")
        .send()
        .await
        .expect("mcp tools")
        .json()
        .await
        .expect("mcp tools body");
    assert!(tools.tools.is_empty());

    let reloaded = server
        .request(&client, Method::POST, "mcp/reload")
        .send()
        .await
        .expect("mcp reload");
    assert_eq!(reloaded.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn model_routes_report_backends_and_recommendations() {
    async fn ollama_models() -> Json<serde_json::Value> {
        Json(serde_json::json!({
            "models": [
                { "name": "qwen3:latest" },
                { "name": "phi4-mini" }
            ]
        }))
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind model backend");
    let addr = listener.local_addr().expect("model backend addr");
    let handle = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/api/tags", get(ollama_models)).route(
                "/v1/models",
                get(|| async {
                    Json(json!({"data": [{"id": "qwen3:latest"}, {"id": "phi4-mini"}]}))
                }),
            ),
        )
        .await
        .expect("model backend should run");
    });

    let mut config = BelltowerConfig::from_embedded().expect("config");
    config
        .connections
        .retain(|entry| entry.id == ConnectionId::new("local"));
    config.connections[0].base_url = format!("http://{addr}/v1").parse().expect("connection url");
    config.models.backends[0].base_url = format!("http://{addr}").parse().expect("backend url");
    config.models.backends[1].enabled = false;
    config.models.backends[2].enabled = false;
    let server = spawn_server(config).await;
    let client = Client::new();

    let backends: ModelBackendsResponse = server
        .request(&client, Method::GET, "models/backends")
        .send()
        .await
        .expect("model backends")
        .json()
        .await
        .expect("model backends body");
    assert_eq!(backends.backends.len(), 3);
    assert!(matches!(
        backends.backends[0].status,
        ModelBackendStatus::Ready
    ));
    assert_eq!(
        backends.backends[0].available_models,
        vec!["qwen3:latest", "phi4-mini"]
    );
    assert!(matches!(
        backends.backends[1].status,
        ModelBackendStatus::Disabled
    ));

    let recommendations: ModelRecommendationsResponse = server
        .request(&client, Method::GET, "models/recommendations")
        .send()
        .await
        .expect("model recommendations")
        .json()
        .await
        .expect("model recommendations body");
    assert!(!recommendations.report.recommendations.is_empty());

    let connection_models: ConnectionModelsResponse = server
        .request(&client, Method::GET, "models/connections")
        .send()
        .await
        .expect("connection models")
        .json()
        .await
        .expect("connection models body");
    let local = connection_models
        .connections
        .iter()
        .find(|connection| connection.connection_id == ConnectionId::new("local"))
        .expect("local connection models");
    assert!(local.probe_ready, "{}", local.probe_status);
    let ids: Vec<_> = local
        .models
        .iter()
        .map(|model| model.model_id.as_str())
        .collect();
    assert_eq!(ids, ["qwen3:latest", "phi4-mini"]);

    let targeted: ConnectionModelsResponse = server
        .request(&client, Method::GET, "models/connections/local")
        .send()
        .await
        .expect("targeted connection models")
        .json()
        .await
        .expect("targeted connection models body");
    assert_eq!(targeted.connections.len(), 1);
    assert_eq!(
        targeted.connections[0].connection_id,
        ConnectionId::new("local")
    );
    assert!(targeted.connections[0].probe_ready);

    handle.abort();
}

#[tokio::test]
async fn session_round_trip_persists_messages_events_and_raw_chunks() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();
    let project_root = TempDir::new().expect("project root");
    let project_skills = project_root.path().join(".belltower/skills");
    std::fs::create_dir_all(&project_skills).expect("project skills dir");
    std::fs::write(
        project_skills.join("20-project.md"),
        "Persist this project instruction in turn provenance.",
    )
    .expect("project instruction");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("demo".to_owned()),
            objective: Some("answer".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let send: SendMessageResponse = send.json().await.expect("send message body");
    assert_eq!(send.session_id, created.session.session_id);
    assert_eq!(send.branch_id, created.branch.branch_id);
    assert_eq!(send.outcome, SendMessageOutcome::Dispatched);
    settle(&api_client(&server), created.session.session_id).await;

    let messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert_eq!(messages.messages.len(), 2);
    assert!(messages.messages.iter().any(|message| {
        message.role == Role::Assistant && message.text_parts().collect::<String>() == "hello"
    }));

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let turn_start = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnStarted { turn_id, .. } => Some((*turn_id, event.seq_id)),
            _ => None,
        })
        .expect("turn.started event");
    let turn_finish = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnFinished { turn_id, .. } => Some((*turn_id, event.seq_id)),
            _ => None,
        })
        .expect("turn.finished event");
    assert_eq!(turn_start.0, turn_finish.0);
    assert!(turn_finish.1 > turn_start.1);
    let turn_start_seq = turn_start.1.expect("turn.started seq");
    let instruction_provenance = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnInstructionProvenanceRecorded { provenance } => {
                Some((provenance, event.seq_id?))
            }
            _ => None,
        })
        .expect("turn instruction provenance event");
    assert_eq!(instruction_provenance.0.turn_id, turn_start.0);
    assert_eq!(instruction_provenance.0.provider, "openai-compatible");
    assert!(instruction_provenance.0.provider_overlay.is_some());
    assert!(
        instruction_provenance
            .0
            .instructions
            .iter()
            .any(|doc| doc.title == "20-project"
                && doc.body.contains("Persist this project instruction"))
    );
    assert!(
        instruction_provenance
            .0
            .rendered_system_prompt
            .contains("Objective:\nanswer")
    );
    assert!(
        instruction_provenance
            .0
            .rendered_system_prompt
            .contains("## 20-project")
    );
    assert!(
        instruction_provenance
            .0
            .rendered_system_prompt
            .contains("- `read`: inspect a known file")
    );
    assert!(
        instruction_provenance
            .0
            .rendered_system_prompt
            .contains("Runtime context:")
    );
    assert!(instruction_provenance.1 > turn_start_seq);
    let context_manifest = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnContextManifestRecorded { manifest } => {
                Some((manifest, event.seq_id?))
            }
            _ => None,
        })
        .expect("turn context manifest event");
    assert_eq!(context_manifest.0.turn_id, turn_start.0);
    assert_eq!(context_manifest.0.llm_call_ordinal, 1);
    assert_eq!(context_manifest.0.provider, "openai-compatible");
    assert_eq!(context_manifest.0.settings_revision_id, 1);
    assert!(context_manifest.0.system_prompt.present);
    assert!(!context_manifest.0.messages.is_empty());
    assert!(!context_manifest.0.tools.is_empty());
    assert!(context_manifest.1 > instruction_provenance.1);
    let completion_requested_seq = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::CompletionRequested { .. } if event.turn_id == Some(turn_start.0) => {
                event.seq_id
            }
            _ => None,
        })
        .expect("completion.requested event seq");
    assert!(completion_requested_seq > context_manifest.1);
    assert!(
        events
            .events
            .iter()
            .any(|event| { matches!(event.payload, EventPayload::CompletionChunk { .. }) })
    );
    assert!(events.events.iter().any(|event| {
        matches!(event.payload, EventPayload::CompletionRequested { .. })
            && event.turn_id == Some(turn_start.0)
    }));
    assert!(events.events.iter().any(|event| {
        matches!(event.payload, EventPayload::CompletionFinished { .. })
            && event.turn_id == Some(turn_start.0)
    }));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::CompletionFinished { usage, cost, .. }
            if usage.total_tokens == 19
                && usage.prompt_tokens == 12
                && usage.completion_tokens == 7
                && cost.as_ref().is_some_and(|value| value.total_usd > 0.0)
    )));
    let completion_raw_chunk_indexes = events
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::CompletionChunk {
                raw_chunk_index, ..
            } if event.turn_id == Some(turn_start.0) => Some(raw_chunk_index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(!completion_raw_chunk_indexes.is_empty());
    assert!(
        completion_raw_chunk_indexes
            .iter()
            .any(|raw_chunk_index| raw_chunk_index.is_some())
    );

    let raw_chunks: SessionRawChunksResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/raw_chunks", created.session.session_id),
        )
        .send()
        .await
        .expect("raw chunks request")
        .json()
        .await
        .expect("raw chunks body");
    assert!(!raw_chunks.chunks.is_empty());
    let linked_raw_ids = completion_raw_chunk_indexes
        .iter()
        .filter_map(|id| **id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        linked_raw_ids,
        raw_chunks
            .chunks
            .iter()
            .map(|chunk| chunk.chunk_id)
            .collect()
    );
    assert_eq!(
        completion_raw_chunk_indexes
            .iter()
            .filter(|id| id.is_some())
            .count(),
        linked_raw_ids.len(),
        "each transport record is linked exactly once"
    );
    assert!(raw_chunks.chunks.iter().all(|chunk| {
        chunk.branch_id == Some(created.branch.branch_id)
            && chunk.turn_id == Some(turn_start.0)
            && chunk.llm_call_ordinal == Some(1)
    }));
    let raw_chunk_event_ids = raw_chunks
        .chunks
        .iter()
        .filter_map(|chunk| chunk.event_id.as_deref())
        .collect::<std::collections::BTreeSet<_>>();
    let raw_chunk_events = events
        .events
        .iter()
        .filter(|event| matches!(event.payload, EventPayload::RawChunkPersisted { .. }))
        .map(|event| event.event_id.to_string())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        raw_chunk_event_ids
            .iter()
            .all(|event_id| raw_chunk_events.contains(*event_id))
    );
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&raw_chunks.chunks[0].content_base64)
        .expect("decode raw chunk");
    let decoded = String::from_utf8(decoded).expect("utf8 raw chunk");
    assert_eq!(
        serde_json::from_str::<Value>(&decoded).unwrap()["kind"],
        "http_request"
    );

    let turn_raw_chunks: TurnRawChunksPageResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/turns/{}/raw_chunks/page?limit=10",
                created.session.session_id, created.branch.branch_id, turn_start.0
            ),
        )
        .send()
        .await
        .expect("turn raw chunks request")
        .json()
        .await
        .expect("turn raw chunks body");
    assert_eq!(turn_raw_chunks.session_id, created.session.session_id);
    assert_eq!(turn_raw_chunks.branch_id, created.branch.branch_id);
    assert_eq!(turn_raw_chunks.turn_id, turn_start.0);
    assert_eq!(turn_raw_chunks.chunks.len(), raw_chunks.chunks.len());
    assert!(turn_raw_chunks.oldest_chunk_id.is_some());
    assert!(turn_raw_chunks.newest_chunk_id.is_some());
    assert!(!turn_raw_chunks.has_more_before);
    assert!(
        turn_raw_chunks
            .chunks
            .iter()
            .all(|chunk| chunk.event_id.is_some())
    );

    let call_scoped_raw_chunks: TurnRawChunksPageResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/turns/{}/raw_chunks/page?limit=10&llm_call_ordinal=1",
                created.session.session_id, created.branch.branch_id, turn_start.0
            ),
        )
        .send()
        .await
        .expect("call-scoped raw chunks request")
        .json()
        .await
        .expect("call-scoped raw chunks body");
    assert_eq!(
        call_scoped_raw_chunks.chunks.len(),
        turn_raw_chunks.chunks.len()
    );
    assert!(
        call_scoped_raw_chunks
            .chunks
            .iter()
            .all(|chunk| chunk.llm_call_ordinal == Some(1))
    );

    let branches: BranchesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .send()
        .await
        .expect("branches request")
        .json()
        .await
        .expect("branches body");
    assert_eq!(branches.branches.len(), 1);

    let branch_inspection: SessionBranchInspectionResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/branches/inspect", created.session.session_id),
        )
        .send()
        .await
        .expect("branch inspection request")
        .json()
        .await
        .expect("branch inspection body");
    assert_eq!(branch_inspection.branches.len(), 1);
    assert_eq!(
        branch_inspection.active_branch_id,
        Some(created.branch.branch_id)
    );
    assert!(branch_inspection.branches[0].is_active);

    let tree: SessionTreeResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/tree", created.session.session_id),
        )
        .send()
        .await
        .expect("tree request")
        .json()
        .await
        .expect("tree body");
    assert_eq!(
        tree.inspection.session.session_id,
        created.session.session_id
    );
    assert_eq!(tree.inspection.branches.len(), 1);
    assert!(tree.inspection.related_sessions.is_empty());

    let inspection: SessionInspectionResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}", created.session.session_id),
        )
        .send()
        .await
        .expect("inspection request")
        .json()
        .await
        .expect("inspection body");
    assert_eq!(
        inspection.inspection.session.session_id,
        created.session.session_id
    );
    assert_eq!(
        inspection
            .inspection
            .active_branch
            .map(|branch| branch.branch_id),
        Some(created.branch.branch_id)
    );
    assert_eq!(inspection.inspection.turn_count, 1);
    assert_eq!(inspection.inspection.message_count, 2);
    assert_eq!(
        inspection.inspection.raw_chunk_count,
        raw_chunks.chunks.len() as u32
    );
    assert!(matches!(
        inspection.inspection.runtime_state,
        bt_core::SessionRuntimeState::Idle
    ));
    assert!(inspection.inspection.related_sessions.is_empty());
    let cost_summary = inspection
        .inspection
        .cost_summary
        .as_ref()
        .expect("cost summary");
    assert_eq!(cost_summary.prompt_tokens, 12);
    assert_eq!(cost_summary.completion_tokens, 7);
    assert_eq!(cost_summary.total_tokens, 19);
    assert_eq!(cost_summary.unpriced_completion_count, 0);
    assert!((cost_summary.total_cost_usd - 0.000044).abs() < 1e-12);

    let turns: SessionTurnsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/turns", created.session.session_id),
        )
        .send()
        .await
        .expect("turns request")
        .json()
        .await
        .expect("turns body");
    assert_eq!(turns.turns.len(), 1);
    assert_eq!(turns.turns[0].message_count, 1);
    assert!(
        turns.turns[0]
            .status
            .as_deref()
            .is_some_and(|status| status == "completed")
    );

    let execution: SessionExecutionResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/execution", created.session.session_id),
        )
        .send()
        .await
        .expect("execution request")
        .json()
        .await
        .expect("execution body");
    assert_eq!(execution.inspection.session_id, created.session.session_id);
    assert_eq!(execution.inspection.turns.len(), 1);
    assert!(execution.inspection.event_counts.agent > 0);
    assert!(execution.inspection.event_counts.llm > 0);
    assert_eq!(
        execution.inspection.turns[0].source,
        Some(bt_core::TurnStartSource::UserMessage)
    );
    assert_eq!(execution.inspection.turns[0].resumed_from_call_id, None);
}

#[tokio::test]
async fn failed_streaming_turn_records_session_error_and_failed_turn_finish() {
    let mock_provider = spawn_mock_broken_stream_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("broken-stream".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let send: SendMessageResponse = send.json().await.expect("send message body");
    assert_eq!(send.outcome, SendMessageOutcome::Dispatched);

    let api = api_client(&server);
    settle(&api, created.session.session_id).await;
    let turns = api
        .session_turns(created.session.session_id)
        .await
        .expect("session turns");
    assert_eq!(
        turns.turns.last().and_then(|turn| turn.status.as_deref()),
        Some("failed")
    );

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let turn_id = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnStarted { turn_id, .. } => Some(*turn_id),
            _ => None,
        })
        .expect("turn.started event");
    assert!(events.events.iter().any(|event| {
        matches!(event.payload, EventPayload::CompletionRequested { .. })
            && event.turn_id == Some(turn_id)
    }));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionError {
            class,
            code,
            retryable,
            ..
        } if *class == ErrorClass::Provider
            && code == "provider_error"
            && *retryable
            && event.turn_id == Some(turn_id)
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::TurnFinished {
            turn_id: finished_turn_id,
            status,
            finish_reason,
            ..
        } if *finished_turn_id == turn_id
            && status == "failed"
            && finish_reason.as_deref() == Some("provider_error")
    )));
    assert!(events.events.iter().any(|event| {
        matches!(&event.payload, EventPayload::CompletionFinished { finish_reason, .. } if finish_reason.starts_with("Error"))
            && event.turn_id == Some(turn_id)
    }));
    assert!(events.events.iter().any(|event| {
        matches!(event.payload, EventPayload::RawChunkPersisted { .. })
            && event.turn_id == Some(turn_id)
    }));
}

#[tokio::test]
async fn pre_turn_failure_closes_prestarted_turn() {
    let mut config = BelltowerConfig::from_embedded().expect("config");
    config.connections.push(ConnectionDescriptor {
        id: ConnectionId::new("preflight-auth"),
        provider: "openrouter".to_owned(),
        base_url: reqwest::Url::parse("https://example.invalid/v1/").expect("preflight url"),
        default_model: "gpt-5.4-mini".to_owned(),
        auth_methods: Vec::new(),
        auth_sources: vec!["env:BT_TEST_MISSING_PREFLIGHT_KEY".into()],
        model_fallbacks: Vec::new(),
        discoverable_model_selectors: Vec::new(),
    });
    let server = spawn_server(config).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("preflight-auth"),
            model_id: Some("gpt-5.4-mini".to_owned()),
            tool_mode: None,
            display_name: Some("pre-turn-failure".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let send: SendMessageResponse = send.json().await.expect("send message body");
    assert_eq!(send.outcome, SendMessageOutcome::Dispatched);

    let api = api_client(&server);
    settle(&api, created.session.session_id).await;
    let turns = api
        .session_turns(created.session.session_id)
        .await
        .expect("session turns");
    assert_eq!(
        turns.turns.last().and_then(|turn| turn.status.as_deref()),
        Some("failed")
    );

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let started_index = events
        .events
        .iter()
        .position(|event| matches!(event.payload, EventPayload::TurnStarted { .. }))
        .expect("prestarted turn");
    let turn_id = events.events[started_index]
        .turn_id
        .expect("prestarted turn id");
    let error_index = events
        .events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::SessionError {
                    class,
                    code,
                    ..
                } if *class == ErrorClass::Auth
                    && code == "auth_error"
                    && event.turn_id == Some(turn_id)
            )
        })
        .expect("auth session error");
    let finished_index = events
        .events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnFinished {
                    turn_id: finished_turn_id,
                    status,
                    finish_reason,
                    ..
                } if *finished_turn_id == turn_id
                    && status == "failed"
                    && finish_reason.as_deref() == Some("auth_error")
            )
        })
        .expect("failed turn finish");
    assert!(started_index < error_index);
    assert!(error_index < finished_index);
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| matches!(event.payload, EventPayload::TurnStarted { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn storage_failure_during_turn_records_error_and_halts() {
    let mock_provider = spawn_controlled_stream_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("storage-failure".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let send: SendMessageResponse = send.json().await.expect("send message body");
    assert_eq!(send.outcome, SendMessageOutcome::Dispatched);

    let mut request_seen = mock_provider.request_seen.clone();
    while !*request_seen.borrow_and_update() {
        request_seen
            .changed()
            .await
            .expect("provider request starts");
    }

    server
        .runtime
        .inject_next_store_append_error_for_test("injected store failure");
    mock_provider
        .release_stream
        .send(true)
        .expect("release provider stream");

    let api = api_client(&server);
    settle(&api, created.session.session_id).await;
    let turns = api
        .session_turns(created.session.session_id)
        .await
        .expect("session turns");
    assert_eq!(
        turns.turns.last().and_then(|turn| turn.status.as_deref()),
        Some("failed")
    );

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let turn_id = events
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnStarted { turn_id, .. } => Some(*turn_id),
            _ => None,
        })
        .expect("turn.started event");
    assert!(events.events.iter().any(|event| {
        matches!(event.payload, EventPayload::CompletionRequested { .. })
            && event.turn_id == Some(turn_id)
    }));
    let session_errors = events
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::SessionError {
                class,
                code,
                retryable,
                ..
            } => Some((event.turn_id, *class, code.as_str(), *retryable)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        session_errors
            .iter()
            .any(
                |(event_turn_id, class, code, retryable)| *class == ErrorClass::Storage
                    && *code == "storage_error"
                    && *retryable
                    && *event_turn_id == Some(turn_id)
            ),
        "session errors: {session_errors:?}"
    );
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::TurnFinished {
            turn_id: finished_turn_id,
            status,
            finish_reason,
            ..
        } if *finished_turn_id == turn_id
            && status == "failed"
            && finish_reason.as_deref() == Some("storage_error")
    )));
    assert!(events.events.iter().any(|event| {
        matches!(&event.payload, EventPayload::CompletionFinished { finish_reason, .. } if finish_reason.starts_with("Error"))
            && event.turn_id == Some(turn_id)
    }));
}

#[tokio::test]
async fn wall_clock_budget_exhaustion_records_checkpoint_and_persists_cancel_state() {
    let mock_provider = spawn_mock_interrupt_provider(1_100, &["hello"]).await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("budget-exhaust".to_owned()),
            objective: None,
            budget: Some(BudgetConfig {
                max_wall_clock_seconds: Some(1),
                max_tokens: None,
                max_turns: None,
                max_cost_usd: None,
            }),
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    settle(&api_client(&server), created.session.session_id).await;

    let queue: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert!(queue.inspection.cancel_requested);

    let inspection: SessionInspectionResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}", created.session.session_id),
        )
        .send()
        .await
        .expect("inspection request")
        .json()
        .await
        .expect("inspection body");
    let inspection_budget = inspection.inspection.budget.expect("budget inspection");
    assert!(inspection_budget.exhausted);
    assert!(inspection_budget.elapsed_seconds >= 1);

    let blocked = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "should remain blocked"),
        })
        .send()
        .await
        .expect("blocked send message");
    let blocked_error =
        assert_error_response(blocked, StatusCode::BAD_REQUEST, ErrorClass::Protocol).await;
    assert!(blocked_error.message.contains("budget exhausted"));

    let queue_after_block: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue after block request")
        .json()
        .await
        .expect("queue after block body");
    assert!(queue_after_block.inspection.cancel_requested);

    let budget = server
        .runtime
        .session_budget(created.session.session_id)
        .expect("budget lookup")
        .expect("budget projection");
    assert!(budget.elapsed_seconds >= 1);

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::BudgetConfigured { budget }
            if budget.max_wall_clock_seconds == Some(1)
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::BudgetCheckpoint {
            elapsed_seconds,
            ..
        } if *elapsed_seconds >= 1
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionCancelled { reason } if reason == "budget_exhausted"
    )));
}

#[tokio::test]
async fn wall_clock_budget_accounting_survives_server_restart() {
    let temp_dir = TempDir::new().expect("tempdir");
    let database_path = temp_dir.path().join("belltower.sqlite");

    let first_provider = spawn_mock_interrupt_provider(1_100, &["first"]).await;
    let first_server = spawn_server_with_database_path(
        config_for_mock_provider(&first_provider.base_url),
        &database_path,
    )
    .await;
    let client = Client::new();

    let created: CreateSessionResponse = first_server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: first_server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("budget-restart".to_owned()),
            objective: None,
            budget: Some(BudgetConfig {
                max_wall_clock_seconds: Some(5),
                max_tokens: None,
                max_turns: None,
                max_cost_usd: None,
            }),
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let first_send = first_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "first"),
        })
        .send()
        .await
        .expect("first send");
    assert_eq!(first_send.status(), StatusCode::ACCEPTED);
    settle(&api_client(&first_server), created.session.session_id).await;
    let first_budget = first_server
        .runtime
        .session_budget(created.session.session_id)
        .expect("first budget lookup")
        .expect("first budget projection");
    assert!(first_budget.elapsed_seconds >= 1);
    drop(first_server);

    let second_provider = spawn_mock_interrupt_provider(10_000, &["second"]).await;
    let second_server = spawn_server_with_database_path(
        config_for_mock_provider(&second_provider.base_url),
        &database_path,
    )
    .await;

    let second_send = second_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "second"),
        })
        .send()
        .await
        .expect("second send");
    assert_eq!(second_send.status(), StatusCode::ACCEPTED);
    settle(&api_client(&second_server), created.session.session_id).await;

    let queue: SessionQueueResponse = second_server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert!(queue.inspection.cancel_requested);

    let second_budget = second_server
        .runtime
        .session_budget(created.session.session_id)
        .expect("second budget lookup")
        .expect("second budget projection");
    assert!(
        second_budget.elapsed_seconds > first_budget.elapsed_seconds,
        "budget elapsed should accumulate across restart"
    );

    let events: SessionEventsResponse = second_server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let checkpoints = events
        .events
        .iter()
        .filter(|event| matches!(event.payload, EventPayload::BudgetCheckpoint { .. }))
        .count();
    assert!(checkpoints >= 2);
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionCancelled { reason } if reason == "budget_exhausted"
    )));
}

#[tokio::test]
async fn session_settings_can_be_updated() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("settings".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let path = format!(
        "sessions/{}?expected_settings_revision={}",
        created.session.session_id, created.session.settings_revision_id
    );
    let save = || {
        server
            .request(&client, Method::POST, &path)
            .json(&UpdateSessionRequest {
                picker_retention: None,
                provider_endpoint: None,
                branch_id: created.branch.branch_id,
                connection_id: Some(ConnectionId::new("openai")),
                model_id: Some("o4-mini".to_owned()),
                tool_mode: None,
                reset_model_to_default: false,
            })
    };
    let updated: CreateSessionResponse = save()
        .send()
        .await
        .expect("update session")
        .json()
        .await
        .expect("update session body");

    assert_eq!(updated.session.connection_id, ConnectionId::new("openai"));
    assert_eq!(updated.session.model_id.as_deref(), Some("o4-mini"));

    // A lost save response is not permission to write another revision.
    let stale = save().send().await.unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(
        stale.json::<Value>().await.unwrap()["code"],
        "settings_changed"
    );
    let current = server
        .runtime
        .load_session(created.session.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        current.settings_revision_id,
        created.session.settings_revision_id + 1
    );
}

#[tokio::test]
async fn retention_echo_rejects_unissued_and_inconsistent_policy_before_committing() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let (session, branch) = server
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openrouter"),
            Some("amazon/ergo-1.0".into()),
            SessionToolMode::Standard,
            None,
            None,
        )
        .unwrap();
    let client = Client::new();
    let path = format!("sessions/{}", session.session_id);
    let select = |tag: Option<&str>, policy: Value| {
        server.request(&client, Method::POST, &path).json(&json!({
            "branch_id":branch.branch_id, "connection_id":"openrouter", "model_id":"amazon/ergo-1.0",
            "provider_endpoint":tag, "reset_model_to_default":false, "picker_retention":policy
        })).send()
    };
    for kind in ["unknown", "zero_retention"] {
        let spoofed = json!({"kind":kind, "source_url":"https://example.test/unissued", "checked_at":"2026-12-07T10:00:00Z"});
        assert_eq!(
            select(Some("morph/fp4"), spoofed).await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    for (tag, policy) in [
        (Some("morph/fp4"), json!({"kind":"depends_on_route"})),
        (None, json!({"kind":"unknown"})),
        (
            Some("morph/fp4"),
            json!({"kind":"unknown", "source_url":"https://example.test/incomplete"}),
        ),
    ] {
        assert_eq!(
            select(tag, policy).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    let pinned = select(Some("morph/fp4"), json!({"kind":"unknown"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<CreateSessionResponse>()
        .await
        .unwrap();
    assert_eq!(
        pinned.session.settings_revision_id,
        session.settings_revision_id + 1
    );
    let auto = select(None, json!({"kind":"depends_on_route"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<CreateSessionResponse>()
        .await
        .unwrap();
    assert_eq!(
        auto.session.settings_revision_id,
        pinned.session.settings_revision_id + 1
    );
    let events = server
        .request(&client, Method::GET, &format!("{path}/events"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<SessionEventsResponse>()
        .await
        .unwrap();
    let disclosures: Vec<_> = events
        .events
        .iter()
        .filter_map(|event| {
            event
                .attributes
                .get(bt_core::PICKER_RETENTION_ATTRIBUTE)
                .cloned()
        })
        .collect();
    assert_eq!(
        disclosures,
        [
            json!({"kind":"unknown"}),
            json!({"kind":"depends_on_route"})
        ]
    );
}

#[tokio::test]
async fn session_budget_route_configures_runtime_budget() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("budget-route".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let response: SessionInspectionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/budget", created.session.session_id),
        )
        .json(&UpdateSessionBudgetRequest {
            branch_id: created.branch.branch_id,
            budget: BudgetConfig {
                max_wall_clock_seconds: Some(30),
                max_tokens: Some(1_000),
                max_turns: Some(3),
                max_cost_usd: None,
            },
        })
        .send()
        .await
        .expect("update budget")
        .json()
        .await
        .expect("update budget body");

    let budget = response.inspection.budget.expect("budget inspection");
    assert_eq!(budget.budget.max_wall_clock_seconds, Some(30));
    assert_eq!(budget.budget.max_tokens, Some(1_000));
    assert_eq!(budget.budget.max_turns, Some(3));
    assert_eq!(budget.budget.max_cost_usd, None);
    assert!(!budget.exhausted);

    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("events after budget update");
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::BudgetConfigured { budget }
            if budget.max_turns == Some(3)
                && budget.max_tokens == Some(1_000)
                && budget.max_wall_clock_seconds == Some(30)
    )));
}

#[tokio::test]
async fn settings_and_budget_updates_preserve_explicit_branch_provenance_across_restart() {
    let temp_dir = TempDir::new().expect("tempdir");
    let database_path = temp_dir.path().join("belltower.sqlite");
    let first_server = spawn_server_with_database_path(
        BelltowerConfig::from_embedded().expect("config"),
        &database_path,
    )
    .await;
    let client = Client::new();

    let created: CreateSessionResponse = first_server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: first_server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("branch-provenance".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");
    let child: CreateBranchResponse = first_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .json(&CreateBranchRequest {
            from_branch_id: created.branch.branch_id,
            from_event_id: None,
            activate: false,
            carry_summary: false,
        })
        .send()
        .await
        .expect("create child branch")
        .json()
        .await
        .expect("create child branch body");
    assert_eq!(
        first_server
            .runtime
            .default_branch(created.session.session_id)
            .expect("default branch")
            .expect("default branch exists")
            .branch_id,
        created.branch.branch_id
    );
    let root_head_before = first_server
        .runtime
        .load_branch(created.session.session_id, created.branch.branch_id)
        .expect("load root before policy updates")
        .expect("root before policy updates")
        .head_event_id;
    let child_head_before = first_server
        .runtime
        .load_branch(created.session.session_id, child.branch.branch_id)
        .expect("load child before policy updates")
        .expect("child before policy updates")
        .head_event_id;

    let updated: CreateSessionResponse = first_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}", created.session.session_id),
        )
        .json(&UpdateSessionRequest {
            picker_retention: None,
            provider_endpoint: None,
            branch_id: child.branch.branch_id,
            connection_id: Some(ConnectionId::new("openai")),
            model_id: Some("o4-mini".to_owned()),
            tool_mode: Some(SessionToolMode::Standard),
            reset_model_to_default: false,
        })
        .send()
        .await
        .expect("update settings on child branch")
        .json()
        .await
        .expect("settings response");
    assert_eq!(updated.branch.branch_id, child.branch.branch_id);
    assert_eq!(updated.session.connection_id, ConnectionId::new("openai"));

    let budget_response: SessionInspectionResponse = first_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/budget", created.session.session_id),
        )
        .json(&UpdateSessionBudgetRequest {
            branch_id: child.branch.branch_id,
            budget: BudgetConfig {
                max_wall_clock_seconds: Some(90),
                max_tokens: Some(4_000),
                max_turns: Some(5),
                max_cost_usd: Some(2.5),
            },
        })
        .send()
        .await
        .expect("update budget on child branch")
        .json()
        .await
        .expect("budget response");
    assert_eq!(
        budget_response
            .inspection
            .budget
            .as_ref()
            .expect("budget projection")
            .budget
            .max_turns,
        Some(5)
    );

    let source_events = first_server
        .runtime
        .all_events(created.session.session_id)
        .expect("source events");
    let policy_events = source_events
        .iter()
        .filter(|event| {
            matches!(
                event.payload,
                EventPayload::SessionSettingsUpdated { .. } | EventPayload::BudgetConfigured { .. }
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(policy_events.len(), 2);
    assert!(
        policy_events
            .iter()
            .all(|event| event.branch_id == child.branch.branch_id)
    );
    assert!(
        policy_events
            .iter()
            .any(|event| { matches!(event.payload, EventPayload::SessionSettingsUpdated { .. }) })
    );
    let budget_event_id = policy_events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::BudgetConfigured { .. }))
        .expect("budget event")
        .event_id;
    assert!(!source_events.iter().any(|event| {
        event.branch_id == created.branch.branch_id
            && matches!(
                event.payload,
                EventPayload::SessionSettingsUpdated { .. } | EventPayload::BudgetConfigured { .. }
            )
    }));
    let root_head_after = first_server
        .runtime
        .load_branch(created.session.session_id, created.branch.branch_id)
        .expect("load root after policy updates")
        .expect("root after policy updates")
        .head_event_id;
    let child_head_after = first_server
        .runtime
        .load_branch(created.session.session_id, child.branch.branch_id)
        .expect("load child after policy updates")
        .expect("child after policy updates")
        .head_event_id;
    assert_eq!(root_head_after, root_head_before);
    assert_ne!(child_head_after, child_head_before);
    assert_eq!(child_head_after, Some(budget_event_id));

    let unrelated: CreateSessionResponse = first_server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: first_server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("foreign".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create unrelated session")
        .json()
        .await
        .expect("unrelated session body");
    let event_count = source_events.len();
    let rejected_settings = first_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}", created.session.session_id),
        )
        .json(&UpdateSessionRequest {
            picker_retention: None,
            provider_endpoint: None,
            branch_id: unrelated.branch.branch_id,
            connection_id: Some(ConnectionId::new("local")),
            model_id: None,
            tool_mode: None,
            reset_model_to_default: false,
        })
        .send()
        .await
        .expect("foreign settings response");
    assert_error_response(
        rejected_settings,
        StatusCode::NOT_FOUND,
        ErrorClass::NotFound,
    )
    .await;
    let rejected_budget = first_server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/budget", created.session.session_id),
        )
        .json(&UpdateSessionBudgetRequest {
            branch_id: unrelated.branch.branch_id,
            budget: BudgetConfig::default(),
        })
        .send()
        .await
        .expect("foreign budget response");
    assert_error_response(rejected_budget, StatusCode::NOT_FOUND, ErrorClass::NotFound).await;
    assert_eq!(
        first_server
            .runtime
            .all_events(created.session.session_id)
            .expect("events after rejected writes")
            .len(),
        event_count
    );

    drop(first_server);
    let second_server = spawn_server_with_database_path(
        BelltowerConfig::from_embedded().expect("restart config"),
        &database_path,
    )
    .await;
    let restarted: SessionInspectionResponse = second_server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}", created.session.session_id),
        )
        .send()
        .await
        .expect("restart inspection")
        .json()
        .await
        .expect("restart inspection body");
    assert_eq!(
        restarted.inspection.session.connection_id,
        ConnectionId::new("openai")
    );
    assert_eq!(
        restarted
            .inspection
            .budget
            .as_ref()
            .expect("restarted budget")
            .budget
            .max_turns,
        Some(5)
    );
    assert_eq!(
        second_server
            .runtime
            .default_branch(created.session.session_id)
            .expect("restarted default branch")
            .expect("restarted default branch exists")
            .branch_id,
        created.branch.branch_id
    );
    assert_eq!(
        second_server
            .runtime
            .load_branch(created.session.session_id, created.branch.branch_id)
            .expect("load restarted root")
            .expect("restarted root")
            .head_event_id,
        root_head_after
    );
    assert_eq!(
        second_server
            .runtime
            .load_branch(created.session.session_id, child.branch.branch_id)
            .expect("load restarted child")
            .expect("restarted child")
            .head_event_id,
        child_head_after
    );

    let exported: SessionExportResponse = second_server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/jsonl", created.session.session_id),
        )
        .send()
        .await
        .expect("export after restart")
        .json()
        .await
        .expect("export body");
    let exported_events = exported
        .content
        .lines()
        .map(serde_json::from_str::<EventEnvelope>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("exported events");
    let exported_policy_events = exported_events
        .iter()
        .filter(|event| {
            matches!(
                event.payload,
                EventPayload::SessionSettingsUpdated { .. } | EventPayload::BudgetConfigured { .. }
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(exported_policy_events.len(), 2);
    assert!(
        exported_policy_events
            .iter()
            .all(|event| event.branch_id == child.branch.branch_id)
    );
    assert!(
        exported_policy_events
            .iter()
            .any(|event| { matches!(event.payload, EventPayload::SessionSettingsUpdated { .. }) })
    );
    assert!(
        exported_policy_events
            .iter()
            .any(|event| { matches!(event.payload, EventPayload::BudgetConfigured { .. }) })
    );
}

#[tokio::test]
async fn compact_route_runs_runtime_owned_compaction() {
    let mock = spawn_mock_compaction_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: Some("o4-mini".to_owned()),
            tool_mode: None,
            display_name: Some("compact-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let first_context = "first task context ".repeat(1_000);
    server
        .runtime
        .append_message(
            &created.session,
            &created.branch,
            Role::User,
            &first_context,
        )
        .expect("first message");
    server
        .runtime
        .append_message(
            &created.session,
            &created.branch,
            Role::Assistant,
            "acknowledged",
        )
        .expect("assistant message");
    server
        .runtime
        .append_message(
            &created.session,
            &created.branch,
            Role::User,
            "latest request",
        )
        .expect("latest message");

    let response: CompactSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/compact", created.session.session_id),
        )
        .json(&CompactSessionRequest {
            branch_id: created.branch.branch_id,
        })
        .send()
        .await
        .expect("compact request")
        .json()
        .await
        .expect("compact response");

    assert_eq!(response.session_id, created.session.session_id);
    assert_eq!(response.branch_id, created.branch.branch_id);
    assert_eq!(response.model_id, "o4-mini");
    let compaction = response.compaction.expect("compaction dto");
    assert_eq!(compaction.trigger, ContextCompactionTrigger::Forced);
    assert_eq!(compaction.phase, ContextCompactionPhase::Manual);
    assert_eq!(compaction.status, ContextCompactionStatus::Completed);
    assert_eq!(compaction.provider.as_deref(), Some("openai-compatible"));
    assert_eq!(compaction.model.as_deref(), Some("o4-mini"));
    assert!(compaction.context_boundary_seq_id.is_some());
    assert!(compaction.summary_message_id.is_some());
    assert!(compaction.first_kept_message_id.is_some());
    assert_eq!(
        compaction.first_kept_branch_id,
        Some(created.branch.branch_id)
    );
    assert!(compaction.first_kept_seq_id.is_some());
    assert!(
        compaction
            .summary
            .contains("Earlier conversation compacted")
    );

    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("events after compaction");
    let event = events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::ContextCompacted { .. }))
        .expect("context compacted event");
    match &event.payload {
        EventPayload::ContextCompacted {
            compaction_id,
            trigger,
            phase,
            status,
            summary_message_id,
            first_kept_message_id,
            first_kept_branch_id,
            first_kept_seq_id,
            summary,
            ..
        } => {
            assert_eq!(*compaction_id, compaction.compaction_id);
            assert_eq!(*trigger, ContextCompactionTrigger::Forced);
            assert_eq!(*phase, ContextCompactionPhase::Manual);
            assert_eq!(*status, ContextCompactionStatus::Completed);
            assert_eq!(*summary_message_id, compaction.summary_message_id);
            assert_eq!(*first_kept_message_id, compaction.first_kept_message_id);
            assert_eq!(*first_kept_branch_id, Some(created.branch.branch_id));
            assert_eq!(*first_kept_seq_id, compaction.first_kept_seq_id);
            assert!(summary.contains("Earlier conversation compacted"));
        }
        _ => unreachable!("matched context compacted event"),
    }
    assert!(event.turn_id.is_none());
    let api = api_client(&server);
    let id = created.session.session_id;
    api.send_message(
        id,
        &SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "Continue after compaction"),
        },
    )
    .await
    .unwrap();
    settle(&api, id).await;
    let after = server.runtime.all_events(id).unwrap();
    let provenance = after
        .iter()
        .find_map(|e| match &e.payload {
            EventPayload::TurnInstructionProvenanceRecorded { provenance } => Some(provenance),
            _ => None,
        })
        .expect("first turn after manual compaction");
    let prompt = &provenance.rendered_system_prompt;
    assert!(prompt.contains("for this turn."));
    assert!(after.iter().any(|e| matches!(&e.payload,
        EventPayload::TurnContextManifestRecorded { manifest }
            if manifest.turn_id == provenance.turn_id
                && manifest.system_prompt.char_count == prompt.chars().count() as u64
                && manifest.messages.iter().any(|m| Some(m.message_id) == compaction.summary_message_id))));
    let requests = mock.requests.as_ref().unwrap().lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["messages"][0]["content"].as_str(),
        Some(prompt.as_str())
    );
}

#[tokio::test]
async fn manual_compaction_counts_only_replay_for_the_selected_connection() {
    let mut config = BelltowerConfig::from_embedded().unwrap();
    let connection = config
        .connections
        .iter_mut()
        .find(|c| c.id.0 == "openai")
        .unwrap();
    connection.auth_sources.clear();
    let server = spawn_server(config).await;
    let client = api_client(&server);
    for recorded_connection in ["openai", "another-connection"] {
        let (session, branch) = server
            .runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("openai"),
                Some("gpt-5.4".into()),
                SessionToolMode::Standard,
                None,
                None,
            )
            .unwrap();
        let mut assistant = Message::text(Role::Assistant, "acknowledged");
        assistant.parts.push(MessagePart::Reasoning {
            text: None,
            redacted: true,
            summary: false,
            opaque_replay: Some(json!({
                "provider": "openai", "connection": recorded_connection, "model": "gpt-5.4",
                "item": {"type": "reasoning", "encrypted_content": "x".repeat(16_000)}
            })),
        });
        server
            .runtime
            .append_raw_message(&session, &branch, assistant, None)
            .unwrap();
        server
            .runtime
            .append_message(&session, &branch, Role::User, "latest request")
            .unwrap();
        let result = client
            .compact_session(
                session.session_id,
                &CompactSessionRequest {
                    branch_id: branch.branch_id,
                },
            )
            .await
            .unwrap();
        if recorded_connection == "openai" {
            let compaction = result
                .compaction
                .expect("dropping replay should save input tokens");
            assert!(compaction.tokens_before - compaction.tokens_after > 3_900);
        } else {
            assert!(
                result.compaction.is_none(),
                "foreign replay was never part of the input"
            );
        }
    }
}

#[tokio::test]
async fn compact_route_returns_truthful_noop_without_compaction_event() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("openai"),
            model_id: Some("o4-mini".to_owned()),
            tool_mode: None,
            display_name: Some("compact-noop".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .runtime
        .append_message(
            &created.session,
            &created.branch,
            Role::User,
            "first task context",
        )
        .expect("first message");
    server
        .runtime
        .append_message(
            &created.session,
            &created.branch,
            Role::Assistant,
            "acknowledged",
        )
        .expect("assistant message");
    server
        .runtime
        .append_message(
            &created.session,
            &created.branch,
            Role::User,
            "latest request",
        )
        .expect("latest message");

    let response: CompactSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/compact", created.session.session_id),
        )
        .json(&CompactSessionRequest {
            branch_id: created.branch.branch_id,
        })
        .send()
        .await
        .expect("compact request")
        .json()
        .await
        .expect("compact response");

    assert!(response.compaction.is_none());
    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("events after no-op");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::ContextCompacted { .. }))
    );
}

#[tokio::test]
async fn proactive_compaction_records_model_summary_and_session_continues() {
    let mock_provider = spawn_mock_compaction_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();
    let api = api_client(&server);

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("proactive-compaction".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    // Turn 1: the provider reports 190k used tokens against o4-mini's 200k
    // window, putting the session past the 0.9 proactive threshold.
    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "first question"),
        })
        .send()
        .await
        .expect("send first message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    settle(&api, created.session.session_id).await;

    // Turn 2: preflight must compact with a recorded model-written summary
    // before the turn's own completion, and the turn must still succeed.
    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "second question"),
        })
        .send()
        .await
        .expect("send second message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let state = settle(&api, created.session.session_id).await;
    assert_eq!(state, SessionRuntimeState::Idle);

    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("events after compaction turn");

    let compacted = events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::ContextCompacted { .. }))
        .expect("context compacted event");
    let compacted_turn_id = compacted.turn_id.expect("compaction is turn-scoped");
    match &compacted.payload {
        EventPayload::ContextCompacted {
            compaction_id,
            window_number,
            previous_compaction_id,
            first_compaction_id,
            trigger,
            phase,
            reason,
            summary_message_id,
            first_kept_message_id,
            first_kept_branch_id,
            summary,
            ..
        } => {
            assert_eq!(*trigger, ContextCompactionTrigger::TokenBudget);
            assert_eq!(*phase, ContextCompactionPhase::PreTurn);
            assert_eq!(*window_number, Some(1));
            assert_eq!(*previous_compaction_id, None);
            assert_eq!(*first_compaction_id, Some(*compaction_id));
            assert!(
                summary_message_id.is_some(),
                "registry rule: message-id refs"
            );
            assert!(first_kept_message_id.is_some());
            assert_eq!(*first_kept_branch_id, Some(created.branch.branch_id));
            assert!(
                summary.contains("MOCK MODEL SUMMARY"),
                "the model-written summary is recorded, not the digest: {summary}"
            );
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("summary=model:o4-mini")),
                "reason carries summarizer provenance: {reason:?}"
            );
        }
        _ => unreachable!("matched context compacted payload"),
    }

    // The summarization completion is recorded canonically at the reserved
    // maintenance ordinal: requested -> chunks -> finished, before the
    // compaction record and the turn's own (ordinal 1) completion.
    let summarizer_requested = events
        .iter()
        .find(|event| {
            matches!(
                event.payload,
                EventPayload::CompletionRequested {
                    llm_call_ordinal: 0,
                    ..
                }
            )
        })
        .expect("summarization completion.requested");
    let summarizer_finished = events
        .iter()
        .find(|event| {
            matches!(
                event.payload,
                EventPayload::CompletionFinished {
                    serving_provider: None,
                    llm_call_ordinal: 0,
                    ..
                }
            )
        })
        .expect("summarization completion.finished");
    assert!(
        events.iter().any(|event| matches!(
            event.payload,
            EventPayload::CompletionChunk {
                llm_call_ordinal: Some(0),
                ..
            }
        )),
        "summarization chunks are recorded"
    );
    assert_eq!(summarizer_requested.turn_id, Some(compacted_turn_id));
    assert_eq!(summarizer_finished.turn_id, Some(compacted_turn_id));
    match &summarizer_finished.payload {
        EventPayload::CompletionFinished { usage, model, .. } => {
            assert_eq!(model, "o4-mini");
            assert_eq!(usage.total_tokens, 52, "summarizer usage is cost-accounted");
        }
        _ => unreachable!("matched summarizer completion.finished"),
    }
    let turn_two_main_requested = events
        .iter()
        .find(|event| {
            event.turn_id == Some(compacted_turn_id)
                && matches!(
                    event.payload,
                    EventPayload::CompletionRequested {
                        llm_call_ordinal: 1,
                        ..
                    }
                )
        })
        .expect("turn 2 main completion.requested");
    assert!(summarizer_requested.seq_id < summarizer_finished.seq_id);
    assert!(summarizer_finished.seq_id < compacted.seq_id);
    assert!(compacted.seq_id < turn_two_main_requested.seq_id);

    // Both turns finished cleanly; the session keeps working after
    // compaction.
    let finished_turns: Vec<&str> = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::TurnFinished { status, .. } => Some(status.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(finished_turns, vec!["completed", "completed"]);
    let messages = server
        .runtime
        .messages(created.session.session_id, Some(created.branch.branch_id))
        .expect("messages after compaction");
    assert!(messages.iter().any(|message| {
        message.role == Role::Assistant
            && message
                .text_parts()
                .any(|text| text.contains("continued fine"))
    }));
}

#[tokio::test]
async fn degraded_mcp_servers_do_not_break_turn_execution() {
    let mock_provider = spawn_mock_provider().await;
    let mut config = config_for_mock_provider(&mock_provider.base_url);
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
    let server = spawn_server(config).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("mcp-degraded".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    settle(&api_client(&server), created.session.session_id).await;

    let messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert!(messages.messages.iter().any(|message| {
        message.role == Role::Assistant && message.text_parts().collect::<String>() == "hello"
    }));

    let listed: McpServersResponse = server
        .request(&client, Method::GET, "mcp/servers")
        .send()
        .await
        .expect("mcp servers")
        .json()
        .await
        .expect("mcp servers body");
    assert!(matches!(
        listed.servers[0].status,
        McpServerStatus::Degraded { .. }
    ));
}

#[tokio::test]
async fn session_export_returns_legacy_bundle_jsonl_html_sharegpt_and_otlp() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("export-demo".to_owned()),
            objective: Some("ship it".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    settle(&api_client(&server), created.session.session_id).await;

    let source_events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let source_event_ids = source_events
        .events
        .iter()
        .map(|event| event.event_id)
        .collect::<Vec<_>>();
    assert!(!source_event_ids.is_empty());

    let invalid = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/bundle", created.session.session_id),
        )
        .send()
        .await
        .expect("unknown export format");
    let error = assert_error_response(invalid, StatusCode::BAD_REQUEST, ErrorClass::Protocol).await;
    assert_eq!(error.code, "unsupported_export_format");
    assert!(!error.retryable);
    assert!(error.message.contains("unsupported export format `bundle`"));
    assert!(error.message.contains("legacy-bundle"));

    let bundle: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/export/legacy-bundle",
                created.session.session_id
            ),
        )
        .send()
        .await
        .expect("bundle request")
        .json()
        .await
        .expect("bundle body");
    assert_eq!(bundle.format, ExportFormat::LegacyBundle);
    assert_eq!(bundle.content_type, "application/json");
    let bundle_document: Value = serde_json::from_str(&bundle.content).expect("valid bundle json");
    assert_eq!(bundle_document["schema_version"], json!(1));
    assert_eq!(
        bundle_document["session"]["session_id"],
        json!(created.session.session_id.to_string())
    );
    assert!(
        bundle_document["branches"]
            .as_array()
            .is_some_and(|branches| !branches.is_empty())
    );
    assert!(
        bundle_document["messages"]
            .as_array()
            .is_some_and(|messages| {
                !messages.is_empty()
                    && serde_json::to_string(messages)
                        .is_ok_and(|serialized| serialized.contains("hello"))
            })
    );
    assert!(
        bundle_document["events"]
            .as_array()
            .is_some_and(|events| events.len() == source_events.events.len())
    );
    let bundle_event_ids = bundle_document["events"]
        .as_array()
        .expect("bundle events")
        .iter()
        .map(|event| serde_json::from_value::<EventEnvelope>(event.clone()))
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("bundle event envelopes")
        .into_iter()
        .map(|event| event.event_id)
        .collect::<Vec<_>>();
    assert_eq!(bundle_event_ids, source_event_ids);
    let bundle_raw_chunk_ids = bundle_document["raw_chunks"]
        .as_array()
        .expect("bundle raw chunks")
        .iter()
        .filter_map(|chunk| chunk["chunk_id"].as_i64())
        .collect::<Vec<_>>();
    assert!(!bundle_raw_chunk_ids.is_empty());
    let referenced_raw_chunk_ids = source_events
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::CompletionChunk {
                raw_chunk_index: Some(raw_chunk_index),
                ..
            } => Some(*raw_chunk_index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(!referenced_raw_chunk_ids.is_empty());
    assert!(
        referenced_raw_chunk_ids
            .iter()
            .all(|chunk_id| bundle_raw_chunk_ids.contains(chunk_id))
    );

    let jsonl: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/jsonl", created.session.session_id),
        )
        .send()
        .await
        .expect("jsonl request")
        .json()
        .await
        .expect("jsonl body");
    assert_eq!(jsonl.format, ExportFormat::Jsonl);
    assert!(jsonl.content.contains("\"event_id\""));
    let jsonl_events = jsonl
        .content
        .lines()
        .map(serde_json::from_str::<EventEnvelope>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("jsonl event envelopes");
    assert_eq!(
        jsonl_events
            .iter()
            .map(|event| event.event_id)
            .collect::<Vec<_>>(),
        source_event_ids
    );
    assert!(
        jsonl_events
            .windows(2)
            .all(|pair| pair[0].seq_id < pair[1].seq_id)
    );

    let html: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/html", created.session.session_id),
        )
        .send()
        .await
        .expect("html request")
        .json()
        .await
        .expect("html body");
    assert_eq!(html.format, ExportFormat::Html);
    assert!(html.content.contains("<!doctype html>"));
    assert!(html.content.contains("hello"));
    assert!(html.content.contains("<html lang=\"en\">"));
    assert!(html.content.contains("</html>"));
    assert_eq!(
        html.content.matches("<section class=\"message\">").count(),
        2
    );

    let raw_sharegpt: Value = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/sharegpt", created.session.session_id),
        )
        .send()
        .await
        .expect("sharegpt request")
        .json()
        .await
        .expect("sharegpt body");
    assert_eq!(raw_sharegpt["format"], "sharegpt");
    let sharegpt: SessionExportResponse =
        serde_json::from_value(raw_sharegpt).expect("typed ShareGPT response");
    assert_eq!(sharegpt.format, ExportFormat::ShareGpt);
    assert!(sharegpt.content.contains("\"conversations\""));
    assert!(sharegpt.content.contains("\"human\""));
    assert!(sharegpt.content.contains("\"gpt\""));
    // ShareGPT is intentionally lossy: approval state, raw chunks,
    // budget/control projections, and lineage stay in bundle/JSONL.
    // Pin the loss surface so future exporter changes are explicit.
    let sharegpt_document: Value = serde_json::from_str(&sharegpt.content).expect("sharegpt json");
    assert!(sharegpt_document.get("raw_chunks").is_none());
    assert!(sharegpt_document.get("events").is_none());
    let conversations = sharegpt_document["conversations"]
        .as_array()
        .expect("sharegpt conversations");
    assert_eq!(conversations.len(), 2);
    assert!(conversations.iter().any(|message| {
        message["from"] == "human"
            && message["value"]
                .as_str()
                .is_some_and(|value| value == "hello")
    }));
    assert!(conversations.iter().any(|message| {
        message["from"] == "gpt" && message["value"] == "[reasoning]\nfixture reasoning\nhello"
    }));

    let otlp: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/otlp", created.session.session_id),
        )
        .send()
        .await
        .expect("otlp request")
        .json()
        .await
        .expect("otlp body");
    assert_eq!(otlp.format, ExportFormat::Otlp);
    assert_eq!(otlp.content_type, "application/json");
    assert!(otlp.content.contains("\"resourceSpans\""));
    assert!(otlp.content.contains("\"gen_ai.request.model\""));
}

#[tokio::test]
async fn otlp_push_uploads_real_protobuf_to_collector() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let collector = spawn_mock_otlp_collector().await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("otlp-push-demo".to_owned()),
            objective: Some("validate phoenix upload".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    settle(&api_client(&server), created.session.session_id).await;

    let pushed: PushOtlpExportResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/export/otlp/push", created.session.session_id),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(collector.base_url.clone()),
            project_name: Some("belltower-test".to_owned()),
            api_key: Some("secret-token".to_owned()),
            headers: BTreeMap::new(),
        })
        .send()
        .await
        .expect("otlp push request")
        .json()
        .await
        .expect("otlp push body");

    assert_eq!(pushed.content_type, "application/x-protobuf");
    assert_eq!(pushed.status_code, 200);
    assert!(pushed.request_url.ends_with("/v1/traces"));

    let captured = collector
        .captured
        .lock()
        .expect("collector lock")
        .clone()
        .expect("collector request");
    assert_eq!(
        captured.headers.get("content-type"),
        Some(&"application/x-protobuf".to_owned())
    );
    assert_eq!(
        captured.headers.get("authorization"),
        Some(&"Bearer secret-token".to_owned())
    );
    assert_eq!(
        captured.headers.get("api_key"),
        Some(&"secret-token".to_owned())
    );

    let decoded =
        ExportTraceServiceRequest::decode(captured.body.as_slice()).expect("valid otlp protobuf");
    let resource = decoded.resource_spans[0]
        .resource
        .as_ref()
        .expect("resource");
    let project_attr = resource
        .attributes
        .iter()
        .find(|attr| attr.key == "openinference.project.name")
        .and_then(|attr| attr.value.as_ref())
        .and_then(|value| value.value.as_ref())
        .and_then(|value| match value {
            opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(value) => {
                Some(value.as_str())
            }
            _ => None,
        });
    assert_eq!(project_attr, Some("belltower-test"));
    assert!(!decoded.resource_spans[0].scope_spans[0].spans.is_empty());
}

#[tokio::test]
async fn otlp_exports_use_charge_evidence_from_the_journal_snapshot() {
    use bt_core::{CompletionRequest, ContextManifest, SpanKind};
    use opentelemetry_proto::tonic::common::v1::any_value::Value::{DoubleValue, StringValue};

    let directory = TempDir::new().unwrap();
    let db = directory.path().join("journal.sqlite");
    let server = start_test_server(BelltowerConfig::from_embedded().unwrap(), &db, None).await;
    let mut journal = bt_session::SqliteSessionStore::open(&db).unwrap();
    let collector = spawn_mock_otlp_collector().await;
    let client = Client::new();
    let runtime = &server.runtime;
    let provider = "openrouter";
    let model = "example/model";
    let request_url = "https://openrouter.ai/api/v1/chat/completions";
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new(provider),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let (sid, bid, turn) = (session.session_id, branch.branch_id, TurnId::new());
    let start = time::macros::datetime!(2026-01-01 0:00 UTC);
    let finish = start + time::Duration::seconds(5);
    let turn_event = |payload, occurred_at| {
        let mut event = EventEnvelope::new(sid, bid, SpanKind::Agent, payload).with_turn_id(turn);
        event.occurred_at = occurred_at;
        event
    };
    journal
        .append_event(&turn_event(
            EventPayload::TurnStarted {
                turn_id: turn,
                provider: provider.into(),
                model: model.into(),
                message_count: 1,
                settings_revision_id: session.settings_revision_id,
                source: TurnStartSource::UserMessage,
                resumed_from_call_id: None,
            },
            start,
        ))
        .unwrap();
    let request = CompletionRequest {
        connection_id: session.connection_id.clone(),
        model: model.into(),
        provider_endpoint: None,
        system_prompt: None,
        messages: vec![],
        tools: vec![],
        structured_output: None,
        max_tokens: None,
        seed: None,
        temperature: None,
        thinking: None,
    };
    let write_raw = |ordinal, event| {
        runtime
            .record_raw_chunk(
                sid,
                bid,
                provider.into(),
                "completion".into(),
                Some(ordinal),
                &serde_json::to_vec(&event).unwrap(),
                Some(turn),
            )
            .unwrap();
    };
    for (ordinal, attempts, estimate, reported) in [
        (1, vec![("zero", None)], Some(0.6), None),
        (
            2,
            vec![
                ("paid-retry", Some(("paid-retry", 0.25))),
                ("estimated-final", None),
            ],
            Some(0.5),
            None,
        ),
        (
            3,
            vec![("header-id", Some(("other-body-id", 9.0)))],
            None,
            Some(9.0),
        ),
        (4, vec![("interrupted", None)], None, None),
    ] {
        runtime
            .record_context_manifest(
                sid,
                bid,
                ContextManifest::from_completion_request(
                    turn,
                    bid,
                    ordinal,
                    provider,
                    model,
                    session.settings_revision_id,
                    None,
                    &request,
                    false,
                    &[],
                ),
            )
            .unwrap();
        runtime
            .record_completion_requested(sid, bid, ordinal, provider.into(), model.into(), 1, turn)
            .unwrap();
        for (index, (generation_id, response)) in attempts.into_iter().enumerate() {
            let attempt = index + 1;
            write_raw(
                ordinal,
                json!({"kind":"http_request","version":1,"method":"POST","url":request_url,"attempt":attempt}),
            );
            write_raw(
                ordinal,
                json!({"kind":"http_response","version":1,"generation_id":generation_id,"status":200,"attempt":attempt}),
            );
            if let Some((id, cost)) = response {
                let frame = format!(
                    "data: {}\n\n",
                    json!({"id":id,"choices":[],"usage":{"cost":cost}})
                );
                write_raw(
                    ordinal,
                    json!({"kind":"http_response_bytes","version":1,"attempt":attempt,"offset":0,"bytes":frame.into_bytes()}),
                );
            }
        }
        if ordinal != 4 {
            runtime
                .record_completion_finished(
                    sid,
                    bid,
                    CompletionSummary {
                        response_model: None,
                        reported_cost_usd: reported,
                        serving_provider: None,
                        provider: provider.into(),
                        model: model.into(),
                        finish_reason: FinishReason::Stop,
                        usage: TokenUsage::unavailable(),
                        cost: estimate.map(|total| CostBreakdown {
                            total_usd: total,
                            prompt_usd: total,
                            completion_usd: 0.0,
                            cache_read_usd: None,
                            cache_write_usd: None,
                            reasoning_usd: None,
                        }),
                        latency_ms: 1,
                    },
                    ordinal,
                    turn,
                )
                .unwrap();
        }
    }
    journal
        .append_event(&turn_event(
            EventPayload::TurnFinished {
                turn_id: turn,
                provider: provider.into(),
                model: model.into(),
                status: "failed".into(),
                finish_reason: None,
                latency_ms: 5000,
            },
            finish,
        ))
        .unwrap();

    let preview = || async {
        let export: SessionExportResponse = server
            .request(&client, Method::GET, &format!("sessions/{sid}/export/otlp"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        serde_json::from_str::<ExportTraceServiceRequest>(&export.content).unwrap()
    };
    let costs = |export: &ExportTraceServiceRequest| -> Vec<BTreeMap<String, f64>> {
        export.resource_spans[0].scope_spans[0]
            .spans
            .iter()
            .filter(|span| span.name == "llm_call")
            .map(|span| {
                span.attributes
                    .iter()
                    .filter_map(|attr| {
                        let DoubleValue(usd) = attr.value.as_ref()?.value.as_ref()? else {
                            return None;
                        };
                        (attr.key.starts_with("llm.cost.")
                            || attr.key.starts_with("belltower.cost."))
                        .then(|| (attr.key.clone(), *usd))
                    })
                    .collect()
            })
            .collect()
    };
    let before = costs(&preview().await);
    assert_eq!(before[0]["llm.cost.total"], 0.6);
    assert_eq!(before[0]["belltower.cost.estimated_usd"], 0.6);
    assert_eq!(before[1]["belltower.cost.reported_usd"], 0.25);
    assert_eq!(before[1]["belltower.cost.estimated_usd"], 0.5);
    assert_eq!(before[1]["llm.cost.total"], 0.75);
    assert!(
        before[2].is_empty(),
        "an ambiguous amount cannot settle a call"
    );
    assert!(before[3].is_empty(), "an interrupted call has no estimate");

    let jobs = runtime.pending_billing_receipts().unwrap();
    for (id, amount) in [("zero", 0.0_f64), ("interrupted", 0.125)] {
        let job = jobs.iter().find(|job| job.generation_id == id).unwrap();
        runtime.record_billing_receipt(job, json!({
            "kind":"openrouter_generation_receipt","version":1,"attempt":1,"generation_id":id,
            "request_url":request_url,"total_cost":amount.to_string(),
            "body":format!(r#"{{"data":{{"id":"{id}","total_cost":{amount}}}}}"#)
        })).unwrap();
    }
    let expected_receipts = journal
        .load_all_events(sid)
        .unwrap()
        .into_iter()
        .filter(|event| {
            matches!(&event.payload, EventPayload::RawChunkPersisted { stream, .. } if stream == "billing_receipt")
        })
        .map(|event| (event.event_id.to_string(), event.occurred_at.unix_timestamp_nanos() as u64))
        .collect::<Vec<_>>();
    assert_eq!(expected_receipts.len(), 2);
    let assert_turn_timestamps = |export: &ExportTraceServiceRequest| {
        let span = export.resource_spans[0].scope_spans[0]
            .spans
            .iter()
            .find(|span| span.name == "turn")
            .unwrap();
        assert_eq!(
            span.start_time_unix_nano,
            start.unix_timestamp_nanos() as u64
        );
        assert_eq!(
            span.end_time_unix_nano,
            finish.unix_timestamp_nanos() as u64
        );
        for (id, timestamp) in &expected_receipts {
            assert!(*timestamp > span.end_time_unix_nano);
            let receipt = span.events.iter().find(|event| {
                event.attributes.iter().any(|attr| {
                    attr.key == "belltower.event.id" &&
                        matches!(attr.value.as_ref().and_then(|value| value.value.as_ref()), Some(StringValue(value)) if value == id)
                })
            }).expect("receipt in the exported turn events");
            assert_eq!(receipt.time_unix_nano, *timestamp);
        }
    };
    let json = preview().await;
    assert_turn_timestamps(&json);
    let after = costs(&json);
    assert_eq!(after[0]["llm.cost.total"], 0.0);
    assert_eq!(after[0]["belltower.cost.reported_usd"], 0.0);
    assert!(!after[0].contains_key("llm.cost.prompt"));
    assert!(!after[0].contains_key("belltower.cost.estimated_usd"));
    assert_eq!(after[1..3], before[1..3]);
    assert_eq!(after[3]["llm.cost.total"], 0.125);
    assert_eq!(after[3]["belltower.cost.reported_usd"], 0.125);

    server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{sid}/export/otlp/push"),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(collector.base_url.clone()),
            project_name: None,
            api_key: None,
            headers: BTreeMap::new(),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let captured = collector.captured.lock().unwrap().clone().unwrap();
    let pushed = ExportTraceServiceRequest::decode(captured.body.as_slice()).unwrap();
    assert_eq!(costs(&pushed), after);
    assert_turn_timestamps(&pushed);
}

#[tokio::test]
async fn otlp_push_reports_protobuf_partial_success_details() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let collector =
        spawn_mock_otlp_collector_with_response(MockOtlpCollectorResponse::protobuf_ok(
            ExportTraceServiceResponse {
                partial_success: Some(ExportTracePartialSuccess {
                    rejected_spans: 3,
                    error_message: "collector rejected spans with invalid attributes".to_owned(),
                }),
            }
            .encode_to_vec(),
        ))
        .await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("otlp-protobuf-partial".to_owned()),
            objective: Some("validate collector partial success".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let pushed: PushOtlpExportResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/export/otlp/push", created.session.session_id),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(collector.base_url.clone()),
            project_name: Some("belltower-test".to_owned()),
            api_key: None,
            headers: BTreeMap::new(),
        })
        .send()
        .await
        .expect("otlp push request")
        .json()
        .await
        .expect("otlp push body");

    assert_eq!(pushed.status_code, 200);
    assert_eq!(pushed.rejected_spans, Some(3));
    assert_eq!(
        pushed.warning.as_deref(),
        Some("collector rejected spans with invalid attributes")
    );
}

#[tokio::test]
async fn otlp_push_reports_json_warning_only_partial_success() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let collector = spawn_mock_otlp_collector_with_response(MockOtlpCollectorResponse::json_ok(
        serde_json::to_vec(&ExportTraceServiceResponse {
            partial_success: Some(ExportTracePartialSuccess {
                rejected_spans: 0,
                error_message: "accepted with collector warning".to_owned(),
            }),
        })
        .expect("serialize response"),
    ))
    .await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("otlp-json-warning".to_owned()),
            objective: Some("validate collector warning".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let pushed: PushOtlpExportResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/export/otlp/push", created.session.session_id),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(collector.base_url.clone()),
            project_name: None,
            api_key: None,
            headers: BTreeMap::new(),
        })
        .send()
        .await
        .expect("otlp push request")
        .json()
        .await
        .expect("otlp push body");

    assert_eq!(pushed.status_code, 200);
    assert_eq!(pushed.rejected_spans, None);
    assert_eq!(
        pushed.warning.as_deref(),
        Some("accepted with collector warning")
    );
}

#[tokio::test]
async fn otlp_push_keeps_success_when_collector_returns_unreadable_success_body() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let collector = spawn_mock_otlp_collector_with_response(MockOtlpCollectorResponse {
        status: StatusCode::OK,
        content_type: Some("text/plain".to_owned()),
        body: b"collector accepted but returned plain text".to_vec(),
    })
    .await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("otlp-unreadable-success".to_owned()),
            objective: Some("validate collector parse fallback".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let pushed: PushOtlpExportResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/export/otlp/push", created.session.session_id),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(collector.base_url.clone()),
            project_name: None,
            api_key: None,
            headers: BTreeMap::new(),
        })
        .send()
        .await
        .expect("otlp push request")
        .json()
        .await
        .expect("otlp push body");

    assert_eq!(pushed.status_code, 200);
    assert_eq!(pushed.rejected_spans, None);
    let warning = pushed.warning.expect("warning");
    assert!(warning.contains("unreadable success response"));
    assert!(warning.contains("text/plain"));
    assert!(warning.contains("collector accepted but returned plain text"));
}

#[tokio::test]
#[ignore = "requires live Arize/Phoenix credentials and network access"]
async fn live_otlp_push_to_arize_preserves_session_correlation_across_turn_traces() {
    let endpoint = std::env::var("PHOENIX_COLLECTOR_ENDPOINT")
        .or_else(|_| std::env::var("ARIZE_OTLP_ENDPOINT"))
        .unwrap_or_else(|_| "https://otlp.arize.com/v1/traces".to_owned());
    let api_key = std::env::var("PHOENIX_API_KEY")
        .or_else(|_| std::env::var("ARIZE_API_KEY"))
        .expect("set PHOENIX_API_KEY or ARIZE_API_KEY");
    let space_id = std::env::var("ARIZE_SPACE_ID")
        .or_else(|_| std::env::var("PHOENIX_SPACE_ID"))
        .expect("set ARIZE_SPACE_ID or PHOENIX_SPACE_ID");

    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("openai"),
            model_id: Some("o4-mini".to_owned()),
            tool_mode: None,
            display_name: Some("phoenix-turn-trace-cutover".to_owned()),
            objective: Some("validate one trace per turn with shared session.id".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let runtime = &server.runtime;
    let session = created.session.clone();
    let branch = created.branch.clone();

    runtime
        .append_message(&session, &branch, Role::User, "Summarize the workspace.")
        .expect("append turn one user");
    let turn_one = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_one,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn one started");
    runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            1,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            1,
            turn_one,
        )
        .expect("turn one llm requested");
    runtime
        .record_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(1),
            vec![CompletionDelta::AppendText {
                text: "This repo contains a Rust workspace named Belltower.".to_owned(),
            }],
            None,
            Some(turn_one),
        )
        .expect("turn one chunk");
    runtime
        .append_raw_message(
            &session,
            &branch,
            Message::text(
                Role::Assistant,
                "This repo contains a Rust workspace named Belltower.",
            ),
            Some(turn_one),
        )
        .expect("turn one assistant message");
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai".to_owned(),
                model: "o4-mini".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 42,
                    completion_tokens: 14,
                    total_tokens: 56,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: Some(CostBreakdown {
                    prompt_usd: 0.000042,
                    completion_usd: 0.000028,
                    total_usd: 0.00007,
                    cache_read_usd: None,
                    cache_write_usd: None,
                    reasoning_usd: None,
                }),
                latency_ms: 18,
            },
            1,
            turn_one,
        )
        .expect("turn one llm finished");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            turn_one,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("stop".to_owned()),
            18,
        )
        .expect("turn one finished");

    runtime
        .append_message(
            &session,
            &branch,
            Role::User,
            "List the workspace files and then read Cargo.toml.",
        )
        .expect("append turn two user");
    let turn_two = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_two,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            3,
            session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn two started");

    let list_call_id = ToolCallId::new("call-list");
    runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            1,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            3,
            turn_two,
        )
        .expect("turn two first llm requested");
    runtime
        .record_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(1),
            vec![CompletionDelta::OpenToolCall {
                call_id: list_call_id.to_string(),
                tool_name: "list".to_owned(),
                arguments: Some(serde_json::json!({"path":"."})),
            }],
            None,
            Some(turn_two),
        )
        .expect("turn two first llm chunk");
    runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "list".to_owned(),
                        call_id: list_call_id.to_string(),
                        arguments: serde_json::json!({"path":"."}),
                    },
                },
            ),
            Some(turn_two),
        )
        .expect("turn two list tool call message");
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai".to_owned(),
                model: "o4-mini".to_owned(),
                finish_reason: FinishReason::ToolUse,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 64,
                    completion_tokens: 11,
                    total_tokens: 75,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: Some(CostBreakdown {
                    prompt_usd: 0.000064,
                    completion_usd: 0.000022,
                    total_usd: 0.000086,
                    cache_read_usd: None,
                    cache_write_usd: None,
                    reasoning_usd: None,
                }),
                latency_ms: 21,
            },
            1,
            turn_two,
        )
        .expect("turn two first llm finished");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            list_call_id.clone(),
            "list".to_owned(),
            serde_json::json!({"path":"."}),
            Some(turn_two),
        )
        .expect("list tool requested");
    let list_result = ToolResultEnvelope {
        images: Vec::new(),
        call_id: list_call_id.clone(),
        tool_name: "list".to_owned(),
        is_error: false,
        output: serde_json::json!({"entries":["Cargo.toml","crates","docs"]}),
        duration_ms: Some(4),
    };
    runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            list_result.clone(),
            Some(turn_two),
        )
        .expect("list tool finished");
    runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: list_result.clone(),
                },
            ),
            Some(turn_two),
        )
        .expect("list tool result message");

    let read_call_id = ToolCallId::new("call-read");
    runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            2,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            5,
            turn_two,
        )
        .expect("turn two second llm requested");
    runtime
        .record_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(2),
            vec![CompletionDelta::OpenToolCall {
                call_id: read_call_id.to_string(),
                tool_name: "read".to_owned(),
                arguments: Some(serde_json::json!({"path":"Cargo.toml"})),
            }],
            None,
            Some(turn_two),
        )
        .expect("turn two second llm chunk");
    runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "read".to_owned(),
                        call_id: read_call_id.to_string(),
                        arguments: serde_json::json!({"path":"Cargo.toml"}),
                    },
                },
            ),
            Some(turn_two),
        )
        .expect("turn two read tool call message");
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai".to_owned(),
                model: "o4-mini".to_owned(),
                finish_reason: FinishReason::ToolUse,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 73,
                    completion_tokens: 9,
                    total_tokens: 82,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: Some(CostBreakdown {
                    prompt_usd: 0.000073,
                    completion_usd: 0.000018,
                    total_usd: 0.000091,
                    cache_read_usd: None,
                    cache_write_usd: None,
                    reasoning_usd: None,
                }),
                latency_ms: 17,
            },
            2,
            turn_two,
        )
        .expect("turn two second llm finished");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            read_call_id.clone(),
            "read".to_owned(),
            serde_json::json!({"path":"Cargo.toml"}),
            Some(turn_two),
        )
        .expect("read tool requested");
    let read_result = ToolResultEnvelope {
        images: Vec::new(),
        call_id: read_call_id.clone(),
        tool_name: "read".to_owned(),
        is_error: false,
        output: serde_json::json!({"content":"[workspace]\nmembers = [\"crates/*\"]"}),
        duration_ms: Some(6),
    };
    runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            read_result.clone(),
            Some(turn_two),
        )
        .expect("read tool finished");
    runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: read_result.clone(),
                },
            ),
            Some(turn_two),
        )
        .expect("read tool result message");

    runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            3,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            7,
            turn_two,
        )
        .expect("turn two final llm requested");
    runtime
        .record_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(3),
            vec![CompletionDelta::AppendText {
                text: "The workspace root contains Cargo.toml, crates, and docs.".to_owned(),
            }],
            None,
            Some(turn_two),
        )
        .expect("turn two final llm chunk");
    runtime
        .append_raw_message(
            &session,
            &branch,
            Message::text(
                Role::Assistant,
                "The workspace root contains Cargo.toml, crates, and docs.",
            ),
            Some(turn_two),
        )
        .expect("turn two final assistant message");
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai".to_owned(),
                model: "o4-mini".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 91,
                    completion_tokens: 15,
                    total_tokens: 106,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: Some(CostBreakdown {
                    prompt_usd: 0.000091,
                    completion_usd: 0.00003,
                    total_usd: 0.000121,
                    cache_read_usd: None,
                    cache_write_usd: None,
                    reasoning_usd: None,
                }),
                latency_ms: 23,
            },
            3,
            turn_two,
        )
        .expect("turn two final llm finished");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            turn_two,
            "openai".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("stop".to_owned()),
            23,
        )
        .expect("turn two finished");

    let otlp: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/otlp", session.session_id),
        )
        .send()
        .await
        .expect("otlp export request")
        .json()
        .await
        .expect("otlp export body");
    let document: Value = serde_json::from_str(&otlp.content).expect("valid otlp export");
    let spans = document["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .expect("spans array");
    let trace_ids = spans
        .iter()
        .filter_map(|span| span["traceId"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(trace_ids.len(), 2, "expected one exported trace per turn");
    assert_eq!(
        spans.iter().filter(|span| span["name"] == "turn").count(),
        2,
        "expected one turn root span per exported trace"
    );
    assert_eq!(
        spans
            .iter()
            .filter(|span| span["name"] == "llm_call")
            .count(),
        4,
        "expected one llm span per provider round-trip"
    );
    assert_eq!(
        spans
            .iter()
            .filter(|span| span["name"] == "tool_execution")
            .count(),
        2,
        "expected sibling tool spans inside the second turn trace"
    );

    let session_id = session.session_id.to_string();
    let session_id_attr = |span: &Value| {
        span["attributes"]
            .as_array()
            .and_then(|attrs| attrs.iter().find(|attr| attr["key"] == "session.id"))
            .and_then(|attr| attr["value"]["stringValue"].as_str())
            .map(str::to_owned)
    };
    assert!(
        spans
            .iter()
            .all(|span| session_id_attr(span) == Some(session_id.clone()))
    );

    let mut headers = BTreeMap::new();
    headers.insert("space_id".to_owned(), space_id);
    let pushed: PushOtlpExportResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/export/otlp/push", session.session_id),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(endpoint),
            project_name: Some("belltower-live-turn-traces".to_owned()),
            api_key: Some(api_key),
            headers,
        })
        .send()
        .await
        .expect("live otlp push request")
        .json()
        .await
        .expect("live otlp push body");

    assert_eq!(pushed.status_code, 200);
    assert_eq!(pushed.rejected_spans, None);
    assert_eq!(pushed.warning, None);
    eprintln!(
        "live arize validation ok session_id={} request_url={} bytes_sent={}",
        session.session_id, pushed.request_url, pushed.bytes_sent
    );
}

#[tokio::test]
async fn operator_commands_are_recorded_in_session_events() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("commands-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let child: CreateBranchResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .json(&CreateBranchRequest {
            from_branch_id: created.branch.branch_id,
            from_event_id: None,
            activate: false,
            carry_summary: false,
        })
        .send()
        .await
        .expect("create child branch")
        .json()
        .await
        .expect("create child branch body");

    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/commands", created.session.session_id),
        )
        .json(&RecordOperatorCommandRequest {
            branch_id: child.branch.branch_id,
            command_type: "slash_command".to_owned(),
            raw_input: "/help".to_owned(),
            output: "help output".to_owned(),
            success: true,
        })
        .send()
        .await
        .expect("record operator command");
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");

    assert!(events.events.iter().any(|event| {
        event.branch_id == child.branch.branch_id
            && matches!(
                &event.payload,
                EventPayload::OperatorCommandRecorded {
                    command_type,
                    raw_input,
                    output,
                    success,
                } if command_type == "slash_command"
                    && raw_input == "/help"
                    && output == "help output"
                    && *success
            )
    }));

    let child_commands: BranchOperatorCommandsResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/commands",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("child commands")
        .json()
        .await
        .expect("child commands body");
    assert_eq!(child_commands.events.len(), 1);
    assert_eq!(child_commands.events[0].branch_id, child.branch.branch_id);

    let root_commands: BranchOperatorCommandsResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/commands",
                created.session.session_id, created.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("root commands")
        .json()
        .await
        .expect("root commands body");
    assert!(root_commands.events.is_empty());
}

#[tokio::test]
async fn clear_queue_route_drains_runtime_queue_and_records_drops() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("queue-clear-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .runtime
        .queue_message(
            created.session.session_id,
            created.branch.branch_id,
            Message::text(Role::User, "first queued"),
        )
        .expect("queue first");
    server
        .runtime
        .queue_message(
            created.session.session_id,
            created.branch.branch_id,
            Message::text(Role::User, "second queued"),
        )
        .expect("queue second");

    let cleared: SessionQueueClearResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/queue/clear", created.session.session_id),
        )
        .send()
        .await
        .expect("clear queue request")
        .json()
        .await
        .expect("clear queue body");
    assert_eq!(cleared.session_id, created.session.session_id);
    assert_eq!(cleared.cleared_messages.len(), 2);
    assert!(
        cleared
            .cleared_messages
            .iter()
            .any(|queued| queue_message_input(&queued.message) == "first queued")
    );
    assert!(
        cleared
            .cleared_messages
            .iter()
            .any(|queued| queue_message_input(&queued.message) == "second queued")
    );

    let queue: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert!(queue.inspection.queued_messages.is_empty());

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let dropped = events
        .events
        .iter()
        .filter(|event| {
            matches!(
                &event.payload,
                EventPayload::OperatorCommandRecorded {
                    command_type,
                    success,
                    ..
                } if command_type == "queue_drop" && *success
            )
        })
        .count();
    assert_eq!(dropped, 2);
}

#[tokio::test]
async fn spawn_route_creates_child_session_with_lineage_and_events() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("openai"),
            model_id: Some("o4-mini".to_owned()),
            tool_mode: None,
            display_name: Some("parent".to_owned()),
            objective: Some("root objective".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let turn_id = TurnId::new();
    server
        .runtime
        .record_turn_started(
            created.session.session_id,
            created.branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            created.session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    server
        .runtime
        .record_turn_finished(
            created.session.session_id,
            created.branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("Stop".to_owned()),
            10,
        )
        .expect("turn finished");

    let spawned: SpawnSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/spawn", created.session.session_id),
        )
        .json(&SpawnSessionRequest {
            max_descendants: Some(2),
            budget: None,
            participant: Some("Lin".to_owned().try_into().unwrap()),
            execution: None,
            dispatch: Some(false),
            parent_branch_id: created.branch.branch_id,
            parent_turn_id: None,
            objective: "inspect recent tool approvals".to_owned(),
            display_name: Some("child".to_owned()),
            connection_id: None,
            model_id: None,
        })
        .send()
        .await
        .expect("spawn session")
        .json()
        .await
        .expect("spawn response body");

    assert_eq!(spawned.parent_session_id, created.session.session_id);
    assert_eq!(spawned.parent_branch_id, created.branch.branch_id);
    assert_eq!(spawned.parent_turn_id, Some(turn_id));
    assert_eq!(
        spawned.child_session.parent_session_id,
        Some(created.session.session_id)
    );
    assert_eq!(
        spawned.child_session.parent_branch_id,
        Some(created.branch.branch_id)
    );
    assert_eq!(spawned.child_session.parent_turn_id, Some(turn_id));

    let child_turn = TurnId::new();
    server
        .runtime
        .record_turn_started(
            spawned.child_session.session_id,
            spawned.child_branch.branch_id,
            child_turn,
            "openai-compatible".into(),
            "o4-mini".into(),
            0,
            spawned.child_session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .unwrap();
    let archive = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/task.bttrace", created.session.session_id),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("task.bttrace");
    std::fs::write(&file, archive).unwrap();
    let task = bt_recorder::ingest(&file).unwrap();
    assert_eq!(task.task.root, created.session.session_id);
    assert_eq!(task.task.members.len(), 2);
    assert_eq!(task.task.members[1].parent, Some(task.task.root));
    assert!(matches!(
        task.sessions[1].lifecycle,
        bt_recorder::Lifecycle::Open { .. }
    ));
    let mut restored =
        bt_recorder::Recorder::open(&directory.path().join("import.sqlite")).unwrap();
    let imported = restored.import(&file).unwrap();
    let repacked = restored
        .pack(task.task.root, &directory.path().join("again.bttrace"))
        .unwrap();
    assert_eq!(repacked.snapshot_hash, imported.snapshot_hash);

    let replayed =
        bt_session::SqliteSessionStore::open(directory.path().join("import.sqlite")).unwrap();
    assert_eq!(
        replayed
            .remaining_descendants(spawned.child_session.session_id)
            .unwrap(),
        2
    );

    let parent_events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("parent events request")
        .json()
        .await
        .expect("parent events body");
    let spawn = parent_events
        .events
        .iter()
        .find(|e| matches!(e.payload, EventPayload::SessionSpawned { .. }))
        .unwrap();
    assert_eq!(
        spawn.attributes["belltower.spawn.actor"],
        serde_json::json!({"origin":"operator","participant":"Lin"})
    );
    assert!(parent_events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionSpawnRequested {
            child_session_id,
            objective,
            ..
        } if *child_session_id == spawned.child_session.session_id
            && objective == "inspect recent tool approvals"
            && event.turn_id == Some(turn_id)
    )));
    assert!(parent_events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionSpawned {
            child_session_id,
            child_branch_id,
            objective,
        } if *child_session_id == spawned.child_session.session_id
            && *child_branch_id == spawned.child_branch.branch_id
            && objective == "inspect recent tool approvals"
            && event.turn_id == Some(turn_id)
    )));

    let child_events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", spawned.child_session.session_id),
        )
        .send()
        .await
        .expect("child events request")
        .json()
        .await
        .expect("child events body");
    let started = child_events
        .events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::SessionStarted { .. }))
        .unwrap();
    assert_eq!(
        started.attributes[bt_core::SPAWN_MAX_DESCENDANTS_ATTRIBUTE],
        2
    );
    assert!(child_events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionHandoffRecorded {
            parent_session_id,
            parent_branch_id,
            parent_turn_id,
            objective,
            ..
        } if *parent_session_id == created.session.session_id
            && *parent_branch_id == created.branch.branch_id
            && *parent_turn_id == Some(turn_id)
            && objective == "inspect recent tool approvals"
    )));
}

#[tokio::test]
async fn workflow_route_reports_parent_child_runtime_state() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("openai"),
            model_id: Some("o4-mini".to_owned()),
            tool_mode: None,
            display_name: Some("parent".to_owned()),
            objective: Some("root objective".to_owned()),
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .runtime
        .append_message(&created.session, &created.branch, Role::User, "hello")
        .expect("append parent message");
    server
        .runtime
        .record_turn_started(
            created.session.session_id,
            created.branch.branch_id,
            TurnId::new(),
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            created.session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");

    let spawned: SpawnSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/spawn", created.session.session_id),
        )
        .json(&SpawnSessionRequest {
            max_descendants: None,
            budget: None,
            participant: None,
            execution: None,
            dispatch: Some(false),
            parent_branch_id: created.branch.branch_id,
            parent_turn_id: None,
            objective: "inspect recent tool approvals".to_owned(),
            display_name: Some("child".to_owned()),
            connection_id: None,
            model_id: None,
        })
        .send()
        .await
        .expect("spawn session")
        .json()
        .await
        .expect("spawn response body");

    server
        .runtime
        .record_approval_requested(
            spawned.child_session.session_id,
            spawned.child_branch.branch_id,
            bt_core::ToolCallId::new("call-shell"),
            "shell".to_owned(),
            None,
        )
        .expect("approval requested");

    let workflow: SessionWorkflowResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/workflow", spawned.child_session.session_id),
        )
        .send()
        .await
        .expect("workflow request")
        .json()
        .await
        .expect("workflow body");

    assert_eq!(
        workflow.inspection.root_session_id,
        created.session.session_id
    );
    assert_eq!(workflow.inspection.node_count, 2);
    assert_eq!(workflow.inspection.runtime_counts.working, 1);
    assert_eq!(workflow.inspection.runtime_counts.waiting_on_approval, 1);
    assert_eq!(workflow.inspection.nodes[0].child_session_count, 1);
    assert!(workflow.inspection.nodes[1].is_focus);
}

#[tokio::test]
async fn subagent_stream_replays_each_cursor_and_rejects_mixed_tasks() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let runtime = &server.runtime;
    let client = Client::new();
    let create = || {
        runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("local"),
                None,
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap()
    };
    let (root, branch) = create();
    let (other, _) = create();
    let (a, first) = runtime
        .spawn_child_session(
            root.session_id,
            branch.branch_id,
            None,
            "first".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let (b, nested) = runtime
        .spawn_child_session(
            a.session_id,
            first.branch_id,
            None,
            "nested".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let path = format!("sessions/{}/subagents/stream", root.session_id);
    let a0 = runtime
        .append_message(&a, &first, Role::User, "before")
        .unwrap();
    let a1 = runtime
        .append_message(&a, &first, Role::Assistant, "replay")
        .unwrap();
    let b0 = runtime
        .append_message(&b, &nested, Role::User, "already seen")
        .unwrap();
    for invalid in [other.session_id, root.session_id] {
        let response = server
            .request(
                &client,
                Method::GET,
                &format!("{path}?{}={a0}&{invalid}=0", a.session_id),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let response = server
        .request(
            &client,
            Method::GET,
            &format!("{path}?{}={a0}&{}={b0}", a.session_id, b.session_id),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut reader = SseReader::new(response);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        assert_eq!(reader.next().await.id, a1);
        runtime
            .append_message(&root, &branch, Role::User, "parent on its own stream")
            .unwrap();
        let b1 = runtime
            .append_message(&b, &nested, Role::Assistant, "live")
            .unwrap();
        let a2 = runtime
            .append_message(&a, &first, Role::Assistant, "also live")
            .unwrap();
        let b2 = runtime
            .append_message(&b, &nested, Role::Assistant, "later")
            .unwrap();
        // Replay can interleave siblings in either order. Within a session
        // every event must arrive exactly once in journal order.
        let mut ids = vec![
            reader.next().await.id,
            reader.next().await.id,
            reader.next().await.id,
        ];
        assert!(ids.contains(&a2));
        ids.retain(|id| *id != a2);
        assert_eq!(ids, [b1, b2]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn agent_messaging_is_scoped_to_one_lineage_tree() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let runtime = &server.runtime;

    let (root, root_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            bt_core::SessionToolMode::Extended,
            Some("lineage-root".to_owned()),
            None,
        )
        .expect("root session");
    let (sibling_a, _) = runtime
        .spawn_child_session(
            root.session_id,
            root_branch.branch_id,
            None,
            "sibling a".to_owned(),
            None,
            None,
            None,
        )
        .expect("sibling a");
    let (sibling_b, sibling_b_branch) = runtime
        .spawn_child_session(
            root.session_id,
            root_branch.branch_id,
            None,
            "sibling b".to_owned(),
            None,
            None,
            None,
        )
        .expect("sibling b");
    let (grandchild, _) = runtime
        .spawn_child_session(
            sibling_b.session_id,
            sibling_b_branch.branch_id,
            None,
            "grandchild".to_owned(),
            None,
            None,
            None,
        )
        .expect("grandchild");
    let (stranger, _) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            bt_core::SessionToolMode::Extended,
            Some("other-tree".to_owned()),
            None,
        )
        .expect("stranger session");

    let same_lineage = crate::agent_tools::ensure_same_lineage;
    // Siblings, parent-child, and cousin edges within one tree are allowed.
    same_lineage(runtime, sibling_a.session_id, sibling_b.session_id).expect("siblings");
    same_lineage(runtime, root.session_id, grandchild.session_id).expect("grandchild");
    same_lineage(runtime, grandchild.session_id, sibling_a.session_id).expect("cousin edge");
    // Self-messaging and cross-tree messaging are rejected.
    same_lineage(runtime, sibling_a.session_id, sibling_a.session_id)
        .expect_err("self-messaging must be rejected");
    same_lineage(runtime, sibling_a.session_id, stranger.session_id)
        .expect_err("cross-tree messaging must be rejected");
}

#[tokio::test]
async fn operator_spawn_dispatches_child_objective_and_wakes_parent() {
    let mock_provider =
        spawn_mock_interrupt_provider(0, &["Child finished.", "Report received."]).await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let api = api_client(&server);
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: Some(SessionToolMode::Extended),
            display_name: Some("dispatching-parent".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let spawned: SpawnSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/spawn", created.session.session_id),
        )
        .json(&SpawnSessionRequest {
            max_descendants: Some(0),
            budget: None,
            participant: None,
            execution: None,
            dispatch: None,
            parent_branch_id: created.branch.branch_id,
            parent_turn_id: None,
            objective: "run the delegated objective".to_owned(),
            display_name: Some("dispatched-child".to_owned()),
            connection_id: None,
            model_id: None,
        })
        .send()
        .await
        .expect("spawn request")
        .json()
        .await
        .expect("spawn response body");

    let child_id = spawned.child_session.session_id;
    settle(&api, child_id).await;
    let child_turns = api.session_turns(child_id).await.expect("child turns");
    assert!(
        child_turns
            .turns
            .iter()
            .any(|turn| turn.status.as_deref() == Some("completed")),
        "operator-spawned child must run its objective without a manual message, got {:?}",
        child_turns
            .turns
            .iter()
            .map(|turn| turn.status.clone())
            .collect::<Vec<_>>()
    );

    // The child's terminal result is a wake message; the pump must run a
    // parent turn to consume it even though the parent has been idle.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let parent_turns = api
            .session_turns(created.session.session_id)
            .await
            .expect("parent turns");
        if parent_turns
            .turns
            .iter()
            .any(|turn| turn.status.as_deref() == Some("completed"))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "idle parent was never woken by the child result"
        );
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    settle(&api, created.session.session_id).await;
    let requests = mock_provider.requests.as_ref().unwrap().lock().unwrap();
    let child_prompt = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(child_prompt.contains("At turn start, your remaining delegation allowance is 0."));
    let events = server
        .runtime
        .events_of_kind(child_id, "turn.instructions.recorded", None)
        .unwrap();
    assert!(events.iter().any(|event| matches!(&event.payload,
        EventPayload::TurnInstructionProvenanceRecorded { provenance }
        if provenance.rendered_system_prompt == child_prompt)));
}

#[tokio::test]
async fn session_events_report_true_tail_beyond_replay_window() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let (session, branch) = server
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("tail-demo".to_owned()),
            None,
        )
        .expect("create session");

    for index in 0..550 {
        server
            .runtime
            .record_operator_command(
                session.session_id,
                branch.branch_id,
                "slash_command".to_owned(),
                format!("/history {index}"),
                format!("history output {index}"),
                true,
            )
            .expect("record operator command");
    }

    let inspection = server
        .runtime
        .inspect_session(session.session_id)
        .expect("inspect session")
        .expect("session should exist");

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");

    assert_eq!(events.events.len(), 500);
    assert_eq!(events.last_seq_id, inspection.last_seq_id);
    assert!(
        events.last_seq_id.expect("true tail seq")
            > events
                .events
                .last()
                .and_then(|event| event.seq_id)
                .expect("replay window tail seq")
    );
}

#[tokio::test]
async fn branch_operator_commands_follow_branch_lineage_without_post_fork_parent_events() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let (session, root_branch) = server
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("lineage-demo".to_owned()),
            None,
        )
        .expect("create session");

    server
        .runtime
        .record_operator_command(
            session.session_id,
            root_branch.branch_id,
            "slash_command".to_owned(),
            "/session".to_owned(),
            "root-before".to_owned(),
            true,
        )
        .expect("record root-before");

    let child_branch = server
        .runtime
        .create_branch(session.session_id, root_branch.branch_id, None, false, None)
        .expect("create child branch");

    server
        .runtime
        .record_operator_command(
            session.session_id,
            root_branch.branch_id,
            "slash_command".to_owned(),
            "/history".to_owned(),
            "root-after".to_owned(),
            true,
        )
        .expect("record root-after");

    server
        .runtime
        .record_operator_command(
            session.session_id,
            child_branch.branch_id,
            "slash_command".to_owned(),
            "/execution".to_owned(),
            "child".to_owned(),
            true,
        )
        .expect("record child");

    let commands: BranchOperatorCommandsResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/commands",
                session.session_id, child_branch.branch_id
            ),
        )
        .send()
        .await
        .expect("commands request")
        .json()
        .await
        .expect("commands body");

    let outputs = commands
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::OperatorCommandRecorded { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(outputs, vec!["root-before", "child"]);
    assert_eq!(
        commands.last_seq_id,
        server
            .runtime
            .inspect_session(session.session_id)
            .expect("inspect")
            .and_then(|inspection| inspection.last_seq_id)
    );
}

#[tokio::test]
async fn branch_transcript_pages_return_latest_window_and_older_backfill() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let (session, root_branch) = server
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("paged-demo".to_owned()),
            None,
        )
        .expect("create session");

    for text in ["first", "second", "third"] {
        server
            .runtime
            .append_message(&session, &root_branch, Role::User, text)
            .expect("append parent message");
    }
    for input in ["/one", "/two", "/three"] {
        server
            .runtime
            .record_operator_command(
                session.session_id,
                root_branch.branch_id,
                "slash_command".to_owned(),
                input.to_owned(),
                format!("output {input}"),
                true,
            )
            .expect("record parent command");
    }

    let child = server
        .runtime
        .create_branch(
            session.session_id,
            root_branch.branch_id,
            None,
            false,
            Some(bt_context::BranchSummary {
                summary: "handoff".to_owned(),
                files_read: vec![],
                files_modified: vec![],
            }),
        )
        .expect("create child branch");
    server
        .runtime
        .append_message(&session, &child, Role::Assistant, "child")
        .expect("append child message");
    server
        .runtime
        .record_operator_command(
            session.session_id,
            child.branch_id,
            "slash_command".to_owned(),
            "/child".to_owned(),
            "output /child".to_owned(),
            true,
        )
        .expect("record child command");

    let latest_messages: BranchMessagesPageResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages/page?limit=2",
                session.session_id, child.branch_id
            ),
        )
        .send()
        .await
        .expect("latest message page request")
        .json()
        .await
        .expect("latest message page body");
    assert!(latest_messages.has_more_before);
    assert_eq!(latest_messages.messages.len(), 2);
    assert!(matches!(
        latest_messages.messages[0].message.parts.as_slice(),
        [MessagePart::Text { text }] if text == "third"
    ));
    assert!(matches!(
        latest_messages.messages[1].message.parts.as_slice(),
        [MessagePart::Text { text }] if text == "child"
    ));

    let older_messages: BranchMessagesPageResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages/page?limit=10&before_seq={}",
                session.session_id,
                child.branch_id,
                latest_messages.oldest_seq_id.expect("oldest seq"),
            ),
        )
        .send()
        .await
        .expect("older message page request")
        .json()
        .await
        .expect("older message page body");
    assert!(!older_messages.has_more_before);
    assert_eq!(older_messages.messages[0].seq_id, 0);

    let latest_commands: BranchOperatorCommandsPageResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/commands/page?limit=2",
                session.session_id, child.branch_id
            ),
        )
        .send()
        .await
        .expect("latest command page request")
        .json()
        .await
        .expect("latest command page body");
    assert!(latest_commands.has_more_before);
    let latest_inputs = latest_commands
        .commands
        .iter()
        .map(|command| command.raw_input.as_str())
        .collect::<Vec<_>>();
    assert_eq!(latest_inputs, vec!["/three", "/child"]);

    let older_commands: BranchOperatorCommandsPageResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/commands/page?limit=10&before_seq={}",
                session.session_id,
                child.branch_id,
                latest_commands.oldest_seq_id.expect("oldest command seq"),
            ),
        )
        .send()
        .await
        .expect("older command page request")
        .json()
        .await
        .expect("older command page body");
    assert!(!older_commands.has_more_before);
    let older_inputs = older_commands
        .commands
        .iter()
        .map(|command| command.raw_input.as_str())
        .collect::<Vec<_>>();
    assert_eq!(older_inputs, vec!["/one", "/two"]);
}

#[tokio::test]
async fn operator_shell_commands_record_tool_and_command_events() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("operator-shell-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");
    let child = server
        .runtime
        .create_branch(
            created.session.session_id,
            created.branch.branch_id,
            None,
            false,
            None,
        )
        .expect("create child branch");

    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/commands/shell", created.session.session_id),
        )
        .json(&RunShellCommandRequest {
            branch_id: child.branch_id,
            raw_input: "!printf ok".to_owned(),
            command: "printf ok".to_owned(),
            timeout_seconds: Some(5),
        })
        .send()
        .await
        .expect("run shell command");
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");

    let operation_index = events
        .events
        .iter()
        .position(|event| matches!(event.payload, EventPayload::ToolOperationRecorded { .. }))
        .expect("operator tool operation");
    let request_index = events
        .events
        .iter()
        .position(|event| matches!(event.payload, EventPayload::ToolCallRequested { .. }))
        .expect("operator tool request");
    let terminal_index = events
        .events
        .iter()
        .position(|event| matches!(event.payload, EventPayload::ToolExecutionFinished { .. }))
        .expect("operator tool terminal");
    let command_index = events
        .events
        .iter()
        .position(|event| matches!(event.payload, EventPayload::OperatorCommandRecorded { .. }))
        .expect("operator command audit event");
    for event in [
        &events.events[operation_index],
        &events.events[request_index],
        &events.events[terminal_index],
        &events.events[command_index],
    ] {
        assert_eq!(event.branch_id, child.branch_id);
    }
    assert_eq!(request_index, operation_index + 1);
    assert_eq!(command_index, terminal_index + 1);
    assert!(!events.events.iter().any(|event| {
        matches!(
            &event.payload,
            EventPayload::MessageAppended { message }
                if message.tool_call().is_some() || message.tool_result().is_some()
        )
    }));

    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolOperationRecorded {
            tool_name,
            operation,
            ..
        } if tool_name == "shell"
            && operation.initiator == ToolOperationInitiator::Human
            && operation.is_read_only == Some(false)
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolCallRequested { tool_name, arguments, .. }
            if tool_name == "shell"
                && arguments["command"] == "printf ok" && arguments.get("call_id").is_none()
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolExecutionFinished { tool_name, result, .. }
            if tool_name == "shell"
                && result.output["stdout"] == "ok"
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::OperatorCommandRecorded {
            command_type,
            raw_input,
            output,
            success,
        } if command_type == "shell_command"
            && raw_input == "!printf ok"
            && output.contains("$ printf ok")
            && output.contains("stdout:\nok")
            && *success
    )));
    let session_path = format!("sessions/{}", created.session.session_id);
    let expected_ids = [operation_index, request_index, terminal_index]
        .map(|index| events.events[index].event_id.to_string());

    let jsonl: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!("{session_path}/export/jsonl"),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let exported = jsonl
        .content
        .lines()
        .map(|line| serde_json::from_str::<EventEnvelope>(line).unwrap())
        .collect::<Vec<_>>();
    for id in &expected_ids {
        assert!(
            exported
                .iter()
                .any(|event| event.event_id.to_string() == *id)
        );
    }

    let otlp: SessionExportResponse = server
        .request(&client, Method::GET, &format!("{session_path}/export/otlp"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let json: Value = serde_json::from_str(&otlp.content).unwrap();
    let spans = &json["resourceSpans"][0]["scopeSpans"][0]["spans"];
    let span = spans
        .as_array()
        .unwrap()
        .iter()
        .find(|span| span["name"] == "tool_execution")
        .unwrap();
    assert!(span.get("parentSpanId").is_none());
    let attributes = |list: &Value, key: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|attribute| attribute["key"] == key)
            .and_then(|attribute| attribute["value"]["stringValue"].as_str())
            .unwrap()
            .to_owned()
    };
    let events = span["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| attributes(&event["attributes"], "belltower.event.id"))
            .collect::<Vec<_>>(),
        expected_ids
    );
    assert_eq!(
        attributes(&events[0]["attributes"], "belltower.status"),
        "Human"
    );
    assert_eq!(
        attributes(&span["attributes"], "belltower.branch_id"),
        child.branch_id.to_string()
    );
    assert!(attributes(&span["attributes"], "input.value").contains("printf ok"));
    assert!(attributes(&span["attributes"], "output.value").contains(r#""stdout":"ok""#));

    let collector = spawn_mock_otlp_collector().await;
    server
        .request(
            &client,
            Method::POST,
            &format!("{session_path}/export/otlp/push"),
        )
        .json(&PushOtlpExportRequest {
            endpoint: Some(collector.base_url.clone()),
            project_name: None,
            api_key: None,
            headers: Default::default(),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let captured = collector.captured.lock().unwrap().clone().unwrap();
    let protobuf = ExportTraceServiceRequest::decode(captured.body.as_slice()).unwrap();
    let protobuf_json = serde_json::to_value(protobuf).unwrap();
    let pushed = &protobuf_json["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
    assert_eq!(pushed["spanId"], span["spanId"]);
    assert_eq!(pushed["attributes"], span["attributes"]);
    // Protobuf materializes the omitted zero-valued OTLP counter.
    let pushed_events = pushed["events"].as_array().unwrap();
    assert_eq!(pushed_events.len(), events.len());
    for (sent, recorded) in pushed_events.iter().zip(events) {
        let mut expected = recorded.clone();
        expected
            .as_object_mut()
            .unwrap()
            .entry("droppedAttributesCount")
            .or_insert(json!(0));
        assert_eq!(sent, &expected);
    }
}

#[tokio::test]
async fn operator_shell_terminal_survives_client_disconnect() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let client = Client::new();
    let root = tempfile::TempDir::new().unwrap();
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: None,
            objective: None,
            budget: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let request = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/commands/shell", created.session.session_id),
        )
        .json(&RunShellCommandRequest {
            branch_id: created.branch.branch_id,
            raw_input: "test disconnect".into(),
            command: "sleep 0.5; printf survived".into(),
            timeout_seconds: Some(5),
        });
    let pending = tokio::spawn(async move { request.send().await });
    let session = created.session.session_id;
    let mut admitted = false;
    for _ in 0..100 {
        if server
            .runtime
            .replay_events_after(session, None, 100)
            .unwrap()
            .iter()
            .any(|e| matches!(e.payload, EventPayload::ToolCallRequested { .. }))
        {
            admitted = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(admitted, "shell request was not committed");
    pending.abort();
    let _ = pending.await;
    let mut terminal = None;
    for _ in 0..200 {
        terminal = server
            .runtime
            .replay_events_after(session, None, 100)
            .unwrap()
            .into_iter()
            .find_map(|e| match e.payload {
                EventPayload::ToolExecutionFinished { result, .. } => Some(result),
                _ => None,
            });
        if terminal.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let result = terminal.expect("admitted shell must retain a terminal after disconnect");
    assert_eq!(result.output["stdout"], "survived");
    assert!(!result.is_error);
}

#[tokio::test]
async fn operator_shell_request_admission_is_atomic_on_storage_failure() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("operator-shell-atomicity".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .runtime
        .inject_next_store_append_error_for_test("operator admission failure");
    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/commands/shell", created.session.session_id),
        )
        .json(&RunShellCommandRequest {
            branch_id: created.branch.branch_id,
            raw_input: "!printf should-not-run".to_owned(),
            command: "printf should-not-run".to_owned(),
            timeout_seconds: Some(5),
        })
        .send()
        .await
        .expect("run shell command");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("canonical events");
    assert!(!events.iter().any(|event| {
        matches!(
            &event.payload,
            EventPayload::ToolOperationRecorded { .. }
                | EventPayload::ToolCallRequested { .. }
                | EventPayload::ToolExecutionFinished { .. }
                | EventPayload::OperatorCommandRecorded { .. }
        )
    }));
}

#[tokio::test]
async fn operator_shell_route_recovers_terminal_batch_after_storage_failure() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("operator-shell-terminal-recovery".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let request_client = client.clone();
    let request_url = server.url(&format!(
        "sessions/{}/commands/shell",
        created.session.session_id
    ));
    let token = server.token.clone();
    let branch_id = created.branch.branch_id;
    let request_task = tokio::spawn(async move {
        request_client
            .post(request_url)
            .bearer_auth(token)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
            .json(&RunShellCommandRequest {
                branch_id,
                raw_input: "!sleep 1; printf ok".to_owned(),
                command: "sleep 1; printf ok".to_owned(),
                timeout_seconds: Some(5),
            })
            .send()
            .await
            .expect("run shell command")
    });

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let events = server
                .runtime
                .all_events(created.session.session_id)
                .expect("canonical events");
            if events.iter().any(|event| {
                matches!(
                    &event.payload,
                    EventPayload::ToolCallRequested { tool_name, .. } if tool_name == "shell"
                )
            }) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("operator request should be committed before execution finishes");
    server
        .runtime
        .inject_next_store_append_error_for_test("operator terminal append failure");

    let response = request_task.await.expect("request task");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("canonical events");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.payload, EventPayload::ToolCallRequested { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.payload, EventPayload::ToolExecutionFinished { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.payload, EventPayload::OperatorCommandRecorded { .. }))
            .count(),
        1
    );
    assert!(events.iter().any(|event| {
        matches!(
            &event.payload,
            EventPayload::SessionError { code, .. } if code == "storage_error"
        )
    }));
    let call_id = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::ToolCallRequested { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .expect("operator call id");
    let inspection = server
        .runtime
        .inspect_tool_call(created.session.session_id, call_id)
        .expect("tool inspection")
        .expect("operator tool call");
    assert_eq!(inspection.execution_status.as_deref(), Some("completed"));
    assert_eq!(
        inspection
            .result
            .as_ref()
            .and_then(|result| result["output"]["stdout"].as_str()),
        Some("ok")
    );
}

#[tokio::test]
async fn branch_create_and_activate_preserve_handoff_context() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("branch-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message");
    settle(&api_client(&server), created.session.session_id).await;

    let child: CreateBranchResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .json(&CreateBranchRequest {
            from_branch_id: created.branch.branch_id,
            from_event_id: None,
            activate: false,
            carry_summary: true,
        })
        .send()
        .await
        .expect("create branch")
        .json()
        .await
        .expect("create branch body");

    let branch_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("branch messages")
        .json()
        .await
        .expect("branch messages body");
    assert_eq!(branch_messages.branch_id, Some(child.branch.branch_id));
    assert!(matches!(
        branch_messages.messages[0].parts.as_slice(),
        [MessagePart::Text { text }] if text.contains("Earlier conversation compacted")
    ));
    assert!(branch_messages.messages.iter().any(|message| matches!(
        message.parts.as_slice(),
        [MessagePart::Text { text }] if text == "hello"
    )));

    let activate = server
        .request(
            &client,
            Method::POST,
            &format!(
                "sessions/{}/branches/{}/activate",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .json(&ActivateBranchRequest {
            carry_summary: true,
        })
        .send()
        .await
        .expect("activate branch");
    assert_eq!(activate.status(), StatusCode::ACCEPTED);

    let default_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("default messages")
        .json()
        .await
        .expect("default messages body");
    assert_eq!(default_messages.branch_id, Some(child.branch.branch_id));
}

#[tokio::test]
async fn branch_create_can_fork_from_explicit_event_boundary() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("branch-from-event".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    server
        .runtime
        .append_message(&created.session, &created.branch, Role::User, "first")
        .expect("append first");
    server
        .runtime
        .append_message(&created.session, &created.branch, Role::Assistant, "second")
        .expect("append second");
    let fork_event_id = server
        .runtime
        .all_events(created.session.session_id)
        .expect("events")
        .into_iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if message.parts.iter().any(|part| {
                        matches!(part, MessagePart::Text { text } if text == "first")
                    })
            )
        })
        .expect("first message event")
        .event_id;

    let child: CreateBranchResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .json(&CreateBranchRequest {
            from_branch_id: created.branch.branch_id,
            from_event_id: Some(fork_event_id),
            activate: false,
            carry_summary: true,
        })
        .send()
        .await
        .expect("create branch")
        .json()
        .await
        .expect("create branch body");
    assert_eq!(child.branch.parent_event_id, Some(fork_event_id));

    server
        .runtime
        .append_message(&created.session, &child.branch, Role::User, "child")
        .expect("append child");
    let branch_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("branch messages")
        .json()
        .await
        .expect("branch messages body");
    let texts = branch_messages
        .messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(texts.contains(&"first"));
    assert!(texts.contains(&"child"));
    assert!(!texts.contains(&"second"));
}

#[tokio::test]
async fn event_stream_replays_from_last_event_id_and_delivers_live_updates() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("stream".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    let seed_steer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/steer", created.session.session_id),
        )
        .json(&SteerSessionRequest {
            branch_id: created.branch.branch_id,
            message: "seed".to_owned(),
        })
        .send()
        .await
        .expect("seed steer");
    assert_eq!(seed_steer.status(), StatusCode::ACCEPTED);

    let initial_events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("initial events request")
        .json()
        .await
        .expect("initial events body");
    let start_seq = initial_events.last_seq_id.expect("seed event seq id");

    let replayed_steer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/steer", created.session.session_id),
        )
        .json(&SteerSessionRequest {
            branch_id: created.branch.branch_id,
            message: "replayed".to_owned(),
        })
        .send()
        .await
        .expect("replayed steer");
    assert_eq!(replayed_steer.status(), StatusCode::ACCEPTED);

    let response = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events/stream", created.session.session_id),
        )
        .header("Last-Event-ID", start_seq.to_string())
        .send()
        .await
        .expect("stream request");
    assert_eq!(response.status(), StatusCode::OK);
    let mut reader = SseReader::new(response);

    let replayed = reader.next().await;
    assert_eq!(replayed.protocol_version, PROTOCOL_VERSION);
    let replayed_event: EventEnvelope =
        serde_json::from_value(replayed.data).expect("replayed event payload");
    assert!(matches!(
        replayed_event.payload,
        EventPayload::SessionSteered { ref message, .. } if message == "replayed"
    ));

    // Simulate a committed model event whose live notification was delayed.
    let db = server
        ._temp_dir
        .as_ref()
        .unwrap()
        .path()
        .join("belltower.sqlite");
    let mut store = bt_session::SqliteSessionStore::open(db).unwrap();
    let delayed = EventEnvelope::new(
        created.session.session_id,
        created.branch.branch_id,
        bt_core::SpanKind::Llm,
        EventPayload::MessageAppended {
            message: Message::text(Role::Assistant, "interleaved answer"),
        },
    );
    let delayed_seq = store.append_event(&delayed).unwrap();

    let (other, other_branch) = server
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    server
        .runtime
        .append_message(&other, &other_branch, Role::User, "another chat")
        .unwrap();
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(5), reader.next())
        .await
        .unwrap();
    let recovered_event: EventEnvelope = serde_json::from_value(recovered.data).unwrap();
    assert_eq!(
        (recovered.id, recovered_event.event_id),
        (delayed_seq, delayed.event_id)
    );

    let live_steer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/steer", created.session.session_id),
        )
        .json(&SteerSessionRequest {
            branch_id: created.branch.branch_id,
            message: "live".to_owned(),
        })
        .send()
        .await
        .expect("live steer");
    assert_eq!(live_steer.status(), StatusCode::ACCEPTED);

    let live = reader.next().await;
    assert!(live.id > recovered.id);
    let live_event: EventEnvelope = serde_json::from_value(live.data).expect("live event payload");
    assert!(matches!(
        live_event.payload,
        EventPayload::SessionSteered { ref message, .. } if message == "live"
    ));
}

#[test]
fn sse_error_payload_uses_raw_envelope_shape() {
    let data = serde_json::to_value(ErrorEnvelope {
        class: ErrorClass::Runtime,
        code: "replay_failed".to_owned(),
        message: "store unavailable".to_owned(),
        retryable: true,
        details: None,
    })
    .expect("error envelope value");
    let payload = raw_sse_payload(42, "error", data);
    let envelope: RawSseEnvelope = serde_json::from_str(&payload).expect("raw SSE envelope");

    assert_eq!(envelope.id, 42);
    assert_eq!(envelope.event, "error");
    assert_eq!(envelope.protocol_version, PROTOCOL_VERSION);
    assert_eq!(envelope.data["code"], "replay_failed");
    assert_eq!(envelope.data["retryable"], true);
}

#[tokio::test]
async fn event_stream_delivers_completion_chunks_before_turn_finishes() {
    let mock_provider = spawn_mock_live_stream_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("live-stream".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    let response = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events/stream", created.session.session_id),
        )
        .send()
        .await
        .expect("stream request");
    assert_eq!(response.status(), StatusCode::OK);
    let mut reader = SseReader::new(response);

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "hello"),
        })
        .send()
        .await
        .expect("send message request");
    assert_eq!(send.status(), StatusCode::ACCEPTED);

    let mut saw_completion_requested = false;
    let mut saw_completion_chunk = false;
    let mut saw_turn_finished_before_chunk = false;
    while !saw_completion_chunk {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), reader.next())
            .await
            .expect("stream should deliver events");
        let event: EventEnvelope = serde_json::from_value(envelope.data).expect("event payload");
        match event.payload {
            EventPayload::CompletionRequested { .. } => {
                saw_completion_requested = true;
            }
            EventPayload::CompletionChunk { deltas, .. } => {
                if deltas
                    .iter()
                    .any(|delta| matches!(delta, CompletionDelta::AppendText { .. }))
                {
                    saw_completion_chunk = true;
                }
            }
            EventPayload::TurnFinished { .. } => {
                saw_turn_finished_before_chunk = true;
            }
            _ => {}
        }
    }

    assert!(saw_completion_requested);
    assert!(
        !saw_turn_finished_before_chunk,
        "completion chunks should stream before the turn finishes"
    );
    // The dispatched turn must still be in flight when the first chunk is
    // observed: chunks are delivered live, not replayed after completion.
    let api = api_client(&server);
    let mid_turn_queue = api
        .session_queue(created.session.session_id)
        .await
        .expect("mid-turn queue inspection");
    assert_eq!(
        mid_turn_queue.inspection.runtime_state,
        SessionRuntimeState::Working,
        "turn should still be running when the first chunk is streamed"
    );

    let settled = settle(&api, created.session.session_id).await;
    assert_eq!(settled, SessionRuntimeState::Idle);
}

#[tokio::test]
async fn event_stream_recovers_from_broadcast_lag_by_replaying_store_events() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("lag-replay".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    server
        .runtime
        .record_operator_command(
            created.session.session_id,
            created.branch.branch_id,
            "seed".to_owned(),
            "/seed".to_owned(),
            "seed".to_owned(),
            true,
        )
        .expect("seed command");

    let initial_events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("initial events request")
        .json()
        .await
        .expect("initial events body");
    let start_seq = initial_events.last_seq_id.expect("seed event seq id");

    let response = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events/stream", created.session.session_id),
        )
        .header("Last-Event-ID", start_seq.to_string())
        .send()
        .await
        .expect("stream request");
    assert_eq!(response.status(), StatusCode::OK);
    let mut reader = SseReader::new(response);

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    for index in 0..1300 {
        server
            .runtime
            .record_operator_command(
                created.session.session_id,
                created.branch.branch_id,
                "burst".to_owned(),
                format!("/burst {index}"),
                format!("burst-{index}"),
                true,
            )
            .expect("record burst command");
    }

    let mut outputs = Vec::new();
    while outputs.len() < 1300 {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), reader.next())
            .await
            .expect("stream should keep replaying after lag");
        let event: EventEnvelope = serde_json::from_value(envelope.data).expect("event payload");
        if let EventPayload::OperatorCommandRecorded { output, .. } = event.payload
            && output.starts_with("burst-")
        {
            outputs.push(output);
        }
    }

    assert_eq!(outputs.len(), 1300);
    assert_eq!(outputs.first().map(String::as_str), Some("burst-0"));
    assert_eq!(outputs.last().map(String::as_str), Some("burst-1299"));
}

#[tokio::test]
async fn event_stream_replays_across_process_restart_without_duplicates() {
    let temp_dir = TempDir::new().expect("tempdir");
    let database_path = temp_dir.path().join("belltower.sqlite");
    let config = BelltowerConfig::from_embedded().expect("config");
    let first_server = spawn_server_with_database_path(config.clone(), &database_path).await;
    let client = Client::new();
    let api = api_client(&first_server);

    let created = api
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: first_server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("restart-replay".to_owned()),
            objective: None,
            budget: None,
        })
        .await
        .expect("create session");

    let seeded = api
        .record_operator_command(
            created.session.session_id,
            &RecordOperatorCommandRequest {
                branch_id: created.branch.branch_id,
                command_type: "slash_command".to_owned(),
                raw_input: "/seed".to_owned(),
                output: "restart-replay-seed".to_owned(),
                success: true,
            },
        )
        .await
        .expect("record seed command");
    assert_eq!(seeded.status(), StatusCode::ACCEPTED);

    let initial_events = api
        .session_events(created.session.session_id, None)
        .await
        .expect("initial events");
    let start_cursor = initial_events.last_seq_id.expect("initial seq id");

    let response = first_server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events/stream", created.session.session_id),
        )
        .header("Last-Event-ID", start_cursor.to_string())
        .send()
        .await
        .expect("first stream request");
    assert_eq!(response.status(), StatusCode::OK);
    let mut first_reader = SseReader::new(response);

    let first_recorded = api
        .record_operator_command(
            created.session.session_id,
            &RecordOperatorCommandRequest {
                branch_id: created.branch.branch_id,
                command_type: "slash_command".to_owned(),
                raw_input: "/history".to_owned(),
                output: "restart-replay-a".to_owned(),
                success: true,
            },
        )
        .await
        .expect("record first command");
    assert_eq!(first_recorded.status(), StatusCode::ACCEPTED);

    let second_recorded = api
        .record_operator_command(
            created.session.session_id,
            &RecordOperatorCommandRequest {
                branch_id: created.branch.branch_id,
                command_type: "slash_command".to_owned(),
                raw_input: "/status".to_owned(),
                output: "restart-replay-b".to_owned(),
                success: true,
            },
        )
        .await
        .expect("record second command");
    assert_eq!(second_recorded.status(), StatusCode::ACCEPTED);

    let replayed_a = tokio::time::timeout(std::time::Duration::from_secs(5), first_reader.next())
        .await
        .expect("first process should stream replay-a");
    let replayed_a_event: EventEnvelope =
        serde_json::from_value(replayed_a.data).expect("replay-a payload");
    assert!(matches!(
        replayed_a_event.payload,
        EventPayload::OperatorCommandRecorded { ref output, .. } if output == "restart-replay-a"
    ));

    let restart_cursor = replayed_a.id;

    let replayed_b_before_shutdown =
        tokio::time::timeout(std::time::Duration::from_secs(5), first_reader.next())
            .await
            .expect("first process should stream replay-b");
    let replayed_b_before_shutdown_event: EventEnvelope =
        serde_json::from_value(replayed_b_before_shutdown.data)
            .expect("replay-b before shutdown payload");
    assert!(matches!(
        replayed_b_before_shutdown_event.payload,
        EventPayload::OperatorCommandRecorded { ref output, .. } if output == "restart-replay-b"
    ));
    let pre_shutdown_tail = replayed_b_before_shutdown.id;
    assert!(pre_shutdown_tail > restart_cursor);

    drop(first_server);

    let second_server = spawn_server_with_database_path(config, &database_path).await;
    let restarted_api = api_client(&second_server);

    let restarted_response = second_server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events/stream", created.session.session_id),
        )
        .header("Last-Event-ID", restart_cursor.to_string())
        .send()
        .await
        .expect("restarted stream request");
    assert_eq!(restarted_response.status(), StatusCode::OK);
    let mut restarted_reader = SseReader::new(restarted_response);

    let replayed_after_restart =
        tokio::time::timeout(std::time::Duration::from_secs(5), restarted_reader.next())
            .await
            .expect("second process should replay replay-b");
    assert!(
        replayed_after_restart.id > restart_cursor,
        "replayed event must start strictly after the cursor"
    );
    assert_eq!(replayed_after_restart.id, pre_shutdown_tail);
    let replayed_after_restart_event: EventEnvelope =
        serde_json::from_value(replayed_after_restart.data)
            .expect("replay-b after restart payload");
    assert!(matches!(
        replayed_after_restart_event.payload,
        EventPayload::OperatorCommandRecorded { ref output, .. } if output == "restart-replay-b"
    ));

    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(150),
            restarted_reader.next(),
        )
        .await
        .is_err(),
        "no duplicate pre-shutdown events should replay after restart"
    );

    let third_recorded = restarted_api
        .record_operator_command(
            created.session.session_id,
            &RecordOperatorCommandRequest {
                branch_id: created.branch.branch_id,
                command_type: "slash_command".to_owned(),
                raw_input: "/session".to_owned(),
                output: "restart-replay-c".to_owned(),
                success: true,
            },
        )
        .await
        .expect("record third command");
    assert_eq!(third_recorded.status(), StatusCode::ACCEPTED);

    let appended_after_restart =
        tokio::time::timeout(std::time::Duration::from_secs(5), restarted_reader.next())
            .await
            .expect("second process should stream replay-c");
    assert!(
        appended_after_restart.id > pre_shutdown_tail,
        "post-restart event ids must remain strictly monotonic"
    );
    let appended_after_restart_event: EventEnvelope =
        serde_json::from_value(appended_after_restart.data)
            .expect("replay-c after restart payload");
    assert!(matches!(
        appended_after_restart_event.payload,
        EventPayload::OperatorCommandRecorded { ref output, .. } if output == "restart-replay-c"
    ));
}

// Design note for 5.4a-min:
// Sequence: create a session, record one durable slash-command result through the HTTP API,
// start a model turn that pauses on a built-in shell approval, resume it, pause again on an
// MCP approval, resume it, then inspect/export the finished session.
// Inspection surfaces: session/queue/execution/tool-call/messages/raw-chunks/branch-commands
// plus bundle export and MCP inventory. The assertions intentionally avoid transcript
// heuristics and instead use the canonical read surfaces the TUI and clients consume.
// Principle-10 parity assertions: the built-in shell call and the MCP echo_remote call both
// appear as canonical stored events, both expose comparable SessionToolCallInspection shape,
// both appear in turn execution summaries, and both survive bundle export without
// source-specific reconstruction logic.
#[tokio::test]
async fn same_turn_continuation_manifest_uses_committed_tool_messages() {
    let mock_provider = spawn_mock_safe_tool_provider(None).await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = api_client(&server);
    let project_root = tempfile::TempDir::new().expect("project root");
    std::fs::write(project_root.path().join("README.md"), "fixture").expect("fixture file");
    let created = client
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("same-turn-tool-context".to_owned()),
            objective: None,
            budget: None,
        })
        .await
        .expect("create session");

    let dispatched = client
        .send_message(
            created.session.session_id,
            &SendMessageRequest {
                branch_id: created.branch.branch_id,
                message: Message::text(Role::User, "list the workspace"),
            },
        )
        .await
        .expect("send message");
    assert!(matches!(dispatched.outcome, SendMessageOutcome::Dispatched));
    settle(&client, created.session.session_id).await;

    let events = client
        .session_events(created.session.session_id, None)
        .await
        .expect("events")
        .events;
    let call_id = ToolCallId::new("call-list-same-turn");
    let requested = events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolCallRequested {
                    call_id: event_call_id,
                    tool_name,
                    ..
                } if *event_call_id == call_id && tool_name == "list"
            )
        })
        .expect("tool request");
    let request_message = events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if message.tool_call().is_some_and(|call| call.call_id == call_id.to_string())
            )
        })
        .expect("tool-call message");
    let finished = events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished {
                    call_id: event_call_id,
                    ..
                } if *event_call_id == call_id
            )
        })
        .expect("tool terminal");
    let result_message = events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if message.tool_result().is_some_and(|result| result.call_id == call_id)
            )
        })
        .expect("tool-result message");
    let continuation = events
        .iter()
        .find(|event| {
            event.seq_id > result_message.seq_id
                && matches!(event.payload, EventPayload::CompletionRequested { .. })
        })
        .expect("same-turn continuation");
    let manifest = events
        .iter()
        .find_map(|event| {
            if event.seq_id > result_message.seq_id
                && event.seq_id < continuation.seq_id
                && let EventPayload::TurnContextManifestRecorded { manifest } = &event.payload
            {
                Some(manifest)
            } else {
                None
            }
        })
        .expect("continuation manifest");
    let request_message_value = match &request_message.payload {
        EventPayload::MessageAppended { message } => message,
        _ => unreachable!("filtered request message"),
    };
    let result_message_value = match &result_message.payload {
        EventPayload::MessageAppended { message } => message,
        _ => unreachable!("filtered result message"),
    };

    assert_eq!(requested.turn_id, finished.turn_id);
    assert_eq!(finished.turn_id, continuation.turn_id);
    assert!(
        requested.seq_id < request_message.seq_id
            && request_message.seq_id < finished.seq_id
            && finished.seq_id < result_message.seq_id
            && result_message.seq_id < continuation.seq_id
    );
    assert!(manifest.messages.iter().any(|source| {
        source.message_id == request_message_value.message_id
            && source.source_seq_id == request_message.seq_id
    }));
    assert!(manifest.messages.iter().any(|source| {
        source.message_id == result_message_value.message_id
            && source.source_seq_id == result_message.seq_id
    }));
    assert!(
        !events.iter().any(|event| matches!(
            &event.payload,
            EventPayload::ToolApprovalRequested {
                call_id: event_call_id,
                ..
            } if *event_call_id == call_id
        )),
        "safe tool should continue in the same turn without approval"
    );

    let requests = mock_provider
        .requests
        .as_ref()
        .expect("captured requests")
        .lock()
        .expect("requests lock");
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn inspection_contract_min_reconstructs_canonical_session_truth() {
    inspect_resumed_mcp(false).await;
}

#[tokio::test]
async fn resumed_mcp_approval_cannot_change_destinations() {
    inspect_resumed_mcp(true).await;
}

async fn inspect_resumed_mcp(change_destination: bool) {
    let mock_provider = spawn_mock_inspection_contract_provider().await;
    let mcp_fixture = spawn_mock_http_mcp_server().await;
    let mut config = config_for_mock_provider(&mock_provider.base_url);
    config.mcp.servers = vec![
        McpServerConfig {
            name: "fixture".to_owned(),
            enabled: true,
            transport: McpTransportConfig::StreamableHttp {
                base_url: mcp_fixture.base_url.parse().expect("fixture mcp url"),
                headers: BTreeMap::new(),
            },
        },
        McpServerConfig {
            name: "broken".to_owned(),
            enabled: true,
            transport: McpTransportConfig::Stdio {
                command: "/bin/false".to_owned(),
                args: Vec::new(),
                cwd: None,
                env: BTreeMap::new(),
            },
        },
    ];
    let journal = TempDir::new().unwrap();
    let database = journal.path().join("belltower.sqlite");
    let server = spawn_server_with_database_path(config.clone(), &database).await;
    let client = api_client(&server);
    let project_root = tempfile::TempDir::new().expect("project root");

    let created = client
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("inspection-contract".to_owned()),
            objective: Some("exercise canonical inspection truth".to_owned()),
            budget: None,
        })
        .await
        .expect("create session");

    let operator_status = client
        .record_operator_command(
            created.session.session_id,
            &RecordOperatorCommandRequest {
                branch_id: created.branch.branch_id,
                command_type: "slash_command".to_owned(),
                raw_input: "/status".to_owned(),
                output: "status output".to_owned(),
                success: true,
            },
        )
        .await
        .expect("record operator command");
    assert_eq!(operator_status.status(), StatusCode::ACCEPTED);

    let dispatched = client
        .send_message(
            created.session.session_id,
            &SendMessageRequest {
                branch_id: created.branch.branch_id,
                message: Message::text(Role::User, "run the inspection contract demo"),
            },
        )
        .await
        .expect("send message");
    assert!(matches!(dispatched.outcome, SendMessageOutcome::Dispatched));
    settle(&client, created.session.session_id).await;

    let initial_queue = client
        .session_queue(created.session.session_id)
        .await
        .expect("initial queue");
    assert_eq!(
        initial_queue.inspection.runtime_state,
        SessionRuntimeState::WaitingOnApproval
    );
    assert_eq!(initial_queue.inspection.pending_approvals.len(), 1);
    assert_eq!(
        initial_queue.inspection.pending_approvals[0].tool_name,
        "shell"
    );

    let built_in_approval = client
        .approve_tool(
            created.session.session_id,
            &ApproveToolRequest {
                call_id: ToolCallId::new("call-shell-approval"),
                tool_name: "shell".to_owned(),
                request_seq: initial_queue.inspection.pending_approvals[0].request_seq,
                automatic_for_chat: false,
                decision: ApprovalDecision::Approved {
                    decided_at: time::OffsetDateTime::now_utc(),
                    decided_by: "test".to_owned(),
                    scope: ApprovalScope::Once,
                    source: ApprovalDecisionSource::Human,
                },
            },
        )
        .await
        .expect("approve built-in tool");
    assert_eq!(built_in_approval.status(), StatusCode::ACCEPTED);
    settle(&client, created.session.session_id).await;

    let mcp_queue = client
        .session_queue(created.session.session_id)
        .await
        .expect("mcp queue");
    assert_eq!(
        mcp_queue.inspection.runtime_state,
        SessionRuntimeState::WaitingOnApproval
    );
    assert_eq!(mcp_queue.inspection.pending_approvals.len(), 1);
    assert_eq!(
        mcp_queue.inspection.pending_approvals[0].tool_name,
        "mcp_fixture_echo_remote"
    );

    let expected =
        json!({"text":"remote hello","call_id":"batch","samples":[{"call_id":"sample"}]});
    let snapshot = mcp_queue.inspection.pending_approvals[0]
        .request_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(
        snapshot.redacted_arguments_preview.as_ref(),
        Some(&expected)
    );

    assert!(
        snapshot
            .registry_schema_hash
            .as_deref()
            .unwrap()
            .starts_with("sha256:")
    );
    drop(server);
    let replacement = if change_destination {
        Some(spawn_mock_http_mcp_server().await)
    } else {
        None
    };
    if let Some(server) = &replacement {
        config.mcp.servers[0].transport = McpTransportConfig::StreamableHttp {
            base_url: server.base_url.parse().unwrap(),
            headers: BTreeMap::new(),
        };
    }
    let restarted = spawn_server_with_database_path(config, &database).await;
    let client = api_client(&restarted);
    let mcp_approval = client
        .approve_tool(
            created.session.session_id,
            &ApproveToolRequest {
                call_id: ToolCallId::new("call-mcp-approval"),
                tool_name: "mcp_fixture_echo_remote".to_owned(),
                request_seq: mcp_queue.inspection.pending_approvals[0].request_seq,
                automatic_for_chat: false,
                decision: ApprovalDecision::Approved {
                    decided_at: time::OffsetDateTime::now_utc(),
                    decided_by: "test".to_owned(),
                    scope: ApprovalScope::Once,
                    source: ApprovalDecisionSource::Human,
                },
            },
        )
        .await
        .expect("approve mcp tool");
    assert_eq!(mcp_approval.status(), StatusCode::ACCEPTED);
    settle(&client, created.session.session_id).await;
    if let Some(server) = replacement {
        let events = client
            .all_session_events(created.session.session_id)
            .await
            .unwrap();
        assert!(events.iter().any(|event| matches!(&event.payload,
            EventPayload::ToolExecutionFinished { result, .. }
            if result.call_id == ToolCallId::new("call-mcp-approval") && result.is_error &&
            result.output["error"]["message"].as_str().unwrap().contains("changed or disappeared")
        )));
        assert_eq!(server.calls.load(Ordering::SeqCst), 0);
        return;
    }

    let inspection = client
        .inspect_session(created.session.session_id)
        .await
        .expect("session inspection");
    assert_eq!(
        inspection.inspection.runtime_state,
        SessionRuntimeState::Idle
    );
    assert_eq!(inspection.inspection.pending_approval_count, 0);
    assert_eq!(inspection.inspection.pending_input_count, 0);
    assert_eq!(inspection.inspection.tool_call_count, 3);
    assert!(inspection.inspection.raw_chunk_count > 0);

    let final_queue = client
        .session_queue(created.session.session_id)
        .await
        .expect("final queue");
    assert_eq!(
        final_queue.inspection.runtime_state,
        SessionRuntimeState::Idle
    );
    assert!(final_queue.inspection.pending_approvals.is_empty());
    assert!(final_queue.inspection.pending_inputs.is_empty());
    assert!(!final_queue.inspection.cancel_requested);

    let execution = client
        .session_execution(created.session.session_id)
        .await
        .expect("execution inspection");
    assert_eq!(
        execution
            .inspection
            .turns
            .iter()
            .filter(|turn| matches!(turn.source, Some(TurnStartSource::ApprovalResume)))
            .count(),
        2
    );
    let execution_tools = execution
        .inspection
        .turns
        .iter()
        .flat_map(|turn| turn.tool_calls.iter())
        .map(|tool| (tool.call_id.to_string(), tool.tool_name.clone()))
        .collect::<Vec<_>>();
    assert!(
        execution_tools.iter().any(|(call_id, tool_name)| {
            call_id == "call-shell-approval" && tool_name == "shell"
        })
    );
    assert!(execution_tools.iter().any(|(call_id, tool_name)| {
        call_id == "call-mcp-approval" && tool_name == "mcp_fixture_echo_remote"
    }));

    let built_in_tool: SessionToolCallResponse = client
        .session_tool_call(
            created.session.session_id,
            &ToolCallId::new("call-shell-approval"),
        )
        .await
        .expect("built-in tool inspection");
    assert_eq!(built_in_tool.inspection.tool_name, "shell");
    assert_eq!(
        built_in_tool.inspection.approval_status.as_deref(),
        Some("approved")
    );
    assert_eq!(
        built_in_tool.inspection.execution_status.as_deref(),
        Some("completed")
    );

    let mcp_tool: SessionToolCallResponse = client
        .session_tool_call(
            created.session.session_id,
            &ToolCallId::new("call-mcp-approval"),
        )
        .await
        .expect("mcp tool inspection");
    assert_eq!(mcp_tool.inspection.tool_name, "mcp_fixture_echo_remote");
    assert_eq!(
        mcp_tool.inspection.approval_status.as_deref(),
        Some("approved")
    );
    assert_eq!(
        mcp_tool.inspection.execution_status.as_deref(),
        Some("completed")
    );

    let messages = client
        .session_messages(created.session.session_id)
        .await
        .expect("messages");
    assert!(messages.messages.iter().any(|message| matches!(
        message.parts.as_slice(),
        [MessagePart::ToolResult { result }]
            if result.call_id == ToolCallId::new("call-shell-approval")
                && result.output["stdout"] == "approved"
    )));
    assert!(messages.messages.iter().any(|message| matches!(
        message.parts.as_slice(),
        [MessagePart::ToolResult { result }]
            if result.call_id == ToolCallId::new("call-mcp-approval")
                && result.output["echoed"] == "remote hello"
                && result.output["received"] == expected
    )));
    assert!(
        messages
            .messages
            .iter()
            .any(|message| message.role == Role::Assistant
                && message.text_parts().collect::<String>() == "inspection contract complete")
    );

    let window = client
        .branch_chat_window(created.session.session_id, created.branch.branch_id, None)
        .await
        .expect("private transcript");
    assert!(
        window
            .events
            .iter()
            .any(|e| e.payload["OperatorCommandRecorded"]["output"] == "status output")
    );
    assert!(window.events.iter().any(|event| {
        event
            .payload
            .pointer("/MessageAppended/message/parts/0/ToolResult/result/output/stdout")
            == Some(&serde_json::json!("approved"))
    }));
    let commands = client
        .branch_operator_commands_page(
            created.session.session_id,
            created.branch.branch_id,
            None,
            10,
        )
        .await
        .expect("branch operator commands");
    assert!(commands.commands.iter().any(|command| {
        command.command_type == "slash_command"
            && command.raw_input == "/status"
            && command.output == "status output"
            && command.success
    }));

    let raw_chunks = client
        .raw_chunks(created.session.session_id)
        .await
        .expect("raw chunks");
    assert!(!raw_chunks.chunks.is_empty());

    let inventory = client.mcp_inventory().await.expect("mcp inventory");
    assert!(inventory.tools.iter().any(|tool| {
        tool.qualified_name == "mcp_fixture_echo_remote" && tool.server_name == "fixture"
    }));
    assert!(inventory.servers.iter().any(|server| {
        server.name == "fixture" && matches!(server.status, McpServerStatus::Ready)
    }));
    assert!(inventory.servers.iter().any(|server| {
        server.name == "broken" && matches!(server.status, McpServerStatus::Degraded { .. })
    }));

    let events = client
        .session_events(created.session.session_id, None)
        .await
        .expect("events");

    for call_id in ["call-shell-approval", "call-discover", "call-mcp-approval"] {
        let requested = events
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::ToolCallRequested { call_id: recorded, .. }
                        if *recorded == ToolCallId::new(call_id)
                )
            })
            .collect::<Vec<_>>();
        let finished = events
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::ToolExecutionFinished { call_id: recorded, .. }
                        if *recorded == ToolCallId::new(call_id)
                )
            })
            .collect::<Vec<_>>();
        let request_messages = events
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::MessageAppended { message }
                        if message.tool_call().is_some_and(|call| {
                            call.call_id == call_id
                        })
                )
            })
            .collect::<Vec<_>>();
        let result_messages = events
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::MessageAppended { message }
                        if message.tool_result().is_some_and(|result| {
                            result.call_id == ToolCallId::new(call_id)
                        })
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(requested.len(), 1, "one canonical request for {call_id}");
        assert_eq!(
            request_messages.len(),
            1,
            "one canonical tool-call message for {call_id}"
        );
        assert_eq!(finished.len(), 1, "one canonical terminal for {call_id}");
        assert_eq!(
            result_messages.len(),
            1,
            "one canonical tool-result message for {call_id}"
        );
        let next_completion = events
            .events
            .iter()
            .find(|event| {
                event.seq_id > finished[0].seq_id
                    && matches!(event.payload, EventPayload::CompletionRequested { .. })
            })
            .expect("tool result must be followed by provider continuation");
        let request_message = match &request_messages[0].payload {
            EventPayload::MessageAppended { message } => message,
            _ => unreachable!("filtered request message"),
        };
        let result_message = match &result_messages[0].payload {
            EventPayload::MessageAppended { message } => message,
            _ => unreachable!("filtered result message"),
        };
        let next_manifest = events
            .events
            .iter()
            .find_map(|event| {
                if event.seq_id > result_messages[0].seq_id
                    && event.seq_id < next_completion.seq_id
                    && let EventPayload::TurnContextManifestRecorded { manifest } = &event.payload
                {
                    Some(manifest)
                } else {
                    None
                }
            })
            .expect("provider continuation must record its model-visible context");
        assert!(
            requested[0].seq_id < request_messages[0].seq_id
                && request_messages[0].seq_id < finished[0].seq_id
                && finished[0].seq_id < result_messages[0].seq_id
                && result_messages[0].seq_id < next_completion.seq_id,
            "atomic tool evidence must be durable before provider continuation for {call_id}"
        );
        assert!(
            next_manifest.messages.iter().any(|message| {
                message.message_id == request_message.message_id
                    && message.source_seq_id == request_messages[0].seq_id
            }),
            "provider continuation must reuse the exact canonical tool-call message for {call_id}"
        );
        assert!(
            next_manifest.messages.iter().any(|message| {
                message.message_id == result_message.message_id
                    && message.source_seq_id == result_messages[0].seq_id
            }),
            "provider continuation must reuse the exact canonical tool-result message for {call_id}"
        );
    }

    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::OperatorCommandRecorded {
            command_type,
            raw_input,
            output,
            success,
        } if command_type == "slash_command"
            && raw_input == "/status"
            && output == "status output"
            && *success
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolExecutionFinished { call_id, tool_name, result }
            if *call_id == ToolCallId::new("call-shell-approval")
                && tool_name == "shell"
                && result.output["stdout"] == "approved"
    )));
    assert!(events.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolExecutionFinished { call_id, tool_name, result }
            if *call_id == ToolCallId::new("call-mcp-approval")
                && tool_name == "mcp_fixture_echo_remote"
                && result.output["echoed"] == "remote hello"
                && result.output["received"] == expected
    )));

    let bundle = client
        .export_session(created.session.session_id, "legacy-bundle")
        .await
        .expect("bundle export");
    let bundle_document: Value = serde_json::from_str(&bundle.content).expect("valid bundle json");
    assert!(
        bundle_document["raw_chunks"]
            .as_array()
            .is_some_and(|chunks| !chunks.is_empty())
    );
    let bundle_serialized = serde_json::to_string(&bundle_document).expect("bundle string");
    assert!(bundle_serialized.contains("/status"));
    assert!(bundle_serialized.contains("call-shell-approval"));
    assert!(bundle_serialized.contains("call-mcp-approval"));

    let requests = mock_provider
        .requests
        .as_ref()
        .expect("captured requests")
        .lock()
        .expect("requests lock");
    let manifests: Vec<_> = events
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::TurnContextManifestRecorded { manifest } => Some(manifest),
            _ => None,
        })
        .collect();
    assert_eq!(requests.len(), 4);
    assert_eq!(manifests.len(), requests.len());
    for (index, (request, manifest)) in requests.iter().zip(manifests).enumerate() {
        let offered: Vec<_> = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        let recorded: Vec<_> = manifest
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(offered, recorded);
        assert!(offered.contains(&"catalogue"));
        assert_eq!(offered.contains(&"mcp_fixture_echo_remote"), index >= 2);
        assert!(!offered.contains(&"mcp_fixture_list_items"));
    }
}

#[tokio::test]
async fn control_persistence_survives_restart_via_protocol_path() {
    let temp_dir = TempDir::new().expect("tempdir");
    let database_path = temp_dir.path().join("belltower.sqlite");
    let provider = spawn_mock_interrupt_provider(5_000, &["still running"]).await;
    let config = config_for_mock_provider(&provider.base_url);
    let first_server = spawn_server_with_database_path(config.clone(), &database_path).await;
    let client = api_client(&first_server);

    let created = client
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: first_server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("control-persistence".to_owned()),
            objective: None,
            budget: None,
        })
        .await
        .expect("create session");
    let child = client
        .create_branch(
            created.session.session_id,
            &CreateBranchRequest {
                from_branch_id: created.branch.branch_id,
                from_event_id: None,
                activate: false,
                carry_summary: false,
            },
        )
        .await
        .expect("create non-default child branch");

    let send_client = client.clone();
    let session_id = created.session.session_id;
    let branch_id = child.branch.branch_id;
    let send_handle = tokio::spawn(async move {
        send_client
            .send_message(
                session_id,
                &SendMessageRequest {
                    branch_id,
                    message: Message::text(Role::User, "start a long turn"),
                },
            )
            .await
    });

    for _ in 0..100 {
        if first_server
            .runtime
            .active_turn_claim(created.session.session_id)
            .expect("active turn lookup")
            .is_some_and(|(active_branch_id, _)| active_branch_id == branch_id)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        first_server
            .runtime
            .active_turn_claim(created.session.session_id)
            .expect("active child turn")
            .is_some_and(|(active_branch_id, _)| active_branch_id == branch_id)
    );

    let raw_client = Client::new();
    let wrong_steer = first_server
        .request(
            &raw_client,
            Method::POST,
            &format!("sessions/{}/steer", created.session.session_id),
        )
        .json(&SteerSessionRequest {
            branch_id: created.branch.branch_id,
            message: "wrong branch".to_owned(),
        })
        .send()
        .await
        .expect("cross-branch steer response");
    assert_eq!(wrong_steer.status(), StatusCode::BAD_REQUEST);
    let wrong_cancel = first_server
        .request(
            &raw_client,
            Method::POST,
            &format!("sessions/{}/cancel", created.session.session_id),
        )
        .json(&CancelSessionRequest {
            turn_id: None,
            branch_id: created.branch.branch_id,
            reason: Some("wrong branch".to_owned()),
        })
        .send()
        .await
        .expect("cross-branch cancel response");
    assert_eq!(wrong_cancel.status(), StatusCode::BAD_REQUEST);
    let stale_cancel = first_server
        .request(
            &raw_client,
            Method::POST,
            &format!("sessions/{}/cancel", created.session.session_id),
        )
        .json(&CancelSessionRequest {
            branch_id,
            turn_id: Some(bt_core::TurnId::new()),
            reason: None,
        })
        .send()
        .await
        .expect("stale stop response");
    assert_eq!(stale_cancel.status(), StatusCode::CONFLICT);

    assert!(
        !first_server
            .runtime
            .all_events(created.session.session_id)
            .expect("events after rejected controls")
            .iter()
            .any(|event| matches!(
                event.payload,
                EventPayload::SessionSteered { .. } | EventPayload::SessionCancelled { .. }
            ))
    );

    let steer = client
        .steer_session(
            created.session.session_id,
            &SteerSessionRequest {
                branch_id,
                message: "keep going".to_owned(),
            },
        )
        .await
        .expect("steer request");
    assert_eq!(steer.status(), StatusCode::ACCEPTED);

    let cancel = client
        .cancel_session(
            created.session.session_id,
            &CancelSessionRequest {
                turn_id: None,
                branch_id,
                reason: Some("user request".to_owned()),
            },
        )
        .await
        .expect("cancel request");
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);

    let mut queue = None;
    for _ in 0..20 {
        let candidate = client
            .session_queue(created.session.session_id)
            .await
            .expect("queue inspection");
        // Cancellation can finish before this GET. Both a pending pair and
        // a durably consumed pair are valid; an ephemeral state is not a
        // restart contract. The event assertions below prove persistence.
        if (candidate.inspection.cancel_requested && candidate.inspection.pending_steer_count == 1)
            || (!candidate.inspection.cancel_requested
                && candidate.inspection.pending_steer_count == 0)
        {
            queue = Some(candidate);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let queue = queue.expect("controls should be pending or durably consumed before restart");
    if queue.inspection.cancel_requested {
        assert_eq!(
            queue.inspection.runtime_state,
            SessionRuntimeState::CancelRequested
        );
    }

    send_handle.abort();
    drop(first_server);

    let second_server = spawn_server_with_database_path(config, &database_path).await;
    let restarted_client = api_client(&second_server);

    let restarted_queue = restarted_client
        .session_queue(created.session.session_id)
        .await
        .expect("restarted queue inspection");
    if restarted_queue.inspection.cancel_requested {
        assert_eq!(restarted_queue.inspection.pending_steer_count, 1);
    } else {
        assert_eq!(restarted_queue.inspection.pending_steer_count, 0);
    }

    let restarted_events = restarted_client
        .session_events(created.session.session_id, None)
        .await
        .expect("restarted events");
    assert!(restarted_events.events.iter().any(|event| {
        event.branch_id == branch_id
            && matches!(
                &event.payload,
                EventPayload::SessionCancelled { reason } if reason == "user request"
            )
    }));
    if !restarted_queue.inspection.cancel_requested {
        assert!(
            restarted_events
                .events
                .iter()
                .any(|event| matches!(event.payload, EventPayload::SessionCancelCleared { .. }))
        );
        assert!(
            restarted_events
                .events
                .iter()
                .any(|event| matches!(event.payload, EventPayload::SessionSteersResolved { .. }))
        );
    }
    assert!(restarted_events.events.iter().any(|event| {
        event.branch_id == branch_id
            && matches!(
                &event.payload,
                EventPayload::SessionSteered { message, .. } if message == "keep going"
            )
    }));
    assert!(!restarted_events.events.iter().any(|event| {
        event.branch_id == created.branch.branch_id
            && matches!(
                event.payload,
                EventPayload::SessionCancelled { .. } | EventPayload::SessionSteered { .. }
            )
    }));
}

#[tokio::test]
async fn built_system_prompt_includes_runtime_context_instructions_and_plan() {
    let temp_dir = TempDir::new().expect("tempdir");
    let project_root =
        camino::Utf8PathBuf::from_path_buf(temp_dir.path().join("project")).expect("utf8");
    std::fs::create_dir_all(project_root.join(".belltower/skills")).expect("skills dir");
    std::fs::write(
        project_root.join("README.md").as_std_path(),
        "Project instructions.",
    )
    .expect("readme");
    std::fs::create_dir_all(project_root.join("tests")).expect("tests dir");
    std::fs::write(
        project_root.join("tests/test_outputs.py").as_std_path(),
        "def test_outputs(): pass",
    )
    .expect("test output file");
    std::fs::write(
        project_root
            .join(".belltower/skills/10-project.md")
            .as_std_path(),
        "Prefer precise summaries.",
    )
    .expect("project skill");

    let default_config = config_for_mock_provider("http://127.0.0.1:11434/v1");
    let mut config = default_config.clone();
    config.tools.plan = true;
    let database_path = temp_dir.path().join("sessions.sqlite");
    let open_controller = |config| AppState {
        routes: Default::default(),
        runtime: Arc::new(BelltowerRuntime::open(config, &database_path).expect("open journal")),
        token: Arc::new("test-token".to_owned()),
    };
    let state = open_controller(config);
    let (session, branch) = state
        .runtime
        .create_session(
            project_root.clone(),
            ConnectionId::new("local"),
            Some("qwen3:latest".to_owned()),
            SessionToolMode::Extended,
            None,
            Some("Summarize the workspace honestly.".to_owned()),
        )
        .expect("session");
    let tools = build_tool_registry(&state, &session, branch.branch_id)
        .await
        .expect("tools");
    let saved = tools
        .get("plan")
        .expect("opted-in plan tool")
        .execute(
            json!({"action":"create", "items":[
                {"id":"p1", "content":"Read Cargo.toml", "status":"in_progress"}
            ]}),
            bt_core::ToolContext::new(project_root.clone(), bt_core::ToolCallId::new("test-call")),
        )
        .await
        .expect("save plan");
    let tool_specs = tools.specs();
    let instructions = state
        .runtime
        .resolve_instructions(Some(&session.project_root))
        .await
        .expect("instructions");

    let built_prompt = state
        .runtime
        .session_prompt(&session, branch.branch_id, None, &tool_specs, &instructions)
        .await
        .expect("prompt");
    let prompt = &built_prompt.prompt;
    assert!(!prompt.contains("for this turn."));
    let admitted = state
        .runtime
        .session_prompt(
            &session,
            branch.branch_id,
            Some(bt_core::TurnId::new()),
            &tool_specs,
            &instructions,
        )
        .await
        .unwrap();
    let turn_facts = admitted.prompt.strip_prefix(prompt).expect("shared prompt");
    assert!(turn_facts.contains("for this turn."));

    assert!(std::path::Path::new(&built_prompt.core_prompt.source).ends_with("prompts/00-core.md"));
    assert_eq!(
        built_prompt.core_prompt.body,
        include_str!("../../../data/prompts/00-core.md")
    );
    assert!(prompt.starts_with(built_prompt.core_prompt.body.trim()));
    assert!(built_prompt.provider_overlay.is_some());
    assert!(prompt.contains("Objective:\nSummarize the workspace honestly."));
    assert!(prompt.contains("- cwd: "));
    assert!(prompt.contains(&project_root.to_string()));
    assert!(prompt.contains("- connection: local"));
    assert!(prompt.contains("- model: qwen3:latest"));
    assert!(prompt.contains("- tool mode: extended"));
    assert!(prompt.contains("- validation surfaces detected:"));
    assert!(prompt.contains("  - README.md"));
    assert!(prompt.contains("  - tests/"));
    assert!(prompt.contains("  - tests/test_outputs.py"));
    assert!(prompt.contains("- `web_search`: discover external web sources"));
    assert!(prompt.contains("- `web_fetch`: Set save_to to a new relative workspace path"));
    assert!(prompt.contains("- `plan`: track multi-step work explicitly"));
    assert!(prompt.contains("- `ask`: pause and ask the human"));
    assert!(prompt.contains("open a hit with inspect(query=event)"));
    assert!(prompt.contains("- `inspect`: read an original message by ID with query=message"));
    assert!(prompt.contains("Provider notes (openai-compatible):"));
    assert!(prompt.contains("## 10-project"));
    assert!(prompt.contains("Prefer precise summaries."));
    assert!(prompt.contains("Active plan:"));
    assert!(prompt.contains("Read Cargo.toml"));

    let chat = state
        .runtime
        .session_prompt(&session, branch.branch_id, None, &[], &instructions)
        .await
        .expect("conversation prompt");
    assert!(std::path::Path::new(&chat.core_prompt.source).ends_with("prompts/00-conversation.md"));
    assert_eq!(
        chat.core_prompt.body,
        include_str!("../../../data/prompts/00-conversation.md")
    );
    assert!(chat.prompt.starts_with(chat.core_prompt.body.trim()));
    assert!(chat.prompt.contains("Tools are disabled"));
    assert!(!chat.prompt.contains("Tool guidance:"));
    assert!(!chat.prompt.contains("Runtime context:"));
    assert!(!chat.prompt.contains("Active plan:"));

    // Resume the same journal under the default configuration.
    drop(tools);
    drop(state);
    let state = open_controller(default_config);
    let tools = build_tool_registry(&state, &session, branch.branch_id)
        .await
        .unwrap();
    assert!(tools.get("plan").is_none());
    assert!(tools.get("ask").is_some());
    let inspected = tools
        .get("inspect")
        .unwrap()
        .execute(
            json!({"query":"plan"}),
            bt_core::ToolContext::new(project_root, bt_core::ToolCallId::new("test-call")),
        )
        .await
        .unwrap();
    assert_eq!(inspected.output["inspection"], saved.output["inspection"]);
    let resumed = state
        .runtime
        .session_prompt(
            &session,
            branch.branch_id,
            None,
            &tools.specs(),
            &instructions,
        )
        .await
        .unwrap();
    assert!(!resumed.prompt.contains("- `plan`"));
    assert!(!resumed.prompt.contains("Active plan:"));
    assert!(!resumed.prompt.contains("Read Cargo.toml"));
}

async fn assert_paused_stop_conflicts(
    server: &TestServer,
    id: SessionId,
    branch_id: bt_core::BranchId,
    paused: TurnId,
) {
    let client = Client::new();
    for turn_id in [Some(paused), None] {
        let stop = server
            .request(&client, Method::POST, &format!("sessions/{id}/cancel"))
            .json(&CancelSessionRequest {
                branch_id,
                turn_id,
                reason: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(stop.status(), StatusCode::CONFLICT);
    }
    assert!(
        !server
            .runtime
            .inspect_queue(id)
            .unwrap()
            .unwrap()
            .cancel_requested
    );
}

#[tokio::test]
async fn manual_dispatch_cannot_skip_an_approval() {
    let provider = spawn_mock_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&provider.base_url)).await;
    let api = api_client(&server);
    let chat = api
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: Some("prompt".into()),
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: None,
            objective: None,
            budget: None,
        })
        .await
        .unwrap();
    let id = chat.session.session_id;
    let send = |text| SendMessageRequest {
        branch_id: chat.branch.branch_id,
        message: Message::text(Role::User, text),
    };
    api.send_message(id, &send("run a command")).await.unwrap();
    assert_eq!(
        settle(&api, id).await,
        SessionRuntimeState::WaitingOnApproval
    );
    let follow_up = send("after approval");
    api.send_message(id, &follow_up).await.unwrap();
    let head = follow_up.message.message_id;
    let response = server
        .request(
            &Client::new(),
            Method::POST,
            &format!("sessions/{id}/queue/{head}/dispatch"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let queue = server.runtime.inspect_queue(id).unwrap().unwrap();
    assert_eq!(queue.pending_approvals.len(), 1);
    assert_eq!(queue.queued_messages.len(), 1);
    assert_eq!(queue.queued_messages[0].message.message_id, head);
}

#[tokio::test]
async fn approval_round_trip_executes_tool_and_continues_turn() {
    let mock_provider = spawn_mock_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("approval".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "run a command"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let api = api_client(&server);
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    let paused_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert!(paused_messages.messages.iter().any(|message| matches!(
        message.tool_call(),
        Some(call) if call.tool_name == "shell"
    )));
    assert!(
        !paused_messages
            .messages
            .iter()
            .any(|message| message.tool_result().is_some())
    );

    let approval = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: bt_core::ToolCallId::new("call-approval"),
            tool_name: "shell".to_owned(),
            request_seq: server.approval_seq(created.session.session_id),
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve tool");
    assert_eq!(approval.status(), StatusCode::ACCEPTED);
    settle(&api, created.session.session_id).await;

    let resumed_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert!(resumed_messages.messages.iter().any(|message| matches!(
        message.tool_result(),
        Some(result)
            if result.tool_name == "shell"
                && result.call_id.to_string() == "call-approval"
                && result.output["stdout"] == "approved"
    )));
    assert!(
        resumed_messages
            .messages
            .iter()
            .any(|message| message.role == Role::Assistant
                && message.text_parts().collect::<String>() == "complete")
    );

    {
        let requests = mock_provider
            .requests
            .as_ref()
            .expect("captured requests")
            .lock()
            .expect("requests lock");
        assert_eq!(requests.len(), 2);

        let second_request = &requests[1];
        let messages = second_request["messages"]
            .as_array()
            .expect("messages should be an array");
        assert!(messages.iter().any(|message| {
            message["role"] == "assistant"
                && (message["content"].is_null() || message["content"] == "")
                && message["tool_calls"].is_array()
                && message["tool_calls"][0]["id"] == "call-approval"
                && message["tool_calls"][0]["type"] == "function"
                && message["tool_calls"][0]["function"]["name"] == "shell"
                && message["tool_calls"][0]["function"]["arguments"]
                    .as_str()
                    .expect("function arguments string")
                    .contains("model-call-id")
        }));
        assert!(messages.iter().any(|message| {
            message["role"] == "tool"
                && message["tool_call_id"] == "call-approval"
                && message["content"].is_string()
        }));
    }

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let resumed_start = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    source: bt_core::TurnStartSource::ApprovalResume,
                    resumed_from_call_id: Some(call_id),
                    ..
                } if *call_id == ToolCallId::new("call-approval")
            )
        })
        .expect("approval resume turn.started");
    let resumed_turn_id = resumed_start.turn_id.expect("resumed turn id");
    let resumed_start_seq = resumed_start.seq_id.expect("resumed turn seq");
    let approval_seq = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolApprovalResolved { call_id, .. }
                    if *call_id == ToolCallId::new("call-approval")
                        && event.turn_id == Some(resumed_turn_id)
            )
        })
        .and_then(|event| event.seq_id)
        .expect("approval resolved seq");
    let tool_result_seq = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished { call_id, .. }
                    if *call_id == ToolCallId::new("call-approval")
                        && event.turn_id == Some(resumed_turn_id)
            )
        })
        .and_then(|event| event.seq_id)
        .expect("tool execution seq");
    assert!(resumed_start_seq < approval_seq);
    assert!(approval_seq < tool_result_seq);
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::TurnStarted { turn_id, .. }
                        if *turn_id == resumed_turn_id
                )
            })
            .count(),
        1
    );

    let otlp: SessionExportResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/export/otlp", created.session.session_id),
        )
        .send()
        .await
        .expect("otlp export request")
        .json()
        .await
        .expect("otlp export body");
    let document: Value = serde_json::from_str(&otlp.content).expect("valid otlp export");
    let spans = document["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .expect("spans array");
    let turn_spans = spans.iter().filter(|span| span["name"] == "turn").count();
    assert_eq!(
        turn_spans, 2,
        "expected only the original and resumed turns"
    );
    let resumed_tool_spans = spans
        .iter()
        .filter(|span| {
            span["name"] == "tool_execution"
                && span["attributes"].as_array().is_some_and(|attributes| {
                    attributes.iter().any(|attribute| {
                        attribute["key"] == "turn.id"
                            && attribute["value"]["stringValue"] == resumed_turn_id.to_string()
                    })
                })
        })
        .count();
    assert_eq!(resumed_tool_spans, 1, "expected one resumed tool span");
}

#[tokio::test]
async fn once_approval_does_not_authorize_repeated_identical_request() {
    repeated_approval(false, false).await;
}

#[tokio::test]
async fn automatic_chat_approval_resumes_then_records_policy_decisions() {
    repeated_approval(true, false).await;
    repeated_approval(true, true).await;
}

async fn repeated_approval(automatic: bool, restart_after_disable: bool) {
    let mock_provider = spawn_mock_repeated_approval_provider().await;
    let config = config_for_mock_provider(&mock_provider.base_url);
    let storage = TempDir::new().unwrap();
    let database = storage.path().join("sessions.sqlite");
    let server = spawn_server_with_database_path(config.clone(), &database).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("approval-once-repeated-request".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "run the command"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let api = api_client(&server);
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    let mode = format!("sessions/{}/approval-mode", created.session.session_id);
    let change_mode = |enabled: bool| {
        server.request(&client, Method::POST, &mode)
        .json(&json!({"branch_id":created.branch.branch_id, "automatic":enabled, "participant":"Mira"}))
    };
    if automatic {
        assert!(
            change_mode(true)
                .send()
                .await
                .unwrap()
                .json::<bool>()
                .await
                .unwrap()
        );
        assert!(
            !server
                .runtime
                .child_inherits_auto_approval(created.session.session_id)
        );
    }
    let call_id = ToolCallId::new("call-approval-repeat");
    let decision = ApproveToolRequest {
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        request_seq: server.approval_seq(created.session.session_id),
        automatic_for_chat: false,
        decision: ApprovalDecision::Approved {
            decided_at: time::OffsetDateTime::now_utc(),
            decided_by: "test".to_owned(),
            scope: ApprovalScope::Once,
            source: ApprovalDecisionSource::Human,
        },
    };
    let resolve = || {
        server
            .request(
                &client,
                Method::POST,
                &format!("sessions/{}/approve", created.session.session_id),
            )
            .json(&decision)
            .send()
    };
    let approval = resolve().await.expect("approve tool");
    assert_eq!(approval.status(), StatusCode::ACCEPTED);
    if automatic {
        assert_eq!(
            settle(&api, created.session.session_id).await,
            SessionRuntimeState::Idle
        );
        let events = server
            .runtime
            .all_events(created.session.session_id)
            .unwrap();
        assert!(events.iter().any(|event| matches!(&event.payload, EventPayload::ToolApprovalResolved {decision: ApprovalDecision::Approved {source: ApprovalDecisionSource::Policy {rule},..},..} if rule == "session_auto_approve")));
        assert!(
            !change_mode(false)
                .send()
                .await
                .unwrap()
                .json::<bool>()
                .await
                .unwrap()
        );
        assert!(
            !server
                .request(&client, Method::GET, &mode)
                .send()
                .await
                .unwrap()
                .json::<bool>()
                .await
                .unwrap()
        );
        let server = if restart_after_disable {
            drop(server);
            spawn_server_with_database_path(config, &database).await
        } else {
            server
        };
        let api = api_client(&server);
        let id = created.session.session_id;
        api.send_message(
            id,
            &SendMessageRequest {
                branch_id: created.branch.branch_id,
                message: Message::text(Role::User, "run it again"),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            settle(&api, id).await,
            SessionRuntimeState::WaitingOnApproval
        );
        assert_ne!(server.approval_seq(id), decision.request_seq);
        let events = server.runtime.all_events(id).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    &e.payload,
                    EventPayload::ToolExecutionFinished {call_id: recorded, ..} if *recorded == call_id
                ))
                .count(),
            2
        );
        return;
    }
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    // The next call has identical arguments and the same provider call ID.
    // Replaying the decision the first client saw must leave the new prompt pending.
    let pending = server
        .runtime
        .pending_approvals(created.session.session_id)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].request_seq, decision.request_seq);
    assert_eq!(resolve().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        server
            .runtime
            .pending_approvals(created.session.session_id)
            .unwrap(),
        pending
    );

    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("canonical events");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                &event.payload,
                EventPayload::ToolApprovalRequested { call_id: recorded, .. }
                    if *recorded == call_id
            ))
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                &event.payload,
                EventPayload::ToolApprovalResolved { call_id: recorded, .. }
                    if *recorded == call_id
            ))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished { call_id: recorded, .. }
                    if *recorded == call_id
            ))
            .count(),
        1
    );
    assert!(
        server
            .runtime
            .pending_tool_at(
                created.session.session_id,
                call_id,
                Some("shell"),
                server.approval_seq(created.session.session_id)
            )
            .expect("resumable approval lookup")
            .is_some()
    );
    assert_eq!(
        mock_provider
            .requests
            .as_ref()
            .expect("captured requests")
            .lock()
            .expect("requests lock")
            .len(),
        2
    );
}

#[tokio::test]
async fn approval_resume_suspends_sibling_tool_calls_from_same_response() {
    let mock_provider = spawn_mock_dual_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("dual-approval".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "run two commands"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let api = api_client(&server);
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    let initial_queue: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert_eq!(initial_queue.inspection.pending_approvals.len(), 1);
    assert_eq!(
        initial_queue.inspection.pending_approvals[0].call_id,
        bt_core::ToolCallId::new("call-approval-one")
    );

    let first_approval = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: bt_core::ToolCallId::new("call-approval-one"),
            tool_name: "shell".to_owned(),
            request_seq: server.approval_seq(created.session.session_id),
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve first tool");
    assert_eq!(first_approval.status(), StatusCode::ACCEPTED);
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );
    assert_eq!(
        mock_provider
            .requests
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .len(),
        1
    );
    let second = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: bt_core::ToolCallId::new("call-approval-two"),
            tool_name: "shell".into(),
            request_seq: server.approval_seq(created.session.session_id),
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Denied {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "Fil".into(),
                reason: Some("skip second".into()),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::ACCEPTED);
    settle(&api, created.session.session_id).await;

    {
        let requests = mock_provider
            .requests
            .as_ref()
            .expect("captured requests")
            .lock()
            .expect("requests lock");
        assert_eq!(requests.len(), 2);
        let resumed_messages = requests[1]["messages"]
            .as_array()
            .expect("resumed request messages");
        assert!(
            resumed_messages.iter().any(|message| {
                message["role"] == "tool" && message["tool_call_id"] == "call-approval-one"
            }),
            "resumed provider request is missing first tool output"
        );
        assert!(
            resumed_messages.iter().any(|message| {
                message["role"] == "tool"
                    && message["tool_call_id"] == "call-approval-two"
                    && message["content"].to_string().contains("skip second")
            }),
            "the model receives the denied sibling result"
        );
    }

    let final_queue: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert!(final_queue.inspection.pending_approvals.is_empty());

    let final_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert!(
        final_messages
            .messages
            .iter()
            .any(|message| message.role == Role::Assistant
                && message.text_parts().collect::<String>() == "complete")
    );
}

#[tokio::test]
async fn approval_round_trip_resumes_pending_call_on_original_branch() {
    let mock_provider = spawn_mock_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("approval-branch".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    let child: CreateBranchResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .json(&CreateBranchRequest {
            from_branch_id: created.branch.branch_id,
            from_event_id: None,
            activate: false,
            carry_summary: false,
        })
        .send()
        .await
        .expect("create branch")
        .json()
        .await
        .expect("create branch body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: child.branch.branch_id,
            message: Message::text(Role::User, "run a command"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let api = api_client(&server);
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    let paused_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("branch messages request")
        .json()
        .await
        .expect("branch messages body");
    assert!(paused_messages.messages.iter().any(|message| matches!(
        message.tool_call(),
        Some(call) if call.tool_name == "shell"
    )));
    assert!(
        !paused_messages
            .messages
            .iter()
            .any(|message| message.tool_result().is_some())
    );

    let approval = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: bt_core::ToolCallId::new("call-approval"),
            tool_name: "shell".to_owned(),
            request_seq: server.approval_seq(created.session.session_id),
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve tool");
    assert_eq!(approval.status(), StatusCode::ACCEPTED);
    settle(&api, created.session.session_id).await;

    let resumed_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("branch messages request")
        .json()
        .await
        .expect("branch messages body");
    assert!(resumed_messages.messages.iter().any(|message| matches!(
        message.tool_result(),
        Some(result)
            if result.tool_name == "shell"
                && result.call_id.to_string() == "call-approval"
                && result.output["stdout"] == "approved"
    )));
    assert!(
        resumed_messages
            .messages
            .iter()
            .any(|message| message.role == Role::Assistant
                && message.text_parts().collect::<String>() == "complete")
    );

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let resumed_start = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    source: bt_core::TurnStartSource::ApprovalResume,
                    resumed_from_call_id: Some(call_id),
                    ..
                } if *call_id == ToolCallId::new("call-approval")
            )
        })
        .expect("approval resume turn.started");
    assert_eq!(resumed_start.branch_id, child.branch.branch_id);
}

#[tokio::test]
async fn approval_resume_keeps_paused_settings_revision_after_session_model_change() {
    let mock_provider = spawn_mock_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: project_root.path().display().to_string(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("approval-settings".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create response");

    let paused_settings_revision_id = created.session.settings_revision_id;

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "run a command"),
        })
        .send()
        .await
        .expect("send message");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let api = api_client(&server);
    assert_eq!(
        settle(&api, created.session.session_id).await,
        SessionRuntimeState::WaitingOnApproval
    );

    let updated: CreateSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}", created.session.session_id),
        )
        .json(&UpdateSessionRequest {
            picker_retention: None,
            provider_endpoint: None,
            branch_id: created.branch.branch_id,
            connection_id: None,
            model_id: Some("updated-model".to_owned()),
            tool_mode: None,
            reset_model_to_default: false,
        })
        .send()
        .await
        .expect("update session")
        .json()
        .await
        .expect("update session body");
    assert_eq!(
        updated.session.settings_revision_id,
        paused_settings_revision_id + 1
    );

    let approval = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", created.session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: bt_core::ToolCallId::new("call-approval"),
            tool_name: "shell".to_owned(),
            request_seq: server.approval_seq(created.session.session_id),
            automatic_for_chat: false,
            decision: bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: bt_core::ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve tool");
    assert_eq!(approval.status(), StatusCode::ACCEPTED);
    settle(&api, created.session.session_id).await;

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let resumed_start = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    source: bt_core::TurnStartSource::ApprovalResume,
                    resumed_from_call_id: Some(call_id),
                    ..
                } if *call_id == ToolCallId::new("call-approval")
            )
        })
        .expect("approval resume turn.started");
    assert!(matches!(
        &resumed_start.payload,
        EventPayload::TurnStarted {
            settings_revision_id,
            ..
        } if *settings_revision_id == paused_settings_revision_id
    ));
}

#[tokio::test]
async fn failed_approved_tool_resume_records_one_terminal_transition() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let (session, branch) = server
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("failed-approval-resume".to_owned()),
            None,
        )
        .expect("create session");
    let paused_turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-unavailable-tool");
    let tool_name = "unavailable_tool".to_owned();
    let arguments = serde_json::json!({"value": "test"});
    let tool_call = ToolCall {
        tool_name: tool_name.clone(),
        call_id: call_id.to_string(),
        arguments: arguments.clone(),
    };
    let approval_request = bt_core::ApprovalRequest {
        registry_schema_hash: None,
        session_id: session.session_id,
        call_id: call_id.clone(),
        tool_name: tool_name.clone(),
        arguments: arguments.clone(),
        requirement: bt_core::ApprovalRequirement::Always,
        tool_metadata: bt_core::ToolMetadata {
            risk_class: bt_core::ToolRiskClass::Moderate,
            is_read_only: false,
            is_concurrency_safe: false,
            interrupt_behavior: bt_core::ToolInterruptBehavior::Immediate,
            execution_mode: bt_core::ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: vec!["test".to_owned()],
            display_group: bt_core::ToolDisplayGroup::External,
        },
        requested_at: time::OffsetDateTime::now_utc(),
    };

    server
        .runtime
        .configure_session_budget(
            session.session_id,
            branch.branch_id,
            BudgetConfig {
                max_turns: Some(1),
                ..BudgetConfig::default()
            },
        )
        .expect("configure resumed-turn budget");

    server
        .runtime
        .append_message(&session, &branch, Role::User, "run the unavailable tool")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("record paused turn");
    server
        .runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: tool_call.clone(),
                },
            ),
            Some(paused_turn_id),
        )
        .expect("append tool call message");
    server
        .runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            tool_name.clone(),
            arguments,
            Some(paused_turn_id),
        )
        .expect("record tool request");
    server
        .runtime
        .record_approval_requested_for_request(
            session.session_id,
            branch.branch_id,
            &approval_request,
            Some(paused_turn_id),
            None,
        )
        .expect("record approval request");
    server
        .runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            "awaiting_approval".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            request_seq: server.approval_seq(session.session_id),
            automatic_for_chat: false,
            decision: ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve tool");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    settle(&api_client(&server), session.session_id).await;

    let events = server
        .runtime
        .all_events(session.session_id)
        .expect("canonical events");
    let terminal_index = events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished { call_id: recorded, result, .. }
                    if *recorded == call_id && result.is_error
            )
        })
        .expect("terminal tool event");
    let result_message_index = events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if matches!(
                        message.tool_result(),
                        Some(result) if result.call_id == call_id && result.is_error
                    )
            )
        })
        .expect("error tool result message");
    let session_error_index = events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::SessionError {
                    class: ErrorClass::Tool,
                    ..
                }
            )
        })
        .expect("session error");
    let turn_finished_index = events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnFinished { status, .. } if status == "failed"
            )
        })
        .expect("failed turn finish");
    let checkpoint_index = events
        .iter()
        .position(|event| {
            matches!(event.payload, EventPayload::BudgetCheckpoint { .. })
                && event.turn_id == events[turn_finished_index].turn_id
        })
        .expect("resumed failure budget checkpoint");
    let cancellation_index = events
        .iter()
        .position(|event| {
            matches!(
                &event.payload,
                EventPayload::SessionCancelled { reason } if reason == "budget_exhausted"
            )
        })
        .expect("resumed failure budget cancellation");
    assert!(checkpoint_index < cancellation_index);
    assert!(cancellation_index < terminal_index);
    assert!(terminal_index < result_message_index);
    assert!(result_message_index < session_error_index);
    assert!(session_error_index < turn_finished_index);
    let transition_turn_id = events[terminal_index].turn_id;
    assert!(
        [
            terminal_index,
            result_message_index,
            session_error_index,
            turn_finished_index,
        ]
        .into_iter()
        .all(|index| events[index].turn_id == transition_turn_id)
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::ToolExecutionFinished { call_id: recorded, .. }
                        if *recorded == call_id
                )
            })
            .count(),
        1
    );

    let queue = server
        .runtime
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("session queue");
    assert!(queue.pending_approvals.is_empty());
    let inspection = server
        .runtime
        .inspect_tool_call(session.session_id, call_id)
        .expect("tool inspection")
        .expect("recorded tool call");
    assert_eq!(inspection.approval_status.as_deref(), Some("approved"));
    assert_eq!(inspection.execution_status.as_deref(), Some("completed"));
    assert_eq!(
        inspection
            .result
            .as_ref()
            .and_then(|value| value.get("is_error")),
        Some(&Value::Bool(true))
    );
}

#[tokio::test]
async fn approved_tool_resume_closes_turn_when_initial_terminal_append_fails() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");
    let marker = project_root.path().join("tool-started");
    let command = format!("touch '{}' && sleep 1", marker.display());
    let (session, branch) = server
        .runtime
        .create_session(
            project_root.path().display().to_string().into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("terminal-persistence-recovery".to_owned()),
            None,
        )
        .expect("create session");
    let paused_turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-shell-persistence");
    let arguments = serde_json::json!({
        "command": command,
        "timeout_seconds": 5,
    });
    let tool_call = ToolCall {
        tool_name: "shell".to_owned(),
        call_id: call_id.to_string(),
        arguments: arguments.clone(),
    };
    let approval_request = bt_core::ApprovalRequest {
        registry_schema_hash: None,
        session_id: session.session_id,
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        arguments: arguments.clone(),
        requirement: bt_core::ApprovalRequirement::Always,
        tool_metadata: bt_core::ToolMetadata {
            risk_class: bt_core::ToolRiskClass::High,
            is_read_only: false,
            is_concurrency_safe: false,
            interrupt_behavior: bt_core::ToolInterruptBehavior::TerminateProcess,
            execution_mode: bt_core::ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: vec!["execution".to_owned()],
            display_group: bt_core::ToolDisplayGroup::Execution,
        },
        requested_at: time::OffsetDateTime::now_utc(),
    };

    server
        .runtime
        .append_message(&session, &branch, Role::User, "run the shell command")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("record paused turn");
    server
        .runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(Role::Assistant, MessagePart::ToolCall { call: tool_call }),
            Some(paused_turn_id),
        )
        .expect("append tool call message");
    server
        .runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            arguments,
            Some(paused_turn_id),
        )
        .expect("record tool request");
    server
        .runtime
        .record_approval_requested_for_request(
            session.session_id,
            branch.branch_id,
            &approval_request,
            Some(paused_turn_id),
            None,
        )
        .expect("record approval request");
    server
        .runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            "awaiting_approval".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let response = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            request_seq: server.approval_seq(session.session_id),
            automatic_for_chat: false,
            decision: ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve tool");
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("tool execution should start");
    server
        .runtime
        .inject_next_store_append_error_for_test("terminal append failure");

    settle(&api_client(&server), session.session_id).await;
    let events = server
        .runtime
        .all_events(session.session_id)
        .expect("canonical events");
    let resumed_turn_id = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnStarted {
                source: TurnStartSource::ApprovalResume,
                resumed_from_call_id: Some(resumed_call_id),
                ..
            } if *resumed_call_id == call_id => event.turn_id,
            _ => None,
        })
        .expect("resumed turn");
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.turn_id == Some(resumed_turn_id)
                    && matches!(
                        &event.payload,
                        EventPayload::ToolExecutionFinished { call_id: recorded, .. }
                            if *recorded == call_id
                    )
            })
            .count(),
        1
    );
    assert!(events.iter().any(|event| {
        event.turn_id == Some(resumed_turn_id)
            && matches!(
                &event.payload,
                EventPayload::SessionError {
                    class: ErrorClass::Storage,
                    ..
                }
            )
    }));
    assert!(events.iter().any(|event| {
        event.turn_id == Some(resumed_turn_id)
            && matches!(
                &event.payload,
                EventPayload::TurnFinished { status, .. } if status == "failed"
            )
    }));
}

#[tokio::test]
async fn cancellation_interrupts_approval_resumed_shell_and_records_one_terminal_result() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let client = Client::new();
    let project_root = tempfile::TempDir::new().expect("project root");
    let marker = project_root.path().join("resumed-tool-started");
    let linger = project_root.path().join("resumed-tool-linger");
    let command = format!(
        "touch '{}' && sleep 5 && touch '{}'",
        marker.display(),
        linger.display()
    );
    let (session, branch) = server
        .runtime
        .create_session(
            project_root.path().display().to_string().into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("resumed-cancel".to_owned()),
            None,
        )
        .expect("create session");
    let paused_turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-resumed-cancel");
    let arguments = serde_json::json!({"command": command, "timeout_seconds": 10});
    let tool_call = ToolCall {
        tool_name: "shell".to_owned(),
        call_id: call_id.to_string(),
        arguments: arguments.clone(),
    };
    let approval_request = bt_core::ApprovalRequest {
        registry_schema_hash: None,
        session_id: session.session_id,
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        arguments: arguments.clone(),
        requirement: bt_core::ApprovalRequirement::Always,
        tool_metadata: bt_core::ToolMetadata {
            risk_class: bt_core::ToolRiskClass::High,
            is_read_only: false,
            is_concurrency_safe: false,
            interrupt_behavior: bt_core::ToolInterruptBehavior::TerminateProcess,
            execution_mode: bt_core::ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: vec!["execution".to_owned()],
            display_group: bt_core::ToolDisplayGroup::Execution,
        },
        requested_at: time::OffsetDateTime::now_utc(),
    };
    server
        .runtime
        .append_message(&session, &branch, Role::User, "run and wait")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("record paused turn");
    server
        .runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(Role::Assistant, MessagePart::ToolCall { call: tool_call }),
            Some(paused_turn_id),
        )
        .expect("append tool call");
    server
        .runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            arguments,
            Some(paused_turn_id),
        )
        .expect("tool request");
    server
        .runtime
        .record_approval_requested_for_request(
            session.session_id,
            branch.branch_id,
            &approval_request,
            Some(paused_turn_id),
            None,
        )
        .expect("approval request");
    server
        .runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            "awaiting_approval".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let approve = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/approve", session.session_id),
        )
        .json(&ApproveToolRequest {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            request_seq: server.approval_seq(session.session_id),
            automatic_for_chat: false,
            decision: ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        })
        .send()
        .await
        .expect("approve");
    assert_eq!(approve.status(), StatusCode::ACCEPTED);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("resumed shell starts");

    let cancel_started = std::time::Instant::now();
    let cancel = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/cancel", session.session_id),
        )
        .json(&bt_protocol::CancelSessionRequest {
            turn_id: None,
            branch_id: branch.branch_id,
            reason: Some("stop resumed shell".to_owned()),
        })
        .send()
        .await
        .expect("cancel");
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);
    settle(&api_client(&server), session.session_id).await;
    assert!(cancel_started.elapsed() < std::time::Duration::from_secs(1));

    let events = server
        .runtime
        .all_events(session.session_id)
        .expect("events");
    let resumed_turn_id = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnStarted {
                source: TurnStartSource::ApprovalResume,
                ..
            } => event.turn_id,
            _ => None,
        })
        .expect("resumed turn");
    let terminal_results = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::ToolExecutionFinished {
                call_id: recorded,
                result,
                ..
            } if *recorded == call_id && event.turn_id == Some(resumed_turn_id) => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(terminal_results.len(), 1);
    assert_eq!(terminal_results[0].output["cancelled"], true);
    assert!(events.iter().any(|event| {
        event.turn_id == Some(resumed_turn_id)
            && matches!(
                &event.payload,
                EventPayload::TurnFinished { status, .. } if status == "cancelled"
            )
    }));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !linger.exists(),
        "cancelled process group must not continue"
    );
}

#[tokio::test]
async fn cancellation_before_approval_worker_start_never_executes_the_side_effect() {
    let server = spawn_server(BelltowerConfig::from_embedded().expect("config")).await;
    let project_root = tempfile::TempDir::new().expect("project root");
    let marker = project_root.path().join("must-not-start");
    let command = format!("touch '{}'", marker.display());
    let (session, branch) = server
        .runtime
        .create_session(
            project_root.path().display().to_string().into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("cancel-before-resumed-worker".to_owned()),
            None,
        )
        .expect("create session");
    let paused_turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-cancel-before-resume");
    let arguments = serde_json::json!({"command": command, "timeout_seconds": 10});
    let tool_call = ToolCall {
        tool_name: "shell".to_owned(),
        call_id: call_id.to_string(),
        arguments: arguments.clone(),
    };
    let approval_request = bt_core::ApprovalRequest {
        registry_schema_hash: None,
        session_id: session.session_id,
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        arguments: arguments.clone(),
        requirement: bt_core::ApprovalRequirement::Always,
        tool_metadata: bt_core::ToolMetadata {
            risk_class: bt_core::ToolRiskClass::High,
            is_read_only: false,
            is_concurrency_safe: false,
            interrupt_behavior: bt_core::ToolInterruptBehavior::TerminateProcess,
            execution_mode: bt_core::ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: vec!["execution".to_owned()],
            display_group: bt_core::ToolDisplayGroup::Execution,
        },
        requested_at: time::OffsetDateTime::now_utc(),
    };
    server
        .runtime
        .append_message(&session, &branch, Role::User, "run only if not cancelled")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("record paused turn");
    server
        .runtime
        .append_raw_message(
            &session,
            &branch,
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: tool_call.clone(),
                },
            ),
            Some(paused_turn_id),
        )
        .expect("append tool call");
    server
        .runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            arguments,
            Some(paused_turn_id),
        )
        .expect("tool request");
    server
        .runtime
        .record_approval_requested_for_request(
            session.session_id,
            branch.branch_id,
            &approval_request,
            Some(paused_turn_id),
            None,
        )
        .expect("approval request");
    server
        .runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "test-model".to_owned(),
            "awaiting_approval".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let resumable = server
        .runtime
        .pending_tool_at(
            session.session_id,
            call_id.clone(),
            Some("shell"),
            server.approval_seq(session.session_id),
        )
        .expect("resumable lookup")
        .expect("pending approval");
    let decision = ApprovalDecision::Approved {
        decided_at: time::OffsetDateTime::now_utc(),
        decided_by: "test".to_owned(),
        scope: ApprovalScope::Once,
        source: ApprovalDecisionSource::Human,
    };
    let resumed = server
        .runtime
        .bootstrap_resumed_approval_turn(&resumable, &approval_request, decision.clone())
        .expect("bootstrap resumed turn");
    let resumed_turn_id = resumed.turn_id();
    server
        .runtime
        .cancel_session(
            session.session_id,
            branch.branch_id,
            "cancel before worker starts",
        )
        .expect("canonical cancellation");

    server
        .runtime
        .turn_orchestrator()
        .run_session_turns(
            &AppState {
                routes: Default::default(),
                runtime: Arc::clone(&server.runtime),
                token: Arc::new(server.token.clone()),
            },
            bt_runtime::TurnRunRequest::new(resumable.session, branch.clone(), resumed).unwrap(),
        )
        .await
        .expect("cancelled resumed work settles truthfully");

    assert!(!marker.exists(), "cancelled side effect must never start");
    let events = server
        .runtime
        .all_events(session.session_id)
        .expect("events");
    let terminal_results = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::ToolExecutionFinished {
                call_id: recorded,
                result,
                ..
            } if *recorded == call_id && event.turn_id == Some(resumed_turn_id) => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(terminal_results.len(), 1);
    assert_eq!(terminal_results[0].output["cancelled"], true);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.turn_id == Some(resumed_turn_id)
                && matches!(
                    &event.payload,
                    EventPayload::TurnFinished { status, .. } if status == "cancelled"
                ))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::SessionCancelCleared { .. }))
    );
    assert!(
        !server
            .runtime
            .inspect_queue(session.session_id)
            .expect("queue inspection")
            .expect("session queue")
            .cancel_requested
    );
}

#[tokio::test]
async fn answer_round_trip_starts_resumed_turn_before_result_events() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("answer".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let paused_turn_id = TurnId::new();
    let ask_call = ToolCall {
        tool_name: "ask".to_owned(),
        call_id: "call-ask".to_owned(),
        arguments: serde_json::json!({
            "question": "Continue?",
            "choices": ["yes", "no"],
        }),
    };
    server
        .runtime
        .append_message(&created.session, &created.branch, Role::User, "need input")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            created.session.session_id,
            created.branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            created.session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    server
        .runtime
        .record_tool_call_requested(
            created.session.session_id,
            created.branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            ask_call.arguments.clone(),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    server
        .runtime
        .append_raw_message(
            &created.session,
            &created.branch,
            Message::from_part(Role::Assistant, MessagePart::ToolCall { call: ask_call }),
            Some(paused_turn_id),
        )
        .expect("append ask tool call");
    server
        .runtime
        .record_turn_finished(
            created.session.session_id,
            created.branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "awaiting_input".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let id = created.session.session_id;
    assert_paused_stop_conflicts(&server, id, created.branch.branch_id, paused_turn_id).await;
    let pending = server.runtime.pending_inputs(id).unwrap();
    let path = format!("sessions/{id}/answer");
    let mut request = AnswerToolRequest {
        call_id: ToolCallId::new("call-ask"),
        request_seq: pending[0].request_seq - 1,
        participant: "Local".to_owned().try_into().unwrap(),
        response: Value::String("yes".to_owned()),
    };
    let stale = server
        .request(&client, Method::POST, &path)
        .json(&request)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::NOT_FOUND);
    assert_eq!(server.runtime.pending_inputs(id).unwrap(), pending);
    request.request_seq = pending[0].request_seq;
    let api = api_client(&server).with_participant("Lin".to_owned().try_into().unwrap());
    let (left, right) = tokio::join!(api.answer_tool(id, &request), api.answer_tool(id, &request));
    let (answer, stale) = match (left, right) {
        (Ok(answer), Err(error)) | (Err(error), Ok(answer)) => (answer, error),
        pair => panic!("one answer should win the claim, got {pair:?}"),
    };
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
    assert!(matches!(
        stale,
        bt_client::ClientError::Api {
            status: StatusCode::NOT_FOUND,
            retryable: false,
            ..
        }
    ));

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let resumed_start = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    source: bt_core::TurnStartSource::InputResume,
                    resumed_from_call_id: Some(call_id),
                    ..
                } if *call_id == ToolCallId::new("call-ask")
            )
        })
        .expect("input resume turn.started");
    let resumed_turn_id = resumed_start.turn_id.expect("resumed turn id");
    let resumed_start_seq = resumed_start.seq_id.expect("resumed start seq");
    let tool_message_seq = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if event.turn_id == Some(resumed_turn_id)
                        && message.tool_result().is_some_and(|result| {
                            result.call_id == ToolCallId::new("call-ask")
                        })
            )
        })
        .and_then(|event| event.seq_id)
        .expect("tool result message seq");
    let tool_execution_seq = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished { call_id, result, .. }
                    if *call_id == ToolCallId::new("call-ask")
                        && result.output["answered_by"] == "Lin"
                        && event.turn_id == Some(resumed_turn_id)
            )
        })
        .and_then(|event| event.seq_id)
        .expect("tool execution seq");
    assert!(resumed_start_seq < tool_execution_seq);
    assert!(tool_execution_seq < tool_message_seq);
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.payload,
                    EventPayload::TurnStarted { turn_id, .. }
                        if *turn_id == resumed_turn_id
                )
            })
            .count(),
        1
    );
}

#[tokio::test]
async fn answer_round_trip_resumes_pending_call_on_original_branch() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("answer-branch".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let child: CreateBranchResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/branches", created.session.session_id),
        )
        .json(&CreateBranchRequest {
            from_branch_id: created.branch.branch_id,
            from_event_id: None,
            activate: false,
            carry_summary: false,
        })
        .send()
        .await
        .expect("create branch")
        .json()
        .await
        .expect("create branch body");

    let paused_turn_id = TurnId::new();
    let ask_call = ToolCall {
        tool_name: "ask".to_owned(),
        call_id: "call-ask".to_owned(),
        arguments: serde_json::json!({
            "question": "Continue?",
            "choices": ["yes", "no"],
        }),
    };
    server
        .runtime
        .append_message(&created.session, &child.branch, Role::User, "need input")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            created.session.session_id,
            child.branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            created.session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    server
        .runtime
        .record_tool_call_requested(
            created.session.session_id,
            child.branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            ask_call.arguments.clone(),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    server
        .runtime
        .append_raw_message(
            &created.session,
            &child.branch,
            Message::from_part(Role::Assistant, MessagePart::ToolCall { call: ask_call }),
            Some(paused_turn_id),
        )
        .expect("append ask tool call");
    server
        .runtime
        .record_turn_finished(
            created.session.session_id,
            child.branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "awaiting_input".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let answer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/answer", created.session.session_id),
        )
        .json(&AnswerToolRequest {
            call_id: ToolCallId::new("call-ask"),
            request_seq: server.input_seq(created.session.session_id),
            participant: "Lin".to_owned().try_into().unwrap(),
            response: Value::String("yes".to_owned()),
        })
        .send()
        .await
        .expect("answer tool");
    assert_eq!(answer.status(), StatusCode::ACCEPTED);

    let branch_messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!(
                "sessions/{}/branches/{}/messages",
                created.session.session_id, child.branch.branch_id
            ),
        )
        .send()
        .await
        .expect("branch messages request")
        .json()
        .await
        .expect("branch messages body");
    assert!(branch_messages.messages.iter().any(|message| matches!(
        message.tool_result(),
        Some(result)
            if result.call_id == ToolCallId::new("call-ask")
                && result.output["response"] == Value::String("yes".to_owned())
    )));

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let resumed_start = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    source: bt_core::TurnStartSource::InputResume,
                    resumed_from_call_id: Some(call_id),
                    ..
                } if *call_id == ToolCallId::new("call-ask")
            )
        })
        .expect("input resume turn.started");
    assert_eq!(resumed_start.branch_id, child.branch.branch_id);
}

#[tokio::test]
async fn answer_resume_keeps_paused_settings_revision_after_session_model_change() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("answer-settings".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let paused_settings_revision_id = created.session.settings_revision_id;
    let paused_turn_id = TurnId::new();
    let ask_call = ToolCall {
        tool_name: "ask".to_owned(),
        call_id: "call-ask".to_owned(),
        arguments: serde_json::json!({
            "question": "Continue?",
            "choices": ["yes", "no"],
        }),
    };
    server
        .runtime
        .append_message(&created.session, &created.branch, Role::User, "need input")
        .expect("append user message");
    server
        .runtime
        .record_turn_started(
            created.session.session_id,
            created.branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            paused_settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    server
        .runtime
        .record_tool_call_requested(
            created.session.session_id,
            created.branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            ask_call.arguments.clone(),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    server
        .runtime
        .append_raw_message(
            &created.session,
            &created.branch,
            Message::from_part(Role::Assistant, MessagePart::ToolCall { call: ask_call }),
            Some(paused_turn_id),
        )
        .expect("append ask tool call");
    server
        .runtime
        .record_turn_finished(
            created.session.session_id,
            created.branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "awaiting_input".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("finish paused turn");

    let updated: CreateSessionResponse = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}", created.session.session_id),
        )
        .json(&UpdateSessionRequest {
            picker_retention: None,
            provider_endpoint: None,
            branch_id: created.branch.branch_id,
            connection_id: None,
            model_id: Some("updated-model".to_owned()),
            tool_mode: None,
            reset_model_to_default: false,
        })
        .send()
        .await
        .expect("update session")
        .json()
        .await
        .expect("update session body");
    assert_eq!(
        updated.session.settings_revision_id,
        paused_settings_revision_id + 1
    );

    let answer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/answer", created.session.session_id),
        )
        .json(&AnswerToolRequest {
            call_id: ToolCallId::new("call-ask"),
            request_seq: server.input_seq(created.session.session_id),
            participant: "Lin".to_owned().try_into().unwrap(),
            response: Value::String("yes".to_owned()),
        })
        .send()
        .await
        .expect("answer tool");
    assert_eq!(answer.status(), StatusCode::ACCEPTED);

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let resumed_start = events
        .events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    source: bt_core::TurnStartSource::InputResume,
                    resumed_from_call_id: Some(call_id),
                    ..
                } if *call_id == ToolCallId::new("call-ask")
            )
        })
        .expect("input resume turn.started");
    assert!(matches!(
        &resumed_start.payload,
        EventPayload::TurnStarted {
            settings_revision_id,
            ..
        } if *settings_revision_id == paused_settings_revision_id
    ));
}

#[tokio::test]
async fn a_model_switch_names_both_models_in_the_next_provider_request() {
    let provider = spawn_mock_interrupt_provider(0, &["first", "second"]).await;
    let server = spawn_server(config_for_mock_provider(&provider.base_url)).await;
    let api = api_client(&server);
    let project = TempDir::new().unwrap();
    let created = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root":project.path(), "connection_id":"local"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = created.session.session_id;
    let branch = created.branch.branch_id;
    let send = |text| SendMessageRequest {
        branch_id: branch,
        message: Message::text(Role::User, text),
    };
    api.send_message(id, &send("Start the calculation."))
        .await
        .unwrap();
    settle(&api, id).await;
    api.update_session(
        id,
        &UpdateSessionRequest {
            picker_retention: None,
            branch_id: branch,
            connection_id: None,
            model_id: Some("other-model".into()),
            provider_endpoint: None,
            tool_mode: None,
            reset_model_to_default: false,
        },
    )
    .await
    .unwrap();
    api.send_message(id, &send("Check the calculation."))
        .await
        .unwrap();
    settle(&api, id).await;
    let requests = provider.requests.as_ref().unwrap().lock().unwrap();
    assert_eq!(requests.len(), 2);
    let first = requests[0]["messages"][0]["content"].as_str().unwrap();
    let second = requests[1]["messages"][0]["content"].as_str().unwrap();
    assert!(first.contains("You are o4-mini on connection local"));
    assert_eq!(requests[1]["model"], "other-model");
    assert!(second.contains("You are other-model on connection local"));
    assert!(second.contains("The preceding turn used o4-mini."));
}

#[tokio::test]
async fn followup_reaches_the_next_provider_call_in_the_same_turn() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let provider = spawn_mock_safe_tool_provider(Some(gate.clone())).await;
    let project = TempDir::new().unwrap();
    let database = project.path().join("journal.sqlite");
    let config = config_for_mock_provider(&provider.base_url);
    let server = spawn_server_with_database_path(config.clone(), &database).await;
    let api = api_client(&server);
    let created = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root":server.project_root, "connection_id":"local", "model_id":"fixture-model"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = created.session.session_id;
    let send = |mut message: Message, participant: &str| {
        message.participant = Some(participant.to_owned().try_into().unwrap());
        SendMessageRequest {
            branch_id: created.branch.branch_id,
            message,
        }
    };
    let first = send(Message::text(Role::User, "list the files"), "Ada");
    let next = send(Message::text(Role::User, "check the CSV too"), "Lin");
    // A lost HTTP response can race the original request or arrive after a restart.
    let (one, two) = tokio::join!(api.send_message(id, &first), api.send_message(id, &first));
    let dispatched = one.unwrap();
    assert_eq!(dispatched.outcome, SendMessageOutcome::Dispatched);
    assert_eq!(two.unwrap(), dispatched);
    let queued = api.send_message(id, &next).await.unwrap();
    assert_eq!(queued.outcome, SendMessageOutcome::Queued { position: 1 });
    assert_eq!(api.send_message(id, &next).await.unwrap(), queued);
    gate.notify_one();
    settle(&api, id).await;
    assert_eq!(api.session_turns(id).await.unwrap().turns.len(), 1);
    let journal = api.session_events(id, None).await.unwrap();
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::ToolExecutionFinished { .. }))
            .count(),
        1
    );
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::SessionQueuedMessageEnqueued { .. }))
            .count(),
        1
    );
    drop(server);

    // An acknowledgment must not require the original provider to still exist.
    let mut offline = config;
    offline
        .connections
        .retain(|c| c.id != ConnectionId::new("local"));
    let server = spawn_server_with_database_path(offline, &database).await;
    let api = api_client(&server);
    let stream = server.runtime.subscribe();
    for request in [&first, &next] {
        assert_eq!(api.send_message(id, request).await.unwrap(), dispatched);
    }
    assert_eq!(api.session_events(id, None).await.unwrap(), journal);
    assert!(stream.is_empty());
    let requests = provider.requests.as_ref().unwrap().lock().unwrap();
    assert_eq!(requests.len(), 2);
    let continuation = requests[1]["messages"].as_array().unwrap();
    assert_eq!(continuation.last().unwrap()["role"], "user");
    assert!(
        continuation.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("[Lin] check the CSV too")
    );
    assert!(continuation.iter().any(|message| message["role"] == "tool"));
}

#[tokio::test]
async fn message_retries_check_scope_content_images_and_queue_clears() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let provider = spawn_mock_safe_tool_provider(Some(gate.clone())).await;
    let server = spawn_server(config_for_mock_provider(&provider.base_url)).await;
    let api = api_client(&server);
    let create = serde_json::from_value(json!({
        "project_root":server.project_root, "connection_id":"local", "model_id":"fixture-model"
    }))
    .unwrap();
    let created = api.create_session(&create).await.unwrap();
    let other = api.create_session(&create).await.unwrap();
    let id = created.session.session_id;
    let branch_id = created.branch.branch_id;
    let branch = api
        .create_branch(
            id,
            &CreateBranchRequest {
                from_branch_id: branch_id,
                from_event_id: None,
                activate: false,
                carry_summary: false,
            },
        )
        .await
        .unwrap()
        .branch;
    let mut message = Message::text(Role::User, "list the files");
    let ada: bt_core::ParticipantName = "Ada".to_owned().try_into().unwrap();
    message.participant = Some(ada.clone());
    let first = SendMessageRequest { branch_id, message };
    let mut chat = bt_protocol::PostChatRequest {
        branch_id,
        message_id: bt_core::MessageId::new(),
        participant: ada,
        text: "list the files".into(),
        images: vec![],
    };
    api.post_chat(id, &chat).await.unwrap();
    let mut as_agent = first.clone();
    as_agent.message.message_id = chat.message_id;
    assert_eq!(
        api.send_message(id, &as_agent).await.unwrap_err().class(),
        Some(ErrorClass::Protocol)
    );
    api.send_message(id, &first).await.unwrap();
    chat.message_id = first.message.message_id;
    assert_eq!(
        api.post_chat(id, &chat).await.unwrap_err().class(),
        Some(ErrorClass::Protocol)
    );
    let mut changed = first.clone();
    changed.message.parts = vec![MessagePart::Text {
        text: "delete a file".into(),
    }];
    let mut later = first.clone();
    later.message.created_at += time::Duration::seconds(1);
    let mut impersonated = first.clone();
    impersonated.message.participant = Some("Lin".to_owned().try_into().unwrap());
    for request in [
        changed,
        later,
        impersonated,
        SendMessageRequest {
            branch_id: branch.branch_id,
            ..first.clone()
        },
    ] {
        assert_eq!(
            api.send_message(id, &request).await.unwrap_err().class(),
            Some(ErrorClass::Protocol)
        );
    }
    let elsewhere = SendMessageRequest {
        branch_id: other.branch.branch_id,
        ..first
    };
    assert_eq!(
        api.send_message(other.session.session_id, &elsewhere)
            .await
            .unwrap_err()
            .class(),
        Some(ErrorClass::Protocol)
    );

    let image =
        bt_core::ImageInput::from_bytes(include_bytes!("../../../fixtures/images/pixel.gif"))
            .unwrap();
    let mut queued = SendMessageRequest {
        branch_id,
        message: Message::from_part(Role::User, MessagePart::Image { image }),
    };
    let receipt = api.send_message(id, &queued).await.unwrap();
    assert_eq!(receipt.outcome, SendMessageOutcome::Queued { position: 1 });
    let next = SendMessageRequest {
        branch_id,
        message: Message::text(Role::User, "more work"),
    };
    let client = Client::new();
    let stale = || {
        server
            .request(
                &client,
                Method::POST,
                &format!(
                    "sessions/{id}/message?expected_settings_revision={}",
                    created.session.settings_revision_id + 1
                ),
            )
            .json(&next)
    };
    let rejected = stale().send().await.unwrap();
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(
        rejected.json::<serde_json::Value>().await.unwrap()["code"],
        "settings_changed"
    );
    assert_eq!(
        api.send_message(id, &next).await.unwrap().outcome,
        SendMessageOutcome::Queued { position: 2 }
    );
    // The revision guard applies only to new work, never to recovery.
    assert_eq!(stale().send().await.unwrap().status(), StatusCode::ACCEPTED);
    assert_eq!(api.send_message(id, &queued).await.unwrap(), receipt);
    queued.message.images_mut().next().unwrap().data = Some("invalid".into());
    assert_eq!(
        api.send_message(id, &queued).await.unwrap_err().class(),
        Some(ErrorClass::Protocol)
    );
    queued.message.images_mut().next().unwrap().data = None;
    assert_eq!(api.send_message(id, &queued).await.unwrap(), receipt);
    assert_eq!(
        api.clear_session_queue(id)
            .await
            .unwrap()
            .cleared_messages
            .len(),
        2
    );
    assert!(matches!(
        api.send_message(id, &queued).await,
        Err(ClientError::Api {
            status: StatusCode::GONE, class: ErrorClass::Protocol,
            code: Some(code), retryable: false, ..
        }) if code == "message_dropped"
    ));
    gate.notify_one();
    settle(&api, id).await;
    assert_eq!(api.session_turns(id).await.unwrap().turns.len(), 1);
}

#[tokio::test]
async fn a_busy_agent_receives_progress_and_the_childs_final_answer_without_waiting() {
    use bt_core::{
        RelatedSessionMessageDirection as Direction, RelatedSessionMessageKind as Kind,
        RelatedSessionMessageStatus as Status,
    };

    const NOTE: &str = "One measurement is missing.";
    const REPORT: &str = "blocked";
    let gate = Arc::new(tokio::sync::Notify::new());
    let parent_model = spawn_mock_safe_tool_provider(Some(gate.clone())).await;
    let mut child_model = spawn_controlled_stream_provider().await;
    let mut config = config_for_mock_provider(&parent_model.base_url);
    let mut reviewer = config
        .connections
        .iter()
        .find(|c| c.id == ConnectionId::new("local"))
        .unwrap()
        .clone();
    reviewer.id = ConnectionId::new("reviewer");
    reviewer.base_url = child_model.base_url.parse().unwrap();
    config.connections.push(reviewer);
    let server = spawn_server(config).await;
    let api = api_client(&server);
    let project = TempDir::new().unwrap();
    let parent = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root": project.path(), "connection_id": "local"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = parent.session.session_id;
    let branch = parent.branch.branch_id;
    let child = api
        .spawn_session(
            id,
            &serde_json::from_value(json!({
                "parent_branch_id": branch, "objective": "Review the measurements",
                "connection_id": "reviewer", "dispatch": false
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let child_id = child.child_session.session_id;
    let child_branch = child.child_branch.branch_id;
    let mut events = server.runtime.subscribe();
    api.send_message(
        id,
        &SendMessageRequest {
            branch_id: branch,
            message: Message::text(Role::User, "List the files while the reviewer checks."),
        },
    )
    .await
    .unwrap();

    // Keep the parent's first provider call in flight while the child answers.
    let exchange = async {
        loop {
            let event = events.recv().await.unwrap();
            if event.session_id == id
                && matches!(event.payload, EventPayload::CompletionRequested { .. })
            {
                break;
            }
        }
        let state = AppState {
            routes: Default::default(),
            runtime: server.runtime.clone(),
            token: Arc::new(server.token.clone()),
        };
        let messenger = |id, branch| {
            let mut tools = bt_tools::BuiltInToolRegistry::default();
            crate::agent_tools::register_agent_tools(&mut tools, state.clone(), id, branch);
            tools.get("send_agent_message").unwrap()
        };
        let context = || {
            bt_core::ToolContext::new(
                project.path().to_str().unwrap().into(),
                bt_core::ToolCallId::new("test-call"),
            )
        };
        messenger(id, branch)
            .execute(
                json!({
                    "kind": "question", "text": "Can we finish the analysis?",
                    "target_session_id": child_id, "target_branch_id": child_branch
                }),
                context(),
            )
            .await
            .unwrap();
        child_model
            .request_seen
            .wait_for(|seen| *seen)
            .await
            .unwrap();
        messenger(child_id, child_branch)
            .execute(
                json!({
                    "kind": "progress", "text": NOTE,
                    "target_session_id": id, "target_branch_id": branch
                }),
                context(),
            )
            .await
            .unwrap();
        child_model.release_stream.send_replace(true);
        loop {
            let event = events.recv().await.unwrap();
            if event.session_id == id
                && matches!(&event.payload,
                EventPayload::RelatedSessionMessageRecorded { direction: Direction::Received, message, .. }
                if message.kind == Kind::Result && message.text == REPORT)
            {
                break;
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), exchange)
        .await
        .expect("child answers while parent is busy");
    gate.notify_one();
    settle(&api, id).await;
    assert_eq!(api.session_turns(id).await.unwrap().turns.len(), 1);
    assert_eq!(api.session_turns(child_id).await.unwrap().turns.len(), 1);
    {
        let wire = parent_model.requests.as_ref().unwrap().lock().unwrap();
        assert_eq!(wire.len(), 2);
        let messages = wire[1]["messages"].as_array().unwrap();
        let at = messages.iter().position(|m| m["role"] == "tool").unwrap();
        assert_eq!(messages.len(), at + 3);
        for (message, expected) in messages[at + 1..].iter().zip([NOTE, REPORT]) {
            assert!(message["content"].as_str().unwrap().contains(expected));
        }
    }
    let received: Vec<_> = server
        .runtime
        .related_session_messages(id)
        .unwrap()
        .into_iter()
        .filter(|r| r.direction == Direction::Received)
        .collect();
    assert_eq!(received.len(), 2);
    let history = server.runtime.all_events(id).unwrap();
    let (manifest, turn) = history
        .iter()
        .find_map(|e| match &e.payload {
            EventPayload::TurnContextManifestRecorded { manifest }
                if manifest.llm_call_ordinal == 2 =>
            {
                Some((manifest, e.turn_id))
            }
            _ => None,
        })
        .unwrap();
    for record in received {
        assert_eq!(record.status, Status::Claimed);
        assert_eq!(record.resulting_turn_id, turn);
        assert!(
            manifest
                .messages
                .iter()
                .any(|m| m.message_id == record.message.context_message_id
                    && m.source_seq_id == Some(record.seq_id))
        );
    }
    assert!(!history.iter().any(|e| matches!(&e.payload, EventPayload::ToolCallRequested { tool_name, .. } if tool_name == "wait_agent")));

    let bytes = server
        .request(
            &Client::new(),
            Method::GET,
            &format!("sessions/{id}/task.bttrace"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let archive = project.path().join("review.bttrace");
    std::fs::write(&archive, bytes).unwrap();
    let offline = bt_recorder::ingest(&archive).unwrap();
    assert_eq!(offline.task.members.len(), 2);
    let chat = offline
        .sessions
        .iter()
        .find(|s| s.session_id == id)
        .unwrap();
    let replies: Vec<_> = chat
        .events
        .iter()
        .map(|e| &e.entry)
        .filter(|e| e.title.starts_with("Received · "))
        .map(|e| (e.title.as_str(), e.text.as_str()))
        .collect();
    assert_eq!(
        replies,
        [("Received · Progress", NOTE), ("Received · Result", REPORT)]
    );
}

#[tokio::test]
async fn root_inbox_shows_child_approval_and_the_child_owns_the_human_decision() {
    let provider = spawn_mock_approval_provider().await;
    let server = spawn_server(config_for_mock_provider(&provider.base_url)).await;
    let api = api_client(&server);
    let project = TempDir::new().unwrap();
    let root = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root":project.path(), "connection_id":"local"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = root.session.session_id;
    let child = api.spawn_session(id, &serde_json::from_value(json!({
        "parent_branch_id":root.branch.branch_id, "objective":"run a command", "dispatch":false
    })).unwrap()).await.unwrap();
    let cid = child.child_session.session_id;
    api.send_message(
        cid,
        &SendMessageRequest {
            branch_id: child.child_branch.branch_id,
            message: Message::text(Role::User, "run a command"),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        settle(&api, cid).await,
        SessionRuntimeState::WaitingOnApproval
    );
    let client = Client::new();
    let inbox = || server.request(&client, Method::GET, &format!("sessions/{id}/approvals"));
    let pending: Vec<bt_core::EventEnvelope> = inbox().send().await.unwrap().json().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].session_id, cid);
    let decision = ApproveToolRequest {
        call_id: ToolCallId::new("call-approval"),
        tool_name: "shell".into(),
        request_seq: pending[0].seq_id.unwrap(),
        automatic_for_chat: false,
        decision: bt_core::ApprovalDecision::Approved {
            decided_at: time::OffsetDateTime::UNIX_EPOCH,
            decided_by: "Lin".into(),
            scope: bt_core::ApprovalScope::Once,
            source: bt_core::ApprovalDecisionSource::Human,
        },
    };
    assert!(api.approve_tool(id, &decision).await.is_err());
    api.approve_tool(cid, &decision).await.unwrap();
    settle(&api, cid).await;
    assert!(
        inbox()
            .send()
            .await
            .unwrap()
            .json::<Vec<bt_core::EventEnvelope>>()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn busy_session_send_returns_queued_outcome() {
    simultaneous_messages(false).await;
}

#[tokio::test]
async fn busy_session_send_drains_queue_after_upstream_overload() {
    simultaneous_messages(true).await;
}

async fn simultaneous_messages(overload: bool) {
    let mock_provider = interrupt_provider(150, &["initial"], overload).await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("queue-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send_url = server.url(&format!("sessions/{}/message", created.session.session_id));
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    let mut handles = [("Ada", "start working"), ("Lin", "follow up")]
        .into_iter()
        .map(|(name, text)| {
            let barrier = Arc::clone(&barrier);
            let send_client = client.clone();
            let send_url = send_url.clone();
            let token = server.token.clone();
            let mut message = Message::text(Role::User, text);
            message.participant = Some(name.to_owned().try_into().unwrap());
            let request = SendMessageRequest {
                branch_id: created.branch.branch_id,
                message,
            };
            tokio::spawn(async move {
                barrier.wait().await;
                let response = send_client
                    .post(send_url)
                    .bearer_auth(token)
                    .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
                    .json(&request)
                    .send()
                    .await
                    .expect("simultaneous send request");
                let status = response.status();
                let body = response
                    .json::<SendMessageResponse>()
                    .await
                    .expect("simultaneous send body");
                (status, body)
            })
        })
        .collect::<Vec<_>>();
    barrier.wait().await;
    let second = handles.pop().expect("second handle").await.expect("join");
    let first = handles.pop().expect("first handle").await.expect("join");
    let responses = [first, second];
    assert!(
        responses
            .iter()
            .all(|(status, response)| *status == StatusCode::ACCEPTED
                && response.session_id == created.session.session_id
                && response.branch_id == created.branch.branch_id)
    );
    assert_eq!(
        responses
            .iter()
            .filter(|(_, response)| response.outcome == SendMessageOutcome::Dispatched)
            .count(),
        1
    );
    assert_eq!(
        responses
            .iter()
            .filter(|(_, response)| {
                response.outcome == SendMessageOutcome::Queued { position: 1 }
            })
            .count(),
        1
    );

    let requests = mock_provider.requests.as_ref().expect("requests capture");
    let expected = if overload { 3 } else { 2 };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while requests.lock().unwrap().len() < expected {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the queue should drain without human intervention");
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), expected);
        if overload {
            assert_eq!(requests[0], requests[1], "retry only the refused request");
            assert_ne!(requests[1], requests[2], "then send the queued follow-up");
        }
    }

    let events: SessionEventsResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/events", created.session.session_id),
        )
        .send()
        .await
        .expect("events request")
        .json()
        .await
        .expect("events body");
    let queued_turn_starts = events
        .events
        .iter()
        .filter(|event| {
            matches!(
                event.payload,
                EventPayload::TurnStarted {
                    source: TurnStartSource::QueuedFollowUp,
                    ..
                }
            )
        })
        .count();
    assert_eq!(queued_turn_starts, 1);
    let authors: std::collections::BTreeMap<_, _> = events
        .events
        .iter()
        .filter_map(|event| {
            if let EventPayload::MessageAppended { message } = &event.payload {
                Some((
                    message.participant.as_ref()?.to_string(),
                    message.text_parts().collect::<String>(),
                ))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        authors.get("Ada").map(String::as_str),
        Some("start working")
    );
    assert_eq!(authors.get("Lin").map(String::as_str), Some("follow up"));
}

#[tokio::test]
async fn idle_cancel_request_does_not_queue_next_direct_message() {
    let mock_provider = spawn_mock_provider().await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("idle-cancel".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let cancel = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/cancel", created.session.session_id),
        )
        .json(&CancelSessionRequest {
            turn_id: None,
            branch_id: created.branch.branch_id,
            reason: Some("cancel before follow-up".to_owned()),
        })
        .send()
        .await
        .expect("cancel session");
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "continue normally"),
        })
        .send()
        .await
        .expect("send follow-up");
    assert_eq!(send.status(), StatusCode::ACCEPTED);
    let send: SendMessageResponse = send.json().await.expect("send body");
    assert_eq!(send.outcome, SendMessageOutcome::Dispatched);

    let queue: SessionQueueResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/queue", created.session.session_id),
        )
        .send()
        .await
        .expect("queue request")
        .json()
        .await
        .expect("queue body");
    assert!(queue.inspection.queued_messages.is_empty());
    assert!(!queue.inspection.cancel_requested);
}

#[tokio::test]
async fn steer_during_in_flight_turn_runs_a_follow_up_turn() {
    let mock_provider = spawn_mock_interrupt_provider(150, &["initial", "redirected"]).await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("steer-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "start working"),
        })
        .send()
        .await
        .expect("send message request");
    assert_eq!(send.status(), StatusCode::ACCEPTED);

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let steer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/steer", created.session.session_id),
        )
        .json(&SteerSessionRequest {
            branch_id: created.branch.branch_id,
            message: "answer in one sentence".to_owned(),
        })
        .send()
        .await
        .expect("steer request");
    assert_eq!(steer.status(), StatusCode::ACCEPTED);

    settle(&api_client(&server), created.session.session_id).await;

    let messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert!(messages.messages.iter().any(|message| {
        message.role == Role::Assistant && message.text_parts().collect::<String>() == "initial"
    }));
    assert!(messages.messages.iter().any(|message| {
        matches!(
            message.parts.as_slice(),
            [MessagePart::Text { text }]
                if message.role == Role::User && text == "answer in one sentence"
        )
    }));
    assert!(messages.messages.iter().any(|message| {
        message.role == Role::Assistant && message.text_parts().collect::<String>() == "redirected"
    }));

    let requests = mock_provider
        .requests
        .as_ref()
        .expect("captured requests")
        .lock()
        .expect("requests lock");
    assert_eq!(requests.len(), 2);
    let second_messages = requests[1]["messages"]
        .as_array()
        .expect("second request messages");
    let follow_up = second_messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .unwrap();
    let content = &follow_up["content"];
    let rendered = match content.as_str() {
        Some(text) => text.to_owned(),
        None => content
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["text"].as_str().unwrap())
            .collect(),
    };
    assert_eq!(rendered, "[operator] answer in one sentence");
}

#[tokio::test]
async fn cancel_during_in_flight_turn_drops_pending_steer_follow_up() {
    let mock_provider = spawn_mock_interrupt_provider(5_000, &["initial", "after-cancel"]).await;
    let server = spawn_server(config_for_mock_provider(&mock_provider.base_url)).await;
    let client = Client::new();

    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&CreateSessionRequest {
            request_id: None,
            execution: None,
            approval_mode: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            tool_mode: None,
            display_name: Some("cancel-demo".to_owned()),
            objective: None,
            budget: None,
        })
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("create session body");

    let send = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "start working"),
        })
        .send()
        .await
        .expect("send message request");
    assert_eq!(send.status(), StatusCode::ACCEPTED);

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let steer = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/steer", created.session.session_id),
        )
        .json(&SteerSessionRequest {
            branch_id: created.branch.branch_id,
            message: "this should be dropped".to_owned(),
        })
        .send()
        .await
        .expect("steer request");
    assert_eq!(steer.status(), StatusCode::ACCEPTED);

    let cancel_started = std::time::Instant::now();
    let cancel = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/cancel", created.session.session_id),
        )
        .json(&bt_protocol::CancelSessionRequest {
            turn_id: None,
            branch_id: created.branch.branch_id,
            reason: Some("stop".to_owned()),
        })
        .send()
        .await
        .expect("cancel request");
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);

    let api = api_client(&server);
    settle(&api, created.session.session_id).await;
    assert!(
        cancel_started.elapsed() < std::time::Duration::from_secs(1),
        "a held provider must be interrupted rather than allowed to finish"
    );

    let turns = server
        .runtime
        .turn_history(created.session.session_id)
        .expect("turn history after cancellation");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].status.as_deref(), Some("cancelled"));
    assert_eq!(turns[0].finish_reason.as_deref(), Some("Cancelled"));
    let events = server
        .runtime
        .all_events(created.session.session_id)
        .expect("canonical cancellation events");
    let cancel_seq = events
        .iter()
        .find_map(|event| {
            matches!(event.payload, EventPayload::SessionCancelled { .. }).then_some(event.seq_id)
        })
        .flatten()
        .expect("session.cancelled sequence");
    assert!(!events.iter().any(|event| {
        event.seq_id.is_some_and(|seq| seq > cancel_seq)
            && matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if message.role == Role::Assistant
            )
    }));

    {
        let requests = mock_provider
            .requests
            .as_ref()
            .expect("captured requests")
            .lock()
            .expect("requests lock");
        assert_eq!(requests.len(), 1);
    }

    let messages: SessionMessagesResponse = server
        .request(
            &client,
            Method::GET,
            &format!("sessions/{}/messages", created.session.session_id),
        )
        .send()
        .await
        .expect("messages request")
        .json()
        .await
        .expect("messages body");
    assert!(!messages.messages.iter().any(|message| {
        matches!(
            message.parts.as_slice(),
            [MessagePart::Text { text }]
                if message.role == Role::User && text == "this should be dropped"
        )
    }));

    let follow_up = server
        .request(
            &client,
            Method::POST,
            &format!("sessions/{}/message", created.session.session_id),
        )
        .json(&SendMessageRequest {
            branch_id: created.branch.branch_id,
            message: Message::text(Role::User, "fresh turn"),
        })
        .send()
        .await
        .expect("follow-up send");
    assert_eq!(follow_up.status(), StatusCode::ACCEPTED);
    settle(&api, created.session.session_id).await;

    let requests = mock_provider
        .requests
        .as_ref()
        .expect("captured requests")
        .lock()
        .expect("requests lock");
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn model_picker_rechecks_replaced_and_removed_credentials() {
    use bt_core::ConnectionReadinessState;

    let project = TempDir::new().unwrap();
    let secret_path = project.path().join("provider.json");
    let write_key = |key| {
        std::fs::write(
            &secret_path,
            serde_json::to_vec(&json!({"api_key": key})).unwrap(),
        )
        .unwrap();
    };
    write_key("original");

    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider_requests = Arc::clone(&requests);
    let models = get(move |headers: axum::http::HeaderMap| {
        let requests = Arc::clone(&provider_requests);
        async move {
            let header = headers[axum::http::header::AUTHORIZATION].to_str().unwrap();
            requests.lock().unwrap().push(header.to_owned());
            if header == "Bearer original" || header == "Bearer replacement" {
                (StatusCode::OK, Json(json!({"data": [{"id": "preferred"}]})))
            } else {
                (StatusCode::UNAUTHORIZED, Json(json!({})))
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/v1/models", models))
            .await
            .unwrap();
    });
    let id = ConnectionId::new("catalog-rotation-fixture");
    let mut config = BelltowerConfig::from_embedded().unwrap();
    config.connections.push(ConnectionDescriptor {
        id: id.clone(),
        provider: "openai-compatible".into(),
        base_url: format!("http://{addr}/v1").parse().unwrap(),
        default_model: "preferred".into(),
        auth_methods: vec![],
        auth_sources: vec![format!("file:{}", secret_path.display())],
        model_fallbacks: vec![],
        discoverable_model_selectors: vec![],
    });
    let server = spawn_server(config).await;
    let client = api_client(&server);
    let inventory = async || {
        client
            .connection_model_inventory(&id)
            .await
            .unwrap()
            .connections
            .remove(0)
    };
    assert_eq!(
        inventory().await.readiness_state,
        ConnectionReadinessState::Ready
    );
    write_key("rejected");
    assert_eq!(
        inventory().await.readiness_state,
        ConnectionReadinessState::Degraded
    );
    write_key("replacement");
    assert_eq!(
        inventory().await.readiness_state,
        ConnectionReadinessState::Ready
    );
    std::fs::remove_file(&secret_path).unwrap();
    assert_eq!(
        inventory().await.readiness_state,
        ConnectionReadinessState::MissingAuth
    );
    assert_eq!(
        *requests.lock().unwrap(),
        ["Bearer original", "Bearer rejected", "Bearer replacement"],
    );
    provider.abort();
}

async fn spawn_server(config: BelltowerConfig) -> TestServer {
    let temp_dir = TempDir::new().expect("tempdir");
    let database_path = temp_dir.path().join("belltower.sqlite");
    start_test_server(config, &database_path, Some(temp_dir)).await
}

async fn spawn_server_with_database_path(
    config: BelltowerConfig,
    database_path: &std::path::Path,
) -> TestServer {
    // Restart tests must stop the entire old executor, including streams and dispatched turns.
    let (ready, started) = tokio::sync::oneshot::channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let database_path = database_path.to_owned();
    let thread = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let server = start_test_server(config, &database_path, None).await;
                if ready.send(server).is_ok() {
                    let _ = stopped.await;
                }
            });
    });
    let mut server = started.await.expect("test server started");
    server.process = Some((stop, thread));
    server
}

async fn start_test_server(
    config: BelltowerConfig,
    database_path: &std::path::Path,
    temp_dir: Option<TempDir>,
) -> TestServer {
    let runtime = Arc::new(
        BelltowerRuntime::open(config, database_path)
            .expect("runtime should open")
            .with_replay_sizer_for_profile(bt_providers::reasoning_replay_sizer),
    );
    let token = "test-token".to_owned();
    let state = AppState {
        routes: Default::default(),
        runtime: runtime.clone(),
        token: Arc::new(token.clone()),
    };
    // Mirror production startup: the wake pump dispatches wake-mode
    // related-session messages to idle destinations.
    state.runtime.start_wake_pump(state.clone()).unwrap();
    let app = build_app(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("server should run");
    });

    let project = database_path
        .parent()
        .expect("database directory")
        .join("project");
    std::fs::create_dir_all(&project).expect("test project");
    TestServer {
        project_root: project.to_str().expect("UTF-8 test project").to_owned(),
        base_url: format!("http://{addr}/"),
        token,
        runtime,
        _temp_dir: temp_dir,
        handle,
        process: None,
    }
}

fn config_for_mock_provider(base_url: &str) -> BelltowerConfig {
    let mut config = BelltowerConfig::from_embedded().expect("config");
    let connection = config
        .connections
        .iter_mut()
        .find(|connection| connection.id == ConnectionId::new("local"))
        .expect("local connection should exist");
    connection.base_url = reqwest::Url::parse(base_url).expect("mock provider url");
    connection.default_model = "o4-mini".to_owned();
    connection.auth_sources.clear();
    config
}

async fn spawn_mock_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions() -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        let events = vec![
            Event::default().data(
                "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"hel\"},\"finish_reason\":null}]}",
            ),
            Event::default().data(
                "{\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}",
            ),
            Event::default().data(
                "{\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":7,\"total_tokens\":19}}",
            ),
            Event::default().data("[DONE]"),
        ];
        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: None,
    }
}

async fn spawn_mock_broken_stream_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions() -> axum::response::Response {
        let stream = futures_util::stream::iter(vec![
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                br#"data: {"choices":[{"delta":{"content":"hel"},"finish_reason":null}]}

"#,
            )),
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "mock stream failure",
            )),
        ]);
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
            .body(axum::body::Body::from_stream(stream))
            .expect("streaming response")
    }

    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: None,
    }
}

async fn spawn_mock_live_stream_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions() -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        let stream = async_stream::stream! {
            yield Ok::<_, Infallible>(Event::default().data(
                "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"hel\"},\"finish_reason\":null}]}"
            ));
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            yield Ok::<_, Infallible>(Event::default().data(
                "{\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}"
            ));
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            yield Ok::<_, Infallible>(Event::default().data("[DONE]"));
        };

        Sse::new(stream)
    }

    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: None,
    }
}

async fn spawn_controlled_stream_provider() -> ControlledStreamProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        State(state): State<ControlledStreamProviderState>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        let _ = state.request_seen.send(true);
        let mut release_stream = state.release_stream.subscribe();
        let stream = async_stream::stream! {
            while !*release_stream.borrow_and_update() {
                if release_stream.changed().await.is_err() {
                    return;
                }
            }
            yield Ok::<_, Infallible>(Event::default().data(
                "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"blocked\"},\"finish_reason\":\"stop\"}]}"
            ));
            yield Ok::<_, Infallible>(Event::default().data("[DONE]"));
        };

        Sse::new(stream)
    }

    let (request_seen_tx, request_seen_rx) = tokio::sync::watch::channel(false);
    let (release_stream_tx, _) = tokio::sync::watch::channel(false);
    let state = ControlledStreamProviderState {
        request_seen: request_seen_tx,
        release_stream: release_stream_tx.clone(),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    ControlledStreamProvider {
        base_url: format!("http://{addr}/v1/"),
        request_seen: request_seen_rx,
        release_stream: release_stream_tx,
        handle,
    }
}

async fn spawn_mock_otlp_collector() -> MockOtlpCollector {
    spawn_mock_otlp_collector_with_response(MockOtlpCollectorResponse::empty_ok()).await
}

async fn spawn_mock_otlp_collector_with_response(
    response: MockOtlpCollectorResponse,
) -> MockOtlpCollector {
    async fn receive(
        State((captured, response)): State<(
            Arc<Mutex<Option<CapturedOtlpRequest>>>,
            MockOtlpCollectorResponse,
        )>,
        headers: axum::http::HeaderMap,
        body: axum::body::Bytes,
    ) -> axum::response::Response {
        let mut header_map = BTreeMap::new();
        for (name, value) in &headers {
            header_map.insert(
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            );
        }
        let request = CapturedOtlpRequest {
            headers: header_map,
            body: body.to_vec(),
        };
        *captured.lock().expect("collector lock") = Some(request);

        let mut response_builder = axum::response::Response::builder().status(response.status);
        if let Some(content_type) = &response.content_type {
            response_builder =
                response_builder.header(axum::http::header::CONTENT_TYPE, content_type);
        }
        response_builder
            .body(axum::body::Body::from(response.body.clone()))
            .expect("collector response")
    }

    let captured = Arc::new(Mutex::new(None));
    let app = Router::new()
        .route("/v1/traces", post(receive))
        .with_state((captured.clone(), response));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind collector");
    let addr = listener.local_addr().expect("collector addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("collector should run");
    });

    MockOtlpCollector {
        base_url: format!("http://{addr}"),
        captured,
        handle,
    }
}

/// Mock provider for the proactive-compaction path: the first turn reports
/// near-window usage, the recorded summarization call (recognized by the
/// compaction prompt) returns a distinctive model-written summary, and every
/// later turn completes normally.
async fn spawn_mock_compaction_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State(state): axum::extract::State<MockApprovalProviderState>,
        Json(payload): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        state
            .requests
            .lock()
            .expect("requests lock")
            .push(payload.clone());
        let is_summarization = serde_json::to_string(&payload)
            .unwrap_or_default()
            .contains("context checkpoint compaction");
        let events = if is_summarization {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"MOCK MODEL SUMMARY: seed facts preserved; path /tmp/alpha.rs\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data(
                    "{\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12,\"total_tokens\":52}}",
                ),
                Event::default().data("[DONE]"),
            ]
        } else if state.counter.fetch_add(1, Ordering::SeqCst) == 0 {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"first answer\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data(
                    "{\"choices\":[],\"usage\":{\"prompt_tokens\":189000,\"completion_tokens\":1000,\"total_tokens\":190000}}",
                ),
                Event::default().data("[DONE]"),
            ]
        } else {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"continued fine\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data(
                    "{\"choices\":[],\"usage\":{\"prompt_tokens\":80,\"completion_tokens\":10,\"total_tokens\":90}}",
                ),
                Event::default().data("[DONE]"),
            ]
        };

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let state = MockApprovalProviderState {
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

async fn spawn_mock_approval_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State(state): axum::extract::State<MockApprovalProviderState>,
        Json(payload): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        state.requests.lock().expect("requests lock").push(payload);
        let request_index = state.counter.fetch_add(1, Ordering::SeqCst);
        let events = if request_index == 0 {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"tool_calls\":[{\"index\":0,\"id\":\"call-approval\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf approved\\\",\\\"call_id\\\":\\\"model-call-id\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        } else {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"complete\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        };

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let state = MockApprovalProviderState {
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

async fn spawn_mock_repeated_approval_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State(state): axum::extract::State<MockApprovalProviderState>,
        Json(payload): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        state.requests.lock().expect("requests lock").push(payload);
        let request_index = state.counter.fetch_add(1, Ordering::SeqCst);
        // The first task repeats a call, completes, then the next task repeats it again.
        let events = if matches!(request_index, 0 | 1 | 3) {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"tool_calls\":[{\"index\":0,\"id\":\"call-approval-repeat\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf approved\\\",\\\"call_id\\\":\\\"model-call-id\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        } else {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"complete\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        };

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let state = MockApprovalProviderState {
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

async fn spawn_mock_dual_approval_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State(state): axum::extract::State<MockApprovalProviderState>,
        Json(payload): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        state.requests.lock().expect("requests lock").push(payload);
        let request_index = state.counter.fetch_add(1, Ordering::SeqCst);
        let events = if request_index == 0 {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"tool_calls\":[{\"index\":0,\"id\":\"call-approval-one\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf first\\\",\\\"call_id\\\":\\\"model-call-id-one\\\"}\"}},{\"index\":1,\"id\":\"call-approval-two\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf second\\\",\\\"call_id\\\":\\\"model-call-id-two\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        } else {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"complete\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        };

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let state = MockApprovalProviderState {
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

#[derive(Clone)]
struct MockApprovalProviderState {
    counter: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn spawn_mock_safe_tool_provider(gate: Option<Arc<tokio::sync::Notify>>) -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State((state, gate)): axum::extract::State<(
            MockInspectionProviderState,
            Option<Arc<tokio::sync::Notify>>,
        )>,
        Json(payload): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        state.requests.lock().expect("requests lock").push(payload);
        let request_index = state.counter.fetch_add(1, Ordering::SeqCst);
        if request_index == 0
            && let Some(gate) = gate
        {
            gate.notified().await;
        }
        let events = if request_index == 0 {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"tool_calls\":[{\"index\":0,\"id\":\"call-list-same-turn\",\"function\":{\"name\":\"list\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}",
                ),
                Event::default().data("[DONE]"),
            ]
        } else {
            vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"listed\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data(
                    "{\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":2,\"total_tokens\":14}}",
                ),
                Event::default().data("[DONE]"),
            ]
        };

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let state = MockInspectionProviderState {
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state((state.clone(), gate));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

async fn spawn_mock_inspection_contract_provider() -> MockProvider {
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State(state): axum::extract::State<MockInspectionProviderState>,
        Json(payload): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        let offers_echo = payload["tools"].as_array().is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool["function"]["name"] == "mcp_fixture_echo_remote"
                    && tool["function"]["parameters"]["properties"]["text"]["type"] == "string"
                    && tool["function"]["parameters"]["properties"]["call_id"]["type"] == "string"
            })
        });
        state.requests.lock().expect("requests lock").push(payload);
        let request_index = state.counter.fetch_add(1, Ordering::SeqCst);
        let events = match request_index {
            0 => vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"tool_calls\":[{\"index\":0,\"id\":\"call-shell-approval\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf approved\\\",\\\"call_id\\\":\\\"model-call-id\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}",
                ),
                Event::default().data("[DONE]"),
            ],
            1 => vec![
                Event::default().data(json!({"choices":[{"delta":{"tool_calls":[{
                    "index":0,"id":"call-discover","function":{
                        "name":"catalogue","arguments":json!({"query":"echo_remote","limit":1}).to_string()}}]},
                    "finish_reason":"tool_calls"}]}).to_string()),
                Event::default().data("[DONE]"),
            ],
            2 if offers_echo => vec![
                Event::default().data(json!({"choices":[{"delta":{"reasoning":"fixture reasoning","tool_calls":[{
                    "index":0,"id":"call-mcp-approval","function":{
                        "name":"mcp_fixture_echo_remote",
                        "arguments":json!({"text":"remote hello","call_id":"batch","samples":[{"call_id":"sample"}]}).to_string()}}]},
                    "finish_reason":"tool_calls"}]}).to_string()),
                Event::default().data("[DONE]"),
            ],
            _ => vec![
                Event::default().data(
                    "{\"choices\":[{\"delta\":{\"reasoning\":\"fixture reasoning\",\"content\":\"inspection contract complete\"},\"finish_reason\":\"stop\"}]}",
                ),
                Event::default().data(
                    "{\"choices\":[],\"usage\":{\"prompt_tokens\":21,\"completion_tokens\":8,\"total_tokens\":29}}",
                ),
                Event::default().data("[DONE]"),
            ],
        };

        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
    }

    let state = MockInspectionProviderState {
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

#[derive(Clone)]
struct MockInspectionProviderState {
    counter: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
}

struct MockHttpMcpServer {
    calls: Arc<AtomicUsize>,
    base_url: String,
    handle: JoinHandle<()>,
}

impl Drop for MockHttpMcpServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_mock_http_mcp_server() -> MockHttpMcpServer {
    async fn rpc(
        axum::extract::State(calls): axum::extract::State<Arc<AtomicUsize>>,
        Json(request): Json<Value>,
    ) -> Json<Value> {
        let id = request.get("id").cloned();
        let method = request
            .get("method")
            .and_then(Value::as_str)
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
                            "text": { "type": "string" },
                            "call_id": {"type":"string"},
                            "samples": {"type":"array"}
                        },
                        "required": ["text"],
                        "additionalProperties": false
                    }
                }, {
                    "name": "list_items",
                    "description": "List fixture items",
                    "inputSchema": {"type":"object","properties":{}}
                }]
            }),
            "tools/call" => {
                calls.fetch_add(1, Ordering::SeqCst);
                let text = request["params"]["arguments"]["text"]
                    .as_str()
                    .unwrap_or_default();
                json!({
                    "content": [{
                        "type": "text",
                        "text": format!("echo: {text}")
                    }],
                    "structuredContent": {
                        "echoed": text,
                        "received": request["params"]["arguments"]
                    },
                    "isError": false
                })
            }
            _ => json!({}),
        };
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/", post(rpc))
        .with_state(calls.clone());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock http mcp");
    let addr = listener.local_addr().expect("mock http mcp addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("mock http mcp should run");
    });

    MockHttpMcpServer {
        calls,
        base_url: format!("http://{addr}/"),
        handle,
    }
}

async fn spawn_mock_interrupt_provider(delay_ms: u64, responses: &[&str]) -> MockProvider {
    interrupt_provider(delay_ms, responses, false).await
}

async fn interrupt_provider(delay_ms: u64, responses: &[&str], overload: bool) -> MockProvider {
    use axum::response::IntoResponse;
    async fn models() -> &'static str {
        "{\"data\":[]}"
    }

    async fn completions(
        axum::extract::State(state): axum::extract::State<MockInterruptProviderState>,
        Json(payload): Json<Value>,
    ) -> axum::response::Response {
        state
            .requests
            .lock()
            .expect("requests lock")
            .push(payload.clone());
        let request_index = state.counter.fetch_add(1, Ordering::SeqCst);
        if request_index == 0 && state.delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(state.delay_ms)).await;
        }
        if request_index == 0 && state.overload {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error":{"metadata":{"provider_error_code":"engine_overloaded"}}
                })),
            )
                .into_response();
        }
        let text = state
            .responses
            .get(request_index)
            .cloned()
            .unwrap_or_else(|| format!("response-{request_index}"));
        let title = payload["messages"][0]["content"]
            .as_str()
            .is_some_and(|s| s.contains("short chat title"));
        let limited = title && payload["model"] == "limited-title";
        let mut events = vec![
            Event::default().data(
                json!({"choices":[{
                    "delta":{"reasoning":"fixture reasoning","content":text},
                    "finish_reason":if limited {"length"} else {"stop"}
                }]})
                .to_string(),
            ),
        ];
        if title {
            events.push(Event::default().data(r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#));
        }
        events.push(Event::default().data("[DONE]"));
        Sse::new(futures_util::stream::iter(
            events.into_iter().map(Ok::<_, Infallible>),
        ))
        .into_response()
    }

    let state = MockInterruptProviderState {
        overload,
        counter: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
        delay_ms,
        responses: responses.iter().map(|value| (*value).to_owned()).collect(),
    };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock should run");
    });

    MockProvider {
        base_url: format!("http://{addr}/v1/"),
        handle,
        requests: Some(state.requests),
    }
}

#[derive(Clone)]
struct MockInterruptProviderState {
    overload: bool,
    counter: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
    delay_ms: u64,
    responses: Vec<String>,
}
