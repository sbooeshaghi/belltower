//! A bounded ZIP envelope around canonical bt-session bundles and a reader projection.
use crate::{
    FileDigest, Recorder, Result, TaskDocument, Verification, contract::evidence_path, digest,
    package,
};
use bt_core::{PortableHash, SessionId};
use bt_session::{
    PortableSessionBundleExporter, PortableSessionBundleImporter, RemoteContent,
    RemoteSnapshotScope, RemoteStorageReport,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_JSON: u64 = 64 * 1024 * 1024;
// Each unique provider chunk is a separate, hashed entry in a native task.
const MAX_FILES: usize = u16::MAX as usize;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
pub enum ArchiveFormat {
    #[serde(rename = "belltower.trace")]
    BelltowerTrace,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchiveManifest {
    pub format: ArchiveFormat,
    #[schemars(range(min = 1, max = 1))]
    pub version: u32,
    pub snapshot_hash: String,
    pub files: BTreeMap<String, FileDigest>,
}
impl ArchiveManifest {
    fn hash(&self) -> Result<String> {
        Ok(digest(&serde_json::to_vec(&(
            &self.format,
            self.version,
            &self.files,
        ))?))
    }
}
pub fn archive_schema() -> schemars::Schema {
    schemars::schema_for!(ArchiveManifest)
}
fn safe_name(name: &str) -> bool {
    name.is_ascii() && portable_relative_name(name)
}
pub(crate) fn portable_relative_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 512
        && !name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.bytes().any(|b| b < 32 || b == 127)
        && name.split('/').count() <= 12
        && name.split('/').all(|p| {
            let stem = p.split('.').next().unwrap_or("").to_ascii_uppercase();
            !p.is_empty()
                && p != "."
                && p != ".."
                && !p.ends_with(['.', ' '])
                && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        })
}
fn check_size(name: &str, size: u64, total: &mut u64) -> Result<()> {
    // A JSONL journal contains many independent records; its budget is per file.
    let limit = if name.ends_with(".json") {
        MAX_JSON
    } else {
        MAX_FILE
    };
    if size > limit {
        return Err(format!("trace entry {name} is {size} bytes; limit is {limit}").into());
    }
    let expanded = total.checked_add(size).ok_or("archive size overflow")?;
    if expanded > MAX_TOTAL {
        return Err(format!("expanded trace exceeds {MAX_TOTAL} bytes at {name}").into());
    }
    *total = expanded;
    Ok(())
}
fn unpack(path: &Path, out: &Path) -> Result<BTreeMap<String, FileDigest>> {
    use sha2::{Digest, Sha256};
    let mut files = BTreeMap::new();
    let mut buffer = [0; 32 * 1024];
    read_archive(path, |name, data| {
        let destination = out.join(name);
        fs::create_dir_all(destination.parent().ok_or("missing entry parent")?)?;
        let mut file = File::create_new(destination)?;
        let mut hash = Sha256::new();
        let mut bytes = 0;
        loop {
            let n = match data.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            file.write_all(&buffer[..n])?;
            hash.update(&buffer[..n]);
            bytes += n as u64;
        }
        files.insert(
            name.to_owned(),
            FileDigest {
                bytes,
                hash: format!("sha256:{:x}", hash.finalize()),
            },
        );
        Ok(bytes)
    })?;
    Ok(files)
}

fn read_archive(
    path: &Path,
    mut consume: impl FnMut(&str, &mut dyn Read) -> Result<u64>,
) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_TOTAL {
        return Err("expected a regular trace archive within size limits".into());
    }
    let mut archive = ZipArchive::new(std::io::BufReader::new(File::open(path)?))?;
    if archive.len() > MAX_FILES {
        return Err("too many archive files".into());
    }
    archive.validate_header_consistency()?;
    let mut seen = BTreeSet::new();
    let mut total = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = std::str::from_utf8(entry.name_raw())?.to_owned();
        if !safe_name(&name)
            || !seen.insert(name.to_ascii_lowercase())
            || !entry.is_file()
            || entry.encrypted()
            || entry
                .unix_mode()
                .is_some_and(|m| m & 0o170000 != 0 && m & 0o170000 != 0o100000)
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err("unsafe, duplicate or unsupported archive entry".into());
        }
        let size = entry.size();
        check_size(&name, size, &mut total)?;
        let copied = consume(&name, &mut (&mut entry).take(size + 1))?;
        if copied != size {
            return Err("archive entry size mismatch".into());
        }
    }
    Ok(())
}
struct Prepared {
    probe: Recorder,
    _temporary: tempfile::TempDir,
    incoming: std::path::PathBuf,
    document: TaskDocument,
    report: Verification,
}
fn prepare(
    path: &Path,
    observe: impl FnMut(&bt_session::PortableEventEnvelope),
) -> Result<Prepared> {
    let temporary = tempfile::tempdir()?;
    let incoming = temporary.path().join("incoming");
    fs::create_dir(&incoming)?;
    let mut actual = unpack(path, &incoming)?;
    let manifest: ArchiveManifest =
        serde_json::from_slice(&fs::read(incoming.join("manifest.json"))?)?;
    if manifest.version != 1 || manifest.snapshot_hash != manifest.hash()? {
        return Err("unsupported archive version or snapshot mismatch".into());
    }
    actual.remove("manifest.json");
    if actual != manifest.files {
        return Err("archive contents changed or inventory is incomplete".into());
    }
    let document: TaskDocument = serde_json::from_slice(&fs::read(incoming.join("task.json"))?)?;
    if !matches!(document.version, 1..=3)
        || !matches!(document.adapter_version, 1 | 2)
        || document.task.version != 1
        || document.task.members.is_empty()
        || document.task.members.len() > crate::lineage::MAX_MEMBERS
    {
        return Err("unsupported or oversized task document".into());
    }
    let mut probe = Recorder::open(&temporary.path().join("probe.sqlite"))?;
    let mut event_count = 0;
    let mut raw_contents = 0;
    let mut ids = BTreeSet::new();
    for member in &document.task.members {
        if !ids.insert(member.session_id) {
            return Err("duplicate task member".into());
        }
        let bundle = evidence_path(member.session_id);
        let report = probe
            .store
            .import_session_bundle_directory(incoming.join(&bundle))?;
        if report.session_id != member.session_id {
            return Err("evidence session identity mismatch".into());
        }
        event_count += report.event_count;
        raw_contents += report.raw_chunk_content_count;
        bt_session::export_session_bundle_files(
            &probe.store,
            member.session_id,
            &Default::default(),
            &mut |name, bytes| {
                let path = format!("{bundle}/{name}");
                if !actual.remove(&path).is_some_and(|entry| {
                    entry.bytes == bytes.len() as u64 && entry.hash == digest(bytes)
                }) {
                    return Err(bt_core::BelltowerError::Protocol(format!(
                        "noncanonical bundle entry {path}"
                    )));
                }
                Ok(())
            },
        )?;
    }
    let derived = if probe.source(document.task.root)?.is_some() {
        probe.task_document(document.task.root)?
    } else {
        crate::native::document(&incoming, document.task.root, observe)?
    };
    if derived != document {
        return Err("task document differs from captured source evidence".into());
    }
    let task_bytes = serde_json::to_vec_pretty(&derived)?;
    if actual
        .remove("task.json")
        .is_none_or(|entry| entry.hash != digest(&task_bytes))
        || !actual.is_empty()
    {
        return Err("archive contains noncanonical or unreferenced content".into());
    }
    let report = Verification {
        session_id: document.task.root,
        bundle_hash: digest(&serde_json::to_vec(&document)?),
        snapshot_hash: Some(manifest.snapshot_hash),
        event_count,
        raw_contents,
    };
    Ok(Prepared {
        probe,
        _temporary: temporary,
        incoming,
        document,
        report,
    })
}
/// Verify integrity and recompute the projection from raw evidence before returning it.
/// No destination database, source file or network access is required.
pub fn ingest(path: &Path) -> Result<TaskDocument> {
    Ok(prepare(path, |_| {})?.document)
}
/// Inspect a stored session or open a verified archive without touching the operator's database.
pub fn inspect(
    db: &Path,
    target: &Path,
    children: bool,
    kind: Option<&str>,
    search: Option<&str>,
) -> Result<impl Serialize> {
    #[derive(Serialize)]
    #[serde(untagged)]
    enum Inspection {
        Native {
            #[serde(skip_serializing_if = "Option::is_none")]
            verification: Option<Verification>,
            sessions: Vec<crate::native::SessionReview>,
        },
        Timeline(crate::Timeline),
        Graph(crate::Task),
    }

    let prepared;
    let local;
    let (recorder, session, verification) =
        match target.to_str().and_then(|id| id.parse::<SessionId>().ok()) {
            Some(id) => {
                local = Recorder::open(db)?;
                (&local, id, None)
            }
            None => {
                prepared = prepare(target, |_| {})?;
                (
                    &prepared.probe,
                    prepared.report.session_id,
                    Some(prepared.report),
                )
            }
        };
    let search = search.map(str::to_lowercase);
    if recorder.source(session)?.is_none() {
        let sessions = crate::native::inspect(
            &recorder.store,
            session,
            children || verification.is_some(),
            kind,
            search.as_deref(),
        )?;
        return Ok(Inspection::Native {
            verification,
            sessions,
        });
    }
    if children {
        if kind.is_some() || search.is_some() {
            return Err(
                "Attached task graphs cannot be filtered. Inspect a member without --children."
                    .into(),
            );
        }
        return Ok(Inspection::Graph(recorder.task(session)?));
    }
    let mut timeline = crate::timeline(&recorder.load(session)?);
    timeline.entries.retain(|e| {
        kind.is_none_or(|k| e.kind == k)
            && search.as_ref().is_none_or(|q| {
                format!("{} {} {:?}", e.title, e.text, e.call_id)
                    .to_lowercase()
                    .contains(q)
            })
    });
    Ok(Inspection::Timeline(timeline))
}

