use bt_recorder::{Format, Lifecycle, Origin, Recorder, ingest, verify};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::Path,
    process::Command,
};
use tempfile::tempdir;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

#[test]
fn published_schemas_match_the_native_contract() {
    for (schema, saved) in [
        (
            bt_recorder::task_schema(),
            include_str!("../../../schema/belltower-task-v3.schema.json"),
        ),
        (
            bt_recorder::archive_schema(),
            include_str!("../../../schema/belltower-trace-archive-v1.schema.json"),
        ),
    ] {
        assert_eq!(
            serde_json::to_value(schema).unwrap(),
            serde_json::from_str::<Value>(saved).unwrap()
        );
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}
fn append(path: &Path, value: Value) {
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{value}"
    )
    .unwrap();
}
fn contents(path: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut zip = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (name, bytes)
        })
        .collect()
}

fn zip(path: &Path, entries: &BTreeMap<String, Vec<u8>>) {
    let mut writer = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}
fn resign(entries: &mut BTreeMap<String, Vec<u8>>) {
    let files: BTreeMap<_, _> = entries
        .iter()
        .filter(|(n, _)| n.as_str() != "manifest.json")
        .map(|(n, b)| (n.clone(), json!({"bytes":b.len(),"hash":hash(b)})))
        .collect();
    entries.insert(
        "manifest.json".into(),
        serde_json::to_vec_pretty(&json!({
            "format":"belltower.trace","version":1,
            "snapshot_hash":hash(&serde_json::to_vec(&json!(["belltower.trace",1,files])).unwrap()),
            "files":files
        }))
        .unwrap(),
    );
}
fn fixture(path: &Path, format: Format) {
    fs::write(
        path,
        if format == Format::Codex {
            &include_bytes!("fixtures/codex.jsonl")[..]
        } else {
            &include_bytes!("fixtures/claude.jsonl")[..]
        },
    )
    .unwrap();
}

#[test]
fn archive_usage_replays_native_task_and_each_session_without_opening_the_cli_database() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("operator.sqlite");
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_bt-record"))
        .arg("--db")
        .arg(&db)
        .arg("usage")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    assert!(!db.exists());
    let report: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(report["usage"]["source"], "native");
    assert_eq!(
        report["usage"]["root_session_id"],
        report["verification"]["session_id"]
    );
    let sessions = report["usage"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let calls: u64 = sessions
        .iter()
        .map(|s| s["usage"]["calls"].as_u64().unwrap())
        .sum();
    assert_eq!(report["usage"]["total"]["calls"], calls);
    assert!(report["usage"]["total"]["cost"]["usd"].is_string());
    assert_eq!(report["usage"]["total"]["cost"]["pending_calls"], 8);
    for usage in sessions
        .iter()
        .map(|s| &s["usage"])
        .chain([&report["usage"]["total"]])
    {
        assert_eq!(usage.get("cost_usd"), Some(&Value::Null));
    }
}

