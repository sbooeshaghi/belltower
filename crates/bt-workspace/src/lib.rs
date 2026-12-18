//! Only project operations cross this boundary. The server retains the journal and credentials.
#![forbid(unsafe_code)]

use bt_core::{
    ApprovalRequirement, BelltowerError, CancellationSignal, InstructionDocument, PortableHash,
    Result, ToolCallId, ToolContext, ToolExecutor, ToolSpec,
};
use bt_tools::BuiltInToolRegistry;
use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Mutex,
};

mod download;
mod file_download;
mod files;
mod internet;
#[cfg(target_os = "linux")]
mod managed;
#[cfg(target_os = "linux")]
pub use managed::Managed;
mod storage;
mod terminal;
pub use file_download::write_download;
pub use files::{FILE_LIMIT, FilePreview};

pub const CONTAINER_ROOT: &str = "/workspace";
const WORKER: &str = "/usr/local/bin/bt-workspace";
// Infrastructure must not resolve interpreters from the project's writable PATH.
const PYTHON: &str = "/usr/local/bin/python3";
const MAX_REPLY: u64 = 8 * 1024 * 1024;
pub const PROJECT_TOOLS: [&str; 6] = ["read", "write", "edit", "list", "search", "shell"];

/// Container-backed sessions may select an existing directory below the mounted volume.
pub fn container_project(root: &Utf8Path) -> std::io::Result<Utf8PathBuf> {
    if matches!(root.as_str(), "/workspace" | "/workspace/") {
        return Ok(CONTAINER_ROOT.into());
    }
    let invalid_project = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Choose a folder inside the selected isolated folder.",
        )
    };
    let relative = root
        .as_str()
        .strip_prefix("/workspace/")
        .ok_or_else(invalid_project)?;
    files::validate(relative, false).map_err(|_| invalid_project())?;
    Ok(root.to_owned())
}

/// Project volumes can remain bound to a previously installed worker. The
/// worker protocol reserves arguments.call_id for the host, even though it is
/// never part of a project tool's input or the provider's approval arguments.
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerArguments {
    call_id: ToolCallId,
    #[serde(flatten)]
    input: Value,
}

impl WorkerArguments {
    fn new(call_id: ToolCallId, mut input: Value) -> Result<Self> {
        input
            .as_object_mut()
            .ok_or_else(|| {
                BelltowerError::Tool("expected an object of project tool arguments".into())
            })?
            .remove("call_id");
        Ok(Self { call_id, input })
    }

