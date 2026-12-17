#![forbid(unsafe_code)]

mod admin_credentials;
mod agent_tools;
mod billing;
mod chat_read;
mod chat_title;
mod desktop;
mod exports;
mod identity;
mod inspection_tools;
mod metadata_routes;
mod openapi;
mod operator_routes;
mod sandbox;
mod session_search_tool;
mod session_tools;
mod terminal;
mod tool_execution;
mod workspace_files;

use async_stream::stream;
use axum::extract::{FromRequest, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use bt_context::{SystemPromptBuilder, SystemPromptInput, summarize_messages};
#[cfg(test)]
use bt_core::Message;
use bt_core::{
    ApprovalRequest, BelltowerConfig, BranchRecord, ErrorClass, SessionId, SessionRecord,
    StartupTrace, ToolCallId, TurnId, config_dir, server_auth_token_path_for_url,
};
use bt_protocol::{
    ActivateBranchRequest, AnswerToolRequest, ApproveToolRequest, BranchMessagesPageResponse,
    BranchOperatorCommandsPageResponse, BranchOperatorCommandsResponse, BranchesResponse,
    CompactSessionRequest, CompactSessionResponse, ConnectionModelsResponse, ConnectionsResponse,
    ContextCompactionDto, CreateBranchRequest, CreateBranchResponse, CreateSessionRequest,
    CreateSessionResponse, ErrorEnvelope, ListSessionsResponse, McpInventoryResponse,
    McpServersResponse, McpToolsResponse, ModelBackendsResponse, ModelRecommendationsResponse,
    PROTOCOL_HEADER, PROTOCOL_VERSION, RawChunkDto, RawSseEnvelope, RecordedOperatorCommandDto,
    SendMessageOutcome, SendMessageRequest, SendMessageResponse, SequencedMessageDto,
    SessionBranchInspectionResponse, SessionEventsResponse, SessionExecutionResponse,
    SessionInspectionResponse, SessionLineageResponse, SessionMessagesResponse,
    SessionQueueClearResponse, SessionQueueResponse, SessionRawChunksResponse,
    SessionSearchResponse, SessionToolCallResponse, SessionTreeResponse, SessionTurnsResponse,
    SessionWorkflowResponse, SpawnSessionRequest, SpawnSessionResponse, StatusInspectionResponse,
    TurnRawChunksPageResponse, UpdateSessionBudgetRequest, UpdateSessionRequest,
    negotiate_protocol_version,
};
use bt_readiness::{inspect_connection_model_inventory, inspect_connection_models, inspect_status};
use bt_runtime::{BelltowerRuntime, TurnRunRequest, UserMessageAdmission};
use clap::Parser;
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use tracing::Instrument;
use url::Url;

use crate::exports::{push_otlp_export, session_export};
use crate::metadata_routes::{health, server_info};
use crate::operator_routes::{
    cancel_session, record_operator_command, run_shell_command, steer_session,
};
use crate::session_tools::try_build_ask_response;
use crate::tool_execution::{
    ServerTurnAdapters, build_tool_registry, execute_tool_call, format_shell_command_output,
    resolve_tool_after_approval, session_scope_span, tool_execution_error_result,
};

const DEFAULT_TRANSCRIPT_PAGE_LIMIT: usize = 200;
const MAX_TRANSCRIPT_PAGE_LIMIT: usize = 500;
const DEFAULT_SESSION_SEARCH_LIMIT: usize = 20;
const MAX_SESSION_SEARCH_LIMIT: usize = 100;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    database: Option<String>,
    /// Execute project tools in this existing Docker container at /workspace.
    #[arg(long)]
    workspace_container: Option<String>,
    /// Private host journal for direct messages. No execution routes or filesystem.
    #[arg(long, hide = true, requires_all = ["join_token_file", "database"], conflicts_with_all = ["workspace_container", "native_only", "desktop", "web", "manage_keys", "connection"])]
    messages_only: bool,
    /// Restrict all sessions and model discovery to this configured connection.
    #[arg(long)]
    connection: Option<String>,
    /// Use an operator-provisioned private UUID token for a shared deployment.
    #[arg(long)]
    join_token_file: Option<std::path::PathBuf>,
    /// Serve the collaborative workspace at /workspace.
    #[arg(long)]
    web: bool,
    /// Enable installation Settings with a separate administrator token on loopback.
    #[arg(long, requires = "web")]
    manage_keys: bool,
    /// Enable a distinct owner-only native journal on the signed-in Linux service.
    #[arg(long, requires_all = ["manage_keys","join_token_file"], conflicts_with = "workspace_container")]
    owner_folders: bool,
    #[arg(long, conflicts_with_all = ["desktop","web","join_token_file","workspace_container","database"])]
    native_only: bool,
    /// App-owned private server. The parent supplies the project directory and a lifetime pipe.
    #[arg(long, requires = "database", conflicts_with_all = ["host", "port", "workspace_container", "connection", "join_token_file", "web", "manage_keys"])]
    desktop: bool,
    #[arg(long, hide=true, value_parser=["status","login","logout","handoff","controller"])]
    desktop_account: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SessionSearchQuery {
    query: String,
    branch_id: Option<bt_core::BranchId>,
    limit: Option<usize>,
}

#[derive(Clone)]
struct AppState {
    routes: bt_providers::ProviderRoutes,
    runtime: Arc<BelltowerRuntime>,
    token: Arc<String>,
}

impl AppState {
    /// An installed host stays up while its owner changes provider preferences in setup.
    fn provider_settings(&self) -> Result<std::borrow::Cow<'_, BelltowerConfig>, ApiError> {
        let original = self.runtime.config();
        let service = std::env::var_os("BELLTOWER_SERVICE_CONFIG").is_some();
        let gateways: Vec<_> = self
            .runtime
            .connections()
            .into_iter()
            .filter(|c| c.account_only())
            .collect();
        if !service && gateways.is_empty() && !original.connections.iter().any(|c| c.account_only())
        {
            return Ok(std::borrow::Cow::Borrowed(original));
        }
        let mut config = original.clone();
        config.connections.retain(|c| !c.account_only());
        config.connections.extend(gateways);
        let latest = BelltowerConfig::load(None)?;
        if service {
            config.web = latest.web;
        }
        for connection in &mut config.connections {
            if let Some(current) = latest.connections.iter().find(|c| c.id == connection.id) {
                connection.default_model.clone_from(&current.default_model);
            }
        }
        if config
            .connections
            .iter()
            .any(|c| c.id == latest.defaults.default_connection)
        {
            config.defaults.default_connection = latest.defaults.default_connection;
        }
        Ok(std::borrow::Cow::Owned(config))
    }
}

struct ApiJson<T>(T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        let subject = identity::actor(request.headers());
        let Json(mut value) = Json::<serde_json::Value>::from_request(request, state)
            .await
            .map_err(|rejection| {
                ApiError(bt_core::BelltowerError::Protocol(format!(
                    "invalid JSON request body: {rejection}"
                )))
            })?;
        if let Some(subject) = subject {
            identity::attribute(&mut value, subject);
        }
        serde_json::from_value(value).map(Self).map_err(|error| {
            ApiError(bt_core::BelltowerError::Protocol(format!(
                "invalid JSON request body: {error}"
            )))
        })
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let account = bt_auth::account::Account::open()?;
    if let Some(ref action) = args.desktop_account {
        return identity::desktop(account, action).await;
    }
    let session = match account.require().await {
        Ok(session) => session,
        Err(error) if args.desktop => {
            eprintln!("{error}");
            std::process::exit(77)
        }
        Err(error) => return Err(error.into()),
    };
    let desktop = args.desktop;
    let result = tokio::select! {
        result = serve(args, &session) => {
            // The Mac shell handles a second copy separately from account expiry.
            if desktop
                && let Err(error) = &result
                && let Some(bt_core::BelltowerError::JournalInUse(_)) = error.downcast_ref()
            {
                std::process::exit(75);
            }
            return result;
        }
        result=account.watch(&session, Some(&identity::SUSPENDED))=>result,
    };
    if desktop {
        std::process::exit(77);
    }
    Ok(result?)
}

