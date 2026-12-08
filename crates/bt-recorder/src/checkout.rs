//! Transfer explicitly selected workspace inputs and place a native task in a separate journal.
use crate::{Result, Task, contract::evidence_path, package, portable::portable_relative_name};
use bt_core::{BundleArtifactRef, PortableHash, SessionBundleArtifactMode, SessionBundleManifest};
use bt_session::{
    ForkWorkspace, SessionBundleArtifactInput, SessionBundleContinuationReport,
    SessionBundleExportOptions, SqliteSessionStore, WORKSPACE_FILE_ARTIFACT_KIND,
    continue_session_in_workspace, import_session_for_workspace,
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub struct ForkReport {
    pub database: PathBuf,
    pub workspace: ForkWorkspace,
    pub continuation: SessionBundleContinuationReport,
}

fn validate_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut files = BTreeSet::new();
    for name in names {
        if !portable_relative_name(name) || !files.insert(name.to_lowercase()) {
            return Err(format!("invalid or duplicate workspace file path: {name}").into());
        }
    }
    for file in &files {
        if file
            .match_indices('/')
            .any(|(end, _)| files.contains(&file[..end]))
        {
            return Err(format!("a workspace file conflicts with a directory: {file}").into());
        }
    }
    Ok(())
}

pub(crate) fn validate_workspace_files(files: &[BundleArtifactRef]) -> Result<()> {
    if files.iter().any(|f| f.kind != WORKSPACE_FILE_ARTIFACT_KIND) {
        return Err("unsupported task artifact kind".into());
    }
    validate_names(files.iter().map(|f| f.artifact_id.as_str()))
}

pub(crate) fn capture_workspace_files(
    source: &Path,
    paths: &[PathBuf],
    max_file: u64,
    max_total: u64,
) -> Result<SessionBundleExportOptions> {
    let root = source.canonicalize()?;
    let names = paths
        .iter()
        .map(|p| p.to_str().ok_or("workspace file path must be UTF-8"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    validate_names(names.iter().copied())?;
    let mut artifacts = Vec::new();
    let mut remaining = max_total;
    for name in names {
        let path = root.join(name).canonicalize()?;
        if !path.starts_with(&root) || !fs::metadata(&path)?.is_file() {
            return Err(
                format!("expected a regular file inside the selected directory: {name}").into(),
            );
        }
        let limit = remaining.min(max_file);
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(format!("workspace file exceeds the archive size limit: {name}").into());
        }
        remaining -= bytes.len() as u64;
        let mut file = SessionBundleArtifactInput::bytes(
            name.to_owned(),
            bytes,
            WORKSPACE_FILE_ARTIFACT_KIND,
            None,
        );
        file.artifact_id = Some(name.to_owned());
        artifacts.push(file);
    }
    Ok(SessionBundleExportOptions {
        artifact_mode: SessionBundleArtifactMode::TracePlusArtifacts,
        artifacts,
    })
}

pub(crate) fn fork(
    source: &Path,
    task: &Task,
    destination: &Path,
    event: Option<&PortableHash>,
    restore: bool,
) -> Result<ForkReport> {
    let name = destination
        .file_name()
        .ok_or("choose a named workspace directory")?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    let destination = parent.join(name);
    let mut state_name = name.to_os_string();
    state_name.push(".belltower");
    let state = parent.join(state_name);
    package::parent(&state)?;
    let data = tempfile::tempdir_in(&parent)?;
    let journal = tempfile::tempdir_in(&parent)?;
    let root_bundle = source.join(evidence_path(task.root));
    let manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(root_bundle.join("manifest.json"))?)?;
    let placement = ForkWorkspace {
        project_root: destination
            .to_str()
            .ok_or("workspace path must be UTF-8")?
            .to_owned(),
        files: if restore {
            manifest.artifacts
        } else {
            Vec::new()
        },
    };
    let mut store = SqliteSessionStore::open_durable(journal.path().join("session.sqlite"))?;
    for member in &task.members {
        let bundle = source.join(evidence_path(member.session_id));
        let imported = import_session_for_workspace(&mut store, &bundle, &placement.project_root)?;
        if member.session_id != task.root && imported.event_count != 0 {
            // Give each member a recorded execution boundary of its own. Its bundle
            // can later be replayed independently of the order in which members arrive.
            continue_session_in_workspace(
                &mut store,
                &bundle,
                None,
                &ForkWorkspace {
                    project_root: placement.project_root.clone(),
                    files: Vec::new(),
                },
            )?;
        }
    }
    let continuation = continue_session_in_workspace(&mut store, &root_bundle, event, &placement)?;
    drop(store); // Close and checkpoint SQLite before publishing the private journal.

    // The archive has been verified in private storage. Only logical names from its workspace
    // inventory become local paths. Packages and patches are never executed.
    for file in &placement.files {
        let path = data.path().join(&file.artifact_id);
        fs::create_dir_all(path.parent().ok_or("missing workspace file parent")?)?;
        let content_path = file
            .content
            .path
            .as_ref()
            .ok_or("workspace file has no archived content")?;
        let bytes = fs::read(root_bundle.join(content_path))?;
        if bytes.len() as u64 != file.content.size_bytes
            || crate::digest(&bytes) != file.content.hash.as_str()
        {
            return Err(format!("workspace file integrity mismatch: {}", file.artifact_id).into());
        }
        fs::File::create_new(path)?.write_all(&bytes)?;
    }
    // Serialize the two renames across concurrent forks, including when the first fork has
    // an empty file tree. The OS releases the advisory lock when the process exits.
    #[cfg(unix)]
    let lock = fs::File::open(&parent)?;
    #[cfg(not(unix))]
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(".belltower-fork.lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    match fs::symlink_metadata(&state) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
        Ok(_) => return Err("checkout journal already exists; choose a new workspace path".into()),
    }
    publish_workspace(data, &destination)?;
    package::publish(journal, &state)?;
    Ok(ForkReport {
        database: state.join("session.sqlite"),
        workspace: placement,
        continuation,
    })
}

