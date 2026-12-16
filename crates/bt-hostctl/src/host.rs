use crate::engine::{Container, Engine};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Error, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use tempfile::NamedTempFile;
use url::Url;

pub struct Host {
    pub dir: PathBuf,
    pub resources: PathBuf,
    pub config: Settings,
    pub name: String,
    pub label: String,
    pub engine: Engine,
    pub container_setup: bool,
}

#[derive(Deserialize)]
pub struct Settings {
    pub origin: String,
    pub version: String,
    pub archive_sha256: Option<String>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Status {
    pub stage: String,
    pub managed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub workspace: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub local: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub approval: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
}

impl Status {
    pub fn new(stage: &str, managed: bool) -> Self {
        Self {
            stage: stage.into(),
            managed,
            ..Self::default()
        }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::new("error", false)
        }
    }
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    Ok(serde_json::from_reader(File::open(path)?)?)
}

fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

impl Host {
    pub fn load(resources: &Path, dir: &Path, container_setup: bool) -> io::Result<Self> {
        let config: Settings = read_json(&resources.join("runtime.json"))?;
        let valid_origin = Url::parse(&config.origin).is_ok_and(|u| {
            u.scheme() == "https" && u.origin().ascii_serialization() == config.origin
        });
        let pin = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if !valid_origin
            || !pin(&config.version)
            || config.archive_sha256.as_deref().is_some_and(|s| !pin(s))
        {
            return Err(Error::other("Invalid bundled runtime configuration."));
        }
        let dir = if container_setup {
            let mut clean = PathBuf::new();
            for c in std::path::absolute(dir)?.components() {
                if c == Component::ParentDir {
                    clean.pop();
                } else {
                    clean.push(c);
                }
            }
            clean
        } else {
            dir.to_owned()
        };
        let label = format!("{:x}", Sha256::digest(dir.as_os_str().as_encoded_bytes()));
        let name = format!("belltower-desktop-{}", &label[..12]);
        let engine = Engine::load(&dir, container_setup);
        Ok(Self {
            dir,
            resources: resources.into(),
            config,
            label,
            name,
            engine,
            container_setup,
        })
    }

    pub fn workspace(&self) -> Option<String> {
        let pem = fs::read_to_string(self.dir.join("identity/host.pem")).ok()?;
        let (_, body) = pem.split_once("-----BEGIN CERTIFICATE-----")?;
        let (body, _) = body.split_once("-----END CERTIFICATE-----")?;
        let der = STANDARD
            .decode(body.split_whitespace().collect::<String>())
            .ok()?;
        if der.is_empty() {
            return None;
        }
        Some(format!(
            "{}/connect/{:x}/workspace",
            self.config.origin,
            Sha256::digest(der)
        ))
    }

    pub fn status(&self) -> Status {
        // The Mac can still open an existing workspace without a local Docker engine.
        let container = self
            .engine
            .socket()
            .and_then(|_| self.engine.inspect(&self.name))
            .unwrap_or_default();
        self.container_status(&container)
    }

    fn container_status(&self, container: &Container) -> Status {
        if !container.phase.is_empty() && container.owner != self.label {
            return Status::error("A different container already uses this host name.");
        }
        self.desktop_status(container)
    }

    pub fn log_path(&self) -> PathBuf {
        self.dir.join(if self.container_setup {
            "host-setup.log"
        } else {
            "desktop-setup.log"
        })
    }