fn open_state(
    session: &bt_auth::account::Session,
    mut config: BelltowerConfig,
    follow_account: bool,
    database_path: String,
    workspace: bt_workspace::Workspace,
    token: Arc<String>,
) -> Result<AppState, Box<dyn std::error::Error>> {
    if workspace.model_only() {
        config.mcp.servers.clear();
    }
    if database_path != ":memory:" {
        let path = std::path::Path::new(&database_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        session.bind(
            std::path::Path::new(&format!("{database_path}.owner")),
            path.metadata().is_ok_and(|m| m.len() > 0),
        )?;
    }
    let runtime = Arc::new(
        BelltowerRuntime::open_with_workspace(config, database_path, workspace)?
            .with_account_models(follow_account)
            .with_replay_sizer_for_profile(bt_providers::reasoning_replay_sizer),
    );
    Ok(AppState {
        runtime,
        token,
        routes: Default::default(),
    })
}

fn start_agent_app(state: &AppState) -> Result<Router, Box<dyn std::error::Error>> {
    if state.runtime.workspace().model_only() {
        eprintln!(
            "Chat only · isolated tools are unavailable. Choose a private host folder to work directly with files."
        );
    }
    let recovered_agent_turns = agent_tools::recover_pending_agent_turns(state.clone())?;
    if recovered_agent_turns > 0 {
        tracing::info!(
            recovered_agent_turns,
            "resumed durable related-session wake messages"
        );
    }
    agent_tools::spawn_wake_pump(state.clone());
    billing::spawn_reconciliation(state.runtime.clone());
    Ok(build_app(state.clone(), model_catalog(state)))
}

async fn serve(
    args: Args,
    session: &bt_auth::account::Session,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut trace = StartupTrace::from_env("bt-server");
    trace.mark("server_process.start");
    trace.mark("config.load.start");
    let mut config = BelltowerConfig::load(None)?;
    trace.mark("config.load.done");
    if let Some(host) = args.host {
        config.server.host = host;
    }
    if let Some(port) = args.port {
        config.server.port = port;
    }
    if args.desktop {
        #[cfg(target_os = "macos")]
        bt_auth::KeychainStore::begin_desktop_session();
        config.server.host = "127.0.0.1".into();
        config.server.port = 0;
    }
    let follow_account = args.connection.is_none() && !args.messages_only;
    if let Some(id) = args.connection {
        config
            .connections
            .retain(|connection| connection.id.0 == id);
        if config.connections.is_empty() {
            return Err(format!("unknown workspace connection: {id}").into());
        }
        config.defaults.default_connection = bt_core::ConnectionId::new(id);
    }
    fs::create_dir_all(config_dir())?;
    let server_url = Url::parse(&format!(
        "http://{}:{}/",
        config.server.host, config.server.port
    ))?;
    let socket: SocketAddr = format!("{}:{}", config.server.host, config.server.port).parse()?;
    if !socket.ip().is_loopback() {
        return Err("Belltower listens on loopback. Use OpenSci to share a host.".into());
    }
    trace.mark("listener.bind.start");
    let listener = tokio::net::TcpListener::bind(socket).await?;
    trace.mark("listener.bind.done");
    trace.mark("runtime.open.start");
    let workspace = match &args.workspace_container {
        Some(name) => bt_workspace::Workspace::attach(name).await?,
        None if args.messages_only => bt_workspace::Workspace::ModelOnly,
        None if args.native_only => bt_workspace::Workspace::Local,
        None if !args.web && std::env::var("BELLTOWER_TRUSTED_NATIVE").as_deref() == Ok("1") => {
            bt_workspace::Workspace::Local
        }
        None => sandbox::open(args.desktop).await?,
    };
    let native_db = args.database.as_ref().map_or_else(
        || config_dir().join("native.sqlite").to_string(),
        |db| {
            if db == ":memory:" {
                db.clone()
            } else {
                format!("{db}.native")
            }
        },
    );
    let model_db = args.database.as_ref().map(|db| format!("{db}.model-only"));
    let owner_folders = args.owner_folders
        || (!args.web && args.join_token_file.is_none() && args.workspace_container.is_none());
    let database_path = args
        .database
        .map(|db| {
            if args.desktop && workspace.model_only() {
                return format!("{db}.model-only");
            }
            db
        })
        .unwrap_or_else(|| {
            if args.native_only {
                return native_db.clone();
            }
            if workspace.model_only() {
                return config_dir().join("model-only.sqlite").to_string();
            }
            let name = workspace.container_id().map_or_else(
                || "belltower.sqlite".into(),
                |id| format!("workspace-{id}.sqlite"),
            );
            config_dir().join(name).to_string()
        });
    let token = Arc::new(uuid::Uuid::new_v4().to_string());
    let state = open_state(
        session,
        config.clone(),
        follow_account,
        database_path,
        workspace,
        token.clone(),
    )?;
    trace.mark("runtime.open.done");
    if let Some(path) = args.join_token_file {
        let token = uuid::Uuid::parse_str(fs::read_to_string(path)?.trim())
            .map_err(|_| "gateway token file must contain a UUID")?;
        identity::register_gateway(token.to_string());
    }
    let endpoint_auth_token_path = server_auth_token_path_for_url(&server_url)?;
    if !args.desktop && !args.messages_only {
        trace.mark("auth_token.write.start");
        write_auth_token(endpoint_auth_token_path.as_std_path(), &token)?;
        if !args.native_only
            && state.runtime.workspace().container_id().is_none()
            && config.server.auth_token_path != endpoint_auth_token_path
        {
            write_auth_token(&config.server.auth_token_path, &token)?;
        }
        trace.mark("auth_token.write.done");
    }
    trace.mark("server.ready");
    if args.messages_only {
        let app = message_routes()
            .route("/health", get(health))
            .route("/sessions", post(create_session))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                require_bearer_token,
            ))
            .with_state(state);
        axum::serve(listener, app.layer(middleware::from_fn(identity::verified))).await?;
        return Ok(());
    }
    let mut app = start_agent_app(&state)?;
    let mut secondary = Vec::new();
    if owner_folders && !matches!(state.runtime.workspace(), bt_workspace::Workspace::Local) {
        let native = open_state(
            session,
            config.clone(),
            follow_account,
            native_db,
            bt_workspace::Workspace::Local,
            token.clone(),
        )?;
        let routes = start_agent_app(&native)?;
        app = app.nest("/native", routes.clone());
        if args.desktop {
            secondary.push((native, routes));
        }
    }
    if args.desktop {
        if !state.runtime.workspace().model_only()
            && let Some(db) = model_db
            && std::path::Path::new(&db).is_file()
        {
            let history = open_state(
                session,
                config,
                follow_account,
                db,
                bt_workspace::Workspace::ModelOnly,
                token,
            )?;
            let routes = start_agent_app(&history)?;
            secondary.push((history, routes));
        }
        return desktop::serve(listener, app, state, secondary).await;
    }
    if args.web {
        eprintln!("Private controller ready. Open this host through OpenSci.");
        if args.manage_keys {
            let token = uuid::Uuid::new_v4().to_string();
            let path = endpoint_auth_token_path.with_extension("admin-token");
            write_auth_token(path.as_std_path(), &token)?;
            eprintln!("Settings administrator token file: {path}");
            app = app.merge(admin_credentials::router(
                token,
                listener.local_addr()?.port(),
            ));
        }
        let (viewer_assets, viewer_upload) = bt_recorder::hosted_viewer();
        let viewer = viewer_assets.merge(viewer_upload.layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer_token,
        )));
        app = app
            .route(
                "/viewer",
                get(|| async { axum::response::Redirect::permanent("/viewer/") }),
            )
            .nest("/viewer/", viewer);
    }
    axum::serve(listener, app.layer(middleware::from_fn(identity::verified))).await?;
    Ok(())
}

type ModelCatalog = Arc<
    std::collections::HashMap<
        bt_core::ConnectionId,
        tokio::sync::Mutex<Option<(std::time::Instant, bt_core::ConnectionModelInventory)>>,
    >,
>;

fn model_catalog(state: &AppState) -> ModelCatalog {
    Arc::new(
        state
            .runtime
            .connections()
            .into_iter()
            .map(|connection| (connection.id, tokio::sync::Mutex::new(None)))
            .collect(),
    )
}

fn message_routes() -> Router<AppState> {
    Router::new()
        .route("/sessions/{session_id}/location", get(session_location))
        .route("/sessions/{session_id}/images/{hash}", get(session_image))
        .route("/sessions/{session_id}/chat", post(post_chat))
        .route("/sessions/{session_id}/chat/search", get(chat_read::search))
        .route(
            "/sessions/{session_id}/chat/history",
            get(chat_read::history),
        )
        .route("/sessions/{session_id}/chat/window", get(chat_read::window))
        .route(
            "/sessions/{session_id}/chat/events/{event_id}",
            get(chat_read::source),
        )
        .route(
            "/sessions/{session_id}/task.bttrace",
            get(exports::task_archive),
        )
        .route(
            "/sessions/{session_id}/events/stream",
            get(stream_session_events),
        )
}

fn build_app(state: AppState, catalogs: ModelCatalog) -> Router {
    let protected = message_routes()
        .route(
            "/sessions/{session_id}/subagents/stream",
            get(stream_subagents),
        )
        .route("/connections", get(connections))
        .route("/chats", get(list_chats))
        .route("/projects", get(workspace_files::projects))
        .route(
            "/storage",
            get(workspace_files::storage).post(workspace_files::update_storage),
        )
        .route("/sessions", post(create_session).get(list_sessions))
        .route(
            "/sessions/{session_id}",
            get(get_session).post(update_session),
        )
        .route(
            "/sessions/{session_id}/approvals",
            get(task_pending_approvals),
        )
        .route("/sessions/{session_id}/name", post(rename_session))
        .route("/sessions/{session_id}/files", get(session_files))
        .route(
            "/sessions/{session_id}/directory",
            get(workspace_files::directory),
        )
        .route(
            "/sessions/{session_id}/file",
            get(workspace_files::preview)
                .post(workspace_files::upload)
                .layer(axum::extract::DefaultBodyLimit::max(
                    bt_workspace::FILE_LIMIT,
                )),
        )
        .route("/sessions/{session_id}/budget", post(update_session_budget))
        .route("/sessions/{session_id}/usage", get(session_usage))
        .route("/sessions/{session_id}/task-usage", get(task_usage))
        .route("/sessions/{session_id}/message", post(send_message))
        .route("/sessions/{session_id}/spawn", post(spawn_session))
        .route(
            "/sessions/{session_id}/approval-mode",
            get(chat_approval_mode).post(set_chat_approval_mode),
        )
        .route("/sessions/{session_id}/approve", post(approve_tool))
        .route("/sessions/{session_id}/answer", post(answer_tool))
        .route(
            "/sessions/{session_id}/branches",
            get(session_branches).post(create_branch),
        )
        .route("/sessions/{session_id}/compact", post(compact_session))
        .route(
            "/sessions/{session_id}/branches/inspect",
            get(session_branch_inspection),
        )
        .route(
            "/sessions/{session_id}/branches/{branch_id}/activate",
            post(activate_branch),
        )
        .route(
            "/sessions/{session_id}/branches/{branch_id}/messages",
            get(branch_messages),
        )
        .route(
            "/sessions/{session_id}/branches/{branch_id}/messages/page",
            get(branch_messages_page),
        )
        .route(
            "/sessions/{session_id}/branches/{branch_id}/commands",
            get(branch_operator_commands),
        )
        .route(
            "/sessions/{session_id}/branches/{branch_id}/commands/page",
            get(branch_operator_commands_page),
        )
        .route("/sessions/{session_id}/raw_chunks", get(session_raw_chunks))
        .route(
            "/sessions/{session_id}/branches/{branch_id}/turns/{turn_id}/raw_chunks/page",
            get(turn_raw_chunks_page),
        )
        .route(
            "/sessions/{session_id}/export/{format}",
            get(session_export),
        )
        .route(
            "/sessions/{session_id}/export/otlp/push",
            post(push_otlp_export),
        )
        .route("/sessions/{session_id}/events", get(session_events))
        .route("/sessions/{session_id}/turns", get(session_turns))
        .route(
            "/sessions/{session_id}/reasoning",
            get(chat_reasoning).post(set_chat_reasoning),
        )
        .route("/sessions/{session_id}/execution", get(session_execution))
        .route("/sessions/{session_id}/queue", get(session_queue))
        .route(
            "/sessions/{session_id}/queue/{event_id}/dispatch",
            post(dispatch_queued_message),
        )
        .route(
            "/sessions/{session_id}/queue/clear",
            post(clear_session_queue),
        )
        .route(
            "/sessions/{session_id}/tool-calls/{call_id}",
            get(session_tool_call),
        )
        .route("/sessions/{session_id}/search", get(session_search))
        .route("/sessions/{session_id}/lineage", get(session_lineage))
        .route("/sessions/{session_id}/workflow", get(session_workflow))
        .route("/sessions/{session_id}/tree", get(session_tree))
        .route("/sessions/{session_id}/messages", get(session_messages))
        .route("/sessions/{session_id}/cancel", post(cancel_session))
        .merge(terminal::routes())
        .route("/sessions/{session_id}/steer", post(steer_session))
        .route(
            "/sessions/{session_id}/commands",
            post(record_operator_command),
        )
        .route(
            "/sessions/{session_id}/commands/shell",
            post(run_shell_command),
        )
        .route("/server/info", get(server_info))
        .route("/status/inspect", get(status_inspection))
        .route("/mcp", get(mcp_inventory))
        .route("/mcp/servers", get(mcp_servers))
        .route("/mcp/tools", get(mcp_tools))
        .route("/mcp/reload", post(reload_mcp))
        .route("/models/backends", get(model_backends))
        .route("/models/connections", get(connection_models))
        .route(
            "/models/connections/{connection_id}",
            get(connection_model_inventory),
        )
        .route("/models/recommendations", get(model_recommendations))
        .route(
            "/models/connections/{connection_id}/endpoints",
            get(model_endpoints),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer_token,
        ));

    Router::new()
        .route("/health", get(health))
        .merge(protected)
        .layer(axum::Extension(catalogs))
        .with_state(state)
}

