mod bundle;
mod content;
pub use content::{RemoteContent, RemoteSnapshotScope, RemoteStorageReport};

use bt_core::{BelltowerError, BranchId, PortableHash, Result, SessionBundleManifest, SessionId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::export::{hash_bytes, validate_bundle_relative_path};
use crate::{
    SESSION_BT_CHECKSUMS, SESSION_BT_EVENTS, SESSION_BT_MANIFEST, SessionBundleChecksums,
    validate_session_bundle_directory,
};

// The remote heads index has its own format, independent of event payloads.
const REMOTE_HEADS_VERSION: u32 = 2;
const SESSION_BT_REMOTE_HEADS: &str = "heads.json";
const SESSION_BT_REMOTE_LOCK: &str = ".heads.lock";
const SESSION_BT_REMOTE_BUNDLES_DIR: &str = "bundles";
const SESSION_BT_REMOTE_SESSIONS_DIR: &str = "sessions";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionBundleRemoteHead {
    pub branch_id: BranchId,
    pub head_event_hash: PortableHash,
    pub bundle_hash: PortableHash,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionBundleRemoteState {
    pub schema_version: u32,
    pub session_id: SessionId,
    pub default_branch_id: Option<BranchId>,
    pub branch_heads: Vec<SessionBundleRemoteHead>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionBundlePushReport {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub previous_head: Option<PortableHash>,
    pub new_head: PortableHash,
    pub bundle_hash: PortableHash,
    pub copied_bundle: bool,
    pub changed_remote_head: bool,
    #[serde(default)]
    pub new_objects: u64,
    #[serde(default)]
    pub new_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionBundlePullReport {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub head_event_hash: PortableHash,
    pub bundle_hash: PortableHash,
    pub output_dir: PathBuf,
}

pub fn push_session_bundle_directory(
    bundle_dir: impl AsRef<Path>,
    remote_dir: impl AsRef<Path>,
    branch_id: Option<BranchId>,
    expected_head: Option<&PortableHash>,
) -> Result<SessionBundlePushReport> {
    push_session_bundle_directory_inner(
        bundle_dir.as_ref(),
        remote_dir.as_ref(),
        branch_id,
        expected_head,
    )
}

pub fn pull_session_bundle_directory(
    remote_dir: impl AsRef<Path>,
    session_id: SessionId,
    output_dir: impl AsRef<Path>,
    branch_id: Option<BranchId>,
) -> Result<SessionBundlePullReport> {
    pull_session_bundle_snapshot(remote_dir, session_id, output_dir, branch_id, None)
}

fn push_session_bundle_directory_inner(
    bundle_dir: &Path,
    remote_dir: &Path,
    branch_id: Option<BranchId>,
    expected_head: Option<&PortableHash>,
) -> Result<SessionBundlePushReport> {
    let validation = validate_session_bundle_directory(bundle_dir)?;
    let manifest_bytes = fs::read(bundle_dir.join(SESSION_BT_MANIFEST))?;
    let manifest: SessionBundleManifest = serde_json::from_slice(&manifest_bytes)?;
    if manifest.session.session_id != validation.session_id
        || manifest.bundle_hash != validation.bundle_hash
    {
        return Err(invalid_sync("bundle manifest changed during push"));
    }
    let branch = select_push_branch(&manifest, branch_id)?;
    let head = branch
        .head
        .as_ref()
        .ok_or_else(|| invalid_sync("cannot push branch without a head event"))?;
    let session_dir = remote_session_dir(remote_dir, manifest.session.session_id);
    let _lock = acquire_remote_state_lock(&session_dir)?;

    let mut state = read_remote_state(&session_dir, manifest.session.session_id)?;
    let existing_index = state
        .branch_heads
        .iter()
        .position(|remote_head| remote_head.branch_id == branch.branch_id);
    let previous_head = existing_index
        .and_then(|index| state.branch_heads.get(index))
        .map(|remote_head| remote_head.head_event_hash.clone());
    enforce_cas(
        branch.branch_id,
        previous_head.as_ref(),
        expected_head,
        &head.event_hash,
    )?;

    let changed_remote_head = previous_head.as_ref() != Some(&head.event_hash);
    if changed_remote_head && let Some(index) = existing_index {
        ensure_pushed_bundle_extends_remote_head(
            bundle_dir,
            remote_dir,
            manifest.session.session_id,
            &state.branch_heads[index],
        )?;
    }
    let mut store = RemoteContent::open(remote_dir)?;
    store.index_legacy_session(manifest.session.session_id)?;
    let storage = store.publish_bundle(
        manifest.session.session_id,
        &validation.bundle_hash,
        bundle_dir,
        &manifest_bytes,
        false,
    )?;
    if changed_remote_head {
        let remote_head = SessionBundleRemoteHead {
            branch_id: branch.branch_id,
            head_event_hash: head.event_hash.clone(),
            bundle_hash: validation.bundle_hash.clone(),
        };
        if let Some(index) = existing_index {
            state.branch_heads[index] = remote_head;
        } else {
            state.branch_heads.push(remote_head);
        }
        state.branch_heads.sort_by_key(|head| head.branch_id);
    }
    let select_default = state.default_branch_id.is_none() || branch.is_default;
    let changed_default = select_default && state.default_branch_id != Some(branch.branch_id);
    if changed_default {
        state.default_branch_id = Some(branch.branch_id);
    }
    if changed_remote_head || changed_default {
        write_remote_state(&session_dir, &state)?;
    }

    Ok(SessionBundlePushReport {
        session_id: manifest.session.session_id,
        branch_id: branch.branch_id,
        previous_head,
        new_head: head.event_hash.clone(),
        bundle_hash: validation.bundle_hash,
        copied_bundle: storage.new_snapshot,
        changed_remote_head,
        new_objects: storage.new_objects,
        new_bytes: storage.new_bytes,
    })
}

/// Restore a specific immutable bundle, or the selected branch head when no hash is given.
pub fn pull_session_bundle_snapshot(
    remote_dir: impl AsRef<Path>,
    session_id: SessionId,
    output_dir: impl AsRef<Path>,
    branch_id: Option<BranchId>,
    bundle_hash: Option<&PortableHash>,
) -> Result<SessionBundlePullReport> {
    let (remote_dir, output_dir) = (remote_dir.as_ref(), output_dir.as_ref());
    let session_dir = remote_session_dir(remote_dir, session_id);
    let current = if bundle_hash.is_none() {
        let state = read_existing_remote_state(&session_dir, session_id)?;
        Some(select_pull_head(&state, branch_id)?.clone())
    } else {
        None
    };
    let hash = bundle_hash
        .or_else(|| current.as_ref().map(|h| &h.bundle_hash))
        .ok_or_else(|| invalid_sync("missing remote snapshot"))?;
    if output_dir.exists() && (!output_dir.is_dir() || fs::read_dir(output_dir)?.next().is_some()) {
        return Err(invalid_sync(format!(
            "output directory {} must be empty",
            output_dir.display()
        )));
    }
    let destination = std::path::absolute(output_dir)?;
    let parent = destination
        .parent()
        .ok_or_else(|| invalid_sync("output must have a parent directory"))?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let dest = stage.path().join("bundle");
    let legacy = session_dir
        .join(SESSION_BT_REMOTE_BUNDLES_DIR)
        .join(hash.sha256_hex());
    if legacy.is_dir() {
        copy_dir_contents(&legacy, &dest)?;
    } else {
        let store = RemoteContent::read_only(remote_dir)?;
        let manifest = store.manifest(RemoteSnapshotScope::Session(session_id), hash)?;
        fs::create_dir(&dest)?;
        fs::write(dest.join(SESSION_BT_MANIFEST), manifest)?;
        let mut sums = Vec::new();
        store.copy_file(hash, &mut sums)?;
        let checksums: SessionBundleChecksums = serde_json::from_slice(&sums)?;
        fs::write(dest.join(SESSION_BT_CHECKSUMS), sums)?;
        for file in checksums.files {
            validate_bundle_relative_path(&file.path)?;
            let path = dest.join(file.path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            store.copy_file(&file.hash, &mut fs::File::create_new(path)?)?;
        }
    }
    let verified = validate_session_bundle_directory(&dest)?;
    if verified.session_id != session_id || &verified.bundle_hash != hash {
        return Err(invalid_sync(
            "restored bundle differs from requested snapshot",
        ));
    }
    let manifest = read_manifest(&dest)?;
    let branch = select_push_branch(
        &manifest,
        current.as_ref().map(|h| h.branch_id).or(branch_id),
    )?;
    let head = &branch
        .head
        .as_ref()
        .ok_or_else(|| invalid_sync("branch has no head event"))?
        .event_hash;
    if current.as_ref().is_some_and(|h| h.head_event_hash != *head) {
        return Err(invalid_sync(
            "restored bundle differs from remote branch head",
        ));
    }
    // Windows cannot rename a directory over an existing empty directory.
    #[cfg(windows)]
    if output_dir.is_dir() {
        fs::remove_dir(output_dir)?;
    }
    fs::rename(dest, output_dir)?;
    Ok(SessionBundlePullReport {
        session_id,
        branch_id: branch.branch_id,
        head_event_hash: head.clone(),
        bundle_hash: hash.clone(),
        output_dir: output_dir.to_path_buf(),
    })
}

fn select_push_branch(
    manifest: &SessionBundleManifest,
    branch_id: Option<BranchId>,
) -> Result<&bt_core::BranchManifest> {
    if let Some(branch_id) = branch_id {
        return manifest
            .branches
            .iter()
            .find(|branch| branch.branch_id == branch_id)
            .ok_or_else(|| invalid_sync(format!("branch {branch_id} is not in bundle")));
    }
    manifest
        .branches
        .iter()
        .find(|branch| branch.is_default)
        .or_else(|| manifest.branches.first())
        .ok_or_else(|| invalid_sync("bundle has no branches"))
}

fn select_pull_head(
    state: &SessionBundleRemoteState,
    branch_id: Option<BranchId>,
) -> Result<&SessionBundleRemoteHead> {
    if let Some(branch_id) = branch_id {
        return state
            .branch_heads
            .iter()
            .find(|head| head.branch_id == branch_id)
            .ok_or_else(|| invalid_sync(format!("remote branch {branch_id} not found")));
    }
    if let Some(default_branch_id) = state.default_branch_id {
        return state
            .branch_heads
            .iter()
            .find(|head| head.branch_id == default_branch_id)
            .ok_or_else(|| invalid_sync(format!("default branch {default_branch_id} not found")));
    }
    if state.branch_heads.len() == 1 {
        return Ok(&state.branch_heads[0]);
    }
    Err(invalid_sync(
        "remote has multiple heads; pass --branch to select one",
    ))
}

/// Append-only registry integrity: advancing an existing branch head is only
/// legal when the pushed bundle extends the stored head bundle's history —
/// its `events.jsonl` must begin byte-for-byte with the stored one (prefix
/// stability makes this exact). Head-equality CAS alone would let a
/// fabricated divergent lineage echo the current head and silently rebind
/// it; divergent histories must fork, never rewrite.
fn ensure_pushed_bundle_extends_remote_head(
    bundle_dir: &Path,
    remote_dir: &Path,
    session_id: SessionId,
    previous: &SessionBundleRemoteHead,
) -> Result<()> {
    let hash = &previous.bundle_hash;
    let legacy = remote_session_dir(remote_dir, session_id)
        .join(SESSION_BT_REMOTE_BUNDLES_DIR)
        .join(hash.sha256_hex());
    let sums = if legacy.is_dir() {
        fs::read(legacy.join(SESSION_BT_CHECKSUMS))?
    } else {
        let store = RemoteContent::read_only(remote_dir)?;
        if store.session_manifest_hash(session_id, hash)?.is_none() {
            return Err(invalid_sync("remote head snapshot is missing"));
        }
        let mut bytes = Vec::new();
        store.copy_file(hash, &mut bytes)?;
        bytes
    };
    if hash_bytes(&sums) != *hash {
        return Err(invalid_sync("remote head checksum mismatch"));
    }
    let inventory: SessionBundleChecksums = serde_json::from_slice(&sums)?;
    let events = inventory
        .files
        .iter()
        .find(|f| f.path == SESSION_BT_EVENTS)
        .ok_or_else(|| invalid_sync("remote head has no event log"))?;
    let mut prefix = fs::File::open(bundle_dir.join(SESSION_BT_EVENTS))?.take(events.size_bytes);
    let mut digest = Sha256::new();
    let size = std::io::copy(&mut prefix, &mut digest)?;
    if size != events.size_bytes || format!("{:x}", digest.finalize()) != events.hash.sha256_hex() {
        return Err(invalid_sync(
            "pushed bundle does not extend the remote head's history; append-only registries fork divergent histories instead of rebinding heads"
                .to_owned(),
        ));
    }
    Ok(())
}

fn enforce_cas(
    branch_id: BranchId,
    previous_head: Option<&PortableHash>,
    expected_head: Option<&PortableHash>,
    new_head: &PortableHash,
) -> Result<()> {
    match (previous_head, expected_head) {
        (Some(previous), Some(expected)) if previous != expected => {
            Err(BelltowerError::InvalidState(format!(
                "remote branch {branch_id} head conflict: expected {expected}, found {previous}"
            )))
        }
        (Some(previous), None) if previous != new_head => {
            Err(BelltowerError::InvalidState(format!(
                "remote branch {branch_id} already has head {previous}; pass --expected-head to advance it"
            )))
        }
        (None, Some(expected)) => Err(BelltowerError::InvalidState(format!(
            "remote branch {branch_id} does not exist; expected head {expected} cannot match"
        ))),
        _ => Ok(()),
    }
}

fn read_remote_state(
    session_dir: &Path,
    session_id: SessionId,
) -> Result<SessionBundleRemoteState> {
    if session_dir.join(SESSION_BT_REMOTE_HEADS).exists() {
        read_existing_remote_state(session_dir, session_id)
    } else {
        Ok(SessionBundleRemoteState {
            schema_version: REMOTE_HEADS_VERSION,
            session_id,
            default_branch_id: None,
            branch_heads: Vec::new(),
        })
    }
}

fn read_existing_remote_state(
    session_dir: &Path,
    session_id: SessionId,
) -> Result<SessionBundleRemoteState> {
    let state_path = session_dir.join(SESSION_BT_REMOTE_HEADS);
    let bytes = fs::read(&state_path)?;
    let state: SessionBundleRemoteState = serde_json::from_slice(&bytes)?;
    if !(1..=REMOTE_HEADS_VERSION).contains(&state.schema_version) {
        return Err(invalid_sync(format!(
            "unsupported remote schema version {}",
            state.schema_version
        )));
    }
    if state.session_id != session_id {
        return Err(invalid_sync(format!(
            "remote state session {} does not match requested session {}",
            state.session_id, session_id
        )));
    }
    Ok(state)
}

fn write_remote_state(session_dir: &Path, state: &SessionBundleRemoteState) -> Result<()> {
    fs::create_dir_all(session_dir)?;
    let temporary = tempfile::NamedTempFile::new_in(session_dir)?;
    serde_json::to_writer_pretty(temporary.as_file(), state)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(session_dir.join(SESSION_BT_REMOTE_HEADS))
        .map_err(|err| err.error)?;
    #[cfg(unix)]
    fs::File::open(session_dir)?.sync_all()?;
    Ok(())
}

struct RemoteStateLock {
    path: PathBuf,
}

impl Drop for RemoteStateLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn acquire_remote_state_lock(session_dir: &Path) -> Result<RemoteStateLock> {
    fs::create_dir_all(session_dir)?;
    let path = session_dir.join(SESSION_BT_REMOTE_LOCK);
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(_) => Ok(RemoteStateLock { path }),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(invalid_sync(format!(
                "remote state lock {} is already held; pull or retry after the active push completes",
                path.display()
            )))
        }
        Err(error) => Err(BelltowerError::InvalidState(format!(
            "failed to acquire remote state lock {}: {error}",
            path.display()
        ))),
    }
}

fn copy_dir_contents(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dest.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_contents(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(invalid_sync(format!(
                "unsupported bundle path {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn read_manifest(bundle_dir: &Path) -> Result<SessionBundleManifest> {
    let bytes = fs::read(bundle_dir.join(SESSION_BT_MANIFEST))?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn remote_session_dir(remote_dir: &Path, session_id: SessionId) -> PathBuf {
    remote_dir
        .join(SESSION_BT_REMOTE_SESSIONS_DIR)
        .join(session_id.to_string())
}

fn invalid_sync(message: impl Into<String>) -> BelltowerError {
    BelltowerError::InvalidState(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PortableSessionBundleExporter, SqliteSessionStore};
    use bt_core::{
        ConnectionId, EventEnvelope, EventPayload, Message, Role, SessionRecord, SessionStatus,
        SessionToolMode, SpanKind, default_settings_revision_id,
    };
    use tempfile::{NamedTempFile, tempdir};

    #[test]
    fn session_bundle_push_and_pull_round_trip_remote_head() {
        let (_store_file, bundle_dir, session_id, branch_id, head) = export_bundle_fixture();
        let remote_dir = tempdir().expect("remote");
        let pushed =
            push_session_bundle_directory(bundle_dir.path(), remote_dir.path(), None, None)
                .expect("push");
        assert_eq!(pushed.session_id, session_id);
        assert_eq!(pushed.branch_id, branch_id);
        assert_eq!(pushed.previous_head, None);
        assert_eq!(pushed.new_head, head);
        assert!(pushed.copied_bundle);
        assert!(pushed.changed_remote_head);

        let pulled_dir = tempdir().expect("pulled");
        let pulled =
            pull_session_bundle_directory(remote_dir.path(), session_id, pulled_dir.path(), None)
                .expect("pull");
        assert_eq!(pulled.branch_id, branch_id);
        assert_eq!(pulled.head_event_hash, head);
        validate_session_bundle_directory(pulled_dir.path()).expect("pulled bundle validates");
    }

    #[test]
    fn repushing_evidence_after_an_upgrade_preserves_the_first_manifest() {
        let (journal, legacy, id, _, _) = export_bundle_fixture();
        let path = legacy.path().join(SESSION_BT_MANIFEST);
        let mut manifest = read_manifest(legacy.path()).unwrap();
        manifest.producer.version = "0.0.42".into();
        let first_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        fs::write(&path, &first_bytes).unwrap();
        let remote = tempdir().unwrap();
        let first =
            push_session_bundle_directory(legacy.path(), remote.path(), None, None).unwrap();

        let store = SqliteSessionStore::open(journal.path()).unwrap();
        let current = tempdir().unwrap();
        let mut new_manifest = store
            .export_session_bundle_directory(id, current.path())
            .unwrap();
        assert_ne!(new_manifest.producer.version, manifest.producer.version);
        let again =
            push_session_bundle_directory(current.path(), remote.path(), None, None).unwrap();
        assert_eq!(again.bundle_hash, first.bundle_hash);
        assert!(!again.copied_bundle && !again.changed_remote_head);
        assert_eq!((again.new_bytes, again.new_objects), (0, 0));

        new_manifest.session.project_root = "/different-project".into();
        fs::write(
            current.path().join(SESSION_BT_MANIFEST),
            serde_json::to_vec_pretty(&new_manifest).unwrap(),
        )
        .unwrap();
        let error =
            push_session_bundle_directory(current.path(), remote.path(), None, None).unwrap_err();
        assert!(error.to_string().contains("different manifest bytes"));
        let pulled = tempdir().unwrap();
        pull_session_bundle_directory(remote.path(), id, pulled.path(), None).unwrap();
        assert_eq!(
            fs::read(pulled.path().join(SESSION_BT_MANIFEST)).unwrap(),
            first_bytes
        );
    }

    #[test]
    fn session_bundle_push_rejects_stale_expected_head() {
        let (store_file, first_bundle, session_id, branch_id, first_head) = export_bundle_fixture();
        let remote_dir = tempdir().expect("remote");
        push_session_bundle_directory(first_bundle.path(), remote_dir.path(), None, None)
            .expect("initial push");

        let (second_bundle, _, _, second_head) =
            export_bundle_with_extra_message(&store_file, session_id, branch_id);
        assert_ne!(first_head, second_head);
        let stale = PortableHash::new(
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        )
        .expect("hash");
        let error = push_session_bundle_directory(
            second_bundle.path(),
            remote_dir.path(),
            Some(branch_id),
            Some(&stale),
        )
        .expect_err("stale expected head should fail");
        assert!(error.to_string().contains("head conflict"));

        let advanced = push_session_bundle_directory(
            second_bundle.path(),
            remote_dir.path(),
            Some(branch_id),
            Some(&first_head),
        )
        .expect("advance with matching expected head");
        assert_eq!(advanced.previous_head, Some(first_head));
        assert_eq!(advanced.new_head, second_head);
        assert!(advanced.changed_remote_head);
    }

    #[test]
    fn session_bundle_push_rejects_held_remote_state_lock() {
        let (_store_file, bundle_dir, session_id, _, _) = export_bundle_fixture();
        let remote_dir = tempdir().expect("remote");
        let session_dir = remote_session_dir(remote_dir.path(), session_id);
        fs::create_dir_all(&session_dir).expect("session dir");
        fs::write(session_dir.join(SESSION_BT_REMOTE_LOCK), b"held").expect("lock");

        let error = push_session_bundle_directory(bundle_dir.path(), remote_dir.path(), None, None)
            .expect_err("held lock should fail");
        assert!(error.to_string().contains("remote state lock"));
    }

    #[test]
    fn advancing_a_directory_format_remote_reuses_its_original_bytes() {
        let (db, original, id, branch, head) = export_bundle_fixture();
        let hash = read_manifest(original.path()).unwrap().bundle_hash;
        let remote = tempdir().unwrap();
        let session = remote_session_dir(remote.path(), id);
        let legacy = session.join("bundles").join(hash.sha256_hex());
        copy_dir_contents(original.path(), &legacy).unwrap();
        write_remote_state(
            &session,
            &SessionBundleRemoteState {
                schema_version: 1,
                session_id: id,
                default_branch_id: Some(branch),
                branch_heads: vec![SessionBundleRemoteHead {
                    branch_id: branch,
                    head_event_hash: head.clone(),
                    bundle_hash: hash.clone(),
                }],
            },
        )
        .unwrap();
        let first = tempdir().unwrap();
        pull_session_bundle_directory(remote.path(), id, first.path(), None).unwrap();
        assert_eq!(
            fs::read(first.path().join(SESSION_BT_EVENTS)).unwrap(),
            fs::read(legacy.join(SESSION_BT_EVENTS)).unwrap()
        );
        assert!(!remote.path().join("content.sqlite").exists());

        let (grown, _, _, _) = export_bundle_with_extra_message(&db, id, branch);
        let delta =
            push_session_bundle_directory(grown.path(), remote.path(), None, Some(&head)).unwrap();
        let storage = rusqlite::Connection::open(remote.path().join("content.sqlite")).unwrap();
        let original_events = fs::read(legacy.join(SESSION_BT_EVENTS)).unwrap();
        let first_line = original_events
            .split_inclusive(|b| *b == b'\n')
            .next()
            .unwrap();
        let range_count: u64 = storage
            .query_row(
                "SELECT COUNT(*) FROM objects WHERE hash=? AND bytes IS NULL",
                [&sha2::Sha256::digest(first_line)[..]],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(range_count, 1);
        let bytes: u64 = storage
            .query_row("SELECT SUM(length(bytes)) FROM objects", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bytes, delta.new_bytes);
        for (snapshot, expected) in [(&hash, original.path()), (&delta.bundle_hash, grown.path())] {
            let restored = tempdir().unwrap();
            pull_session_bundle_snapshot(remote.path(), id, restored.path(), None, Some(snapshot))
                .unwrap();
            assert_eq!(
                fs::read(restored.path().join(SESSION_BT_EVENTS)).unwrap(),
                fs::read(expected.join(SESSION_BT_EVENTS)).unwrap()
            );
        }
    }

    fn export_bundle_fixture() -> (
        NamedTempFile,
        tempfile::TempDir,
        SessionId,
        BranchId,
        PortableHash,
    ) {
        let file = NamedTempFile::new().expect("tempfile");
        let mut store = SqliteSessionStore::open(file.path()).expect("open store");
        let session = SessionRecord {
            provider_endpoint: None,
            session_id: SessionId::new(),
            project_root: "/tmp/belltower-sync".into(),
            connection_id: ConnectionId::new("local"),
            model_id: None,
            display_name: Some("sync fixture".to_owned()),
            objective: None,
            status: SessionStatus::Active,
            settings_revision_id: default_settings_revision_id(),
            tool_mode: SessionToolMode::Standard,
            parent_session_id: None,
            parent_branch_id: None,
            parent_turn_id: None,
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
        };
        let branch = bt_core::BranchRecord {
            branch_id: BranchId::new(),
            session_id: session.session_id,
            parent_branch_id: None,
            parent_event_id: None,
            head_event_id: None,
            summary: None,
            created_at: time::OffsetDateTime::now_utc(),
            is_default: true,
        };
        store
            .create_session(&session, &branch)
            .expect("create session");
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(Role::User, "hello"),
                },
            ))
            .expect("append message");
        drop(store);

        let reopened = SqliteSessionStore::open(file.path()).expect("reopen store");
        let bundle_dir = tempdir().expect("bundle");
        let manifest = reopened
            .export_session_bundle_directory(session.session_id, bundle_dir.path())
            .expect("export bundle");
        let head = manifest
            .branches
            .iter()
            .find(|candidate| candidate.branch_id == branch.branch_id)
            .and_then(|branch| branch.head.as_ref())
            .expect("head")
            .event_hash
            .clone();
        (file, bundle_dir, session.session_id, branch.branch_id, head)
    }

    /// Grows the SAME backing store by one message and re-exports, so the
    /// second bundle is a true descendant of the first (the push descendancy
    /// check rejects rebuilt same-id histories by design).
    fn export_bundle_with_extra_message(
        store_file: &NamedTempFile,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> (tempfile::TempDir, SessionId, BranchId, PortableHash) {
        let mut store = SqliteSessionStore::open(store_file.path()).expect("open store");
        store
            .append_event(&EventEnvelope::new(
                session_id,
                branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(Role::User, "again"),
                },
            ))
            .expect("append message");
        drop(store);

        let reopened = SqliteSessionStore::open(store_file.path()).expect("reopen store");
        let bundle_dir = tempdir().expect("bundle");
        let manifest = reopened
            .export_session_bundle_directory(session_id, bundle_dir.path())
            .expect("export bundle");
        let head = manifest
            .branches
            .iter()
            .find(|branch| branch.branch_id == branch_id)
            .and_then(|branch| branch.head.as_ref())
            .expect("head")
            .event_hash
            .clone();
        (bundle_dir, session_id, branch_id, head)
    }
}