    fn setup_lock(&self) -> io::Result<File> {
        let info = fs::symlink_metadata(&self.dir)?;
        if !info.is_dir() || info.permissions().mode() & 0o077 != 0 {
            return Err(Error::other(
                "The local host data directory must be private to your account.",
            ));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.dir.join("host-setup.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    pub fn verify_engine(&self, id: &str) -> io::Result<()> {
        match fs::read_to_string(self.dir.join("desktop-engine")) {
            Ok(old) if old != id => Err(Error::other(
                "Select this host’s original Docker engine to reopen its workspace files.",
            )),
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn save_engine_setting(&self, name: &str, value: &str) -> io::Result<()> {
        let mut file = NamedTempFile::new_in(&self.dir)?;
        file.write_all(value.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(self.dir.join(name)).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn enable_containers(&self) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        let _lock = self.setup_lock()?;
        let socket = self.engine.socket()?;
        let engine = self.engine.id()?;
        self.verify_engine(&engine)?;
        self.images(&private_file(&self.log_path())?, false)?;
        self.save_engine_setting("desktop-engine", &engine)?;
        self.save_engine_setting(
            "container-socket",
            socket
                .to_str()
                .ok_or_else(|| Error::other("Invalid Docker socket path."))?,
        )
    }

    pub fn start(&self) -> io::Result<Status> {
        let st = self.status();
        if !st.local.is_empty() {
            return Ok(st);
        }
        if !st.managed && self.dir.join("access.sqlite").is_file() && self.external_online() {
            return Err(Error::other(
                "The original gateway is running outside the app. Enable its desktop listener or stop it before starting this host.",
            ));
        }
        let socket = self.engine.socket()?;
        let engine_id = self.engine.id()?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        let _lock = self.setup_lock()?;
        let container = self.engine.inspect(&self.name)?;
        if !container.phase.is_empty() && container.owner != self.label {
            return Err(Error::other(
                "Existing container belongs to another installation.",
            ));
        }
        let st = self.container_status(&container);
        if !st.local.is_empty() {
            return Ok(st);
        }
        let running = matches!(container.phase.as_str(), "running" | "restarting");
        if running && container.version != self.config.version {
            return Err(Error::other(
                "Stop hosting in Belltower → Hosting, then reopen the workspace to use the updated runtime.",
            ));
        }
        self.verify_engine(&engine_id)?;
        if running {
            return Ok(st);
        }
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.file_type()?.is_dir()
                && uuid::Uuid::try_parse(&name).is_ok()
                && entry.path().join("journal.sqlite").is_file()
            {
                let volume = format!("bt-space-{name}-files");
                self.engine
                    .output(&["volume", "inspect", "--format", "{{.Name}}", &volume])
                    .map_err(|e| {
                        Error::other(format!(
                            "Cannot verify workspace volume {volume} on this Docker engine: {e}"
                        ))
                    })?;
            }
        }
        let log = private_file(&self.log_path())?;
        self.images(&log, true)?;
        let replace = !container.phase.is_empty() && container.version != self.config.version;
        if replace {
            self.engine.output(&["rm", &self.name])?;
        }
        if replace || container.phase.is_empty() {
            self.create(&socket, &log)?;
        }
        self.save_engine_setting("desktop-engine", &engine_id)?;
        if let Some(context) = self.engine.current_context() {
            self.save_engine_setting("desktop-context", &context)?;
        }
        match fs::remove_file(self.dir.join("desktop-status.json")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        // Only the trusted controller sees this owner-only, one-use ticket.
        // An untrusted workspace receives neither this mount nor the engine socket.
        let server = self.resources.join("../MacOS/bt-server");
        let output = std::process::Command::new(server)
            .env("BELLTOWER_ACCOUNT_ORIGIN", &self.config.origin)
            .args(["--desktop-account", "handoff"])
            .output()?;
        if !output.status.success() || output.stdout.len() != 44 {
            return Err(Error::other("Sign in with ORCID before starting hosting."));
        }
        let mut ticket = NamedTempFile::new_in(&self.dir)?;
        ticket.write_all(&output.stdout)?;
        ticket
            .persist(self.dir.join("controller.ticket"))
            .map_err(|e| e.error)?;
        self.engine.output(&["start", &self.name])?;
        Ok(Status {
            workspace: self.workspace().unwrap_or_default(),
            ..Status::new("connecting", true)
        })
    }

    fn create(&self, socket: &Path, log: &File) -> io::Result<()> {
        let mount = format!(
            "type=bind,src={},dst=/run/desktop-engine.sock",
            socket.display()
        );
        let host = self.tag("host");
        let gid = self.engine.output(&[
            "run",
            "--rm",
            "--network",
            "none",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--mount",
            &format!("{mount},readonly"),
            "--entrypoint",
            "stat",
            &host,
            "-c",
            "%g",
            "/run/desktop-engine.sock",
        ])?;
        gid.parse::<u32>().map_err(|_| {
            Error::other("Docker cannot expose its local engine to the host gateway.")
        })?;
        let security = self
            .engine
            .output(&["info", "--format", "{{json .SecurityOptions}}"])?;
        let uid = if security.contains("name=rootless") {
            "0:0".into()
        } else {
            format!(
                "{}:{}",
                rustix::process::getuid().as_raw(),
                rustix::process::getgid().as_raw()
            )
        };
        let owner = format!("org.belltower.desktop={}", self.label);
        let runtime = format!("org.belltower.runtime={}", self.config.version);
        let state = format!("type=bind,src={},dst=/state", self.dir.display());
        let worker = self.tag("workspace");
        let networks = if_addrs::get_if_addrs()?
            .into_iter()
            .filter_map(|interface| {
                if let if_addrs::IfAddr::V4(addr) = interface.addr {
                    Some(format!("{}/{}", addr.ip, addr.prefixlen))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        let excluded = format!("BT_HOST_NETWORKS={networks}");
        let args = [
            "create",
            "--name",
            &self.name,
            "--label",
            &owner,
            "--label",
            &runtime,
            "--init",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--user",
            &uid,
            "--group-add",
            &gid,
            "--tmpfs",
            "/tmp:rw,nosuid,nodev",
            "--mount",
            &mount,
            "--mount",
            &state,
            "-e",
            "DOCKER_HOST=unix:///run/desktop-engine.sock",
            "-e",
            "HOME=/state",
            "-e",
            "BT_WORKSPACE_NETWORK=controlled",
            "-e",
            &excluded,
            "--publish",
            "127.0.0.1::7427",
            host.as_str(),
            "python3",
            "/opt/belltower/deploy/routed-host/host.py",
            "desktop",
            "--device-port",
            "7427",
            "--device-container",
            "--state",
            "/state",
            "--origin",
            &self.config.origin,
            "--server",
            "/usr/local/bin/bt-server",
            "--connection",
            "openrouter",
            "--image",
            &worker,
        ];
        self.engine
            .logged(log, None, &args)
            .map_err(|_| Error::other("Could not create the gateway. See the setup log."))
    }

    pub fn stop(&self) -> io::Result<()> {
        self.engine.socket()?;
        let engine_id = self.engine.id()?;
        let _lock = self.setup_lock().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::other("This installation does not manage that host.")
            } else {
                e
            }
        })?;
        self.verify_engine(&engine_id)?;
        let Container { owner, phase, .. } = self.engine.inspect(&self.name)?;
        if owner != self.label {
            return Err(Error::other("This installation does not manage that host."));
        }
        if matches!(phase.as_str(), "running" | "restarting") {
            self.engine.output(&["stop", "--time", "8", &self.name])?;
        }
        Ok(())
    }
}
