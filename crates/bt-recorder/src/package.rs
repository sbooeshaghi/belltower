use crate::{Recorder, Result, VERSION, digest, render};
use bt_core::SessionId;
use bt_session::{
    PortableSessionBundleExporter, PortableSessionBundleImporter, validate_session_bundle_directory,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileDigest {
    pub bytes: u64,
    pub hash: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Share {
    pub(crate) version: u32,
    pub(crate) snapshot_hash: String,
    pub(crate) files: BTreeMap<String, FileDigest>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Verification {
    pub session_id: SessionId,
    pub bundle_hash: String,
    pub snapshot_hash: Option<String>,
    pub event_count: usize,
    pub raw_contents: usize,
}
pub(crate) fn inventory(
    root: &Path,
    current: &Path,
    files: &mut BTreeMap<String, FileDigest>,
) -> Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            return Err("package contains a symlink".into());
        }
        if ty.is_dir() {
            inventory(root, &path, files)?;
        } else if ty.is_file() {
            let name = path
                .strip_prefix(root)?
                .to_str()
                .ok_or("non-UTF-8 package path")?
                .replace('\\', "/");
            if name == "share.json" {
                continue;
            }
            let bytes = fs::read(&path)?;
            files.insert(
                name,
                FileDigest {
                    bytes: bytes.len() as u64,
                    hash: digest(&bytes),
                },
            );
        } else {
            return Err("package contains a non-regular file".into());
        }
    }
    Ok(())
}
fn bundle_path(path: &Path) -> PathBuf {
    if path.join("share.json").exists() {
        path.join("trace.bt")
    } else {
        path.to_owned()
    }
}
pub fn verify(path: &Path) -> Result<Verification> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err("package root cannot be a symlink".into());
    }
    if path.is_file() {
        return crate::portable::verify_archive(path);
    }
    let mut snapshot_hash = None;
    if path.join("share.json").exists() {
        if fs::symlink_metadata(path.join("share.json"))?
            .file_type()
            .is_symlink()
        {
            return Err("share manifest cannot be a symlink".into());
        }
        let manifest: Share = serde_json::from_slice(&fs::read(path.join("share.json"))?)?;
        if manifest.version != VERSION
            || manifest.snapshot_hash
                != digest(&serde_json::to_vec(&(manifest.version, &manifest.files))?)
        {
            return Err("share snapshot identity mismatch".into());
        }
        if !manifest.files.contains_key("index.html")
            || !(manifest.files.contains_key("trace.bt/manifest.json")
                || manifest.files.contains_key("task.json"))
        {
            return Err("share is missing its view or trace".into());
        }
        for name in manifest.files.keys() {
            if name.contains('\\')
                || Path::new(name)
                    .components()
                    .any(|p| !matches!(p, Component::Normal(_)))
            {
                return Err("unsafe package path".into());
            }
        }
        let mut actual = BTreeMap::new();
        inventory(path, path, &mut actual)?;
        if serde_json::to_vec(&actual)? != serde_json::to_vec(&manifest.files)? {
            return Err("share contents changed or inventory is incomplete".into());
        }
        snapshot_hash = Some(manifest.snapshot_hash);
    }
    if path.join("task.json").exists() {
        return crate::task_package::verify_task(
            path,
            snapshot_hash.ok_or("task package requires share manifest")?,
        );
    }
    let validation = validate_session_bundle_directory(bundle_path(path))?;
    Ok(Verification {
        session_id: validation.session_id,
        bundle_hash: validation.bundle_hash.to_string(),
        snapshot_hash,
        event_count: validation.event_count,
        raw_contents: validation.raw_chunk_content_count,
    })
}
pub(crate) fn parent(out: &Path) -> Result<&Path> {
    if out.exists() {
        return Err("destination already exists; choose a new path".into());
    }
    Ok(out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new(".")))
}
fn sync_tree(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        } else {
            File::open(entry.path())?.sync_all()?;
        }
    }
    sync_directory(path)?;
    Ok(())
}
pub(crate) fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path; // Directory handles cannot be opened this way on Windows.
    Ok(())
}
pub(crate) fn publish(stage: tempfile::TempDir, out: &Path) -> Result<()> {
    // Destination is never reused. Readers see either no package or all of it.
    let parent = parent(out)?;
    sync_tree(stage.path())?;
    fs::rename(stage.path(), out)?;
    sync_directory(parent)?;
    Ok(())
}
impl Recorder {
    pub fn export(&self, id: SessionId, out: &Path) -> Result<Verification> {
        let stage = tempfile::tempdir_in(parent(out)?)?;
        self.store
            .export_session_bundle_directory(id, stage.path())?;
        let report = verify(stage.path())?;
        publish(stage, out)?;
        Ok(report)
    }
    pub fn share(&self, id: SessionId, out: &Path) -> Result<Verification> {
        let capture = self.load(id)?;
        let stage = tempfile::tempdir_in(parent(out)?)?;
        self.store
            .export_session_bundle_directory(id, stage.path().join("trace.bt"))?;
        fs::write(stage.path().join("index.html"), render(&capture)?)?;
        let mut files = BTreeMap::new();
        inventory(stage.path(), stage.path(), &mut files)?;
        let snapshot_hash = digest(&serde_json::to_vec(&(VERSION, &files))?);
        fs::write(
            stage.path().join("share.json"),
            serde_json::to_vec_pretty(&Share {
                version: VERSION,
                snapshot_hash,
                files,
            })?,
        )?;
        let report = verify(stage.path())?;
        publish(stage, out)?;
        Ok(report)
    }
    pub fn import(&mut self, path: &Path) -> Result<Verification> {
        if path.is_file() {
            return self.import_archive(path);
        }
        if path.join("task.json").exists() {
            return self.import_task(path);
        }
        let report = verify(path)?;
        // Check recorder-specific invariants in a temporary store before touching
        // the destination. The normal bundle importer remains the sole write path.
        let temp = tempfile::tempdir()?;
        // Work from a private copy so a concurrently modified incoming folder
        // cannot change between validation, recorder checks and the final import.
        let staged = temp.path().join("incoming");
        fs::create_dir(&staged)?;
        let mut files = BTreeMap::new();
        inventory(path, path, &mut files)?;
        for name in files
            .keys()
            .map(String::as_str)
            .chain(path.join("share.json").exists().then_some("share.json"))
        {
            let destination = staged.join(name);
            fs::create_dir_all(destination.parent().unwrap())?;
            fs::copy(path.join(name), destination)?;
        }
        let copied = verify(&staged)?;
        if copied.bundle_hash != report.bundle_hash || copied.snapshot_hash != report.snapshot_hash
        {
            return Err("incoming package changed while being copied".into());
        }
        let mut probe = Recorder::open(&temp.path().join("check.sqlite"))?;
        probe
            .store
            .import_session_bundle_directory(bundle_path(&staged))?;
        if probe.source(report.session_id)?.is_some() {
            probe.load(report.session_id)?;
        }
        if self.store.load_session(report.session_id)?.is_some() {
            let bundle = temp.path().join("existing.bt");
            self.store
                .export_session_bundle_directory(report.session_id, &bundle)?;
            let old = fs::read(bundle.join("manifest.json"))?;
            let incoming = fs::read(bundle_path(&staged).join("manifest.json"))?;
            if old == incoming {
                return Ok(report);
            }
            return Err("session already exists with different evidence or metadata; import into a new database".into());
        }
        self.store
            .import_session_bundle_directory(bundle_path(&staged))?;
        Ok(report)
    }
    pub fn extract(&self, id: SessionId, out: &Path) -> Result<()> {
        let capture = self.load(id)?;
        let mut stage = tempfile::NamedTempFile::new_in(parent(out)?)?;
        stage.write_all(&capture.bytes)?;
        stage.as_file().sync_all()?;
        stage.persist_noclobber(out)?;
        Ok(())
    }
    pub fn view(&self, id: SessionId, out: &Path) -> Result<()> {
        let html = render(&self.load(id)?)?;
        let mut stage = tempfile::NamedTempFile::new_in(parent(out)?)?;
        stage.write_all(html.as_bytes())?;
        stage.as_file().sync_all()?;
        stage.persist_noclobber(out)?;
        Ok(())
    }
    pub fn refresh_view(&self, id: SessionId, out: &Path) -> Result<()> {
        let marker = format!("<!-- bt-record:{id} -->");
        if out.exists() && !fs::read_to_string(out)?.starts_with(&marker) {
            return Err(
                "live view destination is not this recorder's view; choose a new path".into(),
            );
        }
        let html = format!(
            "{marker}\n{}",
            render(&self.load(id)?)?.replacen(
                "<head>",
                "<head><meta http-equiv=\"refresh\" content=\"3\">",
                1
            )
        );
        let parent = out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut stage = tempfile::NamedTempFile::new_in(parent)?;
        stage.write_all(html.as_bytes())?;
        stage.as_file().sync_all()?;
        stage.persist(out)?;
        Ok(())
    }
}