#[test]
fn inspect_archive_and_imported_sessions_show_the_same_approval_evidence() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/recording");
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("review.sqlite");
    let run = |args: &[&str]| -> Value {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_bt-record"))
            .current_dir(&examples)
            .arg("--db")
            .arg(&db)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let path = "multiplayer-plate-reader.bttrace";
    let review = run(&["inspect", path, "--kind", "approval"]);
    assert!(!db.exists());
    let sessions = review["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let root = &sessions[0];
    let events = root["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    let request = &events[0]["payload"]["ToolApprovalRequested"];
    let decision = &events[1]["payload"]["ToolApprovalResolved"];
    assert_eq!(request["call_id"], decision["call_id"]);
    assert_eq!(request["tool_name"], "spawn_agent");
    let approved = &decision["decision"]["Approved"];
    assert_eq!(approved["source"]["kind"], "human");
    assert_eq!(approved["scope"], "Once");
    assert_eq!(
        root["participants"][approved["decided_by"].as_str().unwrap()],
        "Lin"
    );
    assert_eq!(
        events[1]["event_id"],
        "58922571-6f26-4a38-bfb7-d19e5aebef8b"
    );

    let receipt = run(&["import", path]);
    assert_eq!(review["verification"], receipt);
    let listed = run(&["list"]);
    assert_eq!(listed.as_array().unwrap().len(), 2);
    for session in sessions {
        assert!(
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row[0]["session_id"] == session["session_id"] && row[1].is_null())
        );
    }
    let local = run(&[
        "inspect",
        receipt["session_id"].as_str().unwrap(),
        "--kind",
        "tool.approval.resolved",
        "--search",
        "SPAWN_AGENT",
    ]);
    assert_eq!(local["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        local["sessions"][0]["events"][0]["event_id"],
        events[1]["event_id"]
    );
    assert_eq!(local["sessions"][0]["events"].as_array().unwrap().len(), 1);

    let task = run(&[
        "inspect",
        receipt["session_id"].as_str().unwrap(),
        "--children",
        "--kind",
        "tool_result",
        "--search",
        "plate.csv",
    ]);
    assert_eq!(
        task["sessions"][1]["parent_session_id"],
        receipt["session_id"]
    );
    for session in task["sessions"].as_array().unwrap() {
        assert!(
            session["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["payload"]["ToolExecutionFinished"]["tool_name"] == "read")
        );
    }

    let policy = run(&["inspect", "plate-reader.bttrace", "--kind", "approval"]);
    assert_eq!(
        policy["sessions"][0]["events"][0]["payload"]["ToolApprovalResolved"]["decision"]["Approved"]
            ["source"]["kind"],
        "policy"
    );
}

#[test]
fn published_assay_trace_links_the_csv_read_to_its_source() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/recording/plate-reader.bttrace");
    let task = ingest(&path).unwrap();
    let session = task
        .sessions
        .iter()
        .find(|s| s.session_id == task.task.root)
        .unwrap();
    let read = session
        .events
        .iter()
        .map(|row| &row.entry)
        .find(|e| e.kind == "tool_call" && e.title == "read")
        .unwrap();
    let files = contents(&path);
    let events = &files[&format!("{}/events.jsonl", session.evidence_path)];
    let source: Value = serde_json::from_slice(&events[read.start..read.end]).unwrap();
    assert_eq!(
        source["event"]["event_id"],
        read.source_id.as_deref().unwrap()
    );
    assert_eq!(
        source["event"]["payload"]["ToolCallRequested"],
        json!({
            "call_id": "step-1", "tool_name": "read", "arguments": { "path": "plate.csv" }
        })
    );
}

#[test]
fn published_multiplayer_assay_retains_attribution_and_the_review_delivery() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let task = ingest(&path).unwrap();
    assert_eq!(task.version, 2);
    assert_eq!(task.task.members.len(), 2);
    let root = task
        .sessions
        .iter()
        .find(|s| s.session_id == task.task.root)
        .unwrap();
    let member = task
        .task
        .members
        .iter()
        .find(|m| m.parent == Some(root.session_id))
        .unwrap();
    let child = task
        .sessions
        .iter()
        .find(|s| s.session_id == member.session_id)
        .unwrap();

    let people = root.participants.as_ref().unwrap();
    let mentions: Vec<_> = root
        .events
        .iter()
        .map(|e| &e.entry)
        .filter(|e| e.kind == "user")
        .map(|e| {
            (
                people[&e.title].as_str(),
                e.text.split_whitespace().next().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        mentions,
        [("Ada", "@p2"), ("Lin", "@p1"), ("Ada", "@agent")]
    );

    let files = contents(&path);
    let root_events = &files[&format!("{}/events.jsonl", root.evidence_path)];
    // The worked example links this decision to line 464 of the portable journal.
    let approval: Value =
        serde_json::from_slice(root_events.split(|b| *b == b'\n').nth(463).unwrap()).unwrap();
    let decision = &approval["event"]["payload"]["ToolApprovalResolved"];
    assert_eq!(decision["tool_name"], "spawn_agent");
    assert_eq!(decision["decision"]["Approved"]["decided_by"], "p2");
    assert_eq!(decision["decision"]["Approved"]["scope"], "Once");

    let csv = include_str!("../../../examples/workspace-assay/plate.csv");
    let mut reports = Vec::new();
    for (session, report_title) in [(root, "Received · Result"), (child, "Sent · Result")] {
        assert_eq!(session.models, ["deepseek/deepseek-v3.2"]);
        let stream = &files[&format!("{}/events.jsonl", session.evidence_path)];
        let source = |entry: &bt_recorder::Entry| -> Value {
            let record: Value = serde_json::from_slice(&stream[entry.start..entry.end]).unwrap();
            assert_eq!(
                record["event"]["event_id"],
                entry.source_id.as_deref().unwrap()
            );
            record["event"].clone()
        };
        let read = session
            .events
            .iter()
            .map(|e| &e.entry)
            .find(|e| e.kind == "tool_result" && e.title == "read")
            .unwrap();
        let result = &source(read)["payload"]["ToolExecutionFinished"]["result"];
        assert_eq!(result["is_error"], false);
        assert!(
            result["output"]["content"]
                .as_str()
                .unwrap()
                .lines()
                .eq(csv.lines())
        );

        let mut deliveries = session
            .events
            .iter()
            .map(|e| &e.entry)
            .filter(|e| e.title == report_title);
        let report = deliveries.next().unwrap();
        assert!(deliveries.next().is_none());
        assert!(report.text.ends_with("difference is 5."));
        reports.push(source(report));
    }
    let (receipt, sent) = (&reports[0], &reports[1]);
    let received = &receipt["payload"]["RelatedSessionMessageRecorded"];
    let sent_message = &sent["payload"]["RelatedSessionMessageRecorded"];
    assert_eq!(received["message"], sent_message["message"]);
    assert_eq!(
        received["message"]["source_session_id"],
        child.session_id.to_string()
    );
    assert_eq!(
        received["message"]["destination_session_id"],
        root.session_id.to_string()
    );
    assert_eq!(received["counterpart_event_id"], sent["event_id"]);
    assert_eq!(sent_message["counterpart_event_id"], receipt["event_id"]);
}

#[test]
fn published_multiplayer_evidence_survives_repeated_import_and_reexport() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let dir = tempdir().unwrap();
    let mut offline = Recorder::open(&dir.path().join("offline.sqlite")).unwrap();
    let receipt = offline.import(&path).unwrap();
    assert_eq!(
        offline.import(&path).unwrap().snapshot_hash,
        receipt.snapshot_hash
    );
    let out = dir.path().join("repacked.bttrace");
    assert_eq!(
        offline
            .pack(receipt.session_id, &out)
            .unwrap()
            .snapshot_hash,
        receipt.snapshot_hash
    );
    let actual = contents(&out);
    let expected = contents(&path);
    assert_eq!(actual.len(), expected.len());
    for (name, bytes) in expected {
        assert!(actual.get(&name) == Some(&bytes), "repacked member {name}");
    }
}

#[test]
fn native_participant_lists_are_optional_and_derived_from_evidence() {
    use bt_core::{
        BranchRecord, ConnectionId, SessionRecord, SessionStatus, SessionToolMode,
        default_settings_revision_id,
    };
    use bt_session::SqliteSessionStore;
    use time::OffsetDateTime;

    let session = SessionRecord {
        provider_endpoint: None,
        session_id: bt_core::SessionId::new(),
        project_root: "/tmp/project".into(),
        connection_id: ConnectionId::new("local"),
        model_id: None,
        settings_revision_id: default_settings_revision_id(),
        created_at: OffsetDateTime::now_utc(),
        updated_at: OffsetDateTime::now_utc(),
        status: SessionStatus::Active,
        tool_mode: SessionToolMode::Extended,
        display_name: Some("demo".to_owned()),
        objective: None,
        parent_session_id: None,
        parent_branch_id: None,
        parent_turn_id: None,
    };
    let branch = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: None,
        parent_event_id: None,
        head_event_id: None,
        summary: None,
        created_at: OffsetDateTime::now_utc(),
        is_default: true,
    };
    let root = session.session_id;
    let dir = tempdir().unwrap();
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    store.create_session(&session, &branch).unwrap();
    let pack = |store: &SqliteSessionStore, name: &str| {
        let path = dir.path().join(name);
        bt_recorder::pack_native_task(root, &path, |dest| store.freeze_task_evidence(root, dest))
            .unwrap();
        path
    };
    let old = pack(&store, "old.bttrace");
    let legacy = ingest(&old).unwrap();
    assert_eq!(legacy.version, 1);
    assert!(legacy.sessions[0].participants.is_none());
    let names = BTreeMap::from([("p1".into(), "Sina".into()), ("p2".into(), "Fil".into())]);
    assert!(
        store
            .record_participants(root, branch.branch_id, names.clone())
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .record_participants(root, branch.branch_id, names.clone())
            .unwrap()
            .is_none()
    );
    let named = pack(&store, "named.bttrace");
    let task = ingest(&named).unwrap();
    assert_eq!(task.version, 2);
    assert_eq!(task.sessions[0].participants.as_ref(), Some(&names));

    let mut imported = Recorder::open(&dir.path().join("restored.db")).unwrap();
    imported.import(&named).unwrap();
    let copy = dir.path().join("repacked.bttrace");
    imported.pack(root, &copy).unwrap();
    assert_eq!(contents(&named), contents(&copy));

    let mut entries = contents(&named);
    let mut forged: Value = serde_json::from_slice(&entries["task.json"]).unwrap();
    forged["sessions"][0]["participants"]["p1"] = json!("Wrong speaker");
    entries.insert(
        "task.json".into(),
        serde_json::to_vec_pretty(&forged).unwrap(),
    );
    resign(&mut entries);
    let forged = dir.path().join("forged.bttrace");
    zip(&forged, &entries);
    assert!(verify(&forged).is_err());

    store
        .record_participants(root, branch.branch_id, BTreeMap::new())
        .unwrap();
    let cleared = ingest(&pack(&store, "cleared.bttrace")).unwrap();
    assert_eq!(cleared.sessions[0].participants, Some(BTreeMap::new()));
    assert_eq!(ingest(&old).unwrap(), legacy);
}

#[test]
fn portable_tasks_roundtrip_without_sources_or_workspace_data() {
    for format in [Format::Codex, Format::Claude] {
        let dir = tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir(&logs).unwrap();
        let root = logs.join("root.jsonl");
        fixture(&root, format);
        let external = dir.path().join("huge-dataset.bin");
        let mut dataset = fs::File::create(&external).unwrap();
        dataset
            .write_all(b"DATASET_CONTENT_MUST_NOT_BE_BUNDLED")
            .unwrap();
        dataset.set_len(4 * 1024 * 1024 * 1024).unwrap();
        append(
            &root,
            json!({"type":"external_reference", "path":external,"url":"https://example.invalid/data", "embedded_output":"keep this exactly"}),
        );
        let child = if format == Format::Codex {
            let child = logs.join("child.jsonl");
            fs::write(&child, b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"child\",\"source\":{\"subagent\":{\"thread_spawn\":{\"parent_thread_id\":\"codex-fixture\"}}}}}\n").unwrap();
            child
        } else {
            let child = logs.join("root/subagents/agent-child.jsonl");
            fs::create_dir_all(child.parent().unwrap()).unwrap();
            fs::write(&child, b"{\"type\":\"user\",\"sessionId\":\"claude-fixture\",\"agentId\":\"child\",\"message\":{\"role\":\"user\",\"content\":\"do work\"}}\n").unwrap();
            child
        };
        fs::OpenOptions::new()
            .append(true)
            .open(&child)
            .unwrap()
            .write_all(b"{\"partial\":\xff")
            .unwrap();
        let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
        let task = recorder
            .attach_task(&root, format, Some(&logs))
            .unwrap()
            .task;
        assert_eq!(task.members.len(), 2);
        let archive = dir.path().join("task.bttrace");
        let report = recorder.pack(task.root, &archive).unwrap();
        let document = ingest(&archive).unwrap();
        assert_eq!(document, recorder.task_document(task.root).unwrap());
        assert!(document.sessions.iter().any(|s| s.health.incomplete_tail));
        assert!(fs::metadata(&archive).unwrap().len() < 100_000);
        assert!(contents(&archive).values().all(|b| {
            !b.windows(33)
                .any(|s| s == b"DATASET_CONTENT_MUST_NOT_BE_BUNDLED")
        }));
        assert!(
            document
                .sessions
                .iter()
                .flat_map(|s| &s.events)
                .any(|e| e.entry.text.contains("keep this exactly"))
        );
        for session in &document.sessions {
            let raw = recorder.load(session.session_id).unwrap().bytes;
            for e in &session.events {
                assert!(e.entry.start < e.entry.end && e.entry.end <= raw.len());
                assert_eq!(
                    raw[..e.entry.start].iter().filter(|b| **b == b'\n').count() + 1,
                    e.entry.line
                );
            }
        }
        // Import after source removal, with different DB sequence/order and one
        // member already imported (the state left by a process interruption).
        fs::remove_dir_all(&logs).unwrap();
        fs::remove_file(&external).unwrap();
        let mut imported = Recorder::open(&dir.path().join("import")).unwrap();
        let other = dir.path().join("other.jsonl");
        fs::write(
            &other,
            b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"unrelated\"}}\n",
        )
        .unwrap();
        imported.attach(&other, Format::Codex).unwrap();
        let one = dir.path().join("one.bt");
        recorder.export(task.members[1].session_id, &one).unwrap();
        imported.import(&one).unwrap();
        assert_eq!(
            imported.import(&archive).unwrap().snapshot_hash,
            report.snapshot_hash
        );
        imported.import(&archive).unwrap();
        for m in &task.members {
            assert_eq!(
                imported.load(m.session_id).unwrap().bytes,
                recorder.load(m.session_id).unwrap().bytes
            );
        }
        let again = dir.path().join("again.bttrace");
        assert_eq!(
            imported.pack(task.root, &again).unwrap().snapshot_hash,
            report.snapshot_hash
        );
        assert_eq!(fs::read(&archive).unwrap(), fs::read(&again).unwrap());
        assert!(recorder.pack(task.root, &archive).is_err());
    }
}

#[test]
fn rejects_forged_projections_versions_extras_and_corrupt_archives_before_import() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fixture(&source, Format::Codex);
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let id = r.attach(&source, Format::Auto).unwrap().session_id;
    let archive = dir.path().join("task.bttrace");
    r.pack(id, &archive).unwrap();
    let original = contents(&archive);
    let mut empty = Recorder::open(&dir.path().join("empty")).unwrap();
    // ZIP readers can collapse duplicate names before exposing the inventory.
    // Construct an otherwise valid package with duplicate local/central entries.
    let duplicate = dir.path().join("duplicate.bttrace");
    let mut entries = original.clone();
    entries.insert("tusk.json".into(), entries["task.json"].clone());
    zip(&duplicate, &entries);
    let mut bytes = fs::read(&duplicate).unwrap();
    for offset in 0..bytes.len().saturating_sub(8) {
        if &bytes[offset..offset + 9] == b"tusk.json" {
            bytes[offset..offset + 9].copy_from_slice(b"task.json");
        }
    }
    fs::write(&duplicate, bytes).unwrap();
    assert!(
        ingest(&duplicate)
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );
    for mutation in [
        "text",
        "version",
        "adapter",
        "graph",
        "extra",
        "raw",
        "inventory",
        "share",
        "noncanonical_manifest",
    ] {
        let mut entries = original.clone();
        let mut task: Value = serde_json::from_slice(&entries["task.json"]).unwrap();
        match mutation {
            "text" => task["sessions"][0]["events"][0]["entry"]["text"] = json!("invented"),
            "version" => task["version"] = json!(2),
            "adapter" => task["adapter_version"] = json!(2),
            "graph" => task["task"]["members"][0]["source_hash"] = json!("sha256:invented"),
            "extra" => {
                entries.insert("dataset.bin".into(), b"unreferenced".to_vec());
            }
            "noncanonical_manifest" => {
                // Equivalent JSON with updated outer hashes still fails canonical replay.
                entries
                    .get_mut(&format!("evidence/{id}/manifest.json"))
                    .unwrap()
                    .push(b'\n');
            }
            "share" => {
                entries.insert("share.json".into(), b"{}".to_vec());
            }
            "raw" => {
                let raw = entries
                    .keys()
                    .find(|k| k.contains("/raw_chunks/"))
                    .unwrap()
                    .clone();
                entries.get_mut(&raw).unwrap()[0] ^= 1;
            }
            "inventory" => {
                entries.insert("unexpected.bin".into(), vec![1]);
            }
            _ => unreachable!(),
        }
        entries.insert(
            "task.json".into(),
            serde_json::to_vec_pretty(&task).unwrap(),
        );
        if mutation != "inventory" {
            resign(&mut entries);
        }
        let bad = dir.path().join(format!("{mutation}.bttrace"));
        zip(&bad, &entries);
        assert!(verify(&bad).is_err(), "{mutation}");
        assert!(ingest(&bad).is_err(), "{mutation}");
        assert!(empty.import(&bad).is_err(), "{mutation}");
        assert!(empty.list().unwrap().is_empty());
    }
    let broken = dir.path().join("interrupted.bttrace");
    let bytes = fs::read(&archive).unwrap();
    fs::write(&broken, &bytes[..bytes.len() / 2]).unwrap();
    assert!(empty.import(&broken).is_err());
    assert!(empty.list().unwrap().is_empty());
    empty.import(&archive).unwrap();
}

