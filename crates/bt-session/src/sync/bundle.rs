use super::{
    RemoteContent, RemoteSnapshotScope, RemoteStorageReport, SESSION_BT_REMOTE_BUNDLES_DIR,
    invalid_sync, remote_session_dir,
};
use crate::{
    SESSION_BT_CHECKSUMS, SESSION_BT_MANIFEST, SessionBundleChecksums, export::hash_bytes,
    validate_session_bundle_directory,
};
use bt_core::{PortableHash, Result, SessionId};
use std::{fs, io::ErrorKind, path::Path};

impl RemoteContent {
    /// Earlier remotes already own immutable bundle files. Index their verified byte
    /// ranges in place so the first advancing push can reuse that evidence too.
    pub fn index_legacy_session(&mut self, session_id: SessionId) -> Result<()> {
        let dir = remote_session_dir(&self.root, session_id).join(SESSION_BT_REMOTE_BUNDLES_DIR);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(hash) = PortableHash::new(format!("sha256:{name}")) else {
                continue;
            };
            if !entry.file_type()?.is_dir() || self.has_session(session_id, &hash)? {
                continue;
            }
            let path = entry.path();
            let found = validate_session_bundle_directory(&path)?;
            if found.bundle_hash != hash || found.session_id != session_id {
                return Err(invalid_sync(
                    "legacy bundle differs from its remote address",
                ));
            }
            self.publish_bundle(
                session_id,
                &hash,
                &path,
                &fs::read(path.join(SESSION_BT_MANIFEST))?,
                true,
            )?;
        }
        Ok(())
    }

    pub(super) fn publish_bundle(
        &mut self,
        session_id: SessionId,
        hash: &PortableHash,
        dir: &Path,
        manifest: &[u8],
        legacy: bool,
    ) -> Result<RemoteStorageReport> {
        let sums = fs::read(dir.join(SESSION_BT_CHECKSUMS))?;
        if hash_bytes(&sums) != *hash {
            return Err(invalid_sync("bundle checksums changed during push"));
        }
        let sums: SessionBundleChecksums = serde_json::from_slice(&sums)?;
        let files = sums
            .files
            .iter()
            .map(|f| (f.path.as_str(), &f.hash))
            .chain(std::iter::once((SESSION_BT_CHECKSUMS, hash)));
        self.publish_files(
            RemoteSnapshotScope::Session(session_id),
            hash,
            dir,
            manifest,
            files,
            legacy,
        )
    }
}