pub(crate) fn verify_archive(path: &Path) -> Result<Verification> {
    Ok(prepare(path, |_| {})?.report)
}
/// Native task accounting is reproduced exclusively from this verified archive.
#[derive(Debug, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ArchiveUsage {
    Native(bt_core::TaskUsage),
    Observational { root_session_id: SessionId },
}

impl Prepared {
    fn usage(&self) -> Result<ArchiveUsage> {
        let root = self.document.task.root;
        if self.probe.source(root)?.is_some() {
            Ok(ArchiveUsage::Observational {
                root_session_id: root,
            })
        } else {
            Ok(ArchiveUsage::Native(self.probe.store.task_usage(root)?))
        }
    }
}

pub fn archive_usage(path: &Path) -> Result<(Verification, ArchiveUsage)> {
    let prepared = prepare(path, |_| {})?;
    let usage = prepared.usage()?;
    Ok((prepared.report, usage))
}
pub(crate) struct ReviewArchive {
    pub usage: ArchiveUsage,
    pub document: TaskDocument,
    pub report: Verification,
    pub sources: BTreeMap<SessionId, Vec<u8>>,
    pub images: BTreeMap<PortableHash, bt_core::ImageInput>,
    pub reports: BTreeMap<bt_core::EventId, crate::native::ReportLabel>,
}
/// The viewer reads from the validator's private native store, never source paths.
pub(crate) fn review_archive(
    path: &Path,
    mut observe: impl FnMut(&bt_session::PortableEventEnvelope),
) -> Result<ReviewArchive> {
    let mut references = BTreeMap::new();
    let prepared = prepare(path, |event| {
        for image in event.payload.images() {
            references
                .entry((event.session_id, image.hash.clone()))
                .or_insert_with(|| image.clone());
        }
        observe(event);
    })?;
    let usage = prepared.usage()?;
    let probe = &prepared.probe;
    let mut reports = BTreeMap::new();
    for member in &prepared.document.task.members {
        reports.extend(crate::native::report_labels(
            &probe.store,
            member.session_id,
        )?);
    }
    let sources = prepared
        .document
        .task
        .members
        .iter()
        .map(|member| {
            let id = member.session_id;
            let bytes = if probe.source(id)?.is_some() {
                probe.load(id)?.bytes
            } else {
                fs::read(
                    prepared
                        .incoming
                        .join(evidence_path(id))
                        .join("events.jsonl"),
                )?
            };
            Ok((id, bytes))
        })
        .collect::<Result<_>>()?;
    let mut images = BTreeMap::new();
    for ((session, hash), mut image) in references {
        let bytes = probe
            .store
            .load_image_bytes(session, &hash)?
            .ok_or("missing session image bytes")?;
        image.hydrate(&bytes)?;
        images.insert(hash, image);
    }
    Ok(ReviewArchive {
        usage,
        document: prepared.document,
        report: prepared.report,
        sources,
        images,
        reports,
    })
}
impl Recorder {
    /// Freeze the captured task as one file. Never reads the original workspace.
    pub fn pack(&self, root: SessionId, out: &Path) -> Result<Verification> {
        if self.source(root)?.is_none() {
            return pack_native_task(root, out, |directory| {
                self.store.freeze_task_evidence(root, directory)
            });
        }
        let stage = tempfile::tempdir_in(package::parent(out)?)?;
        let document = self.task_document(root)?;
        for member in &document.task.members {
            self.store.export_session_bundle_directory(
                member.session_id,
                stage.path().join(evidence_path(member.session_id)),
            )?;
        }
        write_archive(stage.path(), document, out, |path, _| verify_archive(path))
    }

