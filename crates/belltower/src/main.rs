#![forbid(unsafe_code)]

use bt_auth::{
    ChatGptDeviceCodeSession, ChatGptLoginOptions, CredentialInput, CredentialStoreMode,
    OPENAI_CHATGPT_CLIENT_ID, OPENAI_CHATGPT_ISSUER, auth_storage_summary, clear_credentials,
    configured_credential_store,
};
use bt_client::{BelltowerClient, ClientError};
use bt_core::{
    AuthMethodKind, BelltowerConfig, BelltowerError, BranchId, ConnectionDescriptor, ConnectionId,
    ConnectionModelInventory, ConnectionReadinessInspection, ConnectionSupportState, Message,
    ModelBackendDescriptor, ModelBackendStatus, PortableHash, Result, Role,
    SessionBundleArtifactMode, SessionId, StartupTrace, config_dir, config_path,
    persist_connection_default_model, persist_default_connection, persist_web_search_backend,
};
use bt_models::LocalModelManager;
use bt_protocol::{CreateSessionRequest, SendMessageOutcome, SendMessageRequest};
use bt_providers::connection_supported;
use bt_readiness::{
    StatusWithModels, WebBackendCredentialState, WebBackendInspection, backend_models_detail,
    format_backend_status, inspect_connection_model_inventory, inspect_connection_model_status,
    inspect_connection_status, inspect_local_connection_model_status, inspect_status,
    inspect_status_with_models, inspect_web_status,
};
use bt_session::{
    PortableSessionBundleExporter, PortableSessionBundleImporter, SessionBundleArtifactInput,
    SessionBundleExportOptions, SqliteSessionStore, continue_session_bundle_directory,
    diff_session_bundle_directories, pull_session_bundle_snapshot, push_session_bundle_directory,
    validate_session_bundle_directory,
};
use clap::{Args, Parser, Subcommand, ValueEnum};
use launcher::{
    BinaryTarget, TuiLaunchMode, WorkspaceHelperMode, binary_name_for, binary_resolution_message,
    pick_unused_port, resolve_binary, server_auth_compatible, server_healthy,
    should_prefer_workspace_helpers, spawn_server, spawn_tui, wait_for_server,
    workspace_helper_mode,
};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand};
use std::time::Duration;
use url::Url;

mod credentials;
mod eval;
mod launcher;
mod onboarding;
mod setup_menu;
mod sign_in;

const DEFAULT_SERVER_START_TIMEOUT: Duration = Duration::from_secs(10);
const WORKSPACE_SERVER_START_TIMEOUT: Duration = Duration::from_secs(90);
const IMPLICIT_REMOTE_READINESS_TIMEOUT: Duration = Duration::from_millis(750);
const TUI_DETACH_EXIT_CODE: i32 = 75;

#[derive(Parser, Debug)]
#[command(name = "belltower")]
#[command(version)]
#[command(about = "Belltower launcher, setup, and operator CLI")]
struct Cli {
    /// Private chat in a host directory, with your operating-system permissions.
    #[arg(long, global = true)]
    native: bool,
    #[command(subcommand)]
    command: Option<CommandSet>,
}