#[test]
fn lifecycle_distinguishes_signals_partial_evidence_and_inherited_work() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fixture(&source, Format::Codex);
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let id = r.attach(&source, Format::Auto).unwrap().session_id;
    assert!(matches!(
        r.task_document(id).unwrap().sessions[0].lifecycle,
        Lifecycle::TerminalObserved { .. }
    ));
    append(
        &source,
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"resumed"}}),
    );
    append(
        &source,
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"pending","name":"exec_command","arguments":"{}"}}),
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap()
        .write_all(b"42\n\n{partial")
        .unwrap();
    r.attach(&source, Format::Auto).unwrap();
    let session = r.task_document(id).unwrap().sessions.remove(0);
    assert!(matches!(session.lifecycle, Lifecycle::Open { .. }));
    assert_eq!(session.health.pending_tools, 1);
    assert_eq!(session.health.malformed_records, 1);
    assert!(session.health.incomplete_tail);
    let claude = dir.path().join("claude.jsonl");
    fixture(&claude, Format::Claude);
    let claude_id = r.attach(&claude, Format::Auto).unwrap().session_id;
    assert_eq!(
        r.task_document(claude_id).unwrap().sessions[0].lifecycle,
        Lifecycle::Unknown
    );
    append(
        &claude,
        json!({"type":"result","subtype":"error_during_execution","is_error":true}),
    );
    r.attach(&claude, Format::Auto).unwrap();
    assert!(matches!(
        r.task_document(claude_id).unwrap().sessions[0].lifecycle,
        Lifecycle::TerminalObserved { .. }
    ));
    let child = dir.path().join("child.jsonl");
    fs::write(
        &child,
        b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"child\"}}\n",
    )
    .unwrap();
    append(
        &child,
        json!({"type":"session_meta","payload":{"id":"parent"}}),
    );
    append(
        &child,
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"parent-turn","root_turn_id":"parent-turn"}}),
    );
    append(
        &child,
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"copied","name":"exec_command"}}),
    );
    append(
        &child,
        json!({"type":"event_msg","payload":{"type":"task_complete"}}),
    );
    append(
        &child,
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"child-turn","root_turn_id":"parent-turn"}}),
    );
    let child_id = r.attach(&child, Format::Auto).unwrap().session_id;
    let session = r.task_document(child_id).unwrap().sessions.remove(0);
    assert_eq!(
        session
            .events
            .iter()
            .filter(|e| e.origin == Origin::InheritedContext)
            .count(),
        4
    );
    assert_eq!(session.health.pending_tools, 0);
    assert_eq!(session.lifecycle, Lifecycle::Open { line: 6 });
}

