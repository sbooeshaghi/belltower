//! Site-managed execution inside a scheduled Linux job. No daemon, image
//! build, native fallback or persistent state in node-local scratch.
use super::*;
use bt_workspace::Managed;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use uuid::Uuid;

const URL: &str = "https://raw.githubusercontent.com/JaneliaScientificComputingSystems/agentic-sandbox/df4ac99f7581e7a5f47e096678c5f56ff4c1e60f/scripts/sandbox-run.sh";
const SHA256: &str = "28cf1caaf6b8349697db568f3113e2ea5e300d590f757e4532e45906cf3f67ad";

pub(super) fn in_job() -> bool {
    env::var_os("LSB_JOBID").is_some() || env::var_os("LSF_ENVDIR").is_some()
}

fn unavailable() -> io::Error {
    io::Error::other(
        "Isolated folders are unavailable in this job. Check the host installation and allocation.",
    )
}

pub(super) fn worker() -> io::Result<PathBuf> {
    // This site policy is specific to its scheduler and scratch layout.
    // Never start a daemon or run a downloaded policy on an unknown cluster.
    if env::var("LSB_JOBID")
        .ok()
        .and_then(|id| id.parse::<u64>().ok())
        .unwrap_or_default()
        == 0
        || !Path::new("/usr/bin/bwrap").is_file()
        || !Path::new("/usr/bin/python3").is_file()
    {
        return Err(unavailable());
    }
    let host = std::process::Command::new("/usr/bin/hostname")
        .arg("-f")
        .output()?;
    if !host.status.success()
        || !String::from_utf8_lossy(&host.stdout)
            .trim()
            .ends_with(".janelia.org")
    {
        return Err(unavailable());
    }
    let dir = env::current_exe()?
        .parent()
        .ok_or_else(unavailable)?
        .join("belltower-host/worker");
    let binary = dir.join("bt-workspace");
    if dir.canonicalize()? != dir
        || !binary.symlink_metadata()?.is_file()
        || fs::read_dir(&dir)?.count() != 1
    {
        return Err(unavailable());
    }
    Ok(binary)
}

fn verify(bytes: &[u8]) -> io::Result<()> {
    if format!("{:x}", Sha256::digest(bytes)) != SHA256 {
        return Err(io::Error::other(
            "Isolated folder setup failed integrity verification.",
        ));
    }
    Ok(())
}

async fn launcher() -> io::Result<PathBuf> {
    let cache = bt_core::installation_dir()
        .join("isolation")
        .into_std_path_buf();
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&cache)?;
    let path = cache.canonicalize()?.join(format!("{SHA256}.sh"));
    if !path.try_exists()? {
        let mut response = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(io::Error::other)?
            .get(URL)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(io::Error::other)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
            if bytes.len() + chunk.len() > 256 * 1024 {
                return Err(unavailable());
            }
            bytes.extend_from_slice(&chunk);
        }
        verify(&bytes)?;
        let mut file = tempfile::NamedTempFile::new_in(&cache)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        if let Err(error) = file.persist_noclobber(&path)
            && error.error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error.error);
        }
    }
    if !path.symlink_metadata()?.is_file() {
        return Err(unavailable());
    }
    Ok(path)
}

#[derive(Serialize, Deserialize)]
struct Binding {
    id: Uuid,
    inode: u64,
    worker_sha256: String,
    launcher_sha256: String,
}

impl Binding {
    fn existing(dir: &Path) -> io::Result<Option<Self>> {
        if !managed_bound(dir)? {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&fs::read(
            dir.join("managed.json"),
        )?)?))
    }

    fn publish(&self, dir: &Path) -> io::Result<()> {
        let mut pin = tempfile::NamedTempFile::new_in(dir)?;
        pin.write_all(&serde_json::to_vec(self)?)?;
        pin.as_file().sync_all()?;
        pin.persist_noclobber(dir.join("managed.json"))
            .map_err(|e| e.error)?;
        Ok(())
    }
}

// Copy only regular files from the installed skills tree on first creation.
fn seed(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in from.read_dir()? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            seed(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(unavailable());
        }
    }
    Ok(())
}

fn private_dir(dir: &Path, name: &str) -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .prefix(name)
        .rand_bytes(0)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(dir)
}

pub(super) async fn open(dir: &Path) -> io::Result<Workspace> {
    let installed = worker()?;
    let script = launcher().await?;
    let dir = dir.canonicalize()?;
    let existing = Binding::existing(&dir)?;
    let id = existing.as_ref().map_or_else(Uuid::new_v4, |b| b.id);
    let files = format!("files-{id}");
    let code = format!("worker-{id}");
    let worker = dir.join(&code).join("bt-workspace");
    let root = dir.join(&files);
    let mut fresh = None;
    let inode = if let Some(pin) = &existing {
        pin.inode
    } else {
        let folder = private_dir(&dir, &files)?;
        let payload = private_dir(&dir, &code)?;
        // Keep the verified build reachable across release rotation. Linking
        // avoids a full copy per project on the same filesystem.
        if fs::hard_link(&installed, &worker).is_err() {
            fs::copy(&installed, &worker)?;
            fs::File::open(&worker)?.sync_all()?;
        }
        fs::File::open(payload.path())?.sync_all()?;
        // Direct CLI launches do not inherit the gateway's data path.
        let data = match env::var_os("BELLTOWER_DATA_DIR") {
            Some(path) => PathBuf::from(path),
            None => installed
                .parent()
                .and_then(Path::parent)
                .ok_or_else(unavailable)?
                .join("gateway-lib/app/data"),
        };
        seed(&data.join("skills"), &root.join(".belltower/skills"))?;
        fresh = Some((folder, payload));
        root.metadata()?.ino()
    };
    let job = Managed::new(root, inode, worker, script, SHA256)?;
    let hash = job.worker_sha256().to_owned();
    if let Some(pin) = &existing
        && (pin.worker_sha256 != hash || pin.launcher_sha256 != SHA256)
    {
        return Err(io::Error::other(
            "Restore the original isolated folder runtime.",
        ));
    }
    // Attach exercises the mount, offline policy and protocol before any
    // journal replay or publication of a new binding.
    let workspace = Workspace::attach_managed(&format!("isolated-{id}"), job)
        .await
        .map_err(io::Error::other)?;
    if let Some((folder, payload)) = fresh {
        Binding {
            id,
            inode,
            worker_sha256: hash,
            launcher_sha256: SHA256.into(),
        }
        .publish(&dir)?;
        let _ = folder.keep();
        let _ = payload.keep();
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(workspace)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unverified_launcher_and_missing_scope_are_rejected() {
        assert!(verify(b"#!/bin/sh\nexit 0").is_err());
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("files-orphan")).unwrap();
        assert!(Binding::existing(dir.path()).is_err());
        assert!(!dir.path().join("managed.json").exists());
    }
}