#[derive(Subcommand, Debug)]
enum CommandSet {
    Chat(ChatArgs),
    /// Manage remote access or invite a collaborator.
    Host {
        #[arg(default_value = "start", value_parser = ["start", "status", "stop", "invite", "manage"])]
        action: String,
        /// Private host data directory (defaults to ~/.belltower-host).
        #[arg(long)]
        state: Option<PathBuf>,
    },
    /// Manage the installed private server and optional Docker workspaces.
    Service {
        #[arg(default_value = "status", value_parser = ["start", "run", "stop", "status", "containers"])]
        action: String,
        #[arg(long)]
        state: Option<PathBuf>,
    },
    Resume(ChatArgs),
    Run(RunArgs),
    Session(SessionArgs),
    Eval(eval::EvalArgs),
    Setup(SetupArgs),
    /// Sign in with ORCID or check the current sign-in with login status.
    Login {
        #[arg(value_parser = ["status"], conflicts_with = "device_auth")]
        action: Option<String>,
        /// Show a code to approve on another device without opening a browser.
        #[arg(long)]
        device_auth: bool,
    },
    /// End your OpenSci session on this installation.
    Logout,
    /// Configure a model provider or subscription.
    Provider {
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Manage installation API keys. Set reads a literal key from standard input.
    Credentials(credentials::Args),
    Model(ModelArgs),
    Web(WebArgs),
    Doctor,
    Status(StatusArgs),
}

#[derive(Args, Debug, Clone, Default)]
struct ChatArgs {
    #[arg(skip)]
    native: bool,
    /// Join this session on an existing server.
    #[arg(long, requires = "server", conflicts_with_all = ["project_root", "connection"])]
    session_id: Option<SessionId>,
    #[arg(long)]
    participant: Option<String>,
    #[arg(long, requires = "server")]
    token_file: Option<PathBuf>,
    #[arg(long)]
    server: Option<String>,
    #[arg(long)]
    connection: Option<ConnectionId>,
    #[arg(long)]
    project_root: Option<String>,
    #[arg(long)]
    no_setup: bool,
    #[arg(long)]
    fresh_helpers: bool,
}

#[derive(Args, Debug, Clone, Default)]
struct RunArgs {
    #[arg(skip)]
    native: bool,
    #[arg(long)]
    server: Option<String>,
    /// Native server join token. Provider keys stay on the server.
    #[arg(long, requires = "server")]
    token_file: Option<PathBuf>,
    #[arg(long)]
    connection: Option<ConnectionId>,
    #[arg(long)]
    model: Option<String>,
    /// Pin the model's reasoning effort for all tool rounds in this session.
    #[arg(long, value_parser = parse_reasoning_effort)]
    reasoning_effort: Option<bt_core::ThinkingEffort>,
    #[arg(long)]
    project_root: Option<String>,
    #[arg(long)]
    no_setup: bool,
    #[arg(long)]
    fresh_helpers: bool,
    #[arg(long, conflicts_with = "prompt_file")]
    prompt: Option<String>,
    #[arg(long, value_name = "PATH", conflicts_with = "prompt")]
    prompt_file: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn parse_reasoning_effort(value: &str) -> std::result::Result<bt_core::ThinkingEffort, String> {
    serde_json::from_value(serde_json::Value::String(value.into()))
        .map_err(|error| error.to_string())
}

#[derive(Args, Debug, Clone)]
struct SessionArgs {
    #[command(subcommand)]
    command: SessionCommand,
}

#[derive(Subcommand, Debug, Clone)]
enum SessionCommand {
    Export(SessionExportArgs),
    Validate(SessionValidateArgs),
    Import(SessionImportArgs),
    Diff(SessionDiffArgs),
    Continue(SessionContinueArgs),
    Push(SessionPushArgs),
    Pull(SessionPullArgs),
}

#[derive(Args, Debug, Clone)]
struct SessionExportArgs {
    session_id: SessionId,
    #[arg(long, value_name = "DIR")]
    out: PathBuf,
    #[arg(long, value_name = "PATH")]
    database: Option<PathBuf>,
    #[arg(long, value_enum)]
    mode: Option<SessionExportModeArg>,
    #[arg(long = "artifact", value_name = "PATH")]
    artifacts: Vec<PathBuf>,
}

#[derive(Clone, Debug, ValueEnum)]
// The shared domain enum deliberately uses these full trace-mode names; keep
// the CLI values aligned instead of inventing shorter aliases here.
#[allow(clippy::enum_variant_names)]
enum SessionExportModeArg {
    TraceOnly,
    TracePlusPatches,
    TracePlusArtifacts,
}

impl From<SessionExportModeArg> for SessionBundleArtifactMode {
    fn from(value: SessionExportModeArg) -> Self {
        match value {
            SessionExportModeArg::TraceOnly => Self::TraceOnly,
            SessionExportModeArg::TracePlusPatches => Self::TracePlusPatches,
            SessionExportModeArg::TracePlusArtifacts => Self::TracePlusArtifacts,
        }
    }
}

#[derive(Args, Debug, Clone)]
struct SessionValidateArgs {
    #[arg(value_name = "DIR")]
    bundle: PathBuf,
}

#[derive(Args, Debug, Clone)]
struct SessionImportArgs {
    #[arg(value_name = "DIR")]
    bundle: PathBuf,
    #[arg(long, value_name = "PATH")]
    database: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
struct SessionDiffArgs {
    #[arg(value_name = "LEFT_DIR")]
    left: PathBuf,
    #[arg(value_name = "RIGHT_DIR")]
    right: PathBuf,
}

#[derive(Args, Debug, Clone)]
struct SessionContinueArgs {
    #[arg(value_name = "DIR")]
    bundle: PathBuf,
    #[arg(long, value_name = "HASH")]
    event_hash: Option<String>,
    #[arg(long, value_name = "PATH")]
    database: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
struct SessionPushArgs {
    #[arg(value_name = "DIR")]
    bundle: PathBuf,
    #[arg(long, value_name = "DIR")]
    remote: PathBuf,
    #[arg(long, value_name = "ID")]
    branch: Option<BranchId>,
    #[arg(long, value_name = "HASH")]
    expected_head: Option<String>,
}

#[derive(Args, Debug, Clone)]
struct SessionPullArgs {
    #[arg(long, value_name = "DIR")]
    remote: PathBuf,
    #[arg(long, value_name = "ID")]
    session: SessionId,
    #[arg(long, value_name = "DIR")]
    out: PathBuf,
    #[arg(long, value_name = "ID")]
    branch: Option<BranchId>,
    /// Pull this immutable snapshot instead of the current branch head.
    #[arg(long, value_name = "HASH")]
    bundle_hash: Option<PortableHash>,
}

#[derive(Args, Debug, Clone, Default)]
struct SetupArgs {
    /// Revisit one step, or omit to open the setup menu.
    #[arg(value_parser = ["model", "search"])]
    section: Option<String>,
    #[arg(long)]
    connection: Option<ConnectionId>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    api_key: Option<String>,
    #[arg(long)]
    api_key_env: Option<String>,
    #[arg(long)]
    api_key_command: Option<String>,
    #[arg(long)]
    non_interactive: bool,
}

#[derive(Args, Debug, Clone)]
struct LoginArgs {
    connection: Option<ConnectionId>,
    #[arg(long, value_enum)]
    storage: Option<AuthStorageArg>,
    #[arg(long)]
    api_key: Option<String>,
    #[arg(long)]
    api_key_env: Option<String>,
    #[arg(long)]
    api_key_command: Option<String>,
    #[arg(long)]
    device_auth: bool,
    #[arg(long, hide = true)]
    issuer_base_url: Option<String>,
    #[arg(long = "experimental-client-id", hide = true)]
    client_id: Option<String>,
}

#[derive(Args, Debug, Clone, Default)]
struct ModelArgs {
    #[arg(long)]
    connection: Option<ConnectionId>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    non_interactive: bool,
}

#[derive(Subcommand, Debug)]
enum ProviderAction {
    Connect(LoginArgs),
    Disconnect(LogoutArgs),
}

#[derive(Args, Debug, Clone, Default)]
struct LogoutArgs {
    connection: Option<ConnectionId>,
}

#[derive(Args, Debug, Clone)]
struct WebArgs {
    #[command(subcommand)]
    command: WebCommand,
}

#[derive(Subcommand, Debug, Clone)]
enum WebCommand {
    Status,
    Configure(WebBackendCredentialArgs),
    Connect(WebBackendCredentialArgs),
    Disconnect(WebBackendOnlyArgs),
}

#[derive(Args, Debug, Clone)]
struct WebBackendCredentialArgs {
    backend: String,
    #[arg(long, value_enum)]
    storage: Option<AuthStorageArg>,
    #[arg(long)]
    api_key: Option<String>,
    #[arg(long)]
    api_key_env: Option<String>,
    #[arg(long)]
    api_key_command: Option<String>,
}

#[derive(Args, Debug, Clone)]
struct WebBackendOnlyArgs {
    backend: String,
}

#[derive(Clone, Debug, ValueEnum)]
enum AuthStorageArg {
    Auto,
    File,
    Keychain,
    Ephemeral,
}

impl From<AuthStorageArg> for CredentialStoreMode {
    fn from(value: AuthStorageArg) -> Self {
        match value {
            AuthStorageArg::Auto => Self::Auto,
            AuthStorageArg::File => Self::File,
            AuthStorageArg::Keychain => Self::Keychain,
            AuthStorageArg::Ephemeral => Self::Ephemeral,
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
struct StatusArgs {
    #[arg(long)]
    probe: bool,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let cli = Cli::parse();
    let json = matches!(&cli.command, Some(CommandSet::Run(args)) if args.json);
    let status = matches!(
        &cli.command,
        Some(CommandSet::Login {
            action: Some(_),
            ..
        })
    );
    match dispatch(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if json {
                let envelope = bt_protocol::ErrorEnvelope::from_core(&error);
                eprintln!("{}", serde_json::json!({"error": envelope}));
            } else {
                eprintln!("Error: {error}");
            }
            if status && !matches!(error, BelltowerError::LoginRequired) {
                return ExitCode::from(2);
            }
            ExitCode::FAILURE
        }
    }
}

async fn dispatch(cli: Cli) -> Result<()> {
    let mut command = cli.command.unwrap_or(CommandSet::Chat(ChatArgs::default()));
    if cli.native {
        match &mut command {
            CommandSet::Chat(a) | CommandSet::Resume(a) if a.server.is_none() => a.native = true,
            CommandSet::Run(a) if a.server.is_none() => a.native = true,
            _ => return Err(BelltowerError::Config("Use --native with a private local chat, resume or run. Choose the host folder on that machine.".into())),
        }
    }
    if !sign_in::authorize(&command).await? {
        return Ok(());
    }
    match command {
        CommandSet::Login { .. } | CommandSet::Logout => Ok(()),
        CommandSet::Host { action, state } => onboarding::host(&action, state),
        CommandSet::Service { action, state } => launcher::run_service(&action, state),
        CommandSet::Chat(args) => run_chat(args).await,
        CommandSet::Resume(args) => run_resume(args).await,
        CommandSet::Run(args) => run_headless(args).await,
        CommandSet::Session(args) => run_session(args).await,
        CommandSet::Eval(args) => eval::execute(args).await,
        CommandSet::Setup(args) => onboarding::setup(args).await,
        CommandSet::Provider {
            action: ProviderAction::Connect(args),
        } => run_login(args).await,
        CommandSet::Provider {
            action: ProviderAction::Disconnect(args),
        } => run_logout(args).await,
        CommandSet::Credentials(args) => credentials::run(args).await,
        CommandSet::Model(args) => run_model(args).await,
        CommandSet::Web(args) => run_web(args).await,
        CommandSet::Doctor => run_doctor().await,
        CommandSet::Status(args) => run_status(args).await,
    }
}

async fn run_chat(args: ChatArgs) -> Result<()> {
    run_chat_mode(args, TuiLaunchMode::NewSession).await
}

async fn run_resume(args: ChatArgs) -> Result<()> {
    run_chat_mode(args, TuiLaunchMode::ResumePicker).await
}

async fn run_session(args: SessionArgs) -> Result<()> {
    match args.command {
        SessionCommand::Export(args) => run_session_export(args),
        SessionCommand::Validate(args) => run_session_validate(args),
        SessionCommand::Import(args) => run_session_import(args),
        SessionCommand::Diff(args) => run_session_diff(args),
        SessionCommand::Continue(args) => run_session_continue(args),
        SessionCommand::Push(args) => run_session_push(args),
        SessionCommand::Pull(args) => run_session_pull(args),
    }
}

fn run_session_export(args: SessionExportArgs) -> Result<()> {
    let database = args.database.unwrap_or_else(default_database_path);
    let store = SqliteSessionStore::open(&database)?;
    let artifact_mode = resolve_session_export_mode(args.mode, &args.artifacts);
    let mut artifact_inputs = args
        .artifacts
        .iter()
        .map(|path| {
            let kind = if matches!(&artifact_mode, SessionBundleArtifactMode::TracePlusPatches) {
                "patch"
            } else {
                "artifact"
            };
            SessionBundleArtifactInput::file(path, kind)
        })
        .collect::<Vec<_>>();
    if matches!(&artifact_mode, SessionBundleArtifactMode::TracePlusPatches)
        && let Some(patch_bytes) = git_diff_patch_artifact(&store, args.session_id)?
    {
        artifact_inputs.push(SessionBundleArtifactInput::bytes(
            "git-diff.patch",
            patch_bytes,
            "patch",
            Some("text/x-patch".to_owned()),
        ));
    }
    let options = SessionBundleExportOptions {
        artifact_mode,
        artifacts: artifact_inputs,
    };
    let manifest =
        store.export_session_bundle_directory_with_options(args.session_id, &args.out, &options)?;
    println!(
        "Exported session {} to {}",
        args.session_id,
        args.out.display()
    );
    println!(
        "bundle_hash={} events={} contents={} artifacts={}",
        manifest.bundle_hash,
        manifest
            .event_ranges
            .iter()
            .map(|range| range.ordinal_end - range.ordinal_start + 1)
            .sum::<u64>(),
        manifest.contents.len(),
        manifest.artifacts.len()
    );
    Ok(())
}

fn resolve_session_export_mode(
    mode: Option<SessionExportModeArg>,
    artifacts: &[PathBuf],
) -> SessionBundleArtifactMode {
    mode.map(SessionBundleArtifactMode::from)
        .unwrap_or_else(|| {
            if artifacts.is_empty() {
                SessionBundleArtifactMode::TraceOnly
            } else {
                SessionBundleArtifactMode::TracePlusArtifacts
            }
        })
}

fn git_diff_patch_artifact(
    store: &SqliteSessionStore,
    session_id: SessionId,
) -> Result<Option<Vec<u8>>> {
    let session = store
        .load_session(session_id)?
        .ok_or_else(|| BelltowerError::NotFound(format!("session {session_id}")))?;
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(&session.project_root)
        .arg("diff")
        .arg("--binary")
        .arg("--no-color")
        .arg("HEAD")
        .output()
        .map_err(|error| BelltowerError::Config(format!("failed to run git diff: {error}")))?;
    if !output.status.success() {
        return Err(BelltowerError::Config(format!(
            "failed to create patch artifact from {}: {}",
            session.project_root,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if output.stdout.is_empty() {
        Ok(None)
    } else {
        Ok(Some(output.stdout))
    }
}

fn run_session_validate(args: SessionValidateArgs) -> Result<()> {
    let report = validate_session_bundle_directory(&args.bundle)?;
    println!("Valid session bundle {}", args.bundle.display());
    println!(
        "bundle_hash={} session={} events={} raw_chunk_references={} raw_chunk_contents={} contents={} artifacts={}",
        report.bundle_hash,
        report.session_id,
        report.event_count,
        report.raw_chunk_reference_count,
        report.raw_chunk_content_count,
        report.content_count,
        report.artifact_count
    );
    Ok(())
}

fn run_session_import(args: SessionImportArgs) -> Result<()> {
    let database = args.database.unwrap_or_else(default_database_path);
    let mut store = SqliteSessionStore::open(&database)?;
    let report = store.import_session_bundle_directory(&args.bundle)?;
    println!("Imported session bundle {}", args.bundle.display());
    println!(
        "bundle_hash={} session={} branches={} events={} raw_chunk_references={} raw_chunk_contents={}",
        report.bundle_hash,
        report.session_id,
        report.branch_count,
        report.event_count,
        report.raw_chunk_reference_count,
        report.raw_chunk_content_count
    );
    Ok(())
}

fn run_session_diff(args: SessionDiffArgs) -> Result<()> {
    let report = diff_session_bundle_directories(&args.left, &args.right)?;
    println!(
        "Session bundle diff {} {}",
        args.left.display(),
        args.right.display()
    );
    println!(
        "relationship={} left_session={} right_session={}",
        report.relationship.as_str(),
        report.left.session_id,
        report.right.session_id
    );
    println!(
        "events common={} left_only={} right_only={}",
        report.common_event_count, report.left_only_event_count, report.right_only_event_count
    );
    println!(
        "branches left_only={} right_only={} contents left_only={} right_only={} artifacts left_only={} right_only={} redaction_changed={}",
        report.left_only_branch_ids.len(),
        report.right_only_branch_ids.len(),
        report.left_only_content_hashes.len(),
        report.right_only_content_hashes.len(),
        report.left_only_artifact_ids.len(),
        report.right_only_artifact_ids.len(),
        report.redaction_changed
    );
    Ok(())
}

fn run_session_continue(args: SessionContinueArgs) -> Result<()> {
    let database = args.database.unwrap_or_else(default_database_path);
    let mut store = SqliteSessionStore::open(&database)?;
    let event_hash = args
        .event_hash
        .as_deref()
        .map(PortableHash::new)
        .transpose()
        .map_err(|error| BelltowerError::Config(error.to_string()))?;
    let report = continue_session_bundle_directory(&mut store, &args.bundle, event_hash.as_ref())?;
    println!("Continued session bundle {}", args.bundle.display());
    println!(
        "bundle_hash={} session={} branch={} parent_branch={} parent_event={} parent_event_hash={} imported={}",
        report.bundle_hash,
        report.session_id,
        report.branch_id,
        report.parent_branch_id,
        report.parent_event_id,
        report.parent_event_hash,
        report.imported_session
    );
    Ok(())
}

fn run_session_push(args: SessionPushArgs) -> Result<()> {
    let expected_head = args
        .expected_head
        .as_deref()
        .map(PortableHash::new)
        .transpose()
        .map_err(|error| BelltowerError::Config(error.to_string()))?;
    let report = push_session_bundle_directory(
        &args.bundle,
        &args.remote,
        args.branch,
        expected_head.as_ref(),
    )?;
    println!("Pushed session bundle {}", args.bundle.display());
    println!(
        "remote={} session={} branch={} previous_head={} new_head={} bundle_hash={} copied_bundle={} changed_remote_head={} new_objects={} new_bytes={}",
        args.remote.display(),
        report.session_id,
        report.branch_id,
        report
            .previous_head
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "none".to_owned()),
        report.new_head,
        report.bundle_hash,
        report.copied_bundle,
        report.changed_remote_head,
        report.new_objects,
        report.new_bytes
    );
    Ok(())
}

fn run_session_pull(args: SessionPullArgs) -> Result<()> {
    let report = pull_session_bundle_snapshot(
        &args.remote,
        args.session,
        &args.out,
        args.branch,
        args.bundle_hash.as_ref(),
    )?;
    println!("Pulled session bundle to {}", report.output_dir.display());
    println!(
        "remote={} session={} branch={} head={} bundle_hash={}",
        args.remote.display(),
        report.session_id,
        report.branch_id,
        report.head_event_hash,
        report.bundle_hash
    );
    Ok(())
}

fn default_database_path() -> PathBuf {
    config_dir().join("belltower.sqlite").into_std_path_buf()
}

#[derive(Clone, Copy, Debug)]
enum LaunchMode {
    Chat,
    Run,
    Json,
}

impl LaunchMode {
    fn emit(self, message: impl AsRef<str>) {
        match self {
            Self::Chat => println!("{}", message.as_ref()),
            Self::Run => eprintln!("{}", message.as_ref()),
            Self::Json => (),
        }
    }
}

struct PreparedLaunch {
    trace: StartupTrace,
    connection_id: ConnectionId,
    server_url: String,
    launched_server: Option<Child>,
}

/// The supervisor probes with its gateway credential. Verify the terminal's own
/// identity using the same endpoint, token selection and transport as bt-tui.
async fn check_terminal_access(url: &str, token_file: Option<&Path>) -> Result<()> {
    let client = headless_client(url, token_file)?;
    let reason = match tokio::time::timeout(Duration::from_secs(5), client.connections()).await {
        Ok(Ok(_)) => return Ok(()),
        Err(_) => "The private server took more than 5 seconds to respond. Try again.".to_owned(),
        Ok(Err(ClientError::Api { status, .. })) if matches!(status.as_u16(), 401 | 403) => {
            "The server rejected this terminal's token. Check the account and token file."
                .to_owned()
        }
        Ok(Err(ClientError::Api { status, .. })) => {
            format!("The private server returned HTTP {status}.")
        }
        Ok(Err(ClientError::Io(error))) => {
            format!("Cannot read the terminal's token file ({error}).")
        }
        Ok(Err(ClientError::Http(error))) if error.is_decode() => {
            "The server response was incompatible. Update the CLI and server together.".to_owned()
        }
        Ok(Err(ClientError::Http(_))) => "Cannot connect to the private server.".to_owned(),
        Ok(Err(_)) => "Check the terminal's token file and account.".to_owned(),
    };
    Err(BelltowerError::InvalidState(format!(
        "{reason} Terminal endpoint {url}connections. If this persists, run belltower service stop and start belltower again."
    )))
}

async fn run_chat_mode(args: ChatArgs, launch_mode: TuiLaunchMode) -> Result<()> {
    if let Some(server) = &args.server {
        let status = spawn_tui(server, &args, launch_mode)?;
        return check_tui_exit(status);
    }
    if !args.native && launcher::service_available() {
        launcher::run_service("ensure", None)?;
    }
    let mut launch = prepare_runtime(args.clone(), None, "belltower", LaunchMode::Chat).await?;
    let args = ChatArgs {
        connection: Some(launch.connection_id.clone()),
        ..args
    };
    launch.trace.mark("tui.spawn.start");
    let result = spawn_tui(&launch.server_url, &args, launch_mode);
    let detached = result
        .as_ref()
        .is_ok_and(|status| status.code() == Some(TUI_DETACH_EXIT_CODE));
    shutdown_launched_server(launch.launched_server.take(), detached);
    let status = result?;
    launch
        .trace
        .mark(format!("tui.exit.code.{}", status.code().unwrap_or(-1)));
    check_tui_exit(status)
}

fn check_tui_exit(status: std::process::ExitStatus) -> Result<()> {
    if !status.success() && status.code() != Some(TUI_DETACH_EXIT_CODE) {
        return Err(BelltowerError::InvalidState(format!(
            "bt-tui exited with status {status}"
        )));
    }

    Ok(())
}

async fn prepare_runtime(
    args: ChatArgs,
    model: Option<&str>,
    trace_name: &'static str,
    mode: LaunchMode,
) -> Result<PreparedLaunch> {
    let mut trace = StartupTrace::from_env(trace_name);
    trace.mark("launcher.start");
    if let Some(server_url) = args.server {
        let connection_id = match args.connection {
            Some(connection_id) => connection_id,
            None => {
                headless_client(&server_url, args.token_file.as_deref())?
                    .status_inspection()
                    .await
                    .map_err(client_error)?
                    .inspection
                    .default_connection
            }
        };
        return Ok(PreparedLaunch {
            trace,
            connection_id,
            server_url,
            launched_server: None,
        });
    }

    trace.mark("config.load.start");
    let mut config = BelltowerConfig::load(None)?;
    trace.mark("config.load.done");

    let explicit_connection = args.connection.is_some();
    let mut connection_id = args
        .connection
        .unwrap_or_else(|| config.defaults.default_connection.clone());
    trace.mark(format!("connection.selected.{connection_id}"));

    if matches!(mode, LaunchMode::Run | LaunchMode::Json) {
        (config, connection_id) = prepare_run_connection(
            config,
            connection_id,
            explicit_connection,
            args.no_setup,
            model,
            &mut trace,
            mode,
        )
        .await?;
    }
    let managed_chat =
        !args.native && matches!(mode, LaunchMode::Chat) && launcher::service_available();
    let host = if managed_chat {
        "127.0.0.1"
    } else {
        &config.server.host
    };
    let default_server_url = format!("http://{host}:{}/", config.server.port);
    if managed_chat {
        check_terminal_access(&default_server_url, args.token_file.as_deref()).await?;
        return Ok(PreparedLaunch {
            trace,
            connection_id,
            server_url: default_server_url,
            launched_server: None,
        });
    }
    let mut server_url = default_server_url.clone();
    trace.mark("server.helper_mode.start");
    let workspace_helper_mode = workspace_helper_mode(BinaryTarget::Server, args.fresh_helpers);
    trace.mark(format!("server.helper_mode.done.{workspace_helper_mode:?}"));
    let startup_timeout = if workspace_helper_mode == WorkspaceHelperMode::CargoRun {
        WORKSPACE_SERVER_START_TIMEOUT
    } else {
        DEFAULT_SERVER_START_TIMEOUT
    };
    // Reuse a running controller when possible. An explicit native invocation
    // can also start immediately on a machine with no container runtime.
    if args.native {
        if server_auth_compatible(&default_server_url).await {
            return Ok(PreparedLaunch {
                trace,
                connection_id,
                server_url: format!("{default_server_url}native/"),
                launched_server: None,
            });
        }
        let port = pick_unused_port(host)?;
        let url = format!("http://{host}:{port}/");
        let mut child = spawn_server(host, port, args.fresh_helpers, true)?;
        wait_for_server(&mut child, &url, startup_timeout).await?;
        return Ok(PreparedLaunch {
            trace,
            connection_id,
            server_url: url,
            launched_server: Some(child),
        });
    }
    trace.mark("server.default_health.start");
    let launch = if server_healthy(&default_server_url).await {
        trace.mark("server.default_health.done.healthy");
        let force_fresh =
            args.fresh_helpers && workspace_helper_mode == WorkspaceHelperMode::CargoRun;
        if !force_fresh && server_auth_compatible(&default_server_url).await {
            trace.mark("server.default_auth.done.compatible");
            None
        } else if workspace_helper_mode == WorkspaceHelperMode::CargoRun {
            let fresh_port = pick_unused_port(&config.server.host)?;
            server_url = format!("http://{}:{}/", config.server.host, fresh_port);
            mode.emit(format!(
                    "Launching a fresh workspace server at {server_url} so current bt-server changes are active. The first build can take a little while."
                ));
            Some((fresh_port, "fresh_workspace"))
        } else {
            trace.mark("server.default_auth.done.incompatible");
            let fresh_port = pick_unused_port(&config.server.host)?;
            server_url = format!("http://{}:{}/", config.server.host, fresh_port);
            mode.emit(format!(
                    "Running server at {default_server_url} is not compatible with the current auth token. Launching a compatible workspace server at {server_url}."
                ));
            Some((fresh_port, "compatible_workspace"))
        }
    } else {
        trace.mark("server.default_health.done.unhealthy");
        if workspace_helper_mode == WorkspaceHelperMode::CargoRun {
            mode.emit(format!(
                    "Starting workspace bt-server at {server_url}. The first build can take a little while."
                ));
        } else if should_prefer_workspace_helpers() {
            mode.emit(format!(
                "Starting built workspace bt-server at {server_url}."
            ));
        }
        Some((config.server.port, "default"))
    };
    let launched_server = if let Some((port, reason)) = launch {
        trace.mark(format!("server.spawn.{reason}.start"));
        let mut child = spawn_server(config.server.host.as_str(), port, args.fresh_helpers, false)?;
        trace.mark(format!("server.spawn.{reason}.done"));
        trace.mark(format!("server.wait.{reason}.start"));
        wait_for_server(&mut child, &server_url, startup_timeout).await?;
        trace.mark(format!("server.wait.{reason}.done"));
        Some(child)
    } else {
        None
    };
    Ok(PreparedLaunch {
        trace,
        connection_id,
        server_url,
        launched_server,
    })
}

async fn prepare_run_connection(
    mut config: BelltowerConfig,
    mut connection_id: ConnectionId,
    explicit_connection: bool,
    no_setup: bool,
    model: Option<&str>,
    trace: &mut StartupTrace,
    mode: LaunchMode,
) -> Result<(BelltowerConfig, ConnectionId)> {
    let mut connection = find_connection(&config, &connection_id)?;
    if !connection_supported(connection) {
        if explicit_connection || no_setup {
            return Err(unsupported_connection_belltower_error(connection));
        }
        mode.emit(format!(
            "Default connection `{}` is not runnable yet. Launching setup so you can choose a supported provider.",
            connection_id
        ));
        run_setup(SetupArgs {
            section: None,
            connection: None,
            model: None,
            api_key: None,
            api_key_env: None,
            api_key_command: None,
            non_interactive: false,
        })
        .await?;
        trace.mark("setup.default_connection.done");
        trace.mark("config.reload_after_setup.start");
        config = BelltowerConfig::load(None)?;
        trace.mark("config.reload_after_setup.done");
        connection_id = config.defaults.default_connection.clone();
        connection = find_connection(&config, &connection_id)?;
    }
    ensure_connection_supported(connection)?;

    trace.mark("readiness.selected.start");
    let mut readiness =
        launch_connection_readiness(&config, &connection_id, explicit_connection, model).await?;
    trace.mark(format!(
        "readiness.selected.done.{}",
        readiness.readiness_label()
    ));

    apply_local_fallback(
        &config,
        explicit_connection,
        model,
        &mut connection_id,
        &mut readiness,
        trace,
        mode,
    )
    .await?;

    if !no_setup && connection_needs_launch_setup(&connection_id, &readiness) {
        mode.emit(format!(
            "Belltower needs setup for `{}` before starting chat.",
            connection_id
        ));
        run_setup(SetupArgs {
            section: None,
            connection: explicit_connection.then_some(connection_id.clone()),
            model: None,
            api_key: None,
            api_key_env: None,
            api_key_command: None,
            non_interactive: false,
        })
        .await?;
        trace.mark("setup.readiness.done");
        trace.mark("config.reload_after_readiness_setup.start");
        config = BelltowerConfig::load(None)?;
        trace.mark("config.reload_after_readiness_setup.done");
        if !explicit_connection {
            connection_id = config.defaults.default_connection.clone();
        }
        trace.mark("readiness.selected_after_setup.start");
        readiness = inspect_connection_model_status(&config, &connection_id, model, None).await?;
        trace.mark(format!(
            "readiness.selected_after_setup.done.{}",
            readiness.readiness_label()
        ));
        apply_local_fallback(
            &config,
            explicit_connection,
            model,
            &mut connection_id,
            &mut readiness,
            trace,
            mode,
        )
        .await?;
    }

    if !readiness.readiness_state.allows_configured_model() {
        return Err(connection_not_ready_error(&connection_id, &readiness));
    }
    if !readiness.is_ready() {
        mode.emit(format!(
            "Connection `{connection_id}`: {}.",
            readiness.probe_status
        ));
    }

    Ok((config, connection_id))
}

fn shutdown_launched_server(launched_server: Option<Child>, detached: bool) {
    if let Some(mut child) = launched_server
        && !detached
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

async fn run_headless(args: RunArgs) -> Result<()> {
    let prompt = read_headless_prompt(&args)?;
    let launch_args = ChatArgs {
        native: args.native,
        server: args.server.clone(),
        token_file: args.token_file.clone(),
        connection: args.connection.clone(),
        no_setup: args.no_setup || args.json,
        fresh_helpers: args.fresh_helpers,
        ..ChatArgs::default()
    };
    let mut launch = prepare_runtime(
        launch_args,
        args.model.as_deref(),
        "belltower-run",
        if args.json {
            LaunchMode::Json
        } else {
            LaunchMode::Run
        },
    )
    .await?;
    let result = run_headless_turn(&args, &prompt, &launch).await;
    shutdown_launched_server(launch.launched_server.take(), false);
    result
}

const HEADLESS_TURN_TIMEOUT_SECONDS: u64 = 600;

fn headless_client(server: &str, token_file: Option<&Path>) -> Result<BelltowerClient> {
    let url = Url::parse(server)?;
    match token_file {
        Some(path) => BelltowerClient::new_with_auth_token_path(url, path),
        None => BelltowerClient::new_discovering_auth(url),
    }
    .map_err(client_error)
}

async fn run_headless_turn(args: &RunArgs, prompt: &str, launch: &PreparedLaunch) -> Result<()> {
    let client = headless_client(&launch.server_url, args.token_file.as_deref())?;
    let create_response = client
        .create_session(&CreateSessionRequest {
            execution: args
                .reasoning_effort
                .map(|effort| bt_core::SessionExecutionConfig {
                    reasoning_effort: Some(effort),
                    ..Default::default()
                }),
            project_root: client
                .resolve_project_root(args.project_root.as_deref(), args.server.is_none())
                .await
                .map_err(client_error)?,
            connection_id: launch.connection_id.clone(),
            model_id: args.model.clone(),
            tool_mode: None,
            display_name: Some(headless_display_name(prompt)),
            objective: Some(prompt.to_owned()),
            budget: None,
            approval_mode: None,
        })
        .await
        .map_err(client_error)?;
    let send_response = client
        .send_message(
            create_response.session.session_id,
            &SendMessageRequest {
                branch_id: create_response.branch.branch_id,
                message: Message::text(Role::User, prompt),
            },
        )
        .await
        .map_err(client_error)?;
    // Turns run detached from the send POST; wait for the session to settle
    // before reading the outcome.
    client
        .wait_for_session_settle(
            create_response.session.session_id,
            std::time::Duration::from_secs(HEADLESS_TURN_TIMEOUT_SECONDS),
        )
        .await
        .map_err(client_error)?;
    let messages = client
        .session_messages(create_response.session.session_id)
        .await
        .map_err(client_error)?;
    let assistant_text = render_headless_assistant_output(&messages.messages);
    let turns = client
        .session_turns(create_response.session.session_id)
        .await
        .map_err(client_error)?;
    let last_turn = turns.turns.last();
    let last_turn_status = last_turn.and_then(|turn| turn.status.as_deref());
    let model_id = last_turn
        .map(|turn| turn.model.as_str())
        .or(create_response.session.model_id.as_deref());
    let turn_failed = last_turn_status == Some("failed");
    let session_errors = if turn_failed {
        collect_session_error_lines(&client, create_response.session.session_id).await
    } else {
        Vec::new()
    };

    if args.json {
        let payload = serde_json::json!({
            "session_id": create_response.session.session_id.to_string(),
            "branch_id": create_response.branch.branch_id.to_string(),
            "connection_id": create_response.session.connection_id.to_string(),
            "model_id": model_id,
            "outcome": headless_outcome_label(&send_response.outcome),
            "queued_position": headless_queued_position(&send_response.outcome),
            "turn_status": last_turn_status,
            "errors": session_errors,
            "assistant_text": assistant_text,
            "message_count": messages.messages.len(),
        });
        serde_json::to_writer_pretty(io::stdout(), &payload)?;
        println!();
    } else {
        eprintln!(
            "Session: {} Branch: {} | {} ({})",
            create_response.session.session_id,
            create_response.branch.branch_id,
            create_response.session.connection_id,
            model_id.unwrap_or("default model")
        );
        if let SendMessageOutcome::Queued { position } = send_response.outcome {
            eprintln!("Queued at position {position}.");
        }
        if let Some(status @ ("awaiting_approval" | "awaiting_input")) = last_turn_status {
            let action = if status == "awaiting_approval" {
                "review the tool request"
            } else {
                "answer the question"
            };
            let resume = match (&args.server, args.native) {
                (Some(_), _) => {
                    "Run belltower resume with the same --server and authentication options"
                }
                (_, true) => "Run belltower resume --native",
                _ => "Run belltower resume",
            };
            eprintln!("{resume} and select the session above to {action}.");
        }
        if !turn_failed {
            if assistant_text.trim().is_empty() {
                if !matches!(
                    last_turn_status,
                    Some("awaiting_approval" | "awaiting_input")
                ) {
                    eprintln!(
                        "No assistant text returned. Inspect the session for pending control state."
                    );
                }
            } else {
                println!("{}", assistant_text.trim_end());
            }
        }
    }

    if turn_failed {
        if !args.json {
            for line in &session_errors {
                eprintln!("session error: {line}");
            }
        }
        return Err(BelltowerError::Provider(format!(
            "turn failed with {} recorded session error(s); session {}",
            session_errors.len(),
            create_response.session.session_id
        )));
    }

    Ok(())
}

async fn collect_session_error_lines(
    client: &BelltowerClient,
    session_id: bt_core::SessionId,
) -> Vec<String> {
    let Ok(events) = client.session_events(session_id, None).await else {
        return Vec::new();
    };
    events
        .events
        .iter()
        .filter_map(|envelope| match &envelope.payload {
            bt_core::EventPayload::SessionError {
                class,
                code,
                message,
                retryable,
            } => Some(format!(
                "[{class}/{code}{}] {message}",
                if *retryable { ", retryable" } else { "" }
            )),
            _ => None,
        })
        .collect()
}

fn read_headless_prompt(args: &RunArgs) -> Result<String> {
    let prompt = if let Some(prompt) = &args.prompt {
        prompt.clone()
    } else if let Some(path) = &args.prompt_file {
        fs::read_to_string(path)?
    } else if io::stdin().is_terminal() {
        return Err(BelltowerError::Config(
            "`belltower run` requires --prompt, --prompt-file, or piped stdin".to_owned(),
        ));
    } else {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        input
    };
    if prompt.trim().is_empty() {
        return Err(BelltowerError::Config(
            "headless prompt cannot be empty".to_owned(),
        ));
    }
    Ok(prompt)
}

fn render_headless_assistant_output(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant)
        .map(|message| message.text_parts().collect::<Vec<_>>().join(""))
        .unwrap_or_default()
}

fn headless_display_name(prompt: &str) -> String {
    let compact = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= 80 {
        compact
    } else {
        let mut display = compact.chars().take(77).collect::<String>();
        display.push_str("...");
        display
    }
}

fn headless_outcome_label(outcome: &SendMessageOutcome) -> &'static str {
    match outcome {
        SendMessageOutcome::Dispatched => "dispatched",
        SendMessageOutcome::Queued { .. } => "queued",
    }
}

fn headless_queued_position(outcome: &SendMessageOutcome) -> Option<usize> {
    match outcome {
        SendMessageOutcome::Dispatched => None,
        SendMessageOutcome::Queued { position } => Some(*position),
    }
}

fn client_error(error: ClientError) -> BelltowerError {
    match error {
        ClientError::Core(error) => error,
        other => BelltowerError::Protocol(other.to_string()),
    }
}

async fn run_setup(args: SetupArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    fs::create_dir_all(config_dir())?;

    let selected = match args.connection.clone() {
        Some(connection) => connection,
        None if args.non_interactive => {
            return Err(BelltowerError::Config(
                "--non-interactive setup requires --connection".to_owned(),
            ));
        }
        None => {
            let providers: Vec<_> = config
                .connections
                .iter()
                .filter(|c| connection_supported(c))
                .collect();
            // Listing stored IDs never runs an external credential command or probes
            // an unrelated provider. The chosen provider is still checked below.
            let stored = configured_credential_store(None)
                .and_then(|store| store.store().list_stored())
                .unwrap_or_default();
            let saved =
                |c: &ConnectionDescriptor| bt_auth::vault::allowed(c) || stored.contains(&c.id.0);
            let labels = providers
                .iter()
                .map(|c| {
                    let saved = if saved(c) { "  ·  key saved" } else { "" };
                    format!("{}{saved}  ·  {}", c.id, c.default_model)
                })
                .collect::<Vec<_>>();
            let default = providers
                .iter()
                .position(|c| c.id == config.defaults.default_connection && saved(c))
                .or_else(|| providers.iter().position(|c| saved(c)))
                .or_else(|| {
                    providers
                        .iter()
                        .position(|c| c.id == config.defaults.default_connection)
                })
                .unwrap_or(0);
            let index = setup_menu::choose(
                "Choose a model provider",
                "Use an approved key, add one or connect a local model.",
                &labels,
                default,
                true,
            )?;
            providers[index].id.clone()
        }
    };

    let selected_connection = find_connection(&config, &selected)?;
    ensure_connection_supported(selected_connection)?;
    if selected != ConnectionId::new("local") {
        let secret = resolve_secret_input(args.api_key, args.api_key_env, args.api_key_command)?;
        let requires_auth = secret.is_none()
            && connection_needs_auth_setup(&connection_readiness(&config, &selected).await?);
        if let Some(secret) = secret {
            ensure_connection_supports_api_key_login(selected_connection)?;
            let storage =
                credentials::connect_model(&config, selected_connection, secret, None).await?;
            println!("Stored credentials in {storage}");
            println!(
                "Belltower will resolve them through the configured auth storage on each run."
            );
        } else if requires_auth {
            if connection_supports_device_code_login(selected_connection) {
                if args.non_interactive {
                    return Err(BelltowerError::Config(format!(
                        "non-interactive setup for `{selected}` requires `belltower provider connect {selected}` to complete device-code auth first"
                    )));
                }
                let login_args = LoginArgs {
                    connection: Some(selected.clone()),
                    storage: None,
                    api_key: None,
                    api_key_env: None,
                    api_key_command: None,
                    device_auth: true,
                    issuer_base_url: None,
                    client_id: None,
                };
                run_chatgpt_device_login(&selected, &login_args, None).await?;
            } else {
                ensure_connection_supports_api_key_login(selected_connection)?;
                if args.non_interactive {
                    return Err(BelltowerError::Config(
                    "non-interactive setup for cloud providers requires --api-key, --api-key-env, or --api-key-command"
                        .to_owned(),
                ));
                }
                let storage = prompt_and_store_key(&config, &selected, None).await?;
                println!("Stored credentials in {storage}");
                println!(
                    "Belltower will resolve them through the configured auth storage on each run."
                );
            }
        } else {
            println!("Credentials for `{selected}` are configured.");
            if !args.non_interactive {
                onboarding::offer_shell_key(selected_connection).await?;
            }
        }
    }
    let (model, selected_connection) = if selected == ConnectionId::new("local") {
        let (model, backend) = resolve_local_model_selection(
            &config,
            selected_connection,
            args.model,
            args.non_interactive,
        )
        .await?;
        let inspection =
            inspect_local_connection_model_status(&config, &model, backend.as_ref()).await?;
        (model, inspection)
    } else {
        let inventory = inspect_connection_model_inventory(&config, &selected).await?;
        let model = resolve_remote_model_selection(
            selected_connection,
            args.model,
            args.non_interactive,
            &inventory,
        )?;
        let inspection =
            inspect_connection_model_status(&config, &selected, Some(&model), None).await?;
        (model, inspection)
    };
    if !selected_connection
        .readiness_state
        .allows_configured_model()
    {
        return Err(BelltowerError::Config(format!(
            "Cannot use {model} on {selected} ({}). Check the connection with `belltower doctor` or choose a different model in setup.",
            selected_connection.readiness_label()
        )));
    }
    persist_default_connection(&selected)?;
    persist_connection_default_model(&selected, &model)?;
    println!("Default connection set to `{selected}`.");
    println!("Default model set to `{model}`.");
    print_check(
        selected_connection.is_ready(),
        &format!("connection probe for `{selected}`"),
        format!(
            "{}: {}",
            selected_connection.readiness_label(),
            selected_connection.probe_status
        ),
    );
    if setup_menu::in_chat() {
        setup_menu::report(bt_tui::SetupResult::Model(selected, model))?;
    } else {
        println!("Start chatting with `belltower`.");
    }
    Ok(())
}

async fn run_login(args: LoginArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let explicit_storage = args.storage.clone().map(Into::into);
    let connection = match args.connection.clone() {
        Some(connection) => connection,
        None => prompt_for_connection(&config, ConnectionPromptMode::Loginable).await?,
    };
    if connection == ConnectionId::new("local") {
        return Err(BelltowerError::Unsupported(
            "A local model needs no provider key. Use `belltower model --connection local`."
                .to_owned(),
        ));
    }
    let descriptor = find_connection(&config, &connection)?;
    if connection_supports_device_code_login(descriptor) {
        let api_key_override =
            args.api_key.is_some() || args.api_key_env.is_some() || args.api_key_command.is_some();
        if api_key_override {
            return Err(BelltowerError::Unsupported(format!(
                "connection `{connection}` uses device-code OAuth; API-key login flags are not supported"
            )));
        }
        return run_chatgpt_device_login(&connection, &args, explicit_storage).await;
    }

    ensure_connection_supported(descriptor)?;
    if args.device_auth {
        return Err(BelltowerError::Unsupported(format!(
            "connection `{connection}` does not support device-code login"
        )));
    }
    ensure_connection_supports_api_key_login(descriptor)?;

    let storage = match resolve_secret_input(args.api_key, args.api_key_env, args.api_key_command)?
    {
        Some(secret) => {
            credentials::connect_model(&config, descriptor, secret, explicit_storage).await?
        }
        None => prompt_and_store_key(&config, &connection, explicit_storage).await?,
    };
    println!("Stored credentials for `{}` in {}", connection, storage);
    Ok(())
}

async fn run_chatgpt_device_login(
    connection: &ConnectionId,
    args: &LoginArgs,
    explicit_storage: Option<CredentialStoreMode>,
) -> Result<()> {
    let issuer = args
        .issuer_base_url
        .clone()
        .unwrap_or_else(|| OPENAI_CHATGPT_ISSUER.to_owned());
    let client_id = args
        .client_id
        .clone()
        .unwrap_or_else(|| OPENAI_CHATGPT_CLIENT_ID.to_owned());
    let session = ChatGptDeviceCodeSession::start(
        ChatGptLoginOptions::for_provider(connection.0.as_str())
            .with_shared_store(configured_credential_store(explicit_storage)?.store())
            .with_issuer(issuer)
            .with_client_id(client_id),
    )
    .await?;
    println!("To authenticate `{connection}` with ChatGPT, visit:");
    println!("  {}", session.authorize_url());
    println!("Enter this code when prompted:");
    println!("  {}", session.user_code());
    println!("Waiting for authorization...");
    let storage = session.wait_for_completion().await?;
    println!(
        "Stored ChatGPT credentials for `{}` in {}",
        connection, storage
    );
    Ok(())
}

async fn run_logout(args: LogoutArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let connection = match args.connection {
        Some(connection) => connection,
        None => prompt_for_connection(&config, ConnectionPromptMode::Logout).await?,
    };
    let storage = auth_storage_summary(None)?;
    if credentials::disconnect(&config, &connection.0).await? {
        return Ok(());
    }
    if clear_credentials(connection.0.as_str(), None)? {
        println!("Removed stored credentials for `{connection}` from {storage}.",);
    } else {
        println!("No stored credentials found for `{connection}` in {storage}.",);
    }
    Ok(())
}

async fn run_web(args: WebArgs) -> Result<()> {
    match args.command {
        WebCommand::Status => run_web_status().await,
        WebCommand::Configure(args) => run_web_configure(args).await,
        WebCommand::Connect(args) => run_web_login(args).await,
        WebCommand::Disconnect(args) => run_web_logout(args).await,
    }
}

async fn run_web_status() -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    print_web_status(&config)
}

async fn run_web_configure(args: WebBackendCredentialArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let backend = find_web_backend(&config, &args.backend)?;
    if !backend.enabled {
        return Err(BelltowerError::Config(format!(
            "web backend `{}` is disabled in config",
            backend.id
        )));
    }
    persist_web_search_backend(&backend.id)?;
    let explicit_storage = args.storage.clone().map(Into::into);
    if let Some(secret) =
        resolve_secret_input(args.api_key, args.api_key_env, args.api_key_command)?
    {
        let storage = credentials::save(
            &config,
            &backend.credential_provider_id(),
            secret,
            explicit_storage,
        )
        .await?;
        println!(
            "Stored credentials for web backend `{}` in {storage}.",
            backend.id
        );
    }
    println!("Saved web search preference `{}`.", backend.id);
    let refreshed = BelltowerConfig::load(None)?;
    print_web_status(&refreshed)
}

async fn run_web_login(args: WebBackendCredentialArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let backend = find_web_backend(&config, &args.backend)?;
    if !backend.enabled {
        return Err(BelltowerError::Config(format!(
            "web backend `{}` is disabled in config",
            backend.id
        )));
    }
    let explicit_storage = args.storage.clone().map(Into::into);
    let credential_id = ConnectionId::new(backend.credential_provider_id());
    let storage = match resolve_secret_input(args.api_key, args.api_key_env, args.api_key_command)?
    {
        Some(secret) => {
            credentials::save(&config, &credential_id.0, secret, explicit_storage).await?
        }
        None => prompt_and_store_key(&config, &credential_id, explicit_storage).await?,
    };
    println!(
        "Stored credentials for web backend `{}` in {storage}.",
        backend.id
    );
    Ok(())
}

async fn run_web_logout(args: WebBackendOnlyArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let backend = find_web_backend(&config, &args.backend)?;
    let credential_id = backend.credential_provider_id();
    let storage = auth_storage_summary(None)?;
    if credentials::disconnect(&config, &credential_id).await? {
        return Ok(());
    }
    if clear_credentials(&credential_id, None)? {
        println!(
            "Removed stored credentials for web backend `{}` from {storage}.",
            backend.id
        );
    } else {
        println!(
            "No stored credentials found for web backend `{}` in {storage}.",
            backend.id
        );
    }
    Ok(())
}

async fn run_model(args: ModelArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let selected = match args.connection {
        Some(connection) => connection,
        None if args.non_interactive => {
            return Err(BelltowerError::Config(
                "--non-interactive model selection requires --connection".to_owned(),
            ));
        }
        None => prompt_for_connection(&config, ConnectionPromptMode::Runnable).await?,
    };
    let connection = find_connection(&config, &selected)?;
    ensure_connection_supported(connection)?;

    let model = if selected == ConnectionId::new("local") {
        resolve_local_model_selection(&config, connection, args.model, args.non_interactive)
            .await?
            .0
    } else {
        let mut inventory = inspect_connection_model_inventory(&config, &selected).await?;
        if inventory_needs_auth_setup(&inventory) {
            println!("No credentials found for `{selected}`.");
            if args.non_interactive {
                return Err(BelltowerError::Auth(format!(
                    "credentials are required for `{selected}` in non-interactive mode"
                )));
            }
            run_login(LoginArgs {
                connection: Some(selected.clone()),
                storage: None,
                api_key: None,
                api_key_env: None,
                api_key_command: None,
                device_auth: false,
                issuer_base_url: None,
                client_id: None,
            })
            .await?;
            inventory = inspect_connection_model_inventory(&config, &selected).await?;
        } else if !inventory.is_ready() {
            println!(
                "Connection `{selected}` is {}: {}. You can still change the default model.",
                inventory.readiness_label(),
                inventory.probe_status
            );
        }
        resolve_remote_model_selection(connection, args.model, args.non_interactive, &inventory)?
    };
    persist_default_connection(&selected)?;
    persist_connection_default_model(&selected, &model)?;
    println!("Default connection set to `{selected}`.");
    println!("Default model set to `{model}`.");
    Ok(())
}

fn check_binaries() {
    print_check(
        resolve_binary(binary_name_for(BinaryTarget::Server), false).is_some(),
        "server binary",
        binary_resolution_message(BinaryTarget::Server),
    );
    print_check(
        resolve_binary(binary_name_for(BinaryTarget::Tui), false).is_some(),
        "tui binary",
        binary_resolution_message(BinaryTarget::Tui),
    );
}

async fn run_doctor() -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let StatusWithModels {
        status: inspection,
        connection_models,
        local_backends,
    } = inspect_status_with_models(&config).await?;
    let server_url = format!("http://{}:{}/", config.server.host, config.server.port);
    let server_running = server_healthy(&server_url).await;

    println!("Belltower doctor");
    println!();
    print_check(
        config_path().exists(),
        "config file",
        if config_path().exists() {
            format!("using {}", config_path())
        } else {
            format!("will create {}", config_path())
        },
    );
    print_check(true, "auth storage", auth_storage_summary(None)?);
    check_binaries();
    print_check(server_running, "server health", server_url.clone());

    println!();
    println!("Connections:");
    for connection in &inspection.connections {
        print_check(
            connection.is_ready(),
            &format!("  {}", connection.connection_id),
            doctor_connection_detail(connection),
        );
    }

    println!();
    println!("Connection models:");
    for connection in &connection_models {
        println!("  {}", render_connection_model_inventory(connection));
    }

    println!();
    print_web_status(&config)?;

    println!();
    println!("Local model backends:");
    for backend in local_backends {
        let ready = matches!(backend.status, ModelBackendStatus::Ready);
        let status = format_backend_status(&backend.status);
        let models = backend_models_detail(&backend);
        print_check(
            ready,
            &format!("  {}", backend.label),
            format!("{status}; {models}"),
        );
    }

    println!();
    println!("Default connection: {}", config.defaults.default_connection);
    if let Some(connection) = config
        .connections
        .iter()
        .find(|connection| connection.id == config.defaults.default_connection)
    {
        println!("Default model: {}", connection.default_model);
    }

    println!();
    if !server_running {
        println!("Next step: run `belltower` to auto-start the server and launch the TUI.");
    } else {
        println!("Next step: run `belltower` to connect the TUI to the running server.");
    }
    Ok(())
}

async fn run_status(args: StatusArgs) -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let StatusWithModels {
        status: inspection,
        connection_models,
        local_backends,
    } = inspect_status_with_models(&config).await?;

    println!("Config dir: {}", config_dir());
    println!("Config file: {}", config_path());
    println!("Auth storage: {}", inspection.auth_storage);
    println!("Default connection: {}", inspection.default_connection);
    println!(
        "Server: http://{}:{}/",
        config.server.host, config.server.port
    );

    println!();
    println!("Connections:");
    for connection in inspection.connections {
        let auth_state = match connection.auth_state {
            bt_core::ConnectionAuthState::NotRequired => "not required",
            bt_core::ConnectionAuthState::Missing => "missing",
            bt_core::ConnectionAuthState::Configured => "configured",
        };
        let support = match connection.support_state {
            bt_core::ConnectionSupportState::RuntimeSupported => "runtime-supported",
            bt_core::ConnectionSupportState::Planned => "planned",
        };
        let note = match (&connection.auth_kind, &connection.auth_source) {
            (Some(kind), Some(source)) => {
                let kind = match kind {
                    bt_core::CredentialKind::ApiKey => "secret",
                    bt_core::CredentialKind::OAuthToken => "oauth",
                    bt_core::CredentialKind::JsonDocument => "json",
                };
                let tried = if connection.auth_tried_sources.is_empty() {
                    String::new()
                } else {
                    format!(" tried={}", connection.auth_tried_sources.join(" -> "))
                };
                format!(" kind={kind} source={source}{tried}")
            }
            _ => String::new(),
        };
        let methods_note = if connection.auth_methods.is_empty() {
            String::new()
        } else {
            format!(
                " methods={}",
                connection
                    .auth_methods
                    .iter()
                    .map(|method| method.label.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let probe_note = if args.probe {
            format!(" probe={}", connection.probe_status)
        } else {
            String::new()
        };
        println!(
            "  {} ({}) [auth={} support={} readiness={}] model={}{}{}{}",
            connection.connection_id,
            connection.provider,
            auth_state,
            support,
            connection.readiness_label(),
            connection.default_model,
            note,
            methods_note,
            probe_note,
        );
    }

    println!();
    println!("Connection models:");
    for connection in &connection_models {
        println!("  {}", render_connection_model_inventory(connection));
    }

    println!();
    print_web_status(&config)?;

    println!();
    println!("Local model backends:");
    for backend in local_backends {
        println!(
            "  {} {} {}",
            backend.label,
            format_backend_status(&backend.status),
            backend_models_detail(&backend)
        );
    }

    let health_url = format!("http://{}:{}/", config.server.host, config.server.port);
    println!();
    println!(
        "Server running: {}",
        if server_healthy(&health_url).await {
            "yes"
        } else {
            "no"
        }
    );
    Ok(())
}

async fn prompt_for_connection(
    config: &BelltowerConfig,
    mode: ConnectionPromptMode,
) -> Result<ConnectionId> {
    let choices = connection_choices(config)
        .await?
        .into_iter()
        .filter(|choice| connection_prompt_allows(mode, choice))
        .collect::<Vec<_>>();
    if choices.is_empty() {
        return Err(BelltowerError::Config(match mode {
            ConnectionPromptMode::Runnable => {
                "no runnable connections are available; supported choices are local, openai, and anthropic"
                    .to_owned()
            }
            ConnectionPromptMode::Loginable => {
                "no login-capable connections are available".to_owned()
            }
            ConnectionPromptMode::Logout => {
                "no stored provider credentials are available to clear".to_owned()
            }
        }));
    }
    let recommended_index = choices
        .iter()
        .position(|choice| choice.recommended)
        .unwrap_or(0);
    println!("{}", connection_prompt_title(mode));
    for (index, choice) in choices.iter().enumerate() {
        let suffix = if choice.recommended {
            " (recommended)"
        } else {
            ""
        };
        println!(
            "  {}. {} [{}]{}",
            index + 1,
            choice.id,
            choice.status,
            suffix
        );
        println!(
            "     provider={} model={}",
            choice.provider, choice.default_model
        );
    }
    print!("Selection [{}]: ", recommended_index + 1);
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(choices[recommended_index].id.clone());
    }
    if let Ok(index) = trimmed.parse::<usize>()
        && let Some(choice) = choices.get(index.saturating_sub(1))
    {
        return Ok(choice.id.clone());
    }
    choices
        .iter()
        .find(|choice| choice.id.0 == trimmed)
        .map(|choice| choice.id.clone())
        .ok_or_else(|| BelltowerError::Config(format!("unknown setup selection `{trimmed}`")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionPromptMode {
    Runnable,
    Loginable,
    Logout,
}

fn connection_prompt_title(mode: ConnectionPromptMode) -> &'static str {
    match mode {
        ConnectionPromptMode::Runnable => "Choose a default connection:",
        ConnectionPromptMode::Loginable => "Choose a provider to authenticate:",
        ConnectionPromptMode::Logout => "Choose a provider to clear from the auth store:",
    }
}

fn connection_prompt_allows(mode: ConnectionPromptMode, choice: &ConnectionChoice) -> bool {
    match mode {
        ConnectionPromptMode::Runnable => choice.supported,
        ConnectionPromptMode::Loginable => {
            choice.auth_required
                && (choice.api_key_login_supported || choice.device_code_login_supported)
        }
        ConnectionPromptMode::Logout => choice.auth_required,
    }
}

async fn connection_readiness(
    config: &BelltowerConfig,
    connection_id: &ConnectionId,
) -> Result<ConnectionReadinessInspection> {
    inspect_connection_status(config, connection_id).await
}

async fn launch_connection_readiness(
    config: &BelltowerConfig,
    connection_id: &ConnectionId,
    explicit_connection: bool,
    model: Option<&str>,
) -> Result<ConnectionReadinessInspection> {
    let timeout = (!explicit_connection && connection_id != &ConnectionId::new("local"))
        .then_some(IMPLICIT_REMOTE_READINESS_TIMEOUT);
    inspect_connection_model_status(config, connection_id, model, timeout).await
}

fn connection_needs_auth_setup(connection: &ConnectionReadinessInspection) -> bool {
    matches!(connection.auth_state, bt_core::ConnectionAuthState::Missing)
        || matches!(
            connection.readiness_state,
            bt_core::ConnectionReadinessState::MissingAuth
        )
}

fn inventory_needs_auth_setup(connection: &ConnectionModelInventory) -> bool {
    matches!(connection.auth_state, bt_core::ConnectionAuthState::Missing)
        || matches!(
            connection.readiness_state,
            bt_core::ConnectionReadinessState::MissingAuth
        )
}

fn connection_needs_launch_setup(
    connection_id: &ConnectionId,
    connection: &ConnectionReadinessInspection,
) -> bool {
    if connection_id == &ConnectionId::new("local") {
        !connection.is_ready()
    } else {
        connection_needs_auth_setup(connection)
    }
}

fn should_fallback_to_local_connection(
    explicit_connection: bool,
    connection_id: &ConnectionId,
    readiness: &ConnectionReadinessInspection,
) -> bool {
    !explicit_connection
        && connection_id != &ConnectionId::new("local")
        && !readiness.readiness_state.allows_configured_model()
}

async fn apply_local_fallback(
    config: &BelltowerConfig,
    explicit_connection: bool,
    model: Option<&str>,
    connection_id: &mut ConnectionId,
    readiness: &mut ConnectionReadinessInspection,
    trace: &mut StartupTrace,
    mode: LaunchMode,
) -> Result<()> {
    if !should_fallback_to_local_connection(explicit_connection, connection_id, readiness) {
        return Ok(());
    }
    let local_id = ConnectionId::new("local");
    if !config
        .connections
        .iter()
        .any(|connection| connection.id == local_id)
    {
        return Ok(());
    }

    trace.mark("readiness.local_fallback.start");
    let local_readiness = inspect_connection_model_status(config, &local_id, model, None).await?;
    trace.mark(format!(
        "readiness.local_fallback.done.{}",
        local_readiness.readiness_label()
    ));
    if local_readiness.is_ready() {
        mode.emit(format!(
            "Default connection `{}` is {}: {}. Falling back to `local`.",
            connection_id,
            readiness.readiness_label(),
            readiness.probe_status
        ));
        *connection_id = local_id;
        *readiness = local_readiness;
    }
    Ok(())
}

fn connection_not_ready_error(
    connection_id: &ConnectionId,
    connection: &ConnectionReadinessInspection,
) -> BelltowerError {
    use bt_core::ConnectionReadinessState;
    // A failed provider check need not be an authentication failure. The
    // protected key test can distinguish access denial without echoing probe details.
    let message = match connection.readiness_state {
        ConnectionReadinessState::Degraded
            if connection.auth_kind == Some(bt_core::CredentialKind::ApiKey)
                && !auth_methods_support_device_code_login(&connection.auth_methods) =>
        {
            format!(
                "The provider check failed for `{connection_id}`. Run `belltower credentials test model {connection_id}` to check the key or `belltower provider connect {connection_id}` to replace it."
            )
        }
        ConnectionReadinessState::MissingAuth => {
            format!(
                "Sign in to `{connection_id}` with `belltower provider connect {connection_id}`."
            )
        }
        ConnectionReadinessState::Degraded
        | ConnectionReadinessState::ValidationFailed
        | ConnectionReadinessState::Unreachable => format!(
            "Connection `{connection_id}` failed its readiness check ({}). Run `belltower doctor` to check your settings.",
            connection.readiness_label()
        ),
        _ => format!(
            "connection `{connection_id}` is {}: {}",
            connection.readiness_label(),
            connection.probe_status
        ),
    };
    BelltowerError::Config(message)
}

fn find_connection<'a>(
    config: &'a BelltowerConfig,
    connection_id: &ConnectionId,
) -> Result<&'a ConnectionDescriptor> {
    config
        .connections
        .iter()
        .find(|connection| &connection.id == connection_id)
        .ok_or_else(|| {
            BelltowerError::Config(format!("connection `{connection_id}` is not configured"))
        })
}

fn find_web_backend<'a>(
    config: &'a BelltowerConfig,
    backend_id: &str,
) -> Result<&'a bt_core::WebBackendConfig> {
    config
        .web
        .backends
        .iter()
        .find(|backend| backend.id.eq_ignore_ascii_case(backend_id.trim()))
        .ok_or_else(|| {
            BelltowerError::Config(format!("web backend `{backend_id}` is not configured"))
        })
}

fn print_web_status(config: &BelltowerConfig) -> Result<()> {
    let inspection = inspect_web_status(config)?;
    println!("Web retrieval");
    match inspection.effective_search_backend {
        Ok(backend) => println!("Search backend: {backend}"),
        Err(error) => println!("Search backend: unavailable ({error})"),
    }
    println!(
        "Search preference: {}",
        inspection
            .configured_search_backend
            .as_deref()
            .unwrap_or("auto")
    );
    println!("Fetch backend: {}", inspection.fetch_backend);
    println!("Backends:");
    for backend in &inspection.backends {
        println!("  {}: {}", backend.backend_id, web_backend_detail(backend));
    }
    Ok(())
}

fn web_backend_detail(backend: &WebBackendInspection) -> String {
    let mut detail = match backend.state {
        WebBackendCredentialState::Disabled => "disabled".to_owned(),
        WebBackendCredentialState::Configured => "API key configured (untested)".to_owned(),
        WebBackendCredentialState::Missing => "API key missing".to_owned(),
        WebBackendCredentialState::Unsupported => "unsupported credential type".to_owned(),
        WebBackendCredentialState::LookupFailed => "credential lookup failed".to_owned(),
    };
    if let Some(source) = &backend.auth_source {
        let tried = if backend.auth_tried_sources.is_empty() {
            String::new()
        } else {
            format!(", tried {}", backend.auth_tried_sources.join(" -> "))
        };
        detail.push_str(&format!(" (source {source}{tried})"));
    }
    if matches!(
        backend.state,
        WebBackendCredentialState::Missing
            | WebBackendCredentialState::Unsupported
            | WebBackendCredentialState::LookupFailed
    ) {
        detail.push_str(&format!(
            ". Run `belltower web connect {}`.",
            backend.backend_id
        ));
    }
    detail
}

fn ensure_connection_supported(connection: &ConnectionDescriptor) -> Result<()> {
    if connection_supported(connection) {
        Ok(())
    } else {
        unsupported_connection_error(connection)
    }
}

fn connection_supports_api_key_login(connection: &ConnectionDescriptor) -> bool {
    auth_methods_support_api_key_login(
        &connection.auth_methods,
        !connection.auth_sources.is_empty(),
    )
}

fn connection_supports_device_code_login(connection: &ConnectionDescriptor) -> bool {
    auth_methods_support_device_code_login(&connection.auth_methods)
}

fn auth_methods_support_api_key_login(
    auth_methods: &[bt_core::ConnectionAuthMethodDescriptor],
    auth_required: bool,
) -> bool {
    bt_readiness::installation_keys::supports_api_key(auth_methods, auth_required)
}

fn auth_methods_support_device_code_login(
    auth_methods: &[bt_core::ConnectionAuthMethodDescriptor],
) -> bool {
    auth_methods
        .iter()
        .any(|method| method.kind == AuthMethodKind::OAuthDeviceCode)
}

fn ensure_connection_supports_api_key_login(connection: &ConnectionDescriptor) -> Result<()> {
    if connection_supports_api_key_login(connection) {
        return Ok(());
    }

    let supported_auth = if connection.auth_methods.is_empty() {
        "its configured auth path".to_owned()
    } else {
        connection
            .auth_methods
            .iter()
            .map(|method| method.label.clone())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Err(BelltowerError::Unsupported(format!(
        "connection `{}` does not support the current API-key login flow; supported auth methods: {}",
        connection.id, supported_auth
    )))
}

fn unsupported_connection_error(connection: &ConnectionDescriptor) -> Result<()> {
    Err(unsupported_connection_belltower_error(connection))
}

fn unsupported_connection_belltower_error(connection: &ConnectionDescriptor) -> BelltowerError {
    BelltowerError::Unsupported(format!(
        "connection `{}` uses provider `{}` which is not implemented in Belltower yet",
        connection.id, connection.provider
    ))
}

#[cfg(test)]
fn connection_support_label(connection: &ConnectionDescriptor) -> &'static str {
    if connection_supported(connection) {
        "runtime-supported"
    } else {
        "planned"
    }
}

fn resolve_secret_input(
    api_key: Option<String>,
    api_key_env: Option<String>,
    api_key_command: Option<String>,
) -> Result<Option<CredentialInput>> {
    if let Some(secret) = api_key {
        return Ok(Some(CredentialInput::Literal(secret.trim().to_owned())));
    }
    if let Some(env_var) = api_key_env {
        if env_var.trim().is_empty() {
            return Err(BelltowerError::Auth(
                "--api-key-env cannot be empty".to_owned(),
            ));
        }
        let _ = std::env::var(env_var.trim()).map_err(|_| {
            BelltowerError::Auth(format!(
                "environment variable `{}` is not set",
                env_var.trim()
            ))
        })?;
        return Ok(Some(CredentialInput::EnvReference(
            env_var.trim().to_owned(),
        )));
    }
    if let Some(command) = api_key_command {
        let command = command.trim();
        if command.is_empty() {
            return Err(BelltowerError::Auth(
                "--api-key-command cannot be empty".to_owned(),
            ));
        }
        return Ok(Some(CredentialInput::CommandReference(command.to_owned())));
    }
    Ok(None)
}

async fn resolve_local_model_selection(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    requested: Option<String>,
    non_interactive: bool,
) -> Result<(String, Option<ModelBackendDescriptor>)> {
    let backend = LocalModelManager::from_config(config)?
        .backend_for_endpoint(&connection.base_url)
        .await;
    let (backend_label, models) = backend
        .as_ref()
        .map(|backend| (backend.label.as_str(), backend.available_models.as_slice()))
        .unwrap_or(("configured local backend", &[]));
    let model = if let Some(model) = requested {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(BelltowerError::Config("model cannot be empty".to_owned()));
        }
        if !models.is_empty() && !models.iter().any(|name| name == trimmed) {
            return Err(BelltowerError::Config(format!(
                "model `{trimmed}` is not available on {backend_label}; choose one of: {}",
                models.join(", ")
            )));
        }
        trimmed.to_owned()
    } else if models.is_empty() {
        println!(
            "No local models were detected. Keeping `{}` as the default model.",
            connection.default_model
        );
        connection.default_model.clone()
    } else {
        let recommended_index = models
            .iter()
            .position(|model| model == &connection.default_model)
            .unwrap_or(0);
        if non_interactive {
            let selected = &models[recommended_index];
            if selected != &connection.default_model {
                println!(
                    "Configured local model `{}` is not available. Using `{selected}` instead.",
                    connection.default_model
                );
            }
            selected.clone()
        } else {
            let index = setup_menu::choose(
                "Choose a model",
                backend_label,
                models,
                recommended_index,
                true,
            )?;
            models[index].clone()
        }
    };
    Ok((model, backend))
}

fn resolve_remote_model_selection(
    connection: &ConnectionDescriptor,
    requested: Option<String>,
    non_interactive: bool,
    inventory: &ConnectionModelInventory,
) -> Result<String> {
    let connection_id = &connection.id;
    let discoverable_models = inventory.discovered_source.is_some().then(|| {
        inventory
            .discoverable_models()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>()
    });

    if let Some(model) = requested {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(BelltowerError::Config("model cannot be empty".to_owned()));
        }
        if let Some(choices) = &discoverable_models
            && !choices.iter().any(|candidate| candidate == trimmed)
        {
            return Err(BelltowerError::Config(format!(
                "model `{trimmed}` is not discoverable for `{connection_id}`; choose one of: {}",
                choices.join(", ")
            )));
        }
        return Ok(trimmed.to_owned());
    }

