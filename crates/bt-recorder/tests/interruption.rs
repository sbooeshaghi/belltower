//! Exercise the actual binary and OS process boundary, not a mocked recorder.
use bt_recorder::{Format, Recorder, timeline};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use tempfile::tempdir;

#[test]
fn killed_follower_resumes_exact_evidence_and_can_be_shared() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("active.jsonl");
    let db = dir.path().join("record.sqlite");
    fs::write(&source, include_bytes!("fixtures/codex.jsonl")).unwrap();
    let mut process = Command::new(env!("CARGO_BIN_EXE_bt-record"))
        .args([
            "--db",
            db.to_str().unwrap(),
            "attach",
            source.to_str().unwrap(),
            "--follow",
            "--interval-ms",
            "100",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = process.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let first = receive.recv_timeout(Duration::from_secs(20));
    if first.is_err() {
        let _ = process.kill();
    }
    let first: serde_json::Value =
        serde_json::from_str(&first.expect("committed receipt")).unwrap();
    let id = first["session_id"].as_str().unwrap().parse().unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(&source).unwrap();
    file.write_all(b"{\"type\":\"response_item\",\"payload\":")
        .unwrap();
    file.sync_all().unwrap();
    let second = receive.recv_timeout(Duration::from_secs(20));
    if second.is_err() {
        let _ = process.kill();
    }
    second.expect("partial bytes were durably captured");
    process.kill().unwrap(); // SIGKILL on Unix, terminate on Windows; no cleanup handler.
    process.wait().unwrap();
    reader.join().unwrap();
    let mut recorder = Recorder::open(&db).unwrap();
    assert_eq!(recorder.load(id).unwrap().bytes, fs::read(&source).unwrap());
    assert!(timeline(&recorder.load(id).unwrap()).incomplete_tail);
    let frozen_partial = dir.path().join("interrupted.bttrace");
    recorder.pack(id, &frozen_partial).unwrap();
    assert!(
        bt_recorder::ingest(&frozen_partial).unwrap().sessions[0]
            .health
            .incomplete_tail
    );
    let partial_bytes = recorder.load(id).unwrap().bytes;
    let mut partial_import = Recorder::open(&dir.path().join("partial-import.sqlite")).unwrap();
    partial_import.import(&frozen_partial).unwrap();
    assert_eq!(partial_import.load(id).unwrap().bytes, partial_bytes);

    file.write_all(
        b"{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"text\":\"resumed\"}]}}\n",
    )
    .unwrap();
    file.sync_all().unwrap();
    let receipt = recorder.attach(&source, Format::Auto).unwrap();
    assert_eq!(receipt.session_id, id);
    assert!(
        bt_recorder::ingest(&frozen_partial).unwrap().sessions[0]
            .health
            .incomplete_tail
    );
    assert_eq!(partial_import.load(id).unwrap().bytes, partial_bytes);

    let captured = recorder.load(id).unwrap();
    assert_eq!(captured.bytes, fs::read(&source).unwrap());
    assert_eq!(
        timeline(&captured)
            .entries
            .iter()
            .filter(|e| e.text == "resumed")
            .count(),
        1
    );
    let share = dir.path().join("review");
    let identity = recorder.share(id, &share).unwrap();
    drop(file);
    fs::remove_file(source).unwrap();
    let mut imported = Recorder::open(&dir.path().join("import.sqlite")).unwrap();
    assert_eq!(
        imported.import(&share).unwrap().snapshot_hash,
        identity.snapshot_hash
    );
    assert_eq!(imported.load(id).unwrap().bytes, captured.bytes);
}

#[test]
fn task_follower_discovers_late_child_and_recovers_after_kill() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("root.jsonl");
    let child = dir.path().join("child.jsonl");
    let db = dir.path().join("db");
    fs::write(
        &source,
        b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"root\"}}\n",
    )
    .unwrap();
    let mut process = Command::new(env!("CARGO_BIN_EXE_bt-record"))
        .args([
            "--db",
            db.to_str().unwrap(),
            "attach",
            source.to_str().unwrap(),
            "--children",
            "--follow",
            "--interval-ms",
            "100",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = process.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let first = receive.recv_timeout(Duration::from_secs(20));
    if first.is_err() {
        let _ = process.kill();
    }
    let first: serde_json::Value = serde_json::from_str(&first.unwrap()).unwrap();
    fs::write(&child,b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"child\",\"source\":{\"subagent\":{\"thread_spawn\":{\"parent_thread_id\":\"root\"}}}}}\n{\"partial\":").unwrap();
    let second = receive.recv_timeout(Duration::from_secs(20));
    if second.is_err() {
        let _ = process.kill();
    }
    let second: serde_json::Value = serde_json::from_str(&second.unwrap()).unwrap();
    assert_eq!(second["task"]["members"].as_array().unwrap().len(), 2);
    process.kill().unwrap();
    process.wait().unwrap();
    reader.join().unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&child)
        .unwrap()
        .write_all(b"true}\n")
        .unwrap();
    let mut recorder = Recorder::open(&db).unwrap();
    let resumed = recorder.attach_task(&source, Format::Auto, None).unwrap();
    assert_eq!(resumed.root.to_string(), first["root"].as_str().unwrap());
    assert_eq!(resumed.task.members.len(), 2);
    let member = resumed
        .task
        .members
        .iter()
        .find(|m| m.parent.is_some())
        .unwrap();
    assert_eq!(
        recorder.load(member.session_id).unwrap().bytes,
        fs::read(&child).unwrap()
    );
    let share = dir.path().join("share");
    recorder.share_task(resumed.root, &share).unwrap();
    fs::remove_file(child).unwrap();
    fs::remove_file(source).unwrap();
    let mut imported = Recorder::open(&dir.path().join("import")).unwrap();
    imported.import(&share).unwrap();
    assert_eq!(imported.task(resumed.root).unwrap(), resumed.task);
}