#[cfg(unix)]
fn write_auth_token(path: impl AsRef<std::path::Path>, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("auth-token");
    let temporary = parent.join(format!(".{filename}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(not(unix))]
fn write_auth_token(path: impl AsRef<std::path::Path>, token: &str) -> std::io::Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, token)
}

fn not_found_error(resource: &str) -> bt_core::BelltowerError {
    bt_core::BelltowerError::NotFound(format!("{resource} not found"))
}

fn require_session(state: &AppState, session_id: SessionId) -> Result<SessionRecord, ApiError> {
    state
        .runtime
        .load_session(session_id)?
        .ok_or_else(|| not_found_error("session").into())
}

fn require_branch(
    state: &AppState,
    session_id: SessionId,
    branch_id: bt_core::BranchId,
    label: &str,
) -> Result<BranchRecord, ApiError> {
    state
        .runtime
        .load_branch(session_id, branch_id)?
        .ok_or_else(|| not_found_error(label).into())
}

async fn create_session(
    State(state): State<AppState>,
    desktop: Option<axum::Extension<camino::Utf8PathBuf>>,
    ApiJson(request): ApiJson<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, ApiError> {
    let approval_mode = parse_approval_mode(request.approval_mode.as_deref())?;
    let workspace = state.runtime.workspace();
    let project_root = if request.project_root.is_empty() {
        workspace
            .create_chat_folder(desktop.map(|base| base.0))
            .await
    } else {
        workspace
            .resolve_project(camino::Utf8Path::new(&request.project_root))
            .await
    }
    .map_err(|error| {
        bt_core::BelltowerError::Protocol(format!("Cannot open project directory: {error}"))
    })?;
    let model =
        if request.model_id.is_none() && std::env::var_os("BELLTOWER_SERVICE_CONFIG").is_some() {
            state
                .provider_settings()?
                .connections
                .iter()
                .find(|c| c.id == request.connection_id)
                .map(|c| c.default_model.clone())
        } else {
            request.model_id
        };
    let (session, branch) = state.runtime.create_session_configured(
        project_root,
        request.connection_id,
        model,
        request.tool_mode.unwrap_or_default(),
        request.display_name,
        request.objective,
        request.execution,
        request.budget,
    )?;
    if approval_mode == ApprovalMode::Auto {
        apply_auto_approval_mode(&state, &session, branch.branch_id)?;
    }
    Ok(Json(CreateSessionResponse { session, branch }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApprovalMode {
    Prompt,
    Auto,
}

pub(crate) fn parse_approval_mode(raw: Option<&str>) -> Result<ApprovalMode, ApiError> {
    match raw.unwrap_or("prompt") {
        "prompt" => Ok(ApprovalMode::Prompt),
        "auto" => Ok(ApprovalMode::Auto),
        value => Err(ApiError(bt_core::BelltowerError::Protocol(format!(
            "unsupported approval_mode `{value}`; expected `prompt` or `auto`"
        )))),
    }
}

/// Enables auto-approval for a session and records the policy change as a
/// durable operator command so the event log explains every policy-approved
/// tool call that follows.
pub(crate) fn apply_auto_approval_mode(
    state: &AppState,
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
) -> Result<(), ApiError> {
    state
        .runtime
        .set_session_approval_auto(session.session_id, true);
    state.runtime.record_operator_command(
        session.session_id,
        branch_id,
        "approval_mode".to_owned(),
        "approval_mode auto".to_owned(),
        "Session approvals now resolve automatically as recorded policy decisions.".to_owned(),
        true,
    )?;
    Ok(())
}

async fn update_session(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<UpdateSessionRequest>,
) -> Result<Response, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, request.branch_id, "branch")?;
    if let Some(disclosure) = &request.picker_retention {
        let connection = request
            .connection_id
            .as_ref()
            .and_then(|id| state.runtime.connection(id))
            .filter(|connection| connection.provider == "openrouter");
        let model = request
            .model_id
            .as_deref()
            .filter(|id| !id.trim().is_empty());
        let (Some(connection), Some(model), false) =
            (connection, model, request.reset_model_to_default)
        else {
            return Err(bt_core::BelltowerError::Protocol(
                "picker retention requires an explicit OpenRouter connection and model selection"
                    .into(),
            )
            .into());
        };
        match (request.provider_endpoint.as_deref(), disclosure) {
            (Some(tag), bt_core::PickerRetention::Catalog(policy)) => {
                if !state
                    .runtime
                    .endpoint_cache()
                    .issued_policy(&connection.id, model, tag, policy)
                {
                    let error = bt_core::BelltowerError::Protocol(
                        "The displayed retention policy changed or expired. Refresh provider routes and select again.".into()
                    );
                    return Ok(
                        (StatusCode::CONFLICT, Json(ErrorEnvelope::from_core(&error)))
                            .into_response(),
                    );
                }
            }
            (
                Some(_),
                bt_core::PickerRetention::Uncatalogued(bt_core::PickerRetentionStatus::Unknown {}),
            )
            | (
                None,
                bt_core::PickerRetention::Uncatalogued(
                    bt_core::PickerRetentionStatus::DependsOnRoute {},
                ),
            ) => {}
            _ => {
                return Err(bt_core::BelltowerError::Protocol(
                    "picker retention does not correspond to the selected route".into(),
                )
                .into());
            }
        }
    }
    let session = state.runtime.update_session_settings(
        session_id,
        request.branch_id,
        request.connection_id,
        if request.reset_model_to_default {
            Some(None)
        } else {
            request.model_id.map(Some)
        },
        request.tool_mode,
        bt_core::SessionRouteSelection {
            provider_endpoint: request.provider_endpoint,
            picker_retention: request.picker_retention,
        },
    )?;
    let branch = require_branch(&state, session_id, request.branch_id, "branch")?;
    Ok(Json(CreateSessionResponse { session, branch }).into_response())
}

async fn rename_session(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    ApiJson(request): ApiJson<bt_protocol::RenameSessionRequest>,
) -> Result<StatusCode, ApiError> {
    require_branch(&state, id, request.branch_id, "branch")?;
    state
        .runtime
        .rename_session(id, request.branch_id, request.display_name.trim())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn session_files(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
) -> Result<Json<bt_protocol::ProjectFilesResponse>, ApiError> {
    let session = require_session(&state, id)?;
    let (files, limited) = state
        .runtime
        .workspace()
        .project_files(&session.project_root)
        .await?;
    Ok(Json(bt_protocol::ProjectFilesResponse { files, limited }))
}

async fn chat_reasoning(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
) -> Result<Json<bt_protocol::ChatReasoningResponse>, ApiError> {
    let session = require_session(&state, id)?;
    let pin = state.runtime.session_execution_config(id)?.reasoning_effort;
    let effort = state
        .runtime
        .execution_for_settings(&session)?
        .reasoning_effort;
    Ok(Json(bt_protocol::ChatReasoningResponse {
        effort,
        pinned: pin.is_some(),
        revision: session.settings_revision_id,
    }))
}

async fn set_chat_reasoning(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    ApiJson(change): ApiJson<bt_protocol::UpdateReasoningRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let session = require_session(&state, id)?;
    require_branch(&state, id, change.branch_id, "branch")?;
    let session = state.runtime.set_reasoning_effort(
        &session,
        change.branch_id,
        change.settings_revision_id,
        change.effort,
    )?;
    Ok(Json(serde_json::json!({"session":session})))
}

async fn update_session_budget(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<UpdateSessionBudgetRequest>,
) -> Result<Json<SessionInspectionResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, request.branch_id, "branch")?;
    state
        .runtime
        .configure_session_budget(session_id, request.branch_id, request.budget)?;
    let inspection = state
        .runtime
        .inspect_session(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionInspectionResponse { inspection }))
}

async fn spawn_session(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<SpawnSessionRequest>,
) -> Result<Json<SpawnSessionResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(
        &state,
        session_id,
        request.parent_branch_id,
        "parent branch",
    )?;
    let parent_branch_id = request.parent_branch_id;
    let dispatch = request.dispatch.unwrap_or(true);
    let (child_session, child_branch, _) = state.runtime.spawn_child_session_configured(
        session_id,
        parent_branch_id,
        request.parent_turn_id,
        request.objective,
        bt_runtime::ChildSessionOptions {
            display_name: request.display_name,
            connection_id: request.connection_id,
            model_id: request.model_id,
            dispatch,
            execution: request.execution,
            budget: request.budget,
            max_descendants: request.max_descendants,
        },
        bt_runtime::SpawnActor::Operator {
            participant: request.participant,
        },
    )?;
    if dispatch
        && let Some(admitted) = state
            .runtime
            .claim_next_related_session_message(child_session.session_id)?
    {
        detach_session_turn(
            &state,
            child_session.clone(),
            child_branch.clone(),
            admitted,
        );
    }
    Ok(Json(SpawnSessionResponse {
        parent_session_id: session_id,
        parent_branch_id,
        parent_turn_id: child_session.parent_turn_id,
        child_session,
        child_branch,
    }))
}