    pub fn into_parts(self) -> (ToolCallId, Value) {
        (self.call_id, self.input)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum WorkspaceRequest {
    Validate,
    Instructions,
    Execute {
        name: String,
        arguments: WorkerArguments,
        timeout_seconds: u64,
    },
    /// The worker checks the last hash observed by the branch when one is supplied.
    Write {
        arguments: WorkerArguments,
        expected_hash: Option<PortableHash>,
        timeout_seconds: u64,
    },
}

#[derive(Clone, Default)]
pub enum Workspace {
    ModelOnly,
    #[default]
    Local,
    Container(Container),
}

/// Docker client and local socket chosen by the trusted host helper. Keep the
/// selection with the worker so terminals and tools cannot drift to a new context.
#[derive(Clone, Deserialize)]
pub struct Engine {
    pub bin: std::path::PathBuf,
    pub socket: String,
}

impl Engine {
    pub fn docker(engine: Option<&Self>) -> Command {
        if let Some(engine) = engine {
            let mut command = Command::new(&engine.bin);
            command
                .env_remove("DOCKER_CONTEXT")
                .env("DOCKER_HOST", &engine.socket);
            command
        } else {
            Command::new("docker")
        }
    }
}

#[derive(Clone)]
enum Launcher {
    Engine(Option<Engine>),
    #[cfg(target_os = "linux")]
    Managed(Arc<Managed>),
}

#[derive(Clone)]
pub struct Container {
    launcher: Launcher,
    id: String,
    offline: bool,
    internet: Option<Arc<internet::Internet>>,
    storage: storage::Storage,
    mutations: Arc<Mutex<()>>,
}

fn allocate_chat_folder(base: &Utf8Path, name: &str) -> std::io::Result<Utf8PathBuf> {
    if !base.is_absolute() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let base = base.canonicalize_utf8()?;
    let path = base.join(name);
    let mut folder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    if let Err(error) = folder.create(&path)
        && (error.kind() != std::io::ErrorKind::AlreadyExists || !path.symlink_metadata()?.is_dir())
    {
        return Err(error);
    }
    Ok(path)
}

impl Workspace {
    pub fn model_only(&self) -> bool {
        matches!(self, Self::ModelOnly)
    }
    pub fn binding(&self) -> &str {
        match self {
            Self::ModelOnly => "model-only",
            Self::Local => "local",
            Self::Container(c) => &c.id,
        }
    }
    fn unavailable() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "This chat has no file or tool access. Choose an isolated folder on an available host to work with files.",
        )
    }
    pub async fn create_chat_folder(
        &self,
        managed_base: Option<Utf8PathBuf>,
        id: bt_core::SessionId,
    ) -> std::io::Result<Utf8PathBuf> {
        // The host chooses the ID, never the caller or the chat title. A
        // retry after mkdir but before journal commit opens the same folder.
        let name = format!("Chat-{id}");
        match self {
            Self::ModelOnly => Ok("/no-files".into()),
            Self::Local => {
                let root = managed_base.ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "Choose an absolute project directory on this host.",
                    )
                })?;
                tokio::task::spawn_blocking(move || allocate_chat_folder(&root, &name)).await?
            }
            Self::Container(c) => {
                // Ship the operation with the host, including for volumes
                // still bound to an older worker binary.
                let root = Utf8Path::new(CONTAINER_ROOT);
                c.file_transfer(root, "mkdir", &name, None, 0, "").await?;
                Ok(root.join(name))
            }
        }
    }
    pub async fn attach(name: &str) -> Result<Self> {
        // Manually supplied workers keep the operator's network policy.
        Self::connect(
            name,
            None,
            std::env::var("BT_WORKSPACE_NETWORK").as_deref() == Ok("controlled"),
        )
        .await
    }

    pub async fn attach_on(name: &str, engine: Option<Engine>) -> Result<Self> {
        let controlled = std::env::var("BT_WORKSPACE_NETWORK").map_or(true, |v| v == "controlled");
        Self::connect(name, engine, controlled).await
    }

    async fn connect(name: &str, engine: Option<Engine>, controlled: bool) -> Result<Self> {
        if name.is_empty()
            || name.starts_with('-')
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(BelltowerError::Config(
                "invalid workspace container name or ID".into(),
            ));
        }
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            Engine::docker(engine.as_ref())
                // Inspect attached networks. Hosts can change them after creation.
                .args([
                    "container",
                    "inspect",
                    "--format",
                    r#"{{.Id}} {{if index .NetworkSettings.Networks "none"}}offline{{else}}network{{end}} {{range .Mounts}}{{if eq .Destination "/workspace"}}{{.Name}}{{end}}{{end}}"#,
                    name,
                ])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| BelltowerError::Config("container inspection timed out".into()))??;
        let output = String::from_utf8_lossy(&result.stdout);
        let output = output.trim();
        let mut parts = output.split_whitespace();
        let id = parts.next().unwrap_or_default();
        let offline = parts.next() == Some("offline");
        let volume = parts.next().unwrap_or(id);
        if !result.status.success() || id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(BelltowerError::Config(format!(
                "cannot inspect container {name}: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            )));
        }
        if controlled && !offline {
            return Err(BelltowerError::Config(
                "Controlled internet requires a worker with networking disabled.".into(),
            ));
        }
        let internet = if controlled {
            Some(Arc::new(
                internet::Internet::start(engine.as_ref(), id).await?,
            ))
        } else {
            None
        };
        let container = Container {
            launcher: Launcher::Engine(engine),
            id: id.to_owned(),
            offline,
            internet,
            storage: storage::Storage::new(volume),
            mutations: Arc::default(),
        };
        container
            .request::<Vec<String>>(Utf8Path::new(CONTAINER_ROOT), &WorkspaceRequest::Validate, None)
            .await
            .map_err(|error| BelltowerError::Config(format!(
                "Cannot attach to workspace container {name}. It must run a Belltower worker supporting --project . at /workspace. {error}"
            )))?;
        Ok(Self::Container(container))
    }

    /// True only for an explicitly disconnected worker.
    pub fn shell_offline(&self) -> bool {
        matches!(self, Self::Container(c) if c.offline && !c.connected())
    }

    pub fn shell_proxy(&self) -> bool {
        matches!(self, Self::Container(c) if c.connected())
    }

    /// Record execution identity, independently of the user-visible host and folder.
    pub fn trace_target(&self) -> Value {
        match self {
            Self::Local => serde_json::json!({"backend":"local"}),
            Self::ModelOnly => serde_json::json!({"backend":"model-only"}),
            Self::Container(c) => match &c.launcher {
                Launcher::Engine(_) => serde_json::json!({"backend":"docker","container_id":c.id}),
                #[cfg(target_os = "linux")]
                Launcher::Managed(job) => job.trace_target(&c.id),
            },
        }
    }

    pub fn container_id(&self) -> Option<&str> {
        match self {
            Self::Local | Self::ModelOnly => None,
            Self::Container(c) => Some(&c.id),
        }
    }

    pub fn container_root(&self) -> Option<&'static str> {
        if self.model_only() {
            return Some("/no-files");
        }
        self.container_id().map(|_| CONTAINER_ROOT)
    }

    /// Resolve a new session's directory on its host. Reopening a journal uses the recorded path.
    pub async fn resolve_project(&self, root: &Utf8Path) -> std::io::Result<Utf8PathBuf> {
        use std::io::{Error, ErrorKind};
        if self.model_only() {
            return if root == "/no-files" {
                Ok(root.into())
            } else {
                Err(Self::unavailable())
            };
        }
        if matches!(self, Self::Container(_)) {
            let root = container_project(root)?;
            if root != CONTAINER_ROOT {
                self.validation(&root).await.map_err(|_| {
                    Error::new(
                        ErrorKind::NotFound,
                        "The selected directory is unavailable in this workspace.",
                    )
                })?;
            }
            return Ok(root);
        }
        if !root.is_absolute() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Choose an absolute project directory on this host.",
            ));
        }
        let root = root.to_owned();
        tokio::task::spawn_blocking(move || {
            let root = root.canonicalize_utf8()?;
            if !root.is_dir() {
                return Err(Error::new(
                    ErrorKind::NotADirectory,
                    "The selected project path must be a directory.",
                ));
            }
            Ok(root)
        })
        .await?
    }

    pub async fn validation(&self, root: &Utf8Path) -> Result<Vec<String>> {
        match self {
            Self::ModelOnly => Ok(vec![]),
            Self::Local => Ok(bt_context::validation_surfaces_for_project(root)),
            Self::Container(c) => c.request(root, &WorkspaceRequest::Validate, None).await,
        }
    }

    pub async fn project_instructions(&self, root: &Utf8Path) -> Result<Vec<InstructionDocument>> {
        match self {
            Self::ModelOnly => Ok(vec![]),
            Self::Local => bt_context::load_markdown_dir(&root.join(".belltower/skills")),
            Self::Container(c) => c.request(root, &WorkspaceRequest::Instructions, None).await,
        }
    }

    /// A bounded preview using the same project root and file visibility as the agent.
    pub async fn project_files(&self, root: &Utf8Path) -> Result<(Vec<String>, bool)> {
        let call_id = ToolCallId::new("workspace-files");
        let arguments = serde_json::json!({"path": ".", "max_entries": 201});
        let result: bt_core::ToolResultEnvelope = match self {
            Self::ModelOnly => return Ok((Vec::new(), false)),
            Self::Local => {
                bt_tools::ListTool
                    .execute(arguments, ToolContext::new(root.to_owned(), call_id))
                    .await?
            }
            Self::Container(c) => {
                c.request(
                    root,
                    &WorkspaceRequest::Execute {
                        name: "list".into(),
                        arguments: WorkerArguments::new(call_id, arguments)?,
                        timeout_seconds: 10,
                    },
                    None,
                )
                .await?
            }
        };
        let entries = result.output["entries"]
            .as_array()
            .ok_or_else(|| BelltowerError::Tool("Could not list project files".into()))?;
        let base = entries
            .first()
            .and_then(|entry| entry["path"].as_str())
            .map(Utf8Path::new);
        let mut paths: Vec<_> = entries
            .iter()
            .take(200)
            .filter(|entry| entry["is_dir"] == false)
            .filter_map(|entry| {
                Utf8Path::new(entry["path"].as_str()?)
                    .strip_prefix(base?)
                    .ok()
            })
            .map(ToString::to_string)
            .collect();
        paths.sort();
        Ok((paths, entries.len() > 200))
    }

    pub fn route_tools(&self, registry: &mut BuiltInToolRegistry, timeout_seconds: u64) {
        if self.model_only() {
            *registry = BuiltInToolRegistry::default();
            return;
        }
        if let Some(reader) = registry.get("web_fetch") {
            registry.register(download::WorkspaceFetch {
                reader,
                workspace: self.clone(),
            });
        }
        if let Self::Container(container) = self {
            for name in PROJECT_TOOLS {
                let inner = registry.get(name).expect("built-in project tool");
                registry.register(ContainerTool {
                    inner,
                    container: container.clone(),
                    timeout_seconds,
                });
            }
        }
    }
}

