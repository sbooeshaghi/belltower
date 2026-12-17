use bt_core::{EventPayload, SessionBundleManifest};
use bt_recorder::{ContentScope, Recorder, fork_archive, ingest};
use bt_session::{
    SESSION_BT_FORK_WORKSPACE_ATTR, SESSION_BT_PARENT_NODE_REF_ATTR, SqliteSessionStore,
};
use std::{fs, io::Read, path::Path};
use tempfile::tempdir;

fn file_in_archive(archive: &Path, name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    zip::ZipArchive::new(fs::File::open(archive).unwrap())
        .unwrap()
        .by_name(name)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

#[test]
fn fork_relocates_the_native_task_and_restores_only_selected_checkpoint_files() {
    let tmp = tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let db = tmp.path().join("sender.sqlite");
    let mut sender = Recorder::open(&db).unwrap();
    let root = sender.import(&source).unwrap().session_id;
    let base = format!("evidence/{root}");
    let records = file_in_archive(&source, &format!("{base}/events.jsonl"));
    let hashes: Vec<_> = String::from_utf8(records.clone())
        .unwrap()
        .lines()
        .map(|line| {
            serde_json::from_str::<bt_session::SessionBundleEventRecord>(line)
                .unwrap()
                .event_hash
        })
        .collect();
    let head = hashes.last().unwrap();
    let bytes = b"signal\r\n10\r\n\xff\0";
    let files = tmp.path().join("source");
    for folder in ["first", "second"] {
        fs::create_dir_all(files.join(folder)).unwrap();
        fs::write(files.join(folder).join("sample.bin"), bytes).unwrap();
    }
    let archive = tmp.path().join("with-files.bttrace");
    sender
        .pack_with_workspace_files(
            root,
            &archive,
            &files,
            &["first/sample.bin".into(), "second/sample.bin".into()],
        )
        .unwrap();
    fs::remove_dir_all(&files).unwrap();
    let mut receiver = Recorder::open(&tmp.path().join("receiver.sqlite")).unwrap();
    let imported = receiver.import(&archive).unwrap();
    assert_eq!(
        receiver.import(&archive).unwrap().snapshot_hash,
        imported.snapshot_hash
    );
    let repacked = tmp.path().join("repacked.bttrace");
    assert_eq!(
        receiver.pack(root, &repacked).unwrap().snapshot_hash,
        imported.snapshot_hash
    );
    assert_eq!(fs::read(&repacked).unwrap(), fs::read(&archive).unwrap());

    // A host download from the same journal uses its trace-only boundary.
    let hosted = tmp.path().join("hosted.bttrace");
    let store = SqliteSessionStore::open(&tmp.path().join("receiver.sqlite")).unwrap();
    bt_recorder::pack_native_task(root, &hosted, |dir| store.freeze_task_evidence(root, dir))
        .unwrap();
    assert_eq!(
        ingest(&hosted).unwrap().content_scope,
        ContentScope::SessionLogsOnly
    );

    let archive = repacked;
    let doc = ingest(&archive).unwrap();
    assert_eq!(
        (doc.version, doc.content_scope),
        (3, ContentScope::SessionLogsAndWorkspaceFiles)
    );
    assert_eq!(
        file_in_archive(&archive, &format!("{base}/events.jsonl")),
        records
    );

    let early = tmp.path().join("early");
    assert!(fork_archive(&archive, &early, Some(&hashes[0]), true).is_err());
    assert!(!early.exists() && !tmp.path().join("early.belltower").exists());
    let bare = fork_archive(&archive, &early, Some(&hashes[0]), false).unwrap();
    assert!(bare.workspace.files.is_empty() && early.read_dir().unwrap().next().is_none());
    let plain = tmp.path().join("plain.bttrace");
    Recorder::open(&bare.database)
        .unwrap()
        .pack(root, &plain)
        .unwrap();
    assert_eq!(
        ingest(&plain).unwrap().content_scope,
        ContentScope::SessionLogsOnly
    );
    let manifest: SessionBundleManifest =
        serde_json::from_slice(&file_in_archive(&plain, &format!("{base}/manifest.json"))).unwrap();
    assert!(manifest.artifacts.is_empty());
    // A new branch must not attach the sender's files at a different head, even through
    // the lower-level session-bundle exporter.
    let local_bundle = tmp.path().join("local.bt");
    use bt_session::PortableSessionBundleExporter;
    let local = SqliteSessionStore::open(&bare.database)
        .unwrap()
        .export_session_bundle_directory(root, &local_bundle)
        .unwrap();
    assert!(local.artifacts.is_empty());

    let work = tmp.path().join("new-location");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("keep.txt"), "local edit").unwrap();
    assert!(fork_archive(&archive, &work, Some(head), true).is_err());
    assert_eq!(fs::read(work.join("keep.txt")).unwrap(), b"local edit");
    assert!(!tmp.path().join("new-location.belltower").exists());
    fs::remove_file(work.join("keep.txt")).unwrap();
    let fork = fork_archive(&archive, &work, Some(head), true).unwrap();
    assert_eq!(fork.continuation.parent_event_hash, *head);
    assert_eq!(fork.workspace.files.len(), 2);
    for artifact in &fork.workspace.files {
        assert_eq!(fs::read(work.join(&artifact.artifact_id)).unwrap(), bytes);
        assert_eq!(artifact.source_node.event_hash, *head);
        assert_eq!(artifact.content.size_bytes, bytes.len() as u64);
    }
    let store = SqliteSessionStore::open(&fork.database).unwrap();
    let sessions = store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(
        sessions
            .iter()
            .all(|s| s.project_root.as_std_path() == work.canonicalize().unwrap())
    );
    let event = store
        .load_all_events(root)
        .unwrap()
        .into_iter()
        .find(|e| {
            e.branch_id == fork.continuation.branch_id
                && matches!(e.payload, EventPayload::BranchCreated { .. })
        })
        .unwrap();
    assert_eq!(
        event.attributes[SESSION_BT_FORK_WORKSPACE_ATTR],
        serde_json::to_value(fork.workspace).unwrap()
    );
    assert_eq!(
        event.attributes[SESSION_BT_PARENT_NODE_REF_ATTR]["event_hash"],
        serde_json::to_value(head).unwrap()
    );
    let old = SqliteSessionStore::open(&db)
        .unwrap()
        .load_session(root)
        .unwrap()
        .unwrap();
    assert_ne!(old.project_root.as_std_path(), work);

    let concurrent = tmp.path().join("concurrent");
    let winners = std::thread::scope(|scope| {
        [false, true]
            .map(|restore| {
                let path = &concurrent;
                let archive = &archive;
                scope.spawn(move || fork_archive(archive, path, Some(head), restore).ok())
            })
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    let [winner] = winners.as_slice() else {
        panic!("exactly one fork must publish its journal");
    };
    assert_eq!(
        concurrent.join("first/sample.bin").is_file(),
        !winner.workspace.files.is_empty()
    );
}

#[test]
fn invalid_paths_and_outside_inputs_are_rejected_before_publishing() {
    let tmp = tempdir().unwrap();
    let mut recorder = Recorder::open(&tmp.path().join("journal.sqlite")).unwrap();
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let root = recorder.import(&archive).unwrap().session_id;
    let input = tmp.path().join("input");
    fs::create_dir(&input).unwrap();
    let output = tmp.path().join("bad.bttrace");
    for invalid in [
        vec!["../file"],
        vec!["a", "A"],
        vec!["a", "a/b"],
        vec!["/absolute"],
    ] {
        let names = invalid.into_iter().map(Into::into).collect::<Vec<_>>();
        assert!(
            recorder
                .pack_with_workspace_files(root, &output, &input, &names)
                .is_err()
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&archive, input.join("outside")).unwrap();
        assert!(
            recorder
                .pack_with_workspace_files(root, &output, &input, &["outside".into()])
                .is_err()
        );
    }
    assert!(!output.exists());
}
