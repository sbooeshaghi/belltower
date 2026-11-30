use bt_recorder::{Format, Recorder, timeline, verify};
use std::{fs, io::Write};
use tempfile::tempdir;
const CODEX: &[u8] = include_bytes!("fixtures/codex.jsonl");
const CLAUDE: &[u8] = include_bytes!("fixtures/claude.jsonl");

#[test]
fn harnesses_preserve_exact_bytes_and_known_outcomes() {
    for (format, bytes) in [(Format::Codex, CODEX), (Format::Claude, CLAUDE)] {
        let dir = tempdir().unwrap();
        let source = dir.path().join("session.jsonl");
        fs::write(&source, bytes).unwrap();
        let mut recorder = Recorder::open(&dir.path().join("record.sqlite")).unwrap();
        let receipt = recorder.attach(&source, Format::Auto).unwrap();
        assert_eq!(receipt.format, format);
        let capture = recorder.load(receipt.session_id).unwrap();
        assert_eq!(capture.bytes, bytes);
        let view = timeline(&capture);
        assert_eq!(view.pending_tools, 0);
        assert!(
            view.entries
                .iter()
                .any(|e| e.kind == "tool_result" && e.text.contains('4'))
        );
        assert!(view.entries.iter().any(|e| e.kind == "reasoning"));
        assert!(view.entries.iter().any(|e| e.kind == "usage"));
        assert!(view.entries.iter().any(|e| e.kind == "unknown"));
        assert_eq!(
            view.entries
                .iter()
                .filter(|e| e.kind == "assistant")
                .count(),
            1
        );
        let repeat = recorder.attach(&source, Format::Auto).unwrap();
        assert_eq!(receipt.session_id, repeat.session_id);
        assert_eq!(repeat.added_bytes, 0);
        assert_eq!(receipt.head, repeat.head);
    }
}
#[test]
fn interrupted_record_grows_across_restarts_without_duplicates() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("active.jsonl");
    let db = dir.path().join("record.sqlite");
    fs::write(&path, b"{\"type\":\"response_item\",\"payload\":").unwrap();
    let mut recorder = Recorder::open(&db).unwrap();
    let first = recorder.attach(&path, Format::Codex).unwrap();
    assert!(timeline(&recorder.load(first.session_id).unwrap()).incomplete_tail);
    drop(recorder);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            b"{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"text\":\"4\"}]}}\n",
        )
        .unwrap();
    let mut recorder = Recorder::open(&db).unwrap();
    let second = recorder.attach(&path, Format::Auto).unwrap();
    assert_eq!(first.session_id, second.session_id);
    let capture = recorder.load(first.session_id).unwrap();
    assert_eq!(capture.bytes, fs::read(path).unwrap());
    let view = timeline(&capture);
    assert!(!view.incomplete_tail);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].id, "b0-0");
    assert_eq!(view.entries[0].text, "4");
}
#[test]
fn source_rewrite_and_truncation_never_replace_history() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    fs::write(&source, CODEX).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let receipt = recorder.attach(&source, Format::Auto).unwrap();
    let mut changed = CODEX.to_vec();
    changed[10] = b'X';
    fs::write(&source, &changed).unwrap();
    assert!(
        recorder
            .attach(&source, Format::Auto)
            .unwrap_err()
            .to_string()
            .contains("prefix changed")
    );
    fs::write(&source, &CODEX[..100]).unwrap();
    assert!(
        recorder
            .attach(&source, Format::Auto)
            .unwrap_err()
            .to_string()
            .contains("truncated")
    );
    assert_eq!(recorder.load(receipt.session_id).unwrap().bytes, CODEX);
}
#[test]
fn invalid_bytes_blank_lines_and_unterminated_data_are_not_discarded() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let bytes = [CODEX, b"\n\xff\x00\n{\"incomplete\":\""].concat();
    fs::write(&source, &bytes).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let receipt = recorder.attach(&source, Format::Auto).unwrap();
    let capture = recorder.load(receipt.session_id).unwrap();
    assert_eq!(capture.bytes, bytes);
    let view = timeline(&capture);
    assert_eq!(view.counts["malformed"], 1);
    assert_eq!(view.counts["incomplete"], 1);
    assert!(view.incomplete_tail);
}
#[test]
fn shares_bind_manifest_view_and_raw_evidence_and_import_without_source() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    fs::write(&source, CLAUDE).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let receipt = recorder.attach(&source, Format::Auto).unwrap();
    let share = dir.path().join("review");
    let identity = recorder.share(receipt.session_id, &share).unwrap();
    fs::remove_file(source).unwrap();
    let mut imported = Recorder::open(&dir.path().join("other-db")).unwrap();
    assert_eq!(
        imported.import(&share).unwrap().snapshot_hash,
        identity.snapshot_hash
    );
    assert_eq!(imported.load(receipt.session_id).unwrap().bytes, CLAUDE);
    // Retrying an identical import is safe.
    imported.import(&share).unwrap();
    let exported = dir.path().join("roundtrip.bt");
    assert_eq!(
        imported
            .export(receipt.session_id, &exported)
            .unwrap()
            .bundle_hash,
        identity.bundle_hash
    );
    let manifest = share.join("trace.bt/manifest.json");
    let original = fs::read(&manifest).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["session"]["display_name"] = "Changed".into();
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(verify(&share).is_err());
    fs::write(&manifest, original).unwrap();
    fs::write(share.join("index.html"), "changed").unwrap();
    assert!(verify(&share).is_err());
}
#[test]
fn corrupt_bundle_import_leaves_no_partial_session() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    fs::write(&source, CODEX).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let receipt = recorder.attach(&source, Format::Auto).unwrap();
    let bundle = dir.path().join("trace.bt");
    recorder.export(receipt.session_id, &bundle).unwrap();
    fs::write(bundle.join("events.jsonl"), b"corrupt").unwrap();
    let mut imported = Recorder::open(&dir.path().join("other-db")).unwrap();
    assert!(imported.import(&bundle).is_err());
    assert!(imported.list().unwrap().is_empty());
}
#[test]
fn html_is_offline_escaped_and_includes_exact_download() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    fs::write(&source, CODEX).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let id = recorder.attach(&source, Format::Auto).unwrap().session_id;
    let html = bt_recorder::render(&recorder.load(id).unwrap()).unwrap();
    assert!(!html.contains("<script>alert"));
    assert!(html.contains("&lt;script&gt;alert"));
    assert!(html.contains(&STANDARD.encode(CODEX)));
    assert!(html.contains("Content-Security-Policy"));
    assert!(!html.contains("src=\"http"));
    assert_eq!(html.matches("<script>").count(), 1);
    let out = dir.path().join("view.html");
    recorder.view(id, &out).unwrap();
    assert!(recorder.view(id, &out).is_err());
    assert!(recorder.refresh_view(id, &out).is_err());
}
#[test]
fn pending_tools_and_unknown_status_are_honest() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let bytes = CODEX
        .split_inclusive(|b| *b == b'\n')
        .take(6)
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    fs::write(&source, bytes).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let id = recorder.attach(&source, Format::Auto).unwrap().session_id;
    assert_eq!(timeline(&recorder.load(id).unwrap()).pending_tools, 1);
}

