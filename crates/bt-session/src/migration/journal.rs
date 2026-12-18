//! Choose the journal on the filesystem holding SQLite's main file.
use rusqlite::{Connection, Error, ErrorCode, Result, ffi};

pub(super) fn on_nfs(db: &Connection) -> Result<bool> {
    let path = db
        .path()
        .ok_or_else(|| failure("cannot identify the session database path"))?;
    if path.is_empty() {
        return Ok(false);
    }
    detect_nfs(path).map_err(|error| {
        failure(&format!(
            "cannot verify journal storage for {path}: {error}"
        ))
    })
}

#[cfg(target_os = "linux")]
fn detect_nfs(path: &str) -> std::io::Result<bool> {
    Ok(rustix::fs::statfs(path)?.f_type == rustix::fs::NFS_SUPER_MAGIC)
}

#[cfg(target_os = "macos")]
fn detect_nfs(path: &str) -> std::io::Result<bool> {
    let fs = rustix::fs::statfs(path)?;
    Ok(fs.f_fstypename.map(|c| c as u8).starts_with(b"nfs\0"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn detect_nfs(_path: &str) -> std::io::Result<bool> {
    Ok(false)
}

pub(super) fn configure(db: &Connection, nfs: bool) -> Result<()> {
    // SQLite itself must checkpoint any existing WAL under its exclusive
    // lock. It can return the old mode without raising an error.
    if db.path() != Some("") {
        let mode = if nfs { "delete" } else { "wal" };
        let actual: String =
            db.query_row(&format!("PRAGMA journal_mode={mode}"), [], |r| r.get(0))?;
        if actual != mode {
            return Err(failure(&format!(
                "SQLite kept journal mode {actual} instead of {mode}"
            )));
        }
    }
    // Local WAL syncs at checkpoints to avoid one fsync per streamed delta.
    // A rollback journal needs the stronger sync at every commit.
    if nfs {
        db.execute_batch("PRAGMA synchronous=FULL")?;
    } else {
        db.execute_batch("PRAGMA synchronous=NORMAL")?;
    }
    db.execute_batch("PRAGMA foreign_keys=ON")
}

pub(super) fn failure(message: &str) -> Error {
    Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_IOERR), Some(message.into()))
}

pub(super) fn open_error(error: Error, nfs: bool) -> Error {
    if let Some(code) = error.sqlite_error()
        && matches!(
            code.code,
            ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::FileLockingProtocolFailed
                | ErrorCode::SystemIoFailure
                | ErrorCode::ReadOnly
        )
    {
        let mode = if nfs { "NFS rollback" } else { "local WAL" };
        return Error::SqliteFailure(
            *code,
            Some(format!(
                "cannot open {mode} journal: {error}. Close other database users and verify filesystem locking and write access before retrying."
            )),
        );
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::migrate;

    #[test]
    fn wal_to_rollback_requires_exclusive_access_and_keeps_committed_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sqlite");
        let writer = Connection::open(&path).unwrap();
        migrate(&writer, false).unwrap();
        let settings = |db: &Connection| {
            db.query_row(
                "SELECT journal_mode, synchronous, foreign_keys FROM pragma_journal_mode, pragma_synchronous, pragma_foreign_keys",
                [], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
            ).unwrap()
        };
        assert_eq!(settings(&writer), ("wal".to_owned(), 1, 1));
        writer
            .execute("INSERT INTO workspace_binding VALUES (1, 'private')", [])
            .unwrap();
        let db = Connection::open(&path).unwrap();
        db.busy_timeout(std::time::Duration::ZERO).unwrap();
        let err = migrate(&db, true).unwrap_err();
        assert!(
            open_error(err, true)
                .to_string()
                .contains("Close other database users")
        );
        assert_eq!(settings(&writer).0, "wal");
        drop(writer);
        migrate(&db, true).unwrap();
        assert_eq!(settings(&db), ("delete".to_owned(), 2, 1));
        drop(db);
        let db = Connection::open(&path).unwrap();
        migrate(&db, true).unwrap();
        assert_eq!(settings(&db), ("delete".to_owned(), 2, 1));
        assert_eq!(
            db.query_row("SELECT target FROM workspace_binding", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "private"
        );
    }
}