impl Container {
    fn connected(&self) -> bool {
        self.internet.as_ref().is_some_and(|i| i.active())
    }

    /// All container operations start from a directory opened inside the workspace volume.
    fn command(
        &self,
        root: &Utf8Path,
        program: &str,
        write: Option<WriteAccess>,
    ) -> std::io::Result<Command> {
        let root = container_project(root)?;
        let (mut command, python, worker, physical_root) = match &self.launcher {
            Launcher::Engine(engine) => {
                let mut command = Engine::docker(engine.as_ref());
                command.args(["exec", "-i", "--workdir", CONTAINER_ROOT]);
                if matches!(write, Some(WriteAccess::Command | WriteAccess::Terminal))
                    && let Some(internet) = self.internet.as_ref().filter(|i| i.active())
                {
                    internet.configure(&mut command);
                }
                command.arg(&self.id);
                (
                    command,
                    PYTHON,
                    std::path::Path::new(WORKER),
                    std::path::Path::new(CONTAINER_ROOT),
                )
            }
            #[cfg(target_os = "linux")]
            Launcher::Managed(job) => (
                job.command()?,
                "/usr/bin/python3",
                job.worker(),
                job.root.as_path(),
            ),
        };
        if let Some(access) = write {
            self.storage.guard(&mut command, python, access)?;
        }
        if root != CONTAINER_ROOT {
            command.args([
                python,
                "-I",
                "-S",
                "-c",
                include_str!("project_dir.py"),
                root.strip_prefix(CONTAINER_ROOT)
                    .expect("validated project")
                    .as_str(),
            ]);
        }
        match program {
            WORKER => {
                command.arg(worker).args(["--project", "."]);
                if physical_root != std::path::Path::new(CONTAINER_ROOT) {
                    command.arg("--root").arg(physical_root);
                }
            }
            PYTHON => {
                command.arg(python);
            }
            _ => return Err(std::io::ErrorKind::Unsupported.into()),
        }
        Ok(command)
    }