    /// Capture only the named files under the operator's chosen directory.
    pub fn pack_with_workspace_files(
        &self,
        root: SessionId,
        out: &Path,
        source: &Path,
        files: &[std::path::PathBuf],
    ) -> Result<Verification> {
        if files.is_empty() {
            return self.pack(root, out);
        }
        if self.source(root)?.is_some() {
            return Err("including workspace files requires a native Belltower task".into());
        }
        let options = crate::checkout::capture_workspace_files(source, files, MAX_FILE, MAX_TOTAL)?;
        pack_native_task(root, out, |directory| {
            self.store
                .freeze_task_evidence_with_artifacts(root, directory, &options)
        })
    }
}

/// Fork just the validated, privately unpacked task. Neither the sender's database nor the
/// sender's project directory is opened when placing the checkout.
pub fn fork_archive(
    archive: &Path,
    workspace: &Path,
    event: Option<&PortableHash>,
    restore_files: bool,
) -> Result<crate::ForkReport> {
    let prepared = prepare(archive, |_| {})?;
    let root = prepared.document.task.root;
    if prepared.probe.source(root)?.is_some() {
        return Err("forking requires a native Belltower task".into());
    }
    crate::checkout::fork(
        &prepared.incoming,
        &prepared.document.task,
        workspace,
        event,
        restore_files,
    )
}