#[test]
fn empty_explicit_source_and_live_view_remain_useful() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("empty.jsonl");
    fs::write(&source, b"").unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    assert!(recorder.attach(&source, Format::Auto).is_err());
    let id = recorder.attach(&source, Format::Claude).unwrap().session_id;
    let view = dir.path().join("live.html");
    recorder.refresh_view(id, &view).unwrap();
    assert!(
        fs::read_to_string(&view)
            .unwrap()
            .contains("http-equiv=\"refresh\"")
    );
    fs::write(&source, CLAUDE).unwrap();
    recorder.attach(&source, Format::Auto).unwrap();
    recorder.refresh_view(id, &view).unwrap();
    let extracted = dir.path().join("original.jsonl");
    recorder.extract(id, &extracted).unwrap();
    assert_eq!(fs::read(extracted).unwrap(), CLAUDE);
}
#[test]
fn share_rejects_extra_missing_and_unsafe_inventory() {
    use sha2::{Digest, Sha256};
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    fs::write(&source, CODEX).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let id = recorder.attach(&source, Format::Auto).unwrap().session_id;
    let share = dir.path().join("share");
    recorder.share(id, &share).unwrap();
    fs::write(share.join("extra"), "unexpected").unwrap();
    assert!(verify(&share).is_err());
    fs::remove_file(share.join("extra")).unwrap();
    let html = fs::read(share.join("index.html")).unwrap();
    fs::remove_file(share.join("index.html")).unwrap();
    assert!(verify(&share).is_err());
    fs::write(share.join("index.html"), html).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(share.join("share.json")).unwrap()).unwrap();
    manifest["files"]["../outside"] = serde_json::json!({"bytes":0,"hash":"sha256:bogus"});
    manifest["snapshot_hash"] = format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(&(1, &manifest["files"])).unwrap())
    )
    .into();
    fs::write(
        share.join("share.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    assert!(verify(&share).unwrap_err().to_string().contains("unsafe"));
}
#[test]
fn bad_capture_provenance_is_rejected_before_destination_import() {
    use bt_session::{PortableSessionBundleExporter, SqliteSessionStore};
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.jsonl");
    let db = dir.path().join("db");
    fs::write(&source, CODEX).unwrap();
    let mut recorder = Recorder::open(&db).unwrap();
    let id = recorder.attach(&source, Format::Auto).unwrap().session_id;
    drop(recorder);
    // Simulate a foreign writer producing a hash-valid bundle with invalid
    // source-range semantics. The recorder must reject before its own import.
    let connection = rusqlite::Connection::open(&db).unwrap();
    let row: (i64, String) = connection
        .query_row(
            "SELECT seq_id,event_json FROM events WHERE event_kind='raw_chunk.persisted' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let mut event: serde_json::Value = serde_json::from_str(&row.1).unwrap();
    event["attributes"]["belltower.recorder.range"]["start"] = 2.into();
    connection
        .execute(
            "UPDATE events SET event_json=?1 WHERE seq_id=?2",
            rusqlite::params![event.to_string(), row.0],
        )
        .unwrap();
    drop(connection);
    let bundle = dir.path().join("trace.bt");
    SqliteSessionStore::open(&db)
        .unwrap()
        .export_session_bundle_directory(id, &bundle)
        .unwrap();
    assert!(verify(&bundle).is_ok()); // generic bundle integrity is separate
    let mut destination = Recorder::open(&dir.path().join("destination")).unwrap();
    assert!(destination.import(&bundle).is_err());
    assert!(destination.list().unwrap().is_empty());
}

#[test]
fn redacted_share_has_separate_identity_and_never_changes_original() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let secret = "sk-proj-abcdefghijklmnopqrstuvwxyz123456";
    let mut bytes = CODEX.to_vec();
    bytes.extend_from_slice(
        format!("{{\"type\":\"private\",\"secret\":\"{secret}\"}}\n").as_bytes(),
    );
    fs::write(&source, &bytes).unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let original = recorder.attach(&source, Format::Auto).unwrap();
    let share = dir.path().join("redacted");
    let result = recorder
        .share_redacted(original.session_id, &share)
        .unwrap();
    assert_ne!(result.session_id, original.session_id);
    assert_eq!(recorder.load(original.session_id).unwrap().bytes, bytes);
    let mut imported = Recorder::open(&dir.path().join("recipient")).unwrap();
    imported.import(&share).unwrap();
    let derivative = imported.load(result.session_id).unwrap();
    assert!(!String::from_utf8_lossy(&derivative.bytes).contains(secret));
    let provenance = derivative.source.redaction.unwrap();
    assert_eq!(provenance.source_session, original.session_id);
    assert_eq!(provenance.source_hash, original.source_hash);
    let html = fs::read_to_string(share.join("index.html")).unwrap();
    assert!(!html.contains(secret));
    assert!(html.contains("redacted derivative"));
}

#[test]
fn overlapping_commands_wait_and_continue_after_lock_release() {
    use std::{sync::mpsc, time::Duration};
    let dir = tempdir().unwrap();
    let db = dir.path().join("db");
    let first = Recorder::open(&db).unwrap();
    let (send, receive) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        send.send("starting").unwrap();
        let _second = Recorder::open(&db).unwrap();
        send.send("acquired").unwrap();
    });
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap(),
        "starting"
    );
    assert!(receive.recv_timeout(Duration::from_millis(100)).is_err());
    drop(first);
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap(),
        "acquired"
    );
    worker.join().unwrap();
}