    async fn request<T: DeserializeOwned>(
        &self,
        root: &Utf8Path,
        request: &WorkspaceRequest,
        cancellation: Option<CancellationSignal>,
    ) -> Result<T> {
        let write = match request {
            WorkspaceRequest::Execute { name, .. } if name == "shell" => Some(WriteAccess::Command),
            WorkspaceRequest::Write { arguments, .. } => Some(WriteAccess::File(
                arguments.input["content"].as_str().map_or(0, str::len),
            )),
            WorkspaceRequest::Execute {
                name, arguments, ..
            } if name == "edit" => Some(WriteAccess::File(
                arguments.input["replace"].as_str().map_or(0, str::len),
            )),
            _ => None,
        };
        let mut command = self.command(root, WORKER, write)?;
        let timeout = match request {
            WorkspaceRequest::Execute {
                timeout_seconds, ..
            }
            | WorkspaceRequest::Write {
                timeout_seconds, ..
            } => *timeout_seconds,
            _ => 10,
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = child
            .stdout
            .take()
            .expect("piped stdout")
            .take(MAX_REPLY + 1);
        let mut stderr = child.stderr.take().expect("piped stderr").take(8192);
        let mut bytes = serde_json::to_vec(request)?;
        bytes.push(b'\n');
        let exchange = async {
            let sent = stdin.write_all(&bytes).await;
            let mut reply = Vec::new();
            let mut errors = Vec::new();
            let read = async {
                let (size, _) = tokio::try_join!(
                    stdout.read_to_end(&mut reply),
                    stderr.read_to_end(&mut errors)
                )?;
                if size as u64 > MAX_REPLY {
                    return Err(BelltowerError::Tool("workspace reply too large".into()));
                }
                let status = child.wait().await?;
                if status.code() == Some(75) {
                    return Err(BelltowerError::Tool(storage::FULL.into()));
                }
                sent?;
                if !status.success() {
                    return Err(BelltowerError::Tool(format!(
                        "workspace worker failed ({status}): {}",
                        String::from_utf8_lossy(&errors).trim()
                    )));
                }
                Ok(serde_json::from_slice(&reply)?)
            };
            tokio::pin!(read);
            if let Some(signal) = cancellation {
                tokio::select! {
                    result = &mut read => return result,
                    () = bt_tools::wait_for_cancellation(&signal) => {}
                }
                // EOF tells the guest worker to cancel its process group.
                drop(stdin);
            }
            read.await
        };
        tokio::time::timeout(Duration::from_secs(timeout.saturating_add(15)), exchange)
            .await
            .map_err(|_| BelltowerError::Tool("workspace worker timed out".into()))?
    }
}

enum WriteAccess {
    Command,
    Terminal,
    File(usize),
}

struct ContainerTool {
    inner: Arc<dyn ToolExecutor>,
    container: Container,
    timeout_seconds: u64,
}

impl ToolExecutor for ContainerTool {
    fn spec(&self) -> ToolSpec {
        let mut spec = self.inner.spec();
        if self.container.connected() && spec.name == "shell" {
            spec.description.push_str(" Public HTTP, HTTPS and SOCKS5h connections use the configured proxy environment. Use proxy-aware clients for package downloads. Direct networking, local networks and direct DNS are unavailable.");
        } else if self.container.offline && spec.name == "shell" {
            spec.description.push_str(&format!(
                " This shell has no internet access. Package downloads and external DNS lookups will fail. If available, web_fetch can save HTTPS files up to {} MiB each. For larger toolchains, check for a local installation or ask the host to provide one.",
                FILE_LIMIT / (1024 * 1024)
            ));
        }
        spec
    }
    fn approval_requirement(&self, args: &Value) -> ApprovalRequirement {
        self.inner.approval_requirement(args)
    }
    fn execute(&self, arguments: Value, context: ToolContext) -> bt_core::traits::ToolFuture<'_> {
        Box::pin(async move {
            let name = self.spec().name;
            let _guard = if matches!(name.as_str(), "write" | "edit") {
                Some(self.container.mutations.lock().await)
            } else {
                None
            };
            if context
                .cancellation
                .as_ref()
                .is_some_and(CancellationSignal::is_cancelled)
            {
                return Err(BelltowerError::Tool("workspace operation cancelled".into()));
            }
            let arguments = WorkerArguments::new(context.call_id, arguments)?;
            let request = if name == "write" {
                WorkspaceRequest::Write {
                    arguments,
                    expected_hash: context.expected_file_hash,
                    timeout_seconds: self.timeout_seconds,
                }
            } else {
                WorkspaceRequest::Execute {
                    name,
                    arguments,
                    timeout_seconds: self.timeout_seconds,
                }
            };
            self.container
                .request(&context.project_root, &request, context.cancellation)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retry_reopens_reserved_folder_without_following_links() {
        let temp = tempfile::tempdir().unwrap();
        let base = Utf8Path::from_path(temp.path()).unwrap();
        let id = bt_core::SessionId::new();
        let create = || Workspace::Local.create_chat_folder(Some(base.to_owned()), id);
        let folder = create().await.unwrap();
        assert_eq!(create().await.unwrap(), folder);
        assert_eq!(base.read_dir_utf8().unwrap().count(), 1);
        std::fs::remove_dir(&folder).unwrap();
        std::fs::write(&folder, "unrelated").unwrap();
        assert!(create().await.is_err());
        #[cfg(unix)]
        {
            std::fs::remove_file(&folder).unwrap();
            std::os::unix::fs::symlink(base, &folder).unwrap();
            assert!(create().await.is_err());
        }
    }

    #[test]
    fn pinned_workers_receive_the_host_id_and_tools_receive_only_their_input() {
        let input = serde_json::json!({"path": "a", "content": "body", "call_id": "spoof"});
        let arguments = || WorkerArguments::new(ToolCallId::new("host"), input.clone()).unwrap();
        for request in [
            WorkspaceRequest::Execute {
                name: "edit".into(),
                arguments: arguments(),
                timeout_seconds: 10,
            },
            WorkspaceRequest::Write {
                arguments: arguments(),
                expected_hash: None,
                timeout_seconds: 10,
            },
        ] {
            let bytes = serde_json::to_vec(&request).unwrap();
            let wire: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(wire.get("call_id").is_none());
            assert_eq!(wire["arguments"]["call_id"], "host");
            let decoded: WorkspaceRequest = serde_json::from_slice(&bytes).unwrap();
            let args = match decoded {
                WorkspaceRequest::Execute { arguments, .. }
                | WorkspaceRequest::Write { arguments, .. } => arguments,
                _ => unreachable!(),
            };
            let (id, input) = args.into_parts();
            assert_eq!(id, ToolCallId::new("host"));
            assert_eq!(input, serde_json::json!({"path": "a", "content": "body"}));
        }
    }

    #[test]
    fn disconnected_workers_advertise_the_shell_network_limit() {
        assert!(!Workspace::Local.shell_offline());
        for offline in [true, false] {
            let tool = ContainerTool {
                inner: Arc::new(bt_tools::ShellTool::default()),
                container: Container {
                    launcher: Launcher::Engine(None),
                    id: "a".repeat(64),
                    offline,
                    internet: None,
                    storage: storage::Storage::new("test"),
                    mutations: Arc::default(),
                },
                timeout_seconds: 1,
            };
            assert_eq!(
                tool.spec().description.contains("no internet access"),
                offline
            );
            assert_eq!(
                Workspace::Container(tool.container).shell_offline(),
                offline
            );
        }
    }

    #[test]
    fn a_container_project_must_name_the_volume_or_a_folder_inside_it() {
        for path in ["/workspace", "/workspace/Projects/Plate 1"] {
            assert_eq!(container_project(Utf8Path::new(path)).unwrap(), path);
        }
        for path in [
            "",
            ".",
            "Lab",
            "/tmp/Lab",
            "/workspaces/Lab",
            "/workspace/../Lab",
        ] {
            assert_eq!(
                container_project(Utf8Path::new(path)).unwrap_err().kind(),
                std::io::ErrorKind::InvalidInput
            );
        }
    }
}
