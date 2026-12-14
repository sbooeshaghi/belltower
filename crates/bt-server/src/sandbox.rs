//! A controller owns one private Docker volume, worker and journal. A different
//! engine, image or missing volume must never silently bind existing history.
use bt_workspace::{Engine, Workspace};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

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
    .map_err(|_| io::Error::other("Docker timed out"))??;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "Docker {} failed. Check the engine and your permissions.",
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

async fn image(dir: &Path) -> io::Result<Option<String>> {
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
                "Cannot prepare the verified Belltower worker. Check Docker and installation logs.",
            ));
        }
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        return Ok(None);
    };
    if !image
        .strip_prefix("sha256:")
        .is_some_and(|id| id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()))
    {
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

    async fn resume(
        &self,
        local: Option<&Engine>,
        engine: &str,
        image: &str,
    ) -> io::Result<Workspace> {
        let id = &self.container;
        if engine != self.engine
            || image != self.image
            || self.created != volume_stamp(local, &self.volume).await?
            || id.len() != 64
            || !id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(io::Error::other(
                "The sandbox engine, image or volume has changed. Restore the original sandbox before continuing.",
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
        if info["Image"] != image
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

pub(super) async fn open(desktop: bool) -> io::Result<Workspace> {
    let dir = bt_core::config_dir()
        .join(if desktop {
            "desktop-sandbox"
        } else {
            "sandbox"
        })
        .into_std_path_buf();
    let path = dir.join("scope.json");
    let bound = path.try_exists()?;
    if !bound && helper().is_none() && env::var_os("BELLTOWER_WORKER_IMAGE").is_none() {
        return Ok(Workspace::ModelOnly);
    }
    // The bundled controller also checks these permissions before it prepares an image.
    let mut state = fs::DirBuilder::new();
    state.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut state, 0o700);
    state.create(&dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("provision.lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("Another controller is preparing this sandbox."))?;
    // Hold the lock through engine discovery so callers can distinguish a cold
    // start from an unresponsive server. Recheck binding after taking the lock.
    let bound = path.try_exists()?;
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
            let detail = String::from_utf8_lossy(&output.stderr);
            let reason = detail
                .lines()
                .last()
                .unwrap_or("Unable to start isolated folders.");
            if bound {
                return Err(io::Error::other(reason.to_owned()));
            }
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
        _ => {
            return Err(io::Error::other(
                "Start the original Docker engine to reopen this sandbox.",
            ));
        }
    };
    let image = match image(&dir).await {
        Ok(Some(image)) => image,
        Err(e) if bound => return Err(e),
        Ok(None) if bound => {
            return Err(io::Error::other(
                "Restore the original worker to reopen this sandbox.",
            ));
        }
        _ => return Ok(Workspace::ModelOnly),
    };
    let scope = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !bound => {
            Scope::create(local, engine.clone(), image.clone(), &path).await?
        }
        Err(e) => return Err(e),
    };
    scope.resume(local, &engine, &image).await
}
