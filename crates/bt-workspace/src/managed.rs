//! One invocation inside an allocated job. The approved launcher owns all
//! mounts and namespaces. Only the durable files survive the invocation.
use super::*;
use sha2::{Digest, Sha256};
use std::{env, io, os::unix::fs::MetadataExt, path::PathBuf};

// Both files are outside the guest's writable tree. Capture their identity
// when hashing. Refuse replacements during the lifetime of this controller.
struct Artifact {
    path: PathBuf,
    stamp: (u64, u64, i64, i64),
    digest: String,
}

impl Artifact {
    fn stamp(path: &std::path::Path) -> io::Result<(u64, u64, i64, i64)> {
        let m = path.symlink_metadata()?;
        if !m.is_file() || path.canonicalize()? != path {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
    }

    fn open(path: PathBuf) -> io::Result<Self> {
        Self::stamp(&path)?;
        // Opening a recently published file on NFS can refresh cached
        // attributes. Capture the stamp of the opened file after reading.
        let mut file = std::fs::File::open(&path)?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        let m = file.metadata()?;
        let stamp = (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
        Ok(Self {
            path,
            stamp,
            digest: format!("{:x}", hash.finalize()),
        })
    }

    fn check(&self) -> io::Result<()> {
        // A metadata-only change (including link count on publication)
        // is harmless. Require identical bytes before trusting it.
        if Self::stamp(&self.path)? != self.stamp
            && Self::open(self.path.clone())?.digest != self.digest
        {
            return Err(io::Error::other(
                "The host installation changed. Restart the host.",
            ));
        }
        Ok(())
    }
}

pub struct Managed {
    pub(super) root: PathBuf,
    inode: u64,
    worker: Artifact,
    script: Artifact,
}

impl Managed {
    pub fn new(
        root: PathBuf,
        inode: u64,
        worker: PathBuf,
        script: PathBuf,
        expected: &str,
    ) -> io::Result<Self> {
        let script = Artifact::open(script)?;
        if script.digest != expected {
            return Err(io::Error::other(
                "Isolated folder setup failed integrity verification.",
            ));
        }
        Ok(Self {
            root,
            inode,
            worker: Artifact::open(worker)?,
            script,
        })
    }

    pub fn worker_sha256(&self) -> &str {
        &self.worker.digest
    }

    pub(super) fn worker(&self) -> &std::path::Path {
        &self.worker.path
    }

    pub(super) fn trace_target(&self, id: &str) -> Value {
        serde_json::json!({
            "backend": "bubblewrap", "scope_id": id, "network": "offline",
            "worker_sha256": self.worker.digest, "launcher_sha256": self.script.digest,
            "job_id": env::var("LSB_JOBID").ok()
        })
    }

    pub(super) fn command(&self) -> io::Result<Command> {
        self.script.check()?;
        self.worker.check()?;
        let payload = self.worker().parent().ok_or(io::ErrorKind::InvalidInput)?;
        if payload.read_dir()?.count() != 1 {
            return Err(io::Error::other(
                "Unexpected files in the host worker installation.",
            ));
        }
        let meta = self.root.symlink_metadata()?;
        if !meta.is_dir() || meta.ino() != self.inode || self.root.canonicalize()? != self.root {
            return Err(io::Error::other(
                "The original isolated folder has changed.",
            ));
        }
        // No inherited PATH, BASH_ENV, agent sockets, account or provider settings.
        // All request data and response bytes use pipes, never the launcher arguments.
        let mut command = Command::new("/bin/bash");
        command
            .env_clear()
            .current_dir(&self.root)
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8");
        for key in ["HOME", "USER", "LSB_JOBID"] {
            command.env(
                key,
                env::var_os(key).ok_or_else(|| io::Error::other("Missing job environment"))?,
            );
        }
        command
            .arg(&self.script.path)
            .arg("--ro")
            .arg(payload)
            .args([
                "--",
                "/usr/bin/python3",
                "-I",
                "-S",
                "-c",
                include_str!("managed.py"),
            ])
            .arg(&self.root)
            .arg(self.inode.to_string());
        Ok(command)
    }
}

impl Workspace {
    pub async fn attach_managed(id: &str, job: Managed) -> Result<Self> {
        let container = Container {
            launcher: Launcher::Managed(Arc::new(job)),
            id: id.to_owned(),
            offline: true,
            internet: None,
            storage: storage::Storage::new(id),
            mutations: Arc::default(),
        };
        container
            .request::<Vec<String>>(
                Utf8Path::new(CONTAINER_ROOT),
                &WorkspaceRequest::Validate,
                None,
            )
            .await?;
        Ok(Self::Container(container))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_changes_recheck_content_and_reject_substitution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worker");
        std::fs::write(&path, b"worker").unwrap();
        let pinned = Artifact::open(path.clone()).unwrap();
        std::fs::hard_link(&path, dir.path().join("alias")).unwrap();
        pinned.check().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"edited").unwrap();
        assert!(pinned.check().is_err());
    }
}