async fn session_location(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
) -> Result<Json<bt_core::SessionLocation>, ApiError> {
    Ok(Json(
        state
            .runtime
            .session_location(require_session(&state, id)?)?,
    ))
}

async fn task_pending_approvals(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
) -> Result<Json<Vec<bt_core::EventEnvelope>>, ApiError> {
    require_session(&state, id)?;
    Ok(Json(state.runtime.task_pending_approvals(id)?))
}

async fn get_session(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionInspectionResponse>, ApiError> {
    let inspection = state
        .runtime
        .inspect_session(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionInspectionResponse { inspection }))
}

#[derive(Deserialize)]
struct ChatListQuery {
    activity_for: Option<bt_core::ParticipantName>,
}

async fn list_chats(
    State(state): State<AppState>,
    secondary: Option<axum::Extension<desktop::Journals>>,
    Query(query): Query<ChatListQuery>,
) -> Result<Json<ListSessionsResponse>, ApiError> {
    let mut sessions = state.runtime.list_chats()?;
    let mut activity = query
        .activity_for
        .as_ref()
        .map(|p| state.runtime.chat_activity(p))
        .transpose()?;
    if let Some(others) = secondary {
        for (other, _) in others.0.0.iter() {
            sessions.extend(other.runtime.list_chats()?);
            if let (Some(map), Some(p)) = (&mut activity, &query.activity_for) {
                let more = other.runtime.chat_activity(p)?;
                map.incoming.extend(more.incoming);
                map.empty.extend(more.empty);
            }
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    }
    let (incoming, empty) = activity
        .map(|a| (Some(a.incoming), a.empty))
        .unwrap_or_default();
    Ok(Json(ListSessionsResponse {
        sessions,
        incoming,
        empty,
    }))
}

async fn list_sessions(
    State(state): State<AppState>,
) -> Result<Json<ListSessionsResponse>, ApiError> {
    let sessions = state.runtime.list_sessions()?;
    Ok(Json(ListSessionsResponse {
        sessions,
        incoming: None,
        empty: vec![],
    }))
}

async fn session_image(
    State(state): State<AppState>,
    Path((session, hash)): Path<(SessionId, bt_core::PortableHash)>,
) -> Result<impl IntoResponse, ApiError> {
    require_session(&state, session)?;
    let bytes = state.runtime.image_bytes(session, &hash)?;
    let mime =
        bt_core::ImageInput::media_type_for(&bytes).ok_or_else(|| not_found_error("image"))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, mime),
            (axum::http::header::CACHE_CONTROL, "private, no-store"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    ))
}

async fn post_chat(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<bt_protocol::PostChatRequest>,
) -> Result<Json<bt_protocol::PostChatResponse>, ApiError> {
    require_branch(&state, session_id, request.branch_id, "branch")?;
    let event_id = state.runtime.post_chat_with_images(
        session_id,
        request.branch_id,
        request.message_id,
        request.participant,
        request.text,
        request.images,
    )?;
    Ok(Json(bt_protocol::PostChatResponse { event_id }))
}

async fn send_message(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    Query(options): Query<chat_title::MessageOptions>,
    ApiJson(request): ApiJson<SendMessageRequest>,
) -> Result<Response, ApiError> {
    if request.message.role != bt_core::Role::User {
        return Err(bt_core::BelltowerError::Protocol(
            "submitted messages must have user role".into(),
        )
        .into());
    }
    let session = require_session(&state, session_id)?;
    let branch = require_branch(&state, session_id, request.branch_id, "branch")?;
    let opening = options.opening(&request.message);
    let outcome = match state
        .runtime
        .admit_user_message(&session, &branch, request.message)?
    {
        UserMessageAdmission::Started(started) => {
            let revision = started.settings_revision_id();
            detach_session_turn(&state, session.clone(), branch.clone(), started);
            if let Some((id, text)) = opening {
                chat_title::suggest(state.clone(), session, revision, id, text);
            }
            SendMessageOutcome::Dispatched
        }
        UserMessageAdmission::AlreadyDispatched => SendMessageOutcome::Dispatched,
        UserMessageAdmission::Dropped => {
            return Ok(error_response(
                StatusCode::GONE,
                ErrorEnvelope::new(
                    ErrorClass::Protocol,
                    "message_dropped",
                    "This queued message was dropped. Send it again as a new message.",
                    false,
                ),
            ));
        }
        UserMessageAdmission::Queued { position } => SendMessageOutcome::Queued { position },
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(SendMessageResponse {
            session_id,
            branch_id: branch.branch_id,
            outcome,
        }),
    )
        .into_response())
}

async fn create_branch(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<CreateBranchRequest>,
) -> Result<Json<CreateBranchResponse>, ApiError> {
    let session = require_session(&state, session_id)?;
    let source_branch =
        require_branch(&state, session_id, request.from_branch_id, "source branch")?;

    let summary = if request.carry_summary && request.from_event_id.is_none() {
        summarize_branch_local_messages(&state, session_id, source_branch.branch_id)?
    } else {
        None
    };

    let branch = state.runtime.create_branch(
        session_id,
        source_branch.branch_id,
        request.from_event_id,
        request.activate,
        summary.as_ref().map(|summary| summary.summary.clone()),
    )?;

    if let Some(summary) = summary {
        state.runtime.record_branch_summary(
            session.session_id,
            branch.branch_id,
            summary.summary,
            summary.files_read,
            summary.files_modified,
        )?;
    }

    if request.activate {
        state
            .runtime
            .activate_branch(session_id, branch.branch_id)?;
    }

    Ok(Json(CreateBranchResponse { branch }))
}

async fn compact_session(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<CompactSessionRequest>,
) -> Result<Json<CompactSessionResponse>, ApiError> {
    let session = require_session(&state, session_id)?;
    let branch = require_branch(&state, session_id, request.branch_id, "branch")?;
    let execution = state.runtime.session_execution_config(session_id)?;
    let tools = if execution.tools_enabled {
        build_tool_registry(&state, &session, branch.branch_id).await?
    } else {
        Default::default()
    };
    let instructions = if execution.load_instructions {
        state
            .runtime
            .resolve_instructions(Some(&session.project_root))
            .await?
    } else {
        Vec::new()
    };
    let tool_specs = tools.specs();
    let system_prompt = Some(
        build_session_system_prompt(
            &state,
            &session,
            branch.branch_id,
            &tool_specs,
            &instructions,
        )
        .await?,
    );
    let prepared =
        state
            .runtime
            .compact_branch_context(&session, &branch, system_prompt, tool_specs, None)?;

    Ok(Json(CompactSessionResponse {
        session_id,
        branch_id: branch.branch_id,
        model_id: prepared.model_id,
        compaction: prepared.compaction.map(compaction_dto),
    }))
}

async fn chat_approval_mode(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
) -> Result<Json<bool>, ApiError> {
    require_session(&state, id)?;
    Ok(Json(state.runtime.session_approval_is_auto(id)))
}

async fn set_chat_approval_mode(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    ApiJson(request): ApiJson<bt_protocol::ChatApprovalModeRequest>,
) -> Result<Json<bool>, ApiError> {
    require_branch(&state, id, request.branch_id, "branch")?;
    state.runtime.set_chat_approval_auto(
        id,
        request.branch_id,
        &request.participant,
        request.automatic,
    )?;
    Ok(Json(request.automatic))
}

