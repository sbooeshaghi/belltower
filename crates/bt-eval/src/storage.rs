use crate::{Evidence, Result, Snapshot, VERSION};
use bt_session::{
    PortableSessionBundleExporter, SessionBundleArtifactInput, SessionBundleExportOptions,
    SqliteSessionStore, validate_session_bundle_directory,
};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
};

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub fn write_new<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write(path, value, false)
}
pub(crate) fn replace<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write(path, value, true)
}
fn write<T: Serialize>(path: &Path, value: &T, replace: bool) -> Result<()> {
    let parent = path.parent().ok_or("output needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    sync_directory(parent)
}

fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path; // Windows does not support opening directories with File::open.
    Ok(())
}
pub(crate) fn lock(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(".lock"))?;
    fs2::FileExt::try_lock_exclusive(&file)
        .map_err(|_| "another evaluation command owns this run")?;
    Ok(file)
}
pub(crate) fn hash<T: Serialize>(value: &T) -> Result<String> {
    Ok(format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(value)?)
    ))
}
fn snapshot_hash(snapshot: &Snapshot) -> Result<String> {
    hash(&(
        snapshot.version,
        &snapshot.trial_id,
        &snapshot.bundle_hash,
        &snapshot.evidence_hash,
    ))
}
pub(crate) fn freeze(dir: &Path, database: &Path, evidence: &Evidence) -> Result<Snapshot> {
    // A complete staging directory is promoted once; readers never see half a bundle.
    let stage = tempfile::tempdir_in(dir)?;
    let options = SessionBundleExportOptions {
        artifact_mode: bt_core::SessionBundleArtifactMode::TracePlusArtifacts,
        artifacts: vec![SessionBundleArtifactInput::bytes(
            "eval-evidence.json",
            serde_json::to_vec_pretty(evidence)?,
            "evaluation_evidence",
            Some("application/json".into()),
        )],
    };
    let manifest = SqliteSessionStore::open(database)?
        .export_session_bundle_directory_with_options(
            evidence.session.session_id,
            stage.path().join("trace.bt"),
            &options,
        )?;
    write_new(&stage.path().join("evidence.json"), evidence)?;
    let mut snapshot = Snapshot {
        version: VERSION,
        snapshot_hash: String::new(),
        bundle_hash: manifest.bundle_hash.to_string(),
        evidence_hash: hash(evidence)?,
        trial_id: evidence.trial.id.clone(),
    };
    snapshot.snapshot_hash = snapshot_hash(&snapshot)?;
    write_new(&stage.path().join("snapshot.json"), &snapshot)?;
    let frozen = dir.join("frozen");
    if frozen.exists() {
        return Err("trial is already frozen".into());
    }
    fs::rename(stage.path(), frozen)?;
    sync_directory(dir)?;
    Ok(snapshot)
}
pub(crate) fn load_frozen(dir: &Path) -> Result<(Snapshot, Evidence)> {
    let frozen = dir.join("frozen");
    let snapshot: Snapshot = read_json(&frozen.join("snapshot.json"))?;
    let evidence: Evidence = read_json(&frozen.join("evidence.json"))?;
    let validation = validate_session_bundle_directory(frozen.join("trace.bt"))?;
    if snapshot.version != VERSION
        || snapshot.snapshot_hash != snapshot_hash(&snapshot)?
        || snapshot.evidence_hash != hash(&evidence)?
        || snapshot.bundle_hash != validation.bundle_hash.as_str()
        || snapshot.trial_id != evidence.trial.id
        || validation.session_id != evidence.session.session_id
    {
        return Err("frozen trial integrity check failed".into());
    }
    let manifest: bt_core::SessionBundleManifest =
        read_json(&frozen.join("trace.bt/manifest.json"))?;
    let attachments: Vec<_> = manifest
        .artifacts
        .iter()
        .filter(|a| a.kind == "evaluation_evidence")
        .collect();
    if attachments.len() != 1 || evidence.task_message_count > evidence.messages.len() {
        return Err("invalid frozen evaluation evidence inventory".into());
    }
    let attachment = attachments[0]
        .content
        .path
        .as_deref()
        .ok_or("evidence attachment has no path")?;
    let bundled: Evidence = read_json(&frozen.join("trace.bt").join(attachment))?;
    if hash(&bundled)? != snapshot.evidence_hash {
        return Err("sidecar evidence differs from bundle attachment".into());
    }
    evidence.task.validate()?;
    Ok((snapshot, evidence))
}
pub(crate) fn artifact(root: &Path, relative: &str) -> Result<Option<String>> {
    crate::relative_path(relative)?;
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err("artifact symlinks are not allowed".into());
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    if fs::metadata(&path)?.len() > crate::MAX_EVIDENCE_BYTES as u64 {
        return Err("artifact exceeds 1 MB".into());
    }
    Ok(Some(fs::read_to_string(path)?))
}

pub(crate) fn freeze_trace(
    database: &Path,
    session: bt_core::SessionId,
    destination: &Path,
) -> Result<bt_core::SessionBundleManifest> {
    if destination.exists() {
        return Err("grader trace is already frozen".into());
    }
    let parent = destination
        .parent()
        .ok_or("trace destination needs a parent")?;
    let stage = tempfile::tempdir_in(parent)?;
    let staged = stage.path().join("trace.bt");
    let manifest =
        SqliteSessionStore::open(database)?.export_session_bundle_directory(session, &staged)?;
    fs::rename(staged, destination)?;
    sync_directory(parent)?;
    Ok(manifest)
}