#[test]
fn hostile_zip_paths_types_and_aliases_are_rejected() {
    let dir = tempdir().unwrap();
    for names in [
        vec!["../escaped"],
        vec!["/absolute"],
        vec!["a\\b"],
        vec!["a", "A"],
        vec!["a", "a/b"],
        vec!["a/"],
    ] {
        let file = dir.path().join("bad.zip");
        let entries = names
            .into_iter()
            .map(|n| (n.to_owned(), b"test".to_vec()))
            .collect();
        zip(&file, &entries);
        assert!(ingest(&file).is_err());
    }
    let file = dir.path().join("link.zip");
    let mut writer = ZipWriter::new(fs::File::create(&file).unwrap());
    writer
        .add_symlink("link", "../outside", SimpleFileOptions::default())
        .unwrap();
    writer.finish().unwrap();
    assert!(ingest(&file).unwrap_err().to_string().contains("unsafe"));
    assert!(!dir.path().join("escaped").exists());
}

#[test]
fn cli_ingest_and_schema_do_not_open_a_destination_database() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    fixture(&source, Format::Claude);
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let id = r.attach(&source, Format::Auto).unwrap().session_id;
    let archive = dir.path().join("task.bttrace");
    r.pack(id, &archive).unwrap();
    for args in [
        vec!["ingest", archive.to_str().unwrap()],
        vec!["schema"],
        vec!["schema", "--manifest"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_bt-record"))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap();
        assert!(!dir.path().join(".belltower").exists());
    }
}