async fn approve_tool(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<ApproveToolRequest>,
) -> Result<StatusCode, ApiError> {
    let session = require_session(&state, session_id)?;
    let call_id = request.call_id.clone();
    let tool_name = request.tool_name.clone();
    let decision = request.decision.clone();
    let resumable = state
        .runtime
        .resumable_approval_call(session.session_id, call_id.clone(), &tool_name)?
        .filter(|pending| pending.requested_seq_id == request.request_seq)
        .ok_or_else(|| not_found_error("pending approval"))?;
    let branch = resumable.branch.clone();

    let session_span = session_scope_span(&session, branch.branch_id);
    async move {
        let approval_request = if let Some(snapshot) = &resumable.approval_request_snapshot {
            ApprovalRequest::from_snapshot_with_arguments(
                snapshot,
                resumable.tool_call.arguments.clone(),
            )
        } else {
            let tools = build_tool_registry(&state, &resumable.session, branch.branch_id).await?;
            let tool = tools.get(&tool_name).ok_or_else(|| {
                bt_core::BelltowerError::Unsupported(format!("unknown tool `{tool_name}`"))
            })?;
            let tool_spec = tool.spec();
            ApprovalRequest {
                session_id: session.session_id,
                call_id: call_id.clone(),
                tool_name: tool_name.clone(),
                arguments: resumable.tool_call.arguments.clone(),
                requirement: tool.approval_requirement(&resumable.tool_call.arguments),
                tool_metadata: tool_spec.metadata,
                requested_at: time::OffsetDateTime::now_utc(),
            }
        };
        let resumed = match state.runtime.resume_approval(
            &resumable,
            &approval_request,
            request.decision,
            request.automatic_for_chat,
        ) {
            Ok(turn) => turn,
            Err(error) => {
                // Another client can win after this handler read the prompt.
                if !state
                    .runtime
                    .task_pending_approvals(session_id)?
                    .iter()
                    .any(|e| {
                        e.session_id == session_id && e.seq_id == Some(resumable.requested_seq_id)
                    })
                {
                    return Err(ApiError(not_found_error("pending approval")));
                }
                return Err(error.into());
            }
        };
        let turn_session = state
            .runtime
            .session_for_settings_revision(&resumable.session, resumed.settings_revision_id())?;
        let connection = state
            .runtime
            .connection(&turn_session.connection_id)
            .ok_or_else(|| {
                bt_core::BelltowerError::Config(format!(
                    "connection `{}` is not configured",
                    turn_session.connection_id
                ))
            })?;
        let model_id = turn_session
            .model_id
            .clone()
            .unwrap_or_else(|| connection.default_model.clone());
        let resumed_turn_span = session_scope_span(&turn_session, branch.branch_id);
        let work_state = state.clone();
        detach_turn_work(
            &state,
            turn_session.session_id,
            branch.branch_id,
            resumed.turn_id(),
            run_resumed_approval_turn(
                work_state,
                turn_session,
                branch,
                connection,
                model_id,
                resumed,
                resumable,
                decision,
            )
            .instrument(resumed_turn_span),
        );

        Ok(StatusCode::ACCEPTED)
    }
    .instrument(session_span)
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_resumed_approval_turn(
    state: AppState,
    turn_session: SessionRecord,
    branch: BranchRecord,
    connection: bt_core::ConnectionDescriptor,
    model_id: String,
    resumed: bt_runtime::AdmittedTurn,
    resumable: bt_runtime::ResumableToolCall,
    decision: bt_core::ApprovalDecision,
) -> Result<(), ApiError> {
    let cancellation_guard = state.runtime.begin_active_turn_cancellation(
        turn_session.session_id,
        branch.branch_id,
        resumed.turn_id(),
    )?;
    let cancellation = cancellation_guard.signal();
    let started = Instant::now();
    let tool_result =
        if cancellation.is_cancelled() || state.runtime.is_cancelled(turn_session.session_id)? {
            bt_tools::cancelled_tool_result(
                &resumable.tool_call.tool_name,
                bt_core::ToolCallId::new(resumable.tool_call.call_id.clone()),
            )
        } else {
            match resolve_tool_after_approval(
                &state,
                &turn_session,
                branch.branch_id,
                Some(resumed.turn_id()),
                &resumable,
                decision,
            )
            .await
            {
                Ok(tool_result) => tool_result,
                Err(error) => {
                    let latency_ms = started.elapsed().as_millis() as u64;
                    let finish = state.runtime.record_resumed_tool_failure(
                        &turn_session,
                        &branch,
                        &connection,
                        &model_id,
                        resumed.turn_id(),
                        &resumable.tool_call,
                        &error.0,
                        latency_ms,
                    )?;
                    if finish.cancelled {
                        state.runtime.record_related_turn_outcome(
                            turn_session.session_id,
                            branch.branch_id,
                            resumed.turn_id(),
                            bt_runtime::TurnRunStopReason::Cancelled,
                        )?;
                        state
                            .runtime
                            .consume_post_turn_controls(&turn_session, &branch)?;
                        return Ok(());
                    }
                    return Err(error);
                }
            }
        };
    let tool_result_message = bt_core::Message::from_part(
        bt_core::Role::Tool,
        bt_core::MessagePart::ToolResult {
            result: tool_result.clone(),
        },
    );
    if let Err(persistence_error) = state.runtime.record_tool_terminal_transition(
        turn_session.session_id,
        branch.branch_id,
        resumed.turn_id(),
        tool_result.clone(),
        tool_result_message,
    ) {
        let latency_ms = started.elapsed().as_millis() as u64;
        let finish = state.runtime.record_turn_failure_transition_with_outcome(
            turn_session.session_id,
            branch.branch_id,
            &connection.provider,
            &model_id,
            resumed.turn_id(),
            vec![tool_result],
            &persistence_error,
            latency_ms,
        )?;
        if finish.cancelled {
            state.runtime.record_related_turn_outcome(
                turn_session.session_id,
                branch.branch_id,
                resumed.turn_id(),
                bt_runtime::TurnRunStopReason::Cancelled,
            )?;
            state
                .runtime
                .consume_post_turn_controls(&turn_session, &branch)?;
            return Ok(());
        }
        return Err(ApiError(persistence_error));
    }
    if cancellation.is_cancelled() || state.runtime.is_cancelled(turn_session.session_id)? {
        state
            .runtime
            .record_active_turn_finished_with_cancel_precedence(
                turn_session.session_id,
                branch.branch_id,
                resumed.turn_id(),
                connection.provider.clone(),
                model_id.clone(),
                "cancelled".to_owned(),
                Some("Cancelled".to_owned()),
                started.elapsed().as_millis() as u64,
            )?;
        state.runtime.record_related_turn_outcome(
            turn_session.session_id,
            branch.branch_id,
            resumed.turn_id(),
            bt_runtime::TurnRunStopReason::Cancelled,
        )?;
        state
            .runtime
            .consume_post_turn_controls(&turn_session, &branch)?;
        return Ok(());
    }
    if state
        .runtime
        .has_pending_approvals_on_branch(turn_session.session_id, branch.branch_id)?
    {
        let latency_ms = started.elapsed().as_millis() as u64;
        state.runtime.record_active_turn_finished(
            turn_session.session_id,
            branch.branch_id,
            resumed.turn_id(),
            connection.provider.clone(),
            model_id.clone(),
            "awaiting_approval".to_owned(),
            Some("tool_calls".to_owned()),
            latency_ms,
        )?;
        if let Err(error) = state.runtime.record_related_turn_outcome(
            turn_session.session_id,
            branch.branch_id,
            resumed.turn_id(),
            bt_runtime::TurnRunStopReason::AwaitingApproval,
        ) {
            tracing::warn!(
                session_id = %turn_session.session_id,
                turn_id = %resumed.turn_id(),
                %error,
                "failed to record nonterminal related-session progress"
            );
        }
        return Ok(());
    }
    run_session_turn(&state, &turn_session, &branch, resumed).await?;
    Ok(())
}

async fn answer_tool(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<AnswerToolRequest>,
) -> Result<StatusCode, ApiError> {
    let session = require_session(&state, session_id)?;
    let resumable = state
        .runtime
        .resumable_input_call(session.session_id, request.call_id)?
        .filter(|pending| pending.requested_seq_id == request.request_seq)
        .ok_or_else(|| not_found_error("pending ask tool call"))?;
    let branch = resumable.branch.clone();

    let session_span = session_scope_span(&session, branch.branch_id);
    async move {
        let tool_result =
            try_build_ask_response(&resumable.tool_call, request.response, request.participant)?;
        let resumed = match state
            .runtime
            .bootstrap_resumed_input_turn(&resumable, tool_result)
        {
            Ok(turn) => turn,
            Err(error) => {
                // A collaborator may have answered after we loaded the question.
                if !state
                    .runtime
                    .pending_inputs(session_id)?
                    .iter()
                    .any(|input| input.request_seq == request.request_seq)
                {
                    return Err(ApiError(not_found_error("pending ask tool call")));
                }
                return Err(error.into());
            }
        };
        detach_session_turn(&state, session.clone(), branch.clone(), resumed);
        Ok(StatusCode::ACCEPTED)
    }
    .instrument(session_span)
    .await
}

async fn activate_branch(
    State(state): State<AppState>,
    Path((session_id, branch_id)): Path<(SessionId, bt_core::BranchId)>,
    ApiJson(request): ApiJson<ActivateBranchRequest>,
) -> Result<StatusCode, ApiError> {
    let session = require_session(&state, session_id)?;
    let target_branch = require_branch(&state, session_id, branch_id, "target branch")?;
    let current_default = state.runtime.default_branch(session_id)?;

    if request.carry_summary
        && let Some(current_default) = current_default
        && current_default.branch_id != target_branch.branch_id
        && let Some(summary) =
            summarize_branch_local_messages(&state, session_id, current_default.branch_id)?
    {
        let merged = merge_branch_summary(target_branch.summary.clone(), &summary.summary);
        state.runtime.record_branch_summary(
            session.session_id,
            target_branch.branch_id,
            merged,
            summary.files_read,
            summary.files_modified,
        )?;
    }

    state
        .runtime
        .activate_branch(session_id, target_branch.branch_id)?;
    Ok(StatusCode::ACCEPTED)
}

async fn session_usage(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<bt_core::SessionUsageSummary>, ApiError> {
    require_session(&state, session_id)?;
    let runtime = state.runtime.clone();
    let usage = tokio::task::spawn_blocking(move || runtime.session_usage(session_id))
        .await
        .map_err(|error| {
            bt_core::BelltowerError::Runtime(format!("could not read session usage: {error}"))
        })??;
    Ok(Json(usage))
}

async fn task_usage(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<bt_core::TaskUsage>, ApiError> {
    require_session(&state, session_id)?;
    let runtime = state.runtime.clone();
    let usage = tokio::task::spawn_blocking(move || runtime.task_usage(session_id))
        .await
        .map_err(|err| {
            bt_core::BelltowerError::Runtime(format!("could not read task usage: {err}"))
        })??;
    Ok(Json(usage))
}

async fn session_events(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    headers: HeaderMap,
) -> Result<Json<SessionEventsResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let last_event_id = parse_last_event_id(&headers);
    let events = state
        .runtime
        .replay_events_after(session_id, last_event_id, 500)?;
    let last_seq_id = state
        .runtime
        .inspect_session(session_id)?
        .and_then(|inspection| inspection.last_seq_id);
    Ok(Json(SessionEventsResponse {
        session_id,
        events,
        last_seq_id,
    }))
}

async fn stream_session_events(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = require_session(&state, session_id)?;

    let cursor = parse_last_event_id(&headers).unwrap_or_default();
    Ok(stream_events(state, HashMap::from([(session_id, cursor)])))
}

async fn stream_subagents(
    State(state): State<AppState>,
    Path(root): Path<SessionId>,
    Query(cursors): Query<HashMap<SessionId, i64>>,
) -> Result<impl IntoResponse, ApiError> {
    // The gateway authorized only the root in the path. Check the entire
    // subscription before sending any events, including nested agents.
    if cursors.is_empty() || cursors.values().any(|cursor| *cursor < 0) {
        return Err(bt_core::BelltowerError::Protocol(
            "Expected subagent IDs and journal cursors".into(),
        )
        .into());
    }
    for &id in cursors.keys() {
        let session = require_session(&state, id)?;
        if id == root || state.runtime.session_location(session)?.root_session_id != root {
            return Err(not_found_error("session").into());
        }
    }
    Ok(stream_events(state, cursors))
}

fn stream_events(state: AppState, mut cursors: HashMap<SessionId, i64>) -> impl IntoResponse {
    let mut receiver = state.runtime.subscribe();

    let stream = stream! {
        // Broadcast order is journal-wide. Replay order and acknowledgements
        // belong to each session independently.
        let mut observed = 0_i64;
        let mut replay_required = true;

        loop {
            if replay_required {
                for (&session_id, last_seen) in &mut cursors {
                    loop {
                        let replay = match state.runtime.replay_events_after(session_id, Some(*last_seen), 500) {
                            Ok(replay) => replay,
                            Err(error) => {
                                yield Ok::<Event, Infallible>(sse_error_event_for(
                                    *last_seen,
                                    ErrorClass::Runtime,
                                    "replay_failed",
                                    error.to_string(),
                                    true,
                                ));
                                return;
                            }
                        };
                        let replay_len = replay.len();
                        for event in replay {
                            if let Some(seq) = event.seq_id { *last_seen = seq; }
                            yield Ok::<Event, Infallible>(sse_event_for(event));
                        }
                        if replay_len < 500 {
                            break;
                        }
                    }
                }
                observed = observed.max(cursors.values().copied().min().unwrap_or_default());
                replay_required = false;
            }

            match receiver.recv().await {
                Ok(event) => {
                    let Some(seq_id) = event.seq_id else {
                        replay_required = true;
                        continue;
                    };
                    if seq_id <= observed {
                        continue;
                    }
                    // The bus covers all sessions. Contiguous notifications need no database read.
                    let gap = seq_id != observed + 1;
                    observed = seq_id;
                    if gap {
                        replay_required = true;
                        continue;
                    }
                    let Some(last_seen) = cursors.get_mut(&event.session_id) else { continue; };
                    if seq_id <= *last_seen { continue; }
                    *last_seen = seq_id;
                    yield Ok::<Event, Infallible>(sse_event_for(event));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    replay_required = true;
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    };

    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn session_messages(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionMessagesResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let branch = state.runtime.default_branch(session_id)?;
    let messages = state
        .runtime
        .messages(session_id, branch.as_ref().map(|branch| branch.branch_id))?;
    Ok(Json(SessionMessagesResponse {
        session_id,
        branch_id: branch.map(|branch| branch.branch_id),
        messages,
    }))
}

async fn branch_messages(
    State(state): State<AppState>,
    Path((session_id, branch_id)): Path<(SessionId, bt_core::BranchId)>,
) -> Result<Json<SessionMessagesResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, branch_id, "branch")?;
    let messages = state.runtime.messages(session_id, Some(branch_id))?;
    Ok(Json(SessionMessagesResponse {
        session_id,
        branch_id: Some(branch_id),
        messages,
    }))
}

fn transcript_page_limit(query: &HashMap<String, String>) -> usize {
    query
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(DEFAULT_TRANSCRIPT_PAGE_LIMIT)
        .clamp(1, MAX_TRANSCRIPT_PAGE_LIMIT)
}

fn transcript_page_before_seq(query: &HashMap<String, String>) -> Option<i64> {
    query
        .get("before_seq")
        .and_then(|value| value.parse::<i64>().ok())
}

async fn branch_messages_page(
    State(state): State<AppState>,
    Path((session_id, branch_id)): Path<(SessionId, bt_core::BranchId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<BranchMessagesPageResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, branch_id, "branch")?;
    let page = state.runtime.branch_messages_page(
        session_id,
        branch_id,
        transcript_page_before_seq(&query),
        transcript_page_limit(&query),
    )?;
    Ok(Json(BranchMessagesPageResponse {
        session_id,
        branch_id,
        messages: page
            .items
            .into_iter()
            .map(|message| SequencedMessageDto {
                seq_id: message.seq_id,
                message: message.message,
            })
            .collect(),
        oldest_seq_id: page.oldest_seq_id,
        newest_seq_id: page.newest_seq_id,
        has_more_before: page.has_more_before,
        last_seq_id: page.last_seq_id,
    }))
}

async fn branch_operator_commands(
    State(state): State<AppState>,
    Path((session_id, branch_id)): Path<(SessionId, bt_core::BranchId)>,
) -> Result<Json<BranchOperatorCommandsResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, branch_id, "branch")?;
    let events = state
        .runtime
        .operator_command_events(session_id, branch_id)?;
    let last_seq_id = state
        .runtime
        .inspect_session(session_id)?
        .and_then(|inspection| inspection.last_seq_id);
    Ok(Json(BranchOperatorCommandsResponse {
        session_id,
        branch_id,
        events,
        last_seq_id,
    }))
}

async fn branch_operator_commands_page(
    State(state): State<AppState>,
    Path((session_id, branch_id)): Path<(SessionId, bt_core::BranchId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<BranchOperatorCommandsPageResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, branch_id, "branch")?;
    let page = state.runtime.branch_operator_commands_page(
        session_id,
        branch_id,
        transcript_page_before_seq(&query),
        transcript_page_limit(&query),
    )?;
    Ok(Json(BranchOperatorCommandsPageResponse {
        session_id,
        branch_id,
        commands: page
            .items
            .into_iter()
            .map(|command| RecordedOperatorCommandDto {
                seq_id: command.seq_id,
                occurred_at: command.occurred_at,
                command_type: command.command_type,
                raw_input: command.raw_input,
                output: command.output,
                success: command.success,
            })
            .collect(),
        oldest_seq_id: page.oldest_seq_id,
        newest_seq_id: page.newest_seq_id,
        has_more_before: page.has_more_before,
        last_seq_id: page.last_seq_id,
    }))
}

async fn session_branches(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<BranchesResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    Ok(Json(BranchesResponse {
        session_id,
        branches: state.runtime.load_branches(session_id)?,
    }))
}

async fn session_branch_inspection(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionBranchInspectionResponse>, ApiError> {
    let inspection = state
        .runtime
        .session_tree(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionBranchInspectionResponse {
        session_id,
        active_branch_id: inspection.active_branch_id,
        branches: inspection.branches,
    }))
}

async fn session_turns(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionTurnsResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    Ok(Json(SessionTurnsResponse {
        session_id,
        turns: state.runtime.turn_history(session_id)?,
    }))
}

async fn session_execution(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionExecutionResponse>, ApiError> {
    let inspection = state
        .runtime
        .session_execution(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionExecutionResponse { inspection }))
}

async fn dispatch_queued_message(
    State(state): State<AppState>,
    Path((id, event_id)): Path<(SessionId, bt_core::EventId)>,
) -> Result<Response, ApiError> {
    let session = require_session(&state, id)?;
    let Some(admission) = state.runtime.resume_queued_message(&session, event_id)? else {
        let error = bt_core::BelltowerError::InvalidState(
            "queue head is no longer available for dispatch".into(),
        );
        return Ok((StatusCode::CONFLICT, Json(ErrorEnvelope::from_core(&error))).into_response());
    };
    let branch = require_branch(&state, id, admission.branch_id(), "queued branch")?;
    detach_session_turn(&state, session, branch, admission);
    Ok(StatusCode::ACCEPTED.into_response())
}

async fn session_queue(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionQueueResponse>, ApiError> {
    let inspection = state
        .runtime
        .inspect_queue(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionQueueResponse { inspection }))
}

async fn clear_session_queue(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionQueueClearResponse>, ApiError> {
    state
        .runtime
        .inspect_queue(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    let cleared_messages = state.runtime.clear_queued_messages(
        session_id,
        "Dropped by explicit queue clear.",
        "Dropped by explicit queue clear.",
        true,
    )?;
    Ok(Json(SessionQueueClearResponse {
        session_id,
        cleared_messages,
    }))
}

async fn session_tool_call(
    State(state): State<AppState>,
    Path((session_id, call_id)): Path<(SessionId, String)>,
) -> Result<Json<SessionToolCallResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let inspection = state
        .runtime
        .inspect_tool_call(session_id, ToolCallId::new(call_id))?
        .ok_or_else(|| not_found_error("tool call"))?;
    Ok(Json(SessionToolCallResponse { inspection }))
}

async fn session_search(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    Query(query): Query<SessionSearchQuery>,
) -> Result<Json<SessionSearchResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let query_text = query.query.trim().to_owned();
    if query_text.is_empty() {
        return Err(bt_core::BelltowerError::Protocol(
            "session search query must not be empty".to_owned(),
        )
        .into());
    }
    if let Some(branch_id) = query.branch_id {
        let _ = require_branch(&state, session_id, branch_id, "branch")?;
    }
    let limit = query
        .limit
        .unwrap_or(DEFAULT_SESSION_SEARCH_LIMIT)
        .clamp(1, MAX_SESSION_SEARCH_LIMIT);
    let results =
        state
            .runtime
            .search_session_history(session_id, query.branch_id, &query_text, limit)?;
    Ok(Json(SessionSearchResponse {
        session_id,
        branch_id: query.branch_id,
        query: query_text,
        limit,
        results,
    }))
}

async fn session_lineage(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionLineageResponse>, ApiError> {
    let inspection = state
        .runtime
        .session_lineage(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionLineageResponse { inspection }))
}

async fn session_workflow(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionWorkflowResponse>, ApiError> {
    let runtime = state.runtime.clone();
    let inspection = tokio::task::spawn_blocking(move || runtime.session_workflow(session_id))
        .await
        .map_err(|e| {
            bt_core::BelltowerError::Runtime(format!("could not read session workflow: {e}"))
        })??
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionWorkflowResponse { inspection }))
}

async fn session_tree(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionTreeResponse>, ApiError> {
    let inspection = state
        .runtime
        .session_tree(session_id)?
        .ok_or_else(|| not_found_error("session"))?;
    Ok(Json(SessionTreeResponse { inspection }))
}

async fn session_raw_chunks(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
) -> Result<Json<SessionRawChunksResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let chunks = state
        .runtime
        .raw_chunks(session_id, 500)?
        .into_iter()
        .map(|chunk| {
            let received_at = chunk
                .received_at
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|error| bt_core::BelltowerError::Storage(error.to_string()))?;
            Ok(RawChunkDto {
                chunk_id: chunk.chunk_id,
                branch_id: chunk.branch_id,
                turn_id: chunk.turn_id,
                llm_call_ordinal: chunk.llm_call_ordinal,
                event_id: chunk.event_id,
                provider: chunk.provider,
                stream_name: chunk.stream_name,
                content_base64: base64::engine::general_purpose::STANDARD.encode(chunk.content),
                received_at,
            })
        })
        .collect::<Result<Vec<_>, bt_core::BelltowerError>>()?;
    Ok(Json(SessionRawChunksResponse { session_id, chunks }))
}

