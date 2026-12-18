//! The host owns the settings. Project files and chat names never select a policy.
use super::{CONTAINER_ROOT, Container, PYTHON, Workspace, WriteAccess};
use bt_core::{StorageLimits, StorageStatus};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf, time::Duration};
use tokio::process::Command;

const MIB: u64 = 1024 * 1024;
const GUARD: &str = include_str!("storage.py");
pub(crate) const FULL: &str = "Storage limit reached. Ask the host owner to free space or change the limits in Settings → Hosts.";

fn validate(limits: StorageLimits) -> io::Result<StorageLimits> {
    if !(1..=1_048_576_000).contains(&limits.folder_mib) || limits.reserve_mib > 1_048_576_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid storage limits in MiB.",
        ));
    }
    Ok(limits)
}

#[derive(Serialize, Deserialize)]
struct Policy {
    reserve_mib: u64,
    folders: BTreeMap<String, u64>,
}

#[derive(Clone)]
pub(super) struct Storage {
    root: PathBuf,
    volume: String,
}

impl Storage {
    fn ensure_root(&self) -> io::Result<()> {
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
        dir.create(&self.root)
    }

    pub fn new(volume: &str) -> Self {
        Self {
            root: std::env::var_os("BT_CONTAINER_STATE")
                .map(PathBuf::from)
                .unwrap_or_else(|| bt_core::installation_dir().into_std_path_buf()),
            volume: volume.to_owned(),
        }
    }

    fn read(&self) -> io::Result<Policy> {
        match fs::read(self.root.join("container-limits.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Policy {
                reserve_mib: 1024,
                folders: BTreeMap::new(),
            }),
            Err(e) => Err(e),
        }
    }

    fn limits(&self) -> io::Result<StorageLimits> {
        let policy = self.read()?;
        validate(StorageLimits {
            folder_mib: policy.folders.get(&self.volume).copied().unwrap_or(8192),
            reserve_mib: policy.reserve_mib,
        })
    }

    fn save(&self, limits: StorageLimits) -> io::Result<()> {
        validate(limits)?;
        self.ensure_root()?;
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("container-limits.lock"))?;
        lock.lock_exclusive()?;
        let mut policy = self.read()?;
        policy.reserve_mib = limits.reserve_mib;
        policy
            .folders
            .insert(self.volume.clone(), limits.folder_mib);
        let mut file = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut file, &policy)?;
        file.as_file().sync_all()?;
        file.persist(self.root.join("container-limits.json"))?;
        Ok(())
    }

    fn free(&self) -> io::Result<u64> {
        self.ensure_root()?;
        fs2::available_space(&self.root)
    }

    pub(super) fn guard(
        &self,
        command: &mut Command,
        python: &str,
        access: WriteAccess,
    ) -> io::Result<()> {
        let (projected, mode) = match access {
            WriteAccess::File(size) => (size, "once"),
            WriteAccess::Command => (0, "shell"),
            WriteAccess::Terminal => (0, "terminal"),
        };
        let limits = self.limits()?;
        let reserve = limits.reserve_mib * MIB;
        let headroom = self.free()?.saturating_sub(reserve);
        if headroom <= projected as u64 {
            return Err(io::Error::new(io::ErrorKind::StorageFull, FULL));
        }
        command.args([
            python,
            "-I",
            "-S",
            "-u",
            "-c",
            GUARD,
            &(limits.folder_mib * MIB).to_string(),
            &reserve.to_string(),
            &headroom.to_string(),
            &projected.to_string(),
            mode,
        ]);
        Ok(())
    }
}

impl Container {
    async fn status(&self) -> io::Result<StorageStatus> {
        let out = tokio::time::timeout(
            Duration::from_secs(20),
            self.command(camino::Utf8Path::new(CONTAINER_ROOT), PYTHON, None)?
                .args(["-I", "-S", "-c", GUARD, "status"])
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        if !out.status.success() {
            return Err(io::Error::other("Could not measure folder storage."));
        }
        let [used_bytes, free_bytes]: [u64; 2] = serde_json::from_slice(&out.stdout)?;
        Ok(StorageStatus {
            limits: self.storage.limits()?,
            used_bytes,
            free_bytes: free_bytes.min(self.storage.free()?),
        })
    }
}

impl Workspace {
    pub async fn storage_status(&self) -> io::Result<Option<StorageStatus>> {
        match self {
            Self::Container(c) => Ok(Some(c.status().await?)),
            _ => Ok(None),
        }
    }

    pub async fn set_storage_limits(&self, limits: StorageLimits) -> io::Result<()> {
        let Self::Container(c) = self else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let storage = c.storage.clone();
        tokio::task::spawn_blocking(move || storage.save(limits)).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_allowances_and_host_reserve_survive_concurrent_updates() {
        let dir = tempfile::tempdir().unwrap();
        let store = |name: &str| Storage {
            root: dir.path().into(),
            volume: name.into(),
        };
        std::thread::scope(|scope| {
            for i in 1..=5 {
                let storage = store(&format!("v{i}"));
                scope.spawn(move || {
                    storage
                        .save(StorageLimits {
                            folder_mib: i,
                            reserve_mib: 512,
                        })
                        .unwrap()
                });
            }
        });
        for i in 1..=5 {
            let limits = store(&format!("v{i}")).limits().unwrap();
            assert_eq!(limits.folder_mib, i);
            assert_eq!(limits.reserve_mib, 512);
        }
        assert_eq!(store("other").limits().unwrap().folder_mib, 8192);
        assert!(
            store("v1")
                .save(StorageLimits {
                    folder_mib: 0,
                    reserve_mib: u64::MAX
                })
                .is_err()
        );
        fs::write(dir.path().join("container-limits.json"), "broken").unwrap();
        assert!(store("v1").limits().is_err());
    }
}