/// Package a private staging directory populated by freeze_task_evidence.
pub fn pack_native_evidence(stage: &Path, root: SessionId, out: &Path) -> Result<Verification> {
    write_archive(
        stage,
        crate::native::document(stage, root, |_| {})?,
        out,
        |path, _| verify_archive(path),
    )
}

/// Freeze native store evidence into a new private directory and publish the checked ZIP.
/// The callback writes the task with SqliteSessionStore::freeze_task_evidence.
pub fn pack_native_task(
    root: SessionId,
    out: &Path,
    freeze: impl FnOnce(&Path) -> bt_core::Result<()>,
) -> Result<Verification> {
    let stage = tempfile::tempdir_in(package::parent(out)?)?;
    freeze(&stage.path().join("evidence"))?;
    let document = crate::native::document(stage.path(), root, |_| {})?;
    let mut event_count = 0;
    let mut raw_contents = 0;
    for member in &document.task.members {
        let bundle = stage.path().join(evidence_path(member.session_id));
        let report = bt_session::validate_session_bundle_directory(bundle)?;
        event_count += report.event_count;
        raw_contents += report.raw_chunk_content_count;
    }
    let bundle_hash = digest(&serde_json::to_vec(&document)?);
    write_archive(stage.path(), document, out, |path, manifest| {
        verify_written_zip(path, manifest)?;
        Ok(Verification {
            session_id: root,
            bundle_hash,
            snapshot_hash: Some(manifest.snapshot_hash.clone()),
            event_count,
            raw_contents,
        })
    })
}

/// Check every decompressed entry against the inventory of the frozen source.
fn verify_written_zip(path: &Path, manifest: &ArchiveManifest) -> Result<()> {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec_pretty(manifest)?;
    let outer = FileDigest {
        bytes: bytes.len() as u64,
        hash: digest(&bytes),
    };
    let mut entries = 0;
    read_archive(path, |name, data| {
        let expected = if name == "manifest.json" {
            &outer
        } else {
            manifest.files.get(name).ok_or("unexpected archive entry")?
        };
        let mut hash = Sha256::new();
        let size = std::io::copy(data, &mut hash)?;
        if size != expected.bytes || format!("sha256:{:x}", hash.finalize()) != expected.hash {
            return Err("written archive differs from frozen evidence".into());
        }
        entries += 1;
        Ok(size)
    })?;
    if entries != manifest.files.len() + 1 {
        return Err("written archive is missing frozen evidence".into());
    }
    Ok(())
}