fn raw_chunk_page_before_id(query: &HashMap<String, String>) -> Option<i64> {
    query
        .get("before_chunk_id")
        .and_then(|value| value.parse::<i64>().ok())
}

fn raw_chunk_page_llm_call_ordinal(query: &HashMap<String, String>) -> Option<u32> {
    query
        .get("llm_call_ordinal")
        .and_then(|value| value.parse::<u32>().ok())
}

async fn turn_raw_chunks_page(
    State(state): State<AppState>,
    Path((session_id, branch_id, turn_id)): Path<(SessionId, bt_core::BranchId, TurnId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<TurnRawChunksPageResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let _ = require_branch(&state, session_id, branch_id, "branch")?;
    let page = state.runtime.turn_raw_chunks_page(
        session_id,
        branch_id,
        turn_id,
        raw_chunk_page_llm_call_ordinal(&query),
        raw_chunk_page_before_id(&query),
        transcript_page_limit(&query),
    )?;
    let chunks = page
        .items
        .into_iter()
        .map(|chunk| {
            let received_at = chunk
                .received_at
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|error| bt_core::BelltowerError::Storage(error.to_string()))?;
            Ok(RawChunkDto {
                chunk_id: chunk.chunk_id,
                branch_id: chunk.branch_id,
                turn_id: chunk.turn_id,
                llm_call_ordinal: chunk.llm_call_ordinal,
                event_id: chunk.event_id,
                provider: chunk.provider,
                stream_name: chunk.stream_name,
                content_base64: base64::engine::general_purpose::STANDARD.encode(chunk.content),
                received_at,
            })
        })
        .collect::<Result<Vec<_>, bt_core::BelltowerError>>()?;
    Ok(Json(TurnRawChunksPageResponse {
        session_id,
        branch_id,
        turn_id,
        chunks,
        oldest_chunk_id: page.oldest_chunk_id,
        newest_chunk_id: page.newest_chunk_id,
        has_more_before: page.has_more_before,
    }))
}

