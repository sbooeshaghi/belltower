//! Private on-disk representation of verified files, shared by session and task sync.
use crate::export::{hash_bytes, validate_bundle_relative_path};
use bt_core::{BelltowerError, PortableHash, Result, SessionId};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const DATABASE: &str = "content.sqlite";
const APPLICATION_ID: i32 = i32::from_be_bytes(*b"BTSY");
const VERSION: i32 = 1;

pub enum RemoteSnapshotScope {
    Session(SessionId),
    Task,
}

impl RemoteSnapshotScope {
    fn namespace(&self) -> String {
        match self {
            Self::Session(id) => id.to_string(),
            Self::Task => "task".to_owned(),
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct RemoteStorageReport {
    pub new_snapshot: bool,
    pub new_objects: u64,
    pub new_bytes: u64,
}

pub struct RemoteContent {
    db: Connection,
    pub(super) root: PathBuf,
}

fn storage(e: rusqlite::Error) -> BelltowerError {
    BelltowerError::Storage(e.to_string())
}

impl RemoteContent {
    pub fn open(remote: &Path) -> Result<Self> {
        fs::create_dir_all(remote)?;
        let mut db = Connection::open(remote.join(DATABASE)).map_err(storage)?;
        db.busy_timeout(Duration::from_secs(10)).map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if header(&tx)? == (0, 0)
            && !tx
                .prepare("SELECT 1 FROM sqlite_schema LIMIT 1")
                .map_err(storage)?
                .exists([])
                .map_err(storage)?
        {
            tx.execute_batch(
                "CREATE TABLE objects (
                id INTEGER PRIMARY KEY, hash BLOB NOT NULL UNIQUE, bytes BLOB,
                legacy_path TEXT, start INTEGER, size INTEGER,
                CHECK ((bytes IS NOT NULL AND legacy_path IS NULL)
                    OR (bytes IS NULL AND legacy_path IS NOT NULL AND start >= 0 AND size >= 0))
             );
             CREATE TABLE files (
                hash TEXT PRIMARY KEY, parts BLOB NOT NULL
             ) WITHOUT ROWID;
             CREATE TABLE snapshots (
                scope TEXT NOT NULL, hash TEXT NOT NULL, manifest TEXT NOT NULL,
                PRIMARY KEY (scope, hash)
             ) WITHOUT ROWID;",
            )
            .map_err(storage)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(storage)?;
            tx.pragma_update(None, "user_version", VERSION)
                .map_err(storage)?;
        }
        require_format(&tx)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            root: remote.canonicalize()?,
        })
    }

    pub fn read_only(remote: &Path) -> Result<Self> {
        let db =
            Connection::open_with_flags(remote.join(DATABASE), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(storage)?;
        require_format(&db)?;
        Ok(Self {
            db,
            root: remote.canonicalize()?,
        })
    }

    /// Publish the original manifest and its verified inventory in one transaction.
    /// The caller owns the format, the snapshot hash and interpretation of the manifest.
    pub fn publish<'a>(
        &mut self,
        kind: RemoteSnapshotScope,
        snapshot: &PortableHash,
        dir: &Path,
        manifest: &[u8],
        files: impl IntoIterator<Item = (&'a str, &'a PortableHash)>,
    ) -> Result<RemoteStorageReport> {
        self.publish_files(kind, snapshot, dir, manifest, files, false)
    }