fn write_archive(
    stage: &Path,
    document: TaskDocument,
    out: &Path,
    verify: impl FnOnce(&Path, &ArchiveManifest) -> Result<Verification>,
) -> Result<Verification> {
    fs::write(
        stage.join("task.json"),
        serde_json::to_vec_pretty(&document)?,
    )?;
    let mut files = BTreeMap::new();
    package::inventory(stage, stage, &mut files)?;
    let mut manifest = ArchiveManifest {
        format: ArchiveFormat::BelltowerTrace,
        version: 1,
        snapshot_hash: String::new(),
        files,
    };
    manifest.snapshot_hash = manifest.hash()?;
    let header = serde_json::to_vec_pretty(&manifest)?;
    write_zip(
        out,
        &manifest,
        &header,
        |name, _, dst| Ok(std::io::copy(&mut File::open(stage.join(name))?, dst)?),
        verify,
    )
}

fn write_zip(
    out: &Path,
    manifest: &ArchiveManifest,
    header: &[u8],
    mut copy: impl FnMut(&str, &FileDigest, &mut dyn Write) -> Result<u64>,
    verify: impl FnOnce(&Path, &ArchiveManifest) -> Result<Verification>,
) -> Result<Verification> {
    if out.try_exists()? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("output already exists: {}", out.display()),
        )
        .into());
    }
    let parent = package::parent(out)?;
    let mut archive_file = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = ZipWriter::new(archive_file.as_file_mut());
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(zip::DateTime::default())
            .unix_permissions(0o644);
        let mut total = 0;
        if manifest.files.len() + 1 > MAX_FILES {
            return Err("too many archive files".into());
        }
        check_size("manifest.json", header.len() as u64, &mut total)?;
        writer.start_file("manifest.json", options)?;
        writer.write_all(header)?;
        for (name, entry) in &manifest.files {
            if !safe_name(name) || name == "manifest.json" {
                return Err("unsupported bundle path".into());
            }
            check_size(name, entry.bytes, &mut total)?;
            writer.start_file(name, options)?;
            if copy(name, entry, &mut writer)? != entry.bytes {
                return Err("entry size differs from frozen inventory".into());
            }
        }
        writer.finish()?;
    }
    archive_file.flush()?;
    archive_file.as_file().sync_all()?;
    let report = verify(archive_file.path(), manifest)?;
    archive_file.persist_noclobber(out)?;
    package::sync_directory(parent)?;
    Ok(report)
}
/// Store all members of one verified portable archive under its existing snapshot hash.
pub fn push_archive(path: &Path, remote: &Path) -> Result<(PortableHash, RemoteStorageReport)> {
    let verified = prepare(path, |_| {})?;
    let header = fs::read(verified.incoming.join("manifest.json"))?;
    let manifest: ArchiveManifest = serde_json::from_slice(&header)?;
    let snapshot = PortableHash::new(manifest.snapshot_hash)?;
    let files = manifest
        .files
        .into_iter()
        .map(|(name, f)| Ok((name, PortableHash::new(f.hash)?)))
        .collect::<Result<Vec<_>>>()?;
    let mut store = RemoteContent::open(remote)?;
    let report = store.publish(
        RemoteSnapshotScope::Task,
        &snapshot,
        &verified.incoming,
        &header,
        files.iter().map(|(n, h)| (n.as_str(), h)),
    )?;
    Ok((snapshot, report))
}