fn summarize_branch_local_messages(
    state: &AppState,
    session_id: SessionId,
    branch_id: bt_core::BranchId,
) -> Result<Option<bt_context::BranchSummary>, ApiError> {
    let messages = state.runtime.local_branch_messages(session_id, branch_id)?;
    Ok(summarize_messages(&messages, 2_048))
}

fn merge_branch_summary(existing: Option<String>, next: &str) -> String {
    match existing {
        Some(existing) if !existing.trim().is_empty() => {
            format!("{existing}\n\nAdditional branch handoff:\n{next}")
        }
        _ => next.to_owned(),
    }
}

fn compaction_dto(report: bt_runtime::ContextCompactionReport) -> ContextCompactionDto {
    ContextCompactionDto {
        compaction_id: report.compaction_id,
        trigger: report.trigger,
        phase: report.phase,
        status: report.status,
        reason: report.reason,
        provider: report.provider,
        model: report.model,
        context_boundary_seq_id: report.context_boundary_seq_id,
        summary_message_id: report.summary_message_id,
        first_kept_message_id: report.first_kept_message_id,
        first_kept_branch_id: report.first_kept_branch_id,
        first_kept_seq_id: report.first_kept_seq_id,
        latency_ms: report.latency_ms,
        summary: report.summary,
        messages_before: report.messages_before,
        messages_after: report.messages_after,
        tokens_before: report.tokens_before,
        tokens_after: report.tokens_after,
        files_read: report.files_read,
        files_modified: report.files_modified,
    }
}

#[derive(Deserialize, Default)]
struct ConnectionQuery {
    #[serde(default)]
    refresh: bool,
}

async fn connections(
    State(state): State<AppState>,
    Query(query): Query<ConnectionQuery>,
) -> Result<Json<ConnectionsResponse>, ApiError> {
    // The hosted settings writer can be a separate CLI process. Acknowledge
    // its change without waiting for the controller's background refresh.
    if query.refresh {
        bt_auth::account::Account::open()?.require().await?;
    }
    Ok(Json(ConnectionsResponse {
        connections: state.provider_settings()?.connections.clone(),
    }))
}

async fn status_inspection(
    State(state): State<AppState>,
) -> Result<Json<StatusInspectionResponse>, ApiError> {
    let inspection = inspect_status(state.provider_settings()?.as_ref()).await?;
    Ok(Json(StatusInspectionResponse { inspection }))
}

async fn mcp_inventory(
    State(state): State<AppState>,
) -> Result<Json<McpInventoryResponse>, ApiError> {
    let inventory = state.runtime.mcp_inventory().await?;
    Ok(Json(McpInventoryResponse {
        servers: inventory.servers,
        tools: inventory.tools,
    }))
}

async fn mcp_servers(State(state): State<AppState>) -> Result<Json<McpServersResponse>, ApiError> {
    Ok(Json(McpServersResponse {
        servers: state.runtime.mcp_servers().await,
    }))
}

async fn mcp_tools(State(state): State<AppState>) -> Result<Json<McpToolsResponse>, ApiError> {
    Ok(Json(McpToolsResponse {
        tools: state.runtime.mcp_tools().await?,
    }))
}

async fn reload_mcp(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.runtime.reload_mcp().await?;
    Ok(StatusCode::ACCEPTED)
}

async fn model_backends(
    State(state): State<AppState>,
) -> Result<Json<ModelBackendsResponse>, ApiError> {
    Ok(Json(ModelBackendsResponse {
        backends: state.runtime.model_backends().await,
    }))
}

async fn connection_models(
    State(state): State<AppState>,
) -> Result<Json<ConnectionModelsResponse>, ApiError> {
    Ok(Json(ConnectionModelsResponse {
        connections: inspect_connection_models(state.provider_settings()?.as_ref()).await?,
    }))
}

async fn connection_model_inventory(
    State(state): State<AppState>,
    Path(connection_id): Path<bt_core::ConnectionId>,
    axum::Extension(catalogs): axum::Extension<ModelCatalog>,
) -> Result<Json<ConnectionModelsResponse>, ApiError> {
    let config = state.provider_settings()?;
    let descriptor = config
        .connections
        .iter()
        .find(|c| c.id == connection_id)
        .ok_or_else(|| {
            bt_core::BelltowerError::Config(format!("connection `{connection_id}` not found"))
        })?;
    // Account connections can appear, be rotated or disappear while this
    // controller runs. Their inventory is cached only by the live client.
    let uncached = tokio::sync::Mutex::new(None);
    let slot = catalogs
        .get(&connection_id)
        .filter(|_| !descriptor.account_only())
        .unwrap_or(&uncached);
    let mut cache = slot.lock().await;
    if let Some((stamp, value)) = cache.as_ref()
        && value.default_model == descriptor.default_model
        && stamp.elapsed() < std::time::Duration::from_secs(300)
    {
        return Ok(Json(ConnectionModelsResponse {
            connections: vec![value.clone()],
        }));
    }

    // Only a successful probe can satisfy the next lookup from cache.
    *cache = None;
    let value = inspect_connection_model_inventory(config.as_ref(), &connection_id).await?;
    if value.probe_ready {
        state
            .runtime
            .image_capabilities()
            .observe(&connection_id, &value.models);
        *cache = Some((std::time::Instant::now(), value.clone()));
    }
    Ok(Json(ConnectionModelsResponse {
        connections: vec![value],
    }))
}

#[derive(Deserialize)]
struct ModelQuery {
    model: String,
}

async fn model_endpoints(
    State(state): State<AppState>,
    Path(connection): Path<bt_core::ConnectionId>,
    Query(query): Query<ModelQuery>,
) -> Result<Json<bt_protocol::ModelEndpointsResponse>, ApiError> {
    let config = state.provider_settings()?;
    let endpoints = state
        .runtime
        .endpoint_cache()
        .picker_endpoints(&connection, &query.model, || {
            bt_readiness::inspect_model_endpoints(config.as_ref(), &connection, &query.model)
        })
        .await?;
    Ok(Json(bt_protocol::ModelEndpointsResponse {
        model_id: query.model,
        endpoints,
    }))
}

async fn model_recommendations(
    State(state): State<AppState>,
) -> Result<Json<ModelRecommendationsResponse>, ApiError> {
    Ok(Json(ModelRecommendationsResponse {
        report: state.runtime.model_recommendations()?,
    }))
}