#[test]
fn conflicting_member_blocks_the_whole_import_and_missing_children_stay_visible() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    fixture(&root, Format::Codex);
    append(
        &root,
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"spawn","name":"spawn_agent"}}),
    );
    append(
        &root,
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"spawn","output":"{\"agent_id\":\"missing\"}"}}),
    );
    let child = dir.path().join("child.jsonl");
    fs::write(&child,b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"child\",\"source\":{\"subagent\":{\"thread_spawn\":{\"parent_thread_id\":\"codex-fixture\"}}}}}\n").unwrap();
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let task = r.attach_task(&root, Format::Auto, None).unwrap().task;
    let archive = dir.path().join("task.bttrace");
    r.pack(task.root, &archive).unwrap();
    assert!(
        ingest(&archive)
            .unwrap()
            .task
            .warnings
            .iter()
            .any(|w| w.contains("missing"))
    );
    let child_id = task
        .members
        .iter()
        .find(|m| m.parent.is_some())
        .unwrap()
        .session_id;
    let one = dir.path().join("one.bt");
    r.export(child_id, &one).unwrap();
    let mut recipient = Recorder::open(&dir.path().join("recipient")).unwrap();
    recipient.import(&one).unwrap();
    append(&child, json!({"type":"extra","payload":"later evidence"}));
    recipient.attach(&child, Format::Auto).unwrap();
    assert!(
        recipient
            .import(&archive)
            .unwrap_err()
            .to_string()
            .contains("conflicts")
    );
    assert_eq!(recipient.list().unwrap().len(), 1);
    assert!(
        String::from_utf8(recipient.load(child_id).unwrap().bytes)
            .unwrap()
            .contains("later evidence")
    );
}