    if let Some(choices) = discoverable_models {
        let recommended = choices.first().cloned().ok_or_else(|| {
            BelltowerError::Config(format!(
                "no discoverable models are currently available for `{connection_id}`; authenticate and retry once model discovery succeeds"
            ))
        })?;

        if non_interactive {
            return Ok(recommended);
        }

        let index = setup_menu::choose(
            "Choose a model",
            &connection_id.to_string(),
            &choices,
            choices
                .iter()
                .position(|m| m == &connection.default_model)
                .unwrap_or(0),
            true,
        )?;
        return Ok(choices[index].clone());
    }

    if non_interactive {
        return Ok(connection.default_model.clone());
    }

    if bt_tui::interactive() {
        let mut choices = vec![connection.default_model.clone()];
        for model in &connection.model_fallbacks {
            if !choices.contains(model) {
                choices.push(model.clone());
            }
        }
        choices.push("Enter a model ID…".to_owned());
        let index = setup_menu::choose(
            "Choose a model",
            "Showing configured models. Live discovery is unavailable.",
            &choices,
            0,
            true,
        )?;
        return if index == choices.len() - 1 {
            prompt_non_empty("Model ID: ")
        } else {
            Ok(choices[index].clone())
        };
    }

    println!();
    println!(
        "Default model for `{connection_id}` is `{}`.",
        connection.default_model
    );
    if !connection.model_fallbacks.is_empty() {
        println!(
            "Known alternatives: {}",
            connection.model_fallbacks.join(", ")
        );
    }
    print!("Model [{}]: ", connection.default_model);
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        Ok(connection.default_model.clone())
    } else {
        Ok(trimmed.to_owned())
    }
}

fn prompt_for_secret(connection_id: &ConnectionId) -> Result<String> {
    let prompt = format!("Enter API key for `{connection_id}`: ");
    let secret = rpassword::prompt_password(prompt)
        .map_err(|error| BelltowerError::Auth(error.to_string()))?;
    let secret = secret.trim().to_owned();
    if secret.is_empty() {
        return Err(BelltowerError::Auth("API key cannot be empty".to_owned()));
    }
    Ok(secret)
}

async fn prompt_and_store_key(
    config: &BelltowerConfig,
    connection_id: &ConnectionId,
    storage: Option<CredentialStoreMode>,
) -> Result<String> {
    use bt_readiness::installation_keys::{KeyKind, account_target};
    let (kind, id) = match connection_id.0.strip_prefix("web:") {
        Some(id) => (KeyKind::Search, id),
        None => (KeyKind::Model, connection_id.0.as_str()),
    };
    enum Method {
        Paste,
        Environment,
        Command,
        Account,
    }
    let mut methods = vec![
        (
            Method::Paste,
            "Paste an API key · Save in OpenSci for HTTPS providers",
        ),
        (Method::Environment, "Environment variable"),
        (Method::Command, "Command that returns a key"),
    ];
    if let Ok(target) = account_target(config, kind, id)
        && bt_auth::vault::permission(&target) == Some(false)
    {
        // Keep the numeric choices stable for scripts that pipe answers into setup.
        let position = if bt_tui::interactive() {
            1
        } else {
            methods.len()
        };
        methods.insert(
            position,
            (
                Method::Account,
                "Reconnect this installation to the saved OpenSci key",
            ),
        );
    }
    let options = methods
        .iter()
        .map(|(_, label)| (*label).to_owned())
        .collect::<Vec<_>>();
    let index = setup_menu::choose(
        "Connect your provider",
        &connection_id.to_string(),
        &options,
        0,
        false,
    )?;
    let input = match methods[index].0 {
        Method::Paste => CredentialInput::Literal(prompt_for_secret(connection_id)?),
        Method::Account => {
            use bt_readiness::installation_keys::{KeyAction, manage};
            manage(config, KeyAction::Allow(kind, id))
                .await
                .map_err(|e| BelltowerError::Auth(e.to_string()))?;
            return Ok("your OpenSci account".to_owned());
        }
        Method::Environment => {
            let env_var = prompt_non_empty("Environment variable name: ")?;
            if std::env::var(&env_var).is_err() {
                println!(
                    "Warning: `{env_var}` is not set in the current shell. Belltower will store the reference anyway."
                );
            }
            if launcher::service_available() {
                println!("The background service also needs {env_var} in its own environment.");
            }
            CredentialInput::EnvReference(env_var)
        }
        Method::Command => {
            let command = prompt_non_empty("Shell command: ")?;
            CredentialInput::CommandReference(command)
        }
    };
    match kind {
        KeyKind::Model => {
            credentials::connect_model(
                config,
                find_connection(config, connection_id)?,
                input,
                storage,
            )
            .await
        }
        KeyKind::Search => credentials::save(config, &connection_id.0, input, storage).await,
        _ => unreachable!(),
    }
}

fn prompt_non_empty(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(BelltowerError::Auth("value cannot be empty".to_owned()));
    }
    Ok(trimmed.to_owned())
}

fn print_check(ok: bool, label: &str, detail: String) {
    let state = if ok { "ok" } else { "warn" };
    println!("[{state}] {label}: {detail}");
}

async fn connection_choices(config: &BelltowerConfig) -> Result<Vec<ConnectionChoice>> {
    let inspection = inspect_status(config).await?;
    let mut choices = Vec::new();
    for connection in inspection.connections {
        choices.push(ConnectionChoice {
            id: connection.connection_id.clone(),
            provider: connection.provider.clone(),
            default_model: connection.default_model.clone(),
            ready: connection.is_ready(),
            supported: connection.support_state == ConnectionSupportState::RuntimeSupported,
            auth_required: connection.auth_state != bt_core::ConnectionAuthState::NotRequired,
            api_key_login_supported: auth_methods_support_api_key_login(
                &connection.auth_methods,
                connection.auth_state != bt_core::ConnectionAuthState::NotRequired,
            ),
            device_code_login_supported: auth_methods_support_device_code_login(
                &connection.auth_methods,
            ),
            recommended: false,
            status: format!(
                "{}: {}",
                connection.readiness_label(),
                connection.probe_status
            ),
        });
    }

    if let Some(choice) = choices
        .iter_mut()
        .find(|choice| choice.id == config.defaults.default_connection)
    {
        choice.recommended = choice.ready && choice.supported;
    }
    if !choices.iter().any(|choice| choice.recommended) {
        if let Some(choice) = choices
            .iter_mut()
            .find(|choice| choice.ready && choice.supported)
        {
            choice.recommended = true;
        } else if let Some(choice) = choices.first_mut() {
            choice.recommended = true;
        }
    }
    Ok(choices)
}

fn doctor_connection_detail(connection: &ConnectionReadinessInspection) -> String {
    let auth_detail = match &connection.auth_source {
        Some(source) => {
            if connection.auth_tried_sources.is_empty() {
                format!("; credential resolved from {source}")
            } else {
                format!(
                    "; credential resolved from {source} (tried: {})",
                    connection.auth_tried_sources.join(" -> ")
                )
            }
        }
        None => String::new(),
    };
    format!(
        "{}: {}{}",
        connection.readiness_label(),
        connection.probe_status,
        auth_detail
    )
}

fn render_connection_model_inventory(connection: &bt_core::ConnectionModelInventory) -> String {
    let models = if connection.models.is_empty() {
        "models=0".to_owned()
    } else {
        format!(
            "models={}",
            connection
                .models
                .iter()
                .map(|model| match model.source {
                    bt_core::ConnectionModelSource::Default => {
                        format!("{} (default)", model.model_id)
                    }
                    bt_core::ConnectionModelSource::Fallback => {
                        format!("{} (fallback)", model.model_id)
                    }
                    bt_core::ConnectionModelSource::Discovered => {
                        format!("{} (discovered)", model.model_id)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let discovered = connection
        .discovered_source
        .as_deref()
        .map(|source| format!(" discovered_from={source}"))
        .unwrap_or_default();
    format!(
        "{} ({}) state={} ready={} probe={}{} {}",
        connection.connection_id,
        connection.provider,
        connection.readiness_label(),
        if connection.is_ready() { "yes" } else { "no" },
        connection.probe_status,
        discovered,
        models
    )
}

#[derive(Clone)]
struct ConnectionChoice {
    id: ConnectionId,
    provider: String,
    default_model: String,
    ready: bool,
    supported: bool,
    auth_required: bool,
    api_key_login_supported: bool,
    device_code_login_supported: bool,
    recommended: bool,
    status: String,
}

#[cfg(test)]
mod tests;
