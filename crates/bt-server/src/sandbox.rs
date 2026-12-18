//! Bind a journal to one durable folder. The host selects its launcher.
//! For engine-backed folders a controller owns a private volume. A different
//! engine, image or missing volume must never silently bind existing history.
//! A release's default image is only for new workers. Existing journals are
//! bound to the immutable image and container recorded at creation.
use bt_workspace::{Engine, Workspace};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

#[cfg(target_os = "linux")]
mod scheduled;

pub(super) fn probe() -> io::Result<&'static str> {
    #[cfg(target_os = "linux")]
    if scheduled::in_job() {
        scheduled::worker()?;
        return Ok("managed");
    }
    Ok("engine")
}

pub(super) async fn open_shared(dir: &Path, database: &Path) -> io::Result<Workspace> {
    if !dir.is_absolute() || probe()? != "managed" {
        return Err(io::Error::other(
            "This host cannot open the original isolated folder.",
        ));
    }
    let _guard = provision_lock(dir)?;
    if dir.join("scope.json").try_exists()?
        || (database.try_exists()? && !dir.join("managed.json").try_exists()?)
    {
        return Err(io::Error::other(
            "Restore the original folder before reopening this chat.",
        ));
    }
    #[cfg(target_os = "linux")]
    return scheduled::open(dir).await;
    #[cfg(not(target_os = "linux"))]
    Err(io::ErrorKind::Unsupported.into())
}

#[derive(Serialize, Deserialize)]
struct Scope {
    engine: String,
    image: String,
    volume: String,
    created: String,
    container: String,
}

async fn docker(local: Option<&Engine>, args: &[&str]) -> io::Result<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        Engine::docker(local).args(args).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| io::Error::other("Isolated folder setup timed out"))??;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "Isolated folder setup failed during {}. Check the host and your permissions.",
            args[0]
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn helper() -> Option<(PathBuf, PathBuf)> {
    let bin = env::current_exe().ok()?.parent()?.to_path_buf();
    for (dir, name) in [
        (bin.join("belltower-host"), "hostctl"),
        (bin.join("../Resources"), "desktop-host"),
    ] {
        let tool = dir.join(name);
        if tool.is_file() && dir.join("runtime.json").is_file() {
            return Some((tool, dir));
        }
    }
    None
}

fn valid_image(id: &str) -> bool {
    id.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
}

async fn new_image(dir: &Path) -> io::Result<Option<String>> {
    let image = if let Ok(id) = env::var("BELLTOWER_WORKER_IMAGE") {
        id
    } else if let Some((tool, resources)) = helper() {
        let output = Command::new(tool)
            .arg("private-image")
            .arg(resources)
            .arg(dir)
            .kill_on_drop(true)
            .output()
            .await?;
        if !output.status.success() {
            return Err(io::Error::other(
                "Cannot prepare an isolated folder. Check the host installation logs.",
            ));
        }
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        return Ok(None);
    };
    if !valid_image(&image) {
        return Err(io::Error::other(
            "An immutable worker image digest is required.",
        ));
    }
    Ok(Some(image))
}

async fn volume_stamp(local: Option<&Engine>, name: &str) -> io::Result<String> {
    docker(
        local,
        &["volume", "inspect", "--format", "{{.CreatedAt}}", name],
    )
    .await
}

impl Scope {
    async fn create(
        local: Option<&Engine>,
        engine: String,
        image: String,
        path: &Path,
    ) -> io::Result<Self> {
        let volume = format!("bt-private-{}", uuid::Uuid::new_v4());
        docker(
            local,
            &[
                "volume",
                "create",
                "--label",
                "org.belltower.private=true",
                &volume,
            ],
        )
        .await?;
        let created = volume_stamp(local, &volume).await?;
        let mount = format!("type=volume,src={volume},dst=/workspace");
        let result = docker(
            local,
            &[
                "create",
                "--name",
                &volume,
                "--label",
                "org.belltower.private=true",
                "--init",
                "--network",
                "none",
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges:true",
                "--user",
                "scientist",
                "--memory",
                "512m",
                "--memory-swap",
                "512m",
                "--cpus",
                "1",
                "--pids-limit",
                "128",
                "--tmpfs",
                "/tmp:rw,nosuid,nodev,size=128m",
                "--mount",
                &mount,
                "--log-opt",
                "max-size=5m",
                "--log-opt",
                "max-file=2",
                &image,
            ],
        )
        .await;
        let container = match result {
            Ok(id) => id,
            Err(error) => {
                let _ = docker(local, &["volume", "rm", &volume]).await;
                return Err(error);
            }
        };
        let scope = Self {
            engine,
            image,
            volume,
            created,
            container,
        };
        let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("private state"))?;
        file.write_all(&serde_json::to_vec(&scope)?)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(scope)
    }

    async fn resume(&self, local: Option<&Engine>, engine: &str) -> io::Result<Workspace> {
        let id = &self.container;
        if engine != self.engine
            || !valid_image(&self.image)
            || env::var_os("BELLTOWER_WORKER_IMAGE").is_some_and(|id| id != self.image.as_str())
            || self.created != volume_stamp(local, &self.volume).await?
            || id.len() != 64
            || !id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(io::Error::other(
                "The host installation or storage has changed. Restore the original isolated folder before continuing.",
            ));
        }
        let inspect = docker(
            local,
            &["container", "inspect", "--format", "{{json .}}", id],
        )
        .await?;
        let info: serde_json::Value = serde_json::from_str(&inspect)?;
        let policy = &info["HostConfig"];
        let mounts = &info["Mounts"];
        if info["Image"] != self.image
            || info["Config"]["User"] != "scientist"
            || info["Id"] != *id
            || policy["NetworkMode"] != "none"
            || policy["Privileged"] != false
            || policy["ReadonlyRootfs"] != true
            || policy["CapDrop"] != serde_json::json!(["ALL"])
            || !policy["SecurityOpt"].as_array().is_some_and(|opts| {
                opts.iter()
                    .any(|v| v == "no-new-privileges:true" || v == "no-new-privileges")
            })
            || policy["Memory"] != 536870912
            || policy["PidsLimit"] != 128
            || policy["NanoCpus"] != 1000000000
            || mounts.as_array().is_none_or(|m| m.len() != 1)
            || mounts[0]["Type"] != "volume"
            || mounts[0]["Name"] != self.volume
            || mounts[0]["Destination"] != "/workspace"
        {
            return Err(io::Error::other(
                "The private worker does not match its sandbox policy.",
            ));
        }
        if info["State"]["Running"] != true {
            docker(local, &["start", id]).await?;
        }
        Workspace::attach_on(id, local.cloned())
            .await
            .map_err(io::Error::other)
    }
}