async fn require_bearer_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let auth_ok = identity::bearer(&headers, &state.token) || identity::gateway(&headers);
    if !auth_ok {
        return error_response(
            StatusCode::UNAUTHORIZED,
            ErrorEnvelope::new(ErrorClass::Auth, "unauthorized", "unauthorized", false),
        );
    }

    let path = request.uri().path();
    if state.runtime.workspace().model_only()
        && (path == "/projects"
            || path.starts_with("/mcp")
            || [
                "/file",
                "/directory",
                "/spawn",
                "/commands/shell",
                "/terminal",
            ]
            .iter()
            .any(|suffix| path.ends_with(suffix)))
    {
        return error_response(
            StatusCode::FORBIDDEN,
            ErrorEnvelope::new(
                ErrorClass::Auth,
                "sandbox_required",
                "Start a sandbox to use tools and files.",
                false,
            ),
        );
    }
    let requested_version = headers
        .get(PROTOCOL_HEADER)
        .and_then(|value| value.to_str().ok());
    if let Err(error) = negotiate_protocol_version(requested_version) {
        return error_response(
            StatusCode::BAD_REQUEST,
            ErrorEnvelope::new(
                ErrorClass::Protocol,
                "unsupported_protocol_version",
                error.to_string(),
                false,
            ),
        );
    }

    next.run(request).await
}

fn parse_last_event_id(headers: &HeaderMap) -> Option<i64> {
    headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok())
}

fn raw_sse_payload(id: i64, event_name: &str, data: serde_json::Value) -> String {
    serde_json::to_string(&RawSseEnvelope {
        id,
        event: event_name.to_owned(),
        protocol_version: PROTOCOL_VERSION.to_owned(),
        data,
    })
    .unwrap_or_else(|_| {
        format!(
            r#"{{"id":{id},"event":"error","protocol_version":"{PROTOCOL_VERSION}","data":{{"class":"protocol","code":"sse_serialization_error","message":"failed to serialize SSE envelope","retryable":false}}}}"#
        )
    })
}

fn sse_error_event_for(
    id: i64,
    class: ErrorClass,
    code: &str,
    message: String,
    retryable: bool,
) -> Event {
    let data = serde_json::to_value(ErrorEnvelope {
        class,
        code: code.to_owned(),
        message,
        retryable,
        details: None,
    })
    .unwrap_or_else(|_| {
        serde_json::json!({
            "class": "protocol",
            "code": "sse_serialization_error",
            "message": "failed to serialize SSE error envelope",
            "retryable": false,
        })
    });
    Event::default()
        .id(id.to_string())
        .event("error")
        .data(raw_sse_payload(id, "error", data))
}

fn sse_event_for(event: bt_core::EventEnvelope) -> Event {
    let seq_id = event.seq_id.unwrap_or_default();
    let event_name = event.kind().to_owned();
    let (wire_event_name, payload) = match serde_json::to_value(&event) {
        Ok(data) => (
            event_name.clone(),
            raw_sse_payload(seq_id, &event_name, data),
        ),
        Err(error) => {
            let data = serde_json::to_value(ErrorEnvelope {
                class: ErrorClass::Protocol,
                code: "sse_serialization_error".to_owned(),
                message: error.to_string(),
                retryable: false,
                details: None,
            })
            .unwrap_or_else(|_| {
                serde_json::json!({
                    "class": "protocol",
                    "code": "sse_serialization_error",
                    "message": "failed to serialize SSE error envelope",
                    "retryable": false,
                })
            });
            ("error".to_owned(), raw_sse_payload(seq_id, "error", data))
        }
    };

    Event::default()
        .id(seq_id.to_string())
        .event(wire_event_name)
        .data(payload)
}

pub(crate) async fn run_session_turn(
    state: &AppState,
    session: &SessionRecord,
    branch: &BranchRecord,
    admitted_turn: bt_runtime::AdmittedTurn,
) -> Result<bt_runtime::TurnRunOutcome, ApiError> {
    let adapters = ServerTurnAdapters {
        state: state.clone(),
    };
    state
        .runtime
        .turn_orchestrator()
        .run_session_turns(
            &adapters,
            TurnRunRequest::new(session.clone(), branch.clone(), admitted_turn)?,
        )
        .await
        .map_err(ApiError::from)
}

/// Runs admitted-turn work on a detached task so a client disconnect can
/// never abort a turn mid-flight. The watchdog guarantees the task cannot
/// leave the session claimed: on panic/abort (and as a backstop on error
/// paths the orchestrator already records) it force-transitions the turn to
/// failed; a transition rejected because the turn is already terminal is
/// expected and logged at debug.
pub(crate) fn detach_turn_work<F>(
    state: &AppState,
    session_id: SessionId,
    branch_id: bt_core::BranchId,
    turn_id: bt_core::TurnId,
    work: F,
) where
    F: std::future::Future<Output = Result<(), ApiError>> + Send + 'static,
{
    let worker = tokio::spawn(work);
    let watchdog_state = state.clone();
    tokio::spawn(async move {
        let failure_reason = match worker.await {
            Ok(Ok(())) => return,
            Ok(Err(error)) => {
                tracing::error!(
                    %session_id,
                    %turn_id,
                    error = %error.0,
                    "detached turn task ended with failure"
                );
                "turn task ended with unrecorded failure".to_owned()
            }
            Err(join_error) => {
                let reason = if join_error.is_panic() {
                    "panicked"
                } else {
                    "was aborted"
                };
                tracing::error!(%session_id, %turn_id, "detached turn task {reason}");
                format!("turn task {reason}")
            }
        };
        let error = bt_core::BelltowerError::Runtime(failure_reason);
        if let Err(record_error) = watchdog_state.runtime.record_turn_failure_transition(
            session_id,
            branch_id,
            "unknown",
            "unknown",
            turn_id,
            Vec::new(),
            &error,
            0,
        ) {
            tracing::debug!(
                %session_id,
                %turn_id,
                "turn failure already recorded or turn no longer active: {record_error}"
            );
        }
        if let Err(settlement_error) = watchdog_state
            .runtime
            .record_related_turn_failure(session_id, branch_id, turn_id, &error)
        {
            tracing::error!(
                %session_id,
                %turn_id,
                error = %settlement_error,
                "failed to settle related-session obligations after detached turn failure"
            );
        }
    });
}

/// Detaches a full session-turn run (admission already recorded).
pub(crate) fn detach_session_turn(
    state: &AppState,
    session: SessionRecord,
    branch: BranchRecord,
    admitted_turn: bt_runtime::AdmittedTurn,
) {
    let session_id = session.session_id;
    let branch_id = branch.branch_id;
    let turn_id = admitted_turn.turn_id();
    let session_span = session_scope_span(&session, branch_id);
    let work_state = state.clone();
    detach_turn_work(
        state,
        session_id,
        branch_id,
        turn_id,
        async move {
            run_session_turn(&work_state, &session, &branch, admitted_turn)
                .await
                .map(|_| ())
        }
        .instrument(session_span),
    );
}

#[cfg(test)]
fn queue_message_input(message: &Message) -> String {
    bt_core::render_queue_message_input(message)
}

#[derive(Debug)]
struct ApiError(bt_core::BelltowerError);

impl<T> From<T> for ApiError
where
    T: Into<bt_core::BelltowerError>,
{
    fn from(value: T) -> Self {
        Self(value.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_for_error(&self.0);
        error_response(status, ErrorEnvelope::from_core(&self.0))
    }
}

fn error_response(status: StatusCode, envelope: ErrorEnvelope) -> Response {
    (
        status,
        [(PROTOCOL_HEADER, HeaderValue::from_static(PROTOCOL_VERSION))],
        Json(envelope),
    )
        .into_response()
}

fn status_for_error(error: &bt_core::BelltowerError) -> StatusCode {
    if matches!(error, bt_core::BelltowerError::AccountUnavailable) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match error.class() {
        ErrorClass::Config | ErrorClass::Tool => StatusCode::BAD_REQUEST,
        ErrorClass::Auth => StatusCode::UNAUTHORIZED,
        ErrorClass::Provider => StatusCode::BAD_GATEWAY,
        ErrorClass::Protocol => StatusCode::BAD_REQUEST,
        ErrorClass::NotFound => StatusCode::NOT_FOUND,
        ErrorClass::Unsupported => StatusCode::NOT_IMPLEMENTED,
        ErrorClass::Storage | ErrorClass::Runtime => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct BuiltSessionSystemPrompt {
    prompt: String,
    core_prompt: bt_core::InstructionDocument,
    provider_overlay: Option<bt_core::InstructionDocument>,
}

async fn build_session_system_prompt(
    state: &AppState,
    session: &bt_core::SessionRecord,
    branch_id: bt_core::BranchId,
    tools: &[bt_core::ToolSpec],
    instructions: &[bt_core::InstructionDocument],
) -> Result<String, ApiError> {
    Ok(
        build_session_system_prompt_with_provenance(state, session, branch_id, tools, instructions)
            .await?
            .prompt,
    )
}

async fn build_session_system_prompt_with_provenance(
    state: &AppState,
    session: &bt_core::SessionRecord,
    branch_id: bt_core::BranchId,
    tools: &[bt_core::ToolSpec],
    instructions: &[bt_core::InstructionDocument],
) -> Result<BuiltSessionSystemPrompt, ApiError> {
    let connection = state
        .runtime
        .connection(&session.connection_id)
        .ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "connection `{}` not found",
                session.connection_id
            ))
        })?;
    let core_prompt = state.runtime.core_prompt_document(tools);
    let provider_overlay = state.runtime.provider_prompt_overlay(&connection.provider);

    let surfaces = if tools.is_empty() {
        vec![]
    } else {
        state
            .runtime
            .workspace()
            .validation(&session.project_root)
            .await?
    };
    let prompt = SystemPromptBuilder::build_with_validation(
        SystemPromptInput {
            session,
            provider_family: &connection.provider,
            core_prompt: &core_prompt,
            provider_overlay: provider_overlay.as_ref(),
            instructions,
            plan: state
                .runtime
                .plan_for_prompt(session.session_id, branch_id, tools)?
                .as_ref(),
            tools,
        },
        &surfaces,
    );

    Ok(BuiltSessionSystemPrompt {
        prompt,
        core_prompt,
        provider_overlay,
    })
}

#[cfg(test)]
mod tests;
