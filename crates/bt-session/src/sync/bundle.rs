use super::{RemoteContent, RemoteSnapshotScope, RemoteStorageReport, invalid_sync};
use crate::{SESSION_BT_CHECKSUMS, SessionBundleChecksums, export::hash_bytes};
use bt_core::{PortableHash, Result, SessionBundleManifest, SessionId};
use std::{fs, path::Path};

impl RemoteContent {
    pub(super) fn publish_bundle(
        &mut self,
        session_id: SessionId,
        hash: &PortableHash,
        dir: &Path,
        manifest: &[u8],
    ) -> Result<RemoteStorageReport> {
        let sums = fs::read(dir.join(SESSION_BT_CHECKSUMS))?;
        if hash_bytes(&sums) != *hash {
            return Err(invalid_sync("bundle checksums changed during push"));
        }
        if let Some(stored_hash) = self.session_manifest_hash(session_id, hash)? {
            if stored_hash != hash_bytes(manifest) {
                let mut stored = Vec::new();
                self.copy_file(&stored_hash, &mut stored)?;
                if !only_writer_version_changed(&stored, manifest)? {
                    return Err(invalid_sync(format!(
                        "snapshot {hash} already has different manifest bytes"
                    )));
                }
            }
            return Ok(RemoteStorageReport::default());
        }
        let sums: SessionBundleChecksums = serde_json::from_slice(&sums)?;
        let files = sums
            .files
            .iter()
            .map(|f| (f.path.as_str(), &f.hash))
            .chain(std::iter::once((SESSION_BT_CHECKSUMS, hash)));
        self.publish(
            RemoteSnapshotScope::Session(session_id),
            hash,
            dir,
            manifest,
            files,
        )
    }
}

// The session address hashes the inventory; the stored manifest also records
// the exporter. Permit only that version to differ, preserving all other bytes.
fn only_writer_version_changed(stored: &[u8], incoming: &[u8]) -> Result<bool> {
    let original: SessionBundleManifest = serde_json::from_slice(stored)?;
    let mut candidate: SessionBundleManifest = serde_json::from_slice(incoming)?;
    if candidate.producer.name != "belltower"
        || candidate.producer.version == original.producer.version
        || serde_json::to_vec_pretty(&candidate)? != incoming
    {
        return Ok(false);
    }
    candidate.producer.version = original.producer.version;
    Ok(serde_json::to_vec_pretty(&candidate)? == stored)
}