fn publish_workspace(stage: tempfile::TempDir, destination: &Path) -> Result<()> {
    match fs::symlink_metadata(destination) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return package::publish(stage, destination);
        }
        Err(error) => return Err(error.into()),
        Ok(meta) if !meta.is_dir() => {
            return Err("workspace destination must be a directory".into());
        }
        Ok(_) => (),
    }
    if fs::read_dir(destination)?.next().is_none() {
        if fs::read_dir(stage.path())?.next().is_none() {
            return Ok(());
        }
        // Removing an empty directory fails if a concurrent writer added anything to it.
        fs::remove_dir(destination)?;
        return package::publish(stage, destination);
    }
    // If a previous invocation stopped before publishing the sibling journal, the complete
    // file tree is already in place. Accept that tree byte for byte, without modifying it.
    if !same_tree(stage.path(), destination)? {
        return Err(
            "workspace destination contains different files; choose a new or empty directory"
                .into(),
        );
    }
    Ok(())
}

fn same_tree(expected: &Path, actual: &Path) -> Result<bool> {
    let mut count = 0;
    for entry in fs::read_dir(expected)? {
        let entry = entry?;
        let path = actual.join(entry.file_name());
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let equal = if entry.file_type()?.is_dir() {
            metadata.is_dir() && same_tree(&entry.path(), &path)?
        } else {
            metadata.is_file()
                && metadata.len() == entry.metadata()?.len()
                && fs::read(path)? == fs::read(entry.path())?
        };
        if !equal {
            return Ok(false);
        }
        count += 1;
    }
    for entry in fs::read_dir(actual)? {
        entry?;
        if count == 0 {
            return Ok(false);
        }
        count -= 1;
    }
    Ok(count == 0)
}
