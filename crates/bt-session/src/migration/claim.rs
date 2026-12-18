//! Fence an NFS journal to one boot and mount, including mounts with local-only locks.
//! The gateway's store.py uses the same file names and lock ordering.
use std::fs::File;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) struct NodeClaim {
    // Drop the users lock before the gate, including on an error in Drop.
    users: File,
    gate: File,
    link: PathBuf,
    owner: String,
}

#[cfg(target_os = "linux")]
fn boot_id() -> io::Result<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
}

#[cfg(target_os = "macos")]
fn boot_id() -> io::Result<String> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.bootsessionuuid"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("cannot read the kernel boot UUID"));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

impl NodeClaim {
    pub(crate) fn for_database(db: &rusqlite::Connection) -> rusqlite::Result<Option<Self>> {
        if !super::journal::on_nfs(db)? {
            return Ok(None);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let path = db.path().expect("on_nfs checked the database path");
            Self::acquire(Path::new(path)).map(Some).map_err(|e| {
                super::journal::failure(&format!("cannot claim NFS journal {path}: {e}"))
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        unreachable!("NFS detection is limited to Linux and macOS")
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn acquire(path: &Path) -> io::Result<Self> {
        let id = boot_id()?;
        let id = id.trim();
        if id.len() != 36 || !id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
            return Err(io::Error::other("invalid kernel boot UUID"));
        }
        // Separate mounts on the same boot can have independent lock tables.
        let dev = rustix::fs::stat(path)?.st_dev;
        let (major, minor) = (rustix::fs::major(dev), rustix::fs::minor(dev));
        Self::claim(
            &path.canonicalize()?,
            format!("bt-boot-{}-{major}:{minor}", id.to_ascii_lowercase()),
        )
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn claim(path: &Path, owner: String) -> io::Result<Self> {
        use std::os::unix::fs::{OpenOptionsExt, symlink};
        let adjacent = |suffix: &str| {
            let mut path = path.to_owned();
            path.as_mut_os_string().push(suffix);
            path
        };
        let lock_file = |suffix| {
            File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                .open(adjacent(suffix))
        };
        // Only the short attach/detach transition is serialized. Never wait
        // for an existing database user to close to obtain ownership.
        let gate = lock_file(".node.gate")?;
        gate.lock()?;
        let users = lock_file(".node.users")?;
        users.try_lock_shared().map_err(io::Error::other)?;
        let link = adjacent(".node");
        match symlink(&owner, &link) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if std::fs::read_link(&link)? != Path::new(&owner) {
                    return Err(io::Error::other(format!(
                        "{} belongs to a different node, boot or mount. Stop all database users there before manually clearing this claim.",
                        link.display()
                    )));
                }
            }
            Err(e) => return Err(e),
        }
        gate.unlock()?;
        Ok(Self {
            users,
            gate,
            link,
            owner,
        })
    }
}

impl Drop for NodeClaim {
    fn drop(&mut self) {
        // Release this handle explicitly before probing for the last user.
        // On any uncertainty retain the claim. A later open on this boot
        // can recover it, but a different node must never take it by age.
        if self.gate.lock().is_ok()
            && self.users.unlock().is_ok()
            && self.users.try_lock().is_ok()
            && std::fs::read_link(&self.link).is_ok_and(|owner| owner == Path::new(&self.owner))
        {
            let _ = std::fs::remove_file(&self.link);
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn live_and_orphaned_claims_never_transfer_between_nodes_or_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal");
        let claim = dir.path().join("journal.node");
        let first = NodeClaim::claim(&path, "bt-boot-a-0:7".into()).unwrap();
        let reader = NodeClaim::claim(&path, "bt-boot-a-0:7".into()).unwrap();
        drop(first);
        assert!(NodeClaim::claim(&path, "bt-boot-a-0:8".into()).is_err());
        assert!(NodeClaim::claim(&path, "bt-boot-b-0:7".into()).is_err());
        assert_eq!(
            std::fs::read_link(&claim).unwrap(),
            Path::new("bt-boot-a-0:7")
        );
        drop(reader);
        assert!(!claim.is_symlink());
        std::os::unix::fs::symlink("bt-boot-a-0:7", &claim).unwrap();
        assert!(NodeClaim::claim(&path, "bt-boot-b-0:7".into()).is_err());
        drop(NodeClaim::claim(&path, "bt-boot-a-0:7".into()).unwrap());
        assert!(!claim.is_symlink());
        drop(NodeClaim::claim(&path, "bt-boot-b-0:7".into()).unwrap());
    }
}