/// Publish a verified, deterministic ZIP from just the named remote snapshot.
pub fn pull_archive(remote: &Path, snapshot: &PortableHash, out: &Path) -> Result<Verification> {
    let store = RemoteContent::read_only(remote)?;
    let header = store.manifest(RemoteSnapshotScope::Task, snapshot)?;
    let manifest: ArchiveManifest = serde_json::from_slice(&header)?;
    if manifest.version != 1
        || manifest.snapshot_hash != snapshot.as_str()
        || manifest.hash()? != snapshot.as_str()
    {
        return Err("remote manifest differs from requested archive snapshot".into());
    }
    write_zip(
        out,
        &manifest,
        &header,
        |_, entry, dst| Ok(store.copy_file(&PortableHash::new(&entry.hash)?, dst)?),
        |path, _| verify_archive(path),
    )
}
impl Recorder {
    pub(crate) fn import_archive(&mut self, path: &Path) -> Result<Verification> {
        let prepared = prepare(path, |_| {})?;
        // Preflight all members before modifying the destination. Each native
        // import is atomic; after interruption retry the same immutable archive.
        let existing = tempfile::tempdir()?;
        let mut missing = Vec::new();
        for member in &prepared.document.task.members {
            if self.store.load_session(member.session_id)?.is_some() {
                let bundle = existing.path().join(member.session_id.to_string());
                self.store
                    .export_session_bundle_directory(member.session_id, &bundle)?;
                if fs::read(bundle.join("manifest.json"))?
                    != fs::read(
                        prepared
                            .incoming
                            .join(evidence_path(member.session_id))
                            .join("manifest.json"),
                    )?
                {
                    return Err("task conflicts with existing evidence; no members imported".into());
                }
            } else {
                missing.push(member.session_id);
            }
        }
        for id in missing {
            self.store
                .import_session_bundle_directory(prepared.incoming.join(evidence_path(id)))?;
        }
        Ok(prepared.report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_budgets_are_bounded() {
        for name in [
            "/escape",
            "../escape",
            "a/../b",
            "a//b",
            "a\\b",
            "a:b",
            "./a",
            "a/",
            "a.\u{20}",
            "a\0b",
            "CON.txt",
            "a/lpt1",
        ] {
            assert!(!safe_name(name), "{name:?}");
        }
        assert!(safe_name("evidence/session/raw/abc.bin"));
        assert!(check_size("task.json", MAX_JSON + 1, &mut 0).is_err());
        assert!(check_size("evidence/session/events.jsonl", MAX_JSON + 1, &mut 0).is_ok());
        assert!(check_size("evidence/session/events.jsonl", MAX_FILE + 1, &mut 0).is_err());
        assert!(check_size("raw.bin", MAX_FILE + 1, &mut 0).is_err());
        let mut total = MAX_TOTAL;
        assert!(check_size("evidence/session/events.jsonl", 1, &mut total).is_err());
    }
    #[test]
    fn publication_checks_the_finished_zip_against_the_frozen_inventory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("written.zip");
        let manifest = ArchiveManifest {
            format: ArchiveFormat::BelltowerTrace,
            version: 1,
            snapshot_hash: "test receipt".into(),
            files: BTreeMap::from([(
                "raw.bin".into(),
                FileDigest {
                    bytes: 3,
                    hash: digest(b"raw"),
                },
            )]),
        };
        let header = serde_json::to_vec_pretty(&manifest).unwrap();
        for (entries, valid) in [
            (
                vec![("manifest.json", header.as_slice()), ("raw.bin", b"raw")],
                true,
            ),
            (
                vec![("manifest.json", header.as_slice()), ("raw.bin", b"bad")],
                false,
            ),
            (vec![("manifest.json", header.as_slice())], false),
            (vec![("raw.bin", b"raw".as_slice())], false),
            (
                vec![("manifest.json", header.as_slice()), ("extra", b"raw")],
                false,
            ),
            (
                vec![("manifest.json", b"{}".as_slice()), ("raw.bin", b"raw")],
                false,
            ),
        ] {
            let mut writer = ZipWriter::new(File::create(&path).unwrap());
            for (name, bytes) in entries {
                writer
                    .start_file(name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
            assert_eq!(verify_written_zip(&path, &manifest).is_ok(), valid);
        }
    }
    #[test]
    fn excessive_zip_entry_count_is_rejected_before_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.zip");
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for n in 0..=MAX_FILES {
            writer
                .start_file(format!("{n}"), SimpleFileOptions::default())
                .unwrap();
        }
        writer.finish().unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        assert!(
            unpack(&path, &out)
                .unwrap_err()
                .to_string()
                .contains("too many")
        );
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
    }
}