    pub(super) fn publish_files<'a>(
        &mut self,
        kind: RemoteSnapshotScope,
        snapshot: &PortableHash,
        dir: &Path,
        manifest: &[u8],
        files: impl IntoIterator<Item = (&'a str, &'a PortableHash)>,
        legacy: bool,
    ) -> Result<RemoteStorageReport> {
        let backing =
            if legacy {
                Some(dir.strip_prefix(&self.root).map_err(|_| {
                    BelltowerError::Storage("legacy snapshot outside remote".into())
                })?)
            } else {
                None
            };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let scope = kind.namespace();
        let manifest_hash = hash_bytes(manifest);
        let mut report = RemoteStorageReport::default();
        let prior = manifest_ref(&tx, &scope, snapshot)?;
        if let Some(prior) = prior {
            if prior != manifest_hash {
                return Err(BelltowerError::InvalidState(format!(
                    "snapshot {snapshot} already has different manifest bytes"
                )));
            }
            return Ok(report);
        }
        let mut exists = tx
            .prepare_cached("SELECT 1 FROM files WHERE hash=?")
            .map_err(storage)?;
        if !exists.exists([manifest_hash.as_str()]).map_err(storage)? {
            store_file(
                &tx,
                "manifest.json",
                &manifest_hash,
                manifest,
                backing,
                &mut report,
            )?;
        }
        for (name, hash) in files {
            validate_bundle_relative_path(name)?;
            if exists.exists([hash.as_str()]).map_err(storage)? {
                continue;
            }
            let bytes = fs::read(dir.join(name))?;
            if hash_bytes(&bytes) != *hash {
                return Err(BelltowerError::InvalidState(format!(
                    "source changed during push: {name}"
                )));
            }
            store_file(&tx, name, hash, &bytes, backing, &mut report)?;
        }
        drop(exists);
        tx.execute(
            "INSERT INTO snapshots VALUES (?, ?, ?)",
            params![scope, snapshot.as_str(), manifest_hash.as_str()],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        report.new_snapshot = true;
        Ok(report)
    }

    pub(super) fn session_manifest_hash(
        &self,
        id: SessionId,
        hash: &PortableHash,
    ) -> Result<Option<PortableHash>> {
        manifest_ref(&self.db, &id.to_string(), hash)
    }

    pub fn manifest(&self, kind: RemoteSnapshotScope, snapshot: &PortableHash) -> Result<Vec<u8>> {
        let hash = manifest_ref(&self.db, &kind.namespace(), snapshot)?
            .ok_or_else(|| BelltowerError::NotFound(format!("remote snapshot {snapshot}")))?;
        let mut bytes = Vec::new();
        self.copy_file(&hash, &mut bytes)?;
        Ok(bytes)
    }

    /// Reassemble the exact bytes, checking the full file hash before returning success.
    pub fn copy_file(
        &self,
        hash: &PortableHash,
        output: &mut (impl Write + ?Sized),
    ) -> Result<u64> {
        let parts: Vec<u8> = self
            .db
            .query_row(
                "SELECT parts FROM files WHERE hash=?",
                [hash.as_str()],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let ids: Vec<i64> = serde_json::from_slice(&parts)?;
        let mut get = self
            .db
            .prepare_cached("SELECT bytes, legacy_path, start, size FROM objects WHERE id=?")
            .map_err(storage)?;
        let mut digest = Sha256::new();
        let mut len = 0;
        for id in ids {
            let mut rows = get.query([id]).map_err(storage)?;
            let row = rows.next().map_err(storage)?.ok_or_else(|| {
                BelltowerError::Storage(format!("remote content object {id} missing"))
            })?;
            let bytes = match row.get::<_, Option<Vec<u8>>>(0).map_err(storage)? {
                Some(bytes) => bytes,
                None => {
                    let path: String = row.get(1).map_err(storage)?;
                    let start: u64 = row.get(2).map_err(storage)?;
                    let size: u64 = row.get(3).map_err(storage)?;
                    let path = self.root.join(path).canonicalize()?;
                    if !path.starts_with(self.root.join("sessions")) {
                        return Err(BelltowerError::Storage(
                            "legacy content outside remote sessions".into(),
                        ));
                    }
                    let mut file = fs::File::open(path)?;
                    file.seek(SeekFrom::Start(start))?;
                    let mut bytes = Vec::new();
                    if file.take(size).read_to_end(&mut bytes)? as u64 != size {
                        return Err(BelltowerError::Storage("truncated legacy content".into()));
                    }
                    bytes
                }
            };
            output.write_all(&bytes)?;
            digest.update(&bytes);
            len += bytes.len() as u64;
        }
        if format!("{:x}", digest.finalize()) != hash.sha256_hex() {
            return Err(BelltowerError::Storage(format!(
                "remote content hash mismatch for {hash}"
            )));
        }
        Ok(len)
    }
}

fn header(db: &Connection) -> Result<(i32, i32)> {
    db.query_row(
        "SELECT application_id, user_version FROM pragma_application_id, pragma_user_version",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .map_err(storage)
}

fn require_format(db: &Connection) -> Result<()> {
    if header(db)? != (APPLICATION_ID, VERSION) {
        return Err(BelltowerError::Storage(
            "unrecognized remote content database".into(),
        ));
    }
    Ok(())
}

fn manifest_ref(db: &Connection, scope: &str, hash: &PortableHash) -> Result<Option<PortableHash>> {
    let value: Option<String> = db
        .query_row(
            "SELECT manifest FROM snapshots WHERE scope=? AND hash=?",
            params![scope, hash.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    value
        .map(PortableHash::new)
        .transpose()
        .map_err(|e| BelltowerError::Storage(e.to_string()))
}

fn store_file(
    db: &Connection,
    name: &str,
    hash: &PortableHash,
    bytes: &[u8],
    backing: Option<&Path>,
    report: &mut RemoteStorageReport,
) -> Result<()> {
    let mut find = db
        .prepare_cached("SELECT id FROM objects WHERE hash=?")
        .map_err(storage)?;
    let mut insert = db
        .prepare_cached("INSERT INTO objects(hash,bytes,legacy_path,start,size) VALUES (?,?,?,?,?)")
        .map_err(storage)?;
    let backing_path = backing.map(|dir| dir.join(name));
    let source = backing_path
        .as_deref()
        .map(|p| {
            p.to_str()
                .map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
                .ok_or_else(|| BelltowerError::Storage("non-UTF-8 legacy path".into()))
        })
        .transpose()?;
    let source = source.as_deref();
    let mut offset = 0_u64;
    let mut parts = Vec::new();
    let records = name.ends_with(".jsonl") || name.ends_with(".json");
    for part in bytes.split_inclusive(|b| records && *b == b'\n') {
        let key = Sha256::digest(part);
        let id = find
            .query_row([&key[..]], |r| r.get::<_, i64>(0))
            .optional()
            .map_err(storage)?;
        parts.push(match id {
            Some(id) => id,
            None => {
                let data = if source.is_some() { None } else { Some(part) };
                insert
                    .execute(params![
                        &key[..],
                        data,
                        source,
                        source.map(|_| offset),
                        source.map(|_| part.len() as u64)
                    ])
                    .map_err(storage)?;
                if data.is_some() {
                    report.new_objects += 1;
                    report.new_bytes += part.len() as u64;
                }
                db.last_insert_rowid()
            }
        });
        offset += part.len() as u64;
    }
    db.execute(
        "INSERT INTO files VALUES (?,?)",
        params![hash.as_str(), serde_json::to_vec(&parts)?],
    )
    .map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_first_pushes_publish_once() {
        let root = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(2);
        let push = || {
            barrier.wait();
            let mut content = RemoteContent::open(root.path()).unwrap();
            content
                .publish(
                    RemoteSnapshotScope::Task,
                    &hash_bytes(b"task"),
                    root.path(),
                    b"header",
                    [],
                )
                .unwrap()
        };
        std::thread::scope(|s| {
            let first = s.spawn(push);
            let second = push();
            let first = first.join().unwrap();
            assert_ne!(first.new_snapshot, second.new_snapshot);
            assert_eq!(first.new_objects + second.new_objects, 1);
        });
    }

    #[test]
    fn unknown_database_is_left_intact() {
        let remote = tempfile::tempdir().unwrap();
        let path = remote.path().join(DATABASE);
        let foreign = Connection::open(path).unwrap();
        foreign
            .execute("CREATE TABLE other (name TEXT)", [])
            .unwrap();
        assert!(RemoteContent::open(remote.path()).is_err());
        assert!(RemoteContent::read_only(remote.path()).is_err());
        assert_eq!(
            foreign
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn failed_publication_rolls_back_new_content_and_its_receipt() {
        let remote = tempfile::tempdir().unwrap();
        let input = tempfile::tempdir().unwrap();
        let header = b"first line\r\nlast line";
        let hash = hash_bytes(header);
        let mut store = RemoteContent::open(remote.path()).unwrap();
        fs::write(input.path().join("first.bin"), b"first").unwrap();
        let first = hash_bytes(b"first");
        // A novel hash forces the missing source to be read after the first insert.
        let missing = hash_bytes(b"missing");
        let result = store.publish(
            RemoteSnapshotScope::Task,
            &hash,
            input.path(),
            header,
            [("first.bin", &first), ("missing.bin", &missing)],
        );
        assert!(result.is_err());
        for table in ["objects", "files", "snapshots"] {
            assert_eq!(
                store
                    .db
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                        .get::<_, u64>(0))
                    .unwrap(),
                0
            );
        }
        let report = store
            .publish(
                RemoteSnapshotScope::Task,
                &hash,
                input.path(),
                header,
                [("first.bin", &first)],
            )
            .unwrap();
        assert!(report.new_snapshot);
        assert_eq!(
            store.manifest(RemoteSnapshotScope::Task, &hash).unwrap(),
            header
        );
        assert!(
            store
                .publish(
                    RemoteSnapshotScope::Task,
                    &hash,
                    input.path(),
                    b"other",
                    [("first.bin", &first)]
                )
                .is_err()
        );
    }
}