fn provision_lock(dir: &Path) -> io::Result<fs::File> {
    // The bundled controller also checks these permissions before it prepares an image.
    let mut state = fs::DirBuilder::new();
    state.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut state, 0o700);
    state.create(dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("provision.lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("Another controller is preparing this isolated folder."))?;
    Ok(lock)
}

// An unbound folder with retained files is an interrupted setup or a lost
// binding. Never treat it as a first run, even outside its original job.
fn managed_bound(dir: &Path) -> io::Result<bool> {
    let pin = dir.join("managed.json");
    if pin.is_symlink() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if pin.try_exists()? {
        return Ok(true);
    }
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let name = name.as_encoded_bytes();
            if name.starts_with(b"files-") || name.starts_with(b"worker-") {
                return Err(io::Error::other(
                    "Restore the original isolated folder binding.",
                ));
            }
        }
    }
    Ok(false)
}

pub(super) async fn open(desktop: bool) -> io::Result<Workspace> {
    let dir = bt_core::config_dir()
        .join(if desktop {
            "desktop-sandbox"
        } else {
            "sandbox"
        })
        .into_std_path_buf();
    let path = dir.join("scope.json");
    #[cfg(target_os = "linux")]
    let scheduled = scheduled::in_job();
    #[cfg(not(target_os = "linux"))]
    let scheduled = false;
    if !scheduled
        && !managed_bound(&dir)?
        && !path.try_exists()?
        && helper().is_none()
        && env::var_os("BELLTOWER_WORKER_IMAGE").is_none()
    {
        return Ok(Workspace::ModelOnly);
    }
    let _guard = provision_lock(&dir)?;
    // Hold the lock through engine discovery so callers can distinguish a cold
    // start from an unresponsive server. Recheck binding after taking the lock.
    let bound = path.try_exists()?;
    let managed = managed_bound(&dir)?;
    if (managed && !scheduled) || (bound && scheduled) {
        return Err(io::Error::other(
            "Reopen this isolated folder on its original host.",
        ));
    }
    #[cfg(target_os = "linux")]
    if scheduled {
        return match scheduled::open(&dir).await {
            Err(error) if !managed && !managed_bound(&dir)? => {
                eprintln!("Could not prepare an isolated folder on this host: {error}");
                Ok(Workspace::ModelOnly)
            }
            result => result,
        };
    }
    // Both packaged and standalone launches must preserve the binding.
    let reconnect =
        || io::Error::other("Restore the original host connection to reopen this isolated folder.");
    // Never try a different engine after an explicit operator override.
    let endpoint = if let Some((tool, resources)) =
        helper().filter(|_| env::var_os("BELLTOWER_WORKER_IMAGE").is_none())
    {
        let output = Command::new(tool)
            .arg("ensure-engine")
            .arg(resources)
            .arg(&dir)
            .kill_on_drop(true)
            .output()
            .await?;
        if !output.status.success() {
            if bound {
                return Err(reconnect());
            }
            let detail = String::from_utf8_lossy(&output.stderr);
            let reason = detail
                .lines()
                .last()
                .unwrap_or("Unable to start isolated folders.");
            eprintln!("{reason}");
            return Ok(Workspace::ModelOnly);
        }
        Some(serde_json::from_slice::<Engine>(&output.stdout)?)
    } else {
        None
    };
    let local = endpoint.as_ref();
    let engine = match docker(local, &["info", "--format", "{{.ID}}"]).await {
        Ok(engine) if !engine.is_empty() => engine,
        _ if !bound => return Ok(Workspace::ModelOnly),
        _ => return Err(reconnect()),
    };
    let scope = if bound {
        serde_json::from_slice::<Scope>(&fs::read(&path)?)?
    } else {
        let Ok(Some(image)) = new_image(&dir).await else {
            return Ok(Workspace::ModelOnly);
        };
        Scope::create(local, engine.clone(), image, &path).await?
    };
    scope.resume(local, &engine).await
}
