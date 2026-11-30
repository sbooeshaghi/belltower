use bt_core::{EventEnvelope, EventPayload, Message, Role, SpanKind};
use bt_recorder::{Recorder, pack_native_task, pull_archive, push_archive};
use bt_session::SqliteSessionStore;
use std::{fs, path::Path};
use tempfile::tempdir;

#[test]
fn two_task_snapshots_restore_exact_archives_after_the_main_session_grows() {
    let dir = tempdir().unwrap();
    let remote = dir.path().join("remote");
    let first = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let (a, initial) = push_archive(&first, &remote).unwrap();

    let db = dir.path().join("journal.sqlite");
    let root = Recorder::open(&db)
        .unwrap()
        .import(&first)
        .unwrap()
        .session_id;
    let mut store = SqliteSessionStore::open(&db).unwrap();
    let branch = store
        .load_branches(root)
        .unwrap()
        .into_iter()
        .find(|b| b.is_default)
        .unwrap();
    let mut message = Message::text(Role::User, "@p1 I checked the treatment/control ratio.");
    message.participant = Some("p2".to_owned().try_into().unwrap());
    store
        .append_event(&EventEnvelope::new(
            root,
            branch.branch_id,
            SpanKind::Chain,
            EventPayload::MessageAppended { message },
        ))
        .unwrap();
    let second = dir.path().join("grown.bttrace");
    pack_native_task(root, &second, |dest| store.freeze_task_evidence(root, dest)).unwrap();
    let (b, delta) = push_archive(&second, &remote).unwrap();
    assert_ne!(a, b);
    assert!(delta.new_snapshot && delta.new_bytes > 0 && delta.new_bytes < initial.new_bytes);
    for (snapshot, original) in [(&b, &second), (&a, &first)] {
        let (_, retry) = push_archive(original, &remote).unwrap();
        assert!(!retry.new_snapshot);
        assert_eq!((retry.new_objects, retry.new_bytes), (0, 0));
        let out = dir.path().join(snapshot.sha256_hex());
        let receipt = pull_archive(&remote, snapshot, &out).unwrap();
        assert_eq!(receipt.snapshot_hash.as_deref(), Some(snapshot.as_str()));
        assert!(fs::read(&out).unwrap() == fs::read(original).unwrap());
        assert!(pull_archive(&remote, snapshot, &out).is_err());
    }

    // Damage content used only by the new snapshot. No partial ZIP is published.
    let db = rusqlite::Connection::open(remote.join("content.sqlite")).unwrap();
    assert!(db.execute("UPDATE objects SET bytes=x'00' WHERE instr(bytes, 'I checked the treatment/control ratio')>0", []).unwrap() > 0);
    let out = dir.path().join("restored.bttrace");
    assert!(pull_archive(&remote, &b, &out).is_err());
    assert!(!out.exists());
    pull_archive(&remote, &a, &out).unwrap();
    assert!(fs::read(out).unwrap() == fs::read(first).unwrap());
}
