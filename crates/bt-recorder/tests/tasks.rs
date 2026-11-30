use bt_recorder::{Format, Recorder, verify};
use serde_json::json;
use std::{fs, io::Write, path::Path};
use tempfile::tempdir;
fn codex(path: &Path, id: &str, parent: Option<&str>) {
    let source = parent
        .map(|p| json!({"subagent":{"thread_spawn":{"parent_thread_id":p}}}))
        .unwrap_or(json!("exec"));
    fs::write(
        path,
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":{"id":id,"source":source}})
        ),
    )
    .unwrap();
}
fn append(path: &Path, value: serde_json::Value) {
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{value}"
    )
    .unwrap();
}
fn claude(path: &Path, owner: &str, agent: Option<&str>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut value = json!({"type":"user","sessionId":owner,"message":{"role":"user","content":"Fix the known bug"}});
    if let Some(agent) = agent {
        value["agentId"] = json!(agent);
        value["isSidechain"] = json!(true);
    }
    fs::write(path, format!("{value}\n")).unwrap();
}
#[test]
fn codex_discovers_late_nested_children_and_excludes_unrelated() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    codex(&root, "root", None);
    codex(&dir.path().join("unrelated.jsonl"), "unrelated", None);
    let db = dir.path().join("db");
    let mut r = Recorder::open(&db).unwrap();
    let first = r.attach_task(&root, Format::Auto, None).unwrap();
    assert_eq!(first.task.members.len(), 1);
    let child = dir.path().join("child.jsonl");
    codex(&child, "child", Some("root"));
    let grand = dir.path().join("a-grand.jsonl");
    codex(&grand, "grand", Some("child"));
    fs::OpenOptions::new()
        .append(true)
        .open(&grand)
        .unwrap()
        .write_all(b"{\"partial\":")
        .unwrap();
    drop(r);
    let mut r = Recorder::open(&db).unwrap();
    let next = r.attach_task(&root, Format::Auto, None).unwrap();
    assert_eq!(next.root, first.root);
    assert_eq!(next.task.members.len(), 3);
    assert_eq!(r.list().unwrap().len(), 3);
    let child = next
        .task
        .members
        .iter()
        .find(|m| m.identity.id.as_deref() == Some("child"))
        .unwrap();
    let grand = next
        .task
        .members
        .iter()
        .find(|m| m.identity.id.as_deref() == Some("grand"))
        .unwrap();
    assert_eq!(grand.parent, Some(child.session_id));
    assert!(bt_recorder::timeline(&r.load(grand.session_id).unwrap()).incomplete_tail);
    assert!(
        r.attach_task(&root, Format::Auto, None)
            .unwrap()
            .captures
            .iter()
            .all(|c| c.added_bytes == 0)
    );
}
#[test]
fn claude_uses_owner_and_explicit_delegator_without_confusing_parent_uuid() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("owner.jsonl");
    claude(&root, "owner", None);
    let child = dir.path().join("owner/subagents/agent-a.jsonl");
    claude(&child, "owner", Some("a"));
    let grand = dir.path().join("owner/subagents/agent-b.jsonl");
    claude(&grand, "owner", Some("b"));
    append(
        &child,
        json!({"sessionId":"owner","agentId":"a","toolUseResult":{"agentId":"b"},"parentUuid":"message-not-session"}),
    );
    claude(
        &dir.path().join("owner/subagents/agent-wrong.jsonl"),
        "other-owner",
        Some("wrong"),
    );
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let task = r.attach_task(&root, Format::Auto, None).unwrap().task;
    assert_eq!(task.members.len(), 3);
    let a = task
        .members
        .iter()
        .find(|m| m.identity.id.as_deref() == Some("owner/agent/a"))
        .unwrap();
    let b = task
        .members
        .iter()
        .find(|m| m.identity.id.as_deref() == Some("owner/agent/b"))
        .unwrap();
    assert_eq!(a.parent, Some(task.root));
    assert!(a.relationship.contains("immediate delegator not recorded"));
    assert_eq!(b.parent, Some(a.session_id));
    assert_eq!(b.relationship, "recorded delegation result");
}
#[test]
fn missing_children_are_visible_and_duplicates_rejected() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    codex(&root, "root", None);
    append(
        &root,
        json!({"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"spawn"}}),
    );
    append(
        &root,
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"spawn","output":"{\"agent_id\":\"missing\"}"}}),
    );
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let task = r.attach_task(&root, Format::Auto, None).unwrap().task;
    assert!(task.warnings.iter().any(|w| w.contains("missing")));
    codex(&dir.path().join("child1.jsonl"), "same", Some("root"));
    codex(&dir.path().join("child2.jsonl"), "same", Some("root"));
    assert!(
        r.attach_task(&root, Format::Auto, None)
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );
}
#[test]
fn task_roundtrip_preserves_each_trace_and_rejects_tampering() {
    for format in [Format::Codex, Format::Claude] {
        let dir = tempdir().unwrap();
        let root = dir.path().join("root.jsonl");
        if format == Format::Codex {
            codex(&root, "root", None);
            codex(&dir.path().join("child.jsonl"), "child", Some("root"));
        } else {
            claude(&root, "root", None);
            claude(
                &dir.path().join("root/subagents/agent-child.jsonl"),
                "root",
                Some("child"),
            );
        }
        let mut r = Recorder::open(&dir.path().join("db")).unwrap();
        let task = r.attach_task(&root, format, None).unwrap().task;
        let share = dir.path().join("task");
        let frozen = r.share_task(task.root, &share).unwrap();
        let html = fs::read_to_string(share.join("index.html")).unwrap();
        assert!(html.contains("One task, 2 sessions"));
        assert!(html.contains("Search across sessions"));
        fs::remove_file(&root).unwrap(); // Import must not consult source paths.
        let mut imported = Recorder::open(&dir.path().join("import")).unwrap();
        // Destination-local sequence numbers differ, but portable task identity
        // must not depend on those numbers or on session import order.
        let other = dir.path().join("other.jsonl");
        if format == Format::Codex {
            codex(&other, "unrelated", None);
        } else {
            claude(&other, "unrelated", None);
        }
        imported.attach(&other, format).unwrap();
        // Simulate interruption between session imports by importing one member first.
        imported
            .import(
                &share
                    .join("sessions")
                    .join(task.members[1].session_id.to_string()),
            )
            .unwrap();
        assert_eq!(
            imported.import(&share).unwrap().snapshot_hash,
            frozen.snapshot_hash
        );
        assert_eq!(imported.task(task.root).unwrap(), task);
        for member in &task.members {
            assert_eq!(
                imported.load(member.session_id).unwrap().bytes,
                r.load(member.session_id).unwrap().bytes
            );
        }
        let again = dir.path().join("again");
        assert_eq!(
            imported
                .share_task(task.root, &again)
                .unwrap()
                .snapshot_hash,
            frozen.snapshot_hash
        );
        imported.import(&share).unwrap();
        fs::write(share.join("task.json"), b"{}").unwrap();
        assert!(verify(&share).is_err());
        let mut untouched = Recorder::open(&dir.path().join("untouched")).unwrap();
        assert!(untouched.import(&share).is_err());
        assert!(untouched.list().unwrap().is_empty());
    }
}
#[cfg(unix)]
#[test]
fn discovery_does_not_follow_symlinks() {
    let dir = tempdir().unwrap();
    let external = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    codex(&root, "root", None);
    codex(&external.path().join("child.jsonl"), "child", Some("root"));
    std::os::unix::fs::symlink(external.path(), dir.path().join("linked")).unwrap();
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    assert_eq!(
        r.attach_task(&root, Format::Auto, None)
            .unwrap()
            .task
            .members
            .len(),
        1
    );
}

#[test]
fn partial_claude_sidecar_is_captured_before_identity_is_readable() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    claude(&root, "root", None);
    let child = dir.path().join("root/subagents/agent-a.jsonl");
    fs::create_dir_all(child.parent().unwrap()).unwrap();
    fs::write(&child, b"{\"type\":\"user\",").unwrap();
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let first = r.attach_task(&root, Format::Auto, None).unwrap();
    assert_eq!(first.task.members.len(), 2);
    assert_eq!(first.task.warnings.len(), 1);
    let child_id = first
        .task
        .members
        .iter()
        .find(|m| m.parent.is_some())
        .unwrap()
        .session_id;
    assert_eq!(r.load(child_id).unwrap().bytes, fs::read(&child).unwrap());
    fs::OpenOptions::new().append(true).open(&child).unwrap().write_all(b"\"sessionId\":\"root\",\"agentId\":\"a\",\"message\":{\"role\":\"user\",\"content\":\"test\"}}\n").unwrap();
    let next = r.attach_task(&root, Format::Auto, None).unwrap();
    assert_eq!(next.task.members.len(), 2);
    assert!(next.task.warnings.is_empty());
    assert!(
        next.task
            .members
            .iter()
            .any(|m| m.session_id == child_id && m.identity.id.as_deref() == Some("root/agent/a"))
    );
}

#[test]
fn named_codex_children_and_cycles_are_checked() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    codex(&root, "root", None);
    append(
        &root,
        json!({"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"s"}}),
    );
    append(
        &root,
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"s","output":"{\"task_name\":\"/root/fix\"}"}}),
    );
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    assert_eq!(
        r.attach_task(&root, Format::Auto, None)
            .unwrap()
            .task
            .warnings
            .len(),
        1
    );
    let child = dir.path().join("child.jsonl");
    fs::write(&child,format!("{}\n",json!({"type":"session_meta","payload":{"id":"child","agent_path":"/root/fix","source":{"subagent":{"thread_spawn":{"parent_thread_id":"root"}}}}}))).unwrap();
    assert!(
        r.attach_task(&root, Format::Auto, None)
            .unwrap()
            .task
            .warnings
            .is_empty()
    );
    let owner = dir.path().join("owner.jsonl");
    claude(&owner, "owner", None);
    let a = dir.path().join("owner/subagents/agent-a.jsonl");
    claude(&a, "owner", Some("a"));
    let b = dir.path().join("owner/subagents/agent-b.jsonl");
    claude(&b, "owner", Some("b"));
    append(
        &a,
        json!({"sessionId":"owner","agentId":"a","toolUseResult":{"agentId":"b"}}),
    );
    append(
        &b,
        json!({"sessionId":"owner","agentId":"b","toolUseResult":{"agentId":"a"}}),
    );
    assert!(
        r.attach_task(&owner, Format::Auto, None)
            .unwrap_err()
            .to_string()
            .contains("cyclic")
    );
}

#[test]
fn task_import_checks_graph_evidence_and_all_conflicts_before_writing() {
    use sha2::{Digest, Sha256};
    fn hash(bytes: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(bytes))
    }
    let dir = tempdir().unwrap();
    let root = dir.path().join("root.jsonl");
    let child = dir.path().join("child.jsonl");
    codex(&root, "root", None);
    codex(&child, "child", Some("root"));
    let mut r = Recorder::open(&dir.path().join("db")).unwrap();
    let task = r.attach_task(&root, Format::Auto, None).unwrap().task;
    let package = dir.path().join("share");
    r.share_task(task.root, &package).unwrap();
    let child_id = task
        .members
        .iter()
        .find(|m| m.parent.is_some())
        .unwrap()
        .session_id;
    let mut destination = Recorder::open(&dir.path().join("destination")).unwrap();
    destination
        .import(&package.join("sessions").join(child_id.to_string()))
        .unwrap();
    append(
        &child,
        json!({"type":"extra","payload":{"text":"later evidence"}}),
    );
    destination.attach(&child, Format::Auto).unwrap();
    assert!(
        destination
            .import(&package)
            .unwrap_err()
            .to_string()
            .contains("conflicts")
    );
    assert_eq!(destination.list().unwrap().len(), 1);
    // A self-consistent inventory alone cannot authorize fabricated graph facts.
    let mut forged: serde_json::Value =
        serde_json::from_slice(&fs::read(package.join("task.json")).unwrap()).unwrap();
    forged["members"][0]["source_hash"] = json!("sha256:invented");
    let bytes = serde_json::to_vec_pretty(&forged).unwrap();
    fs::write(package.join("task.json"), &bytes).unwrap();
    let mut share: serde_json::Value =
        serde_json::from_slice(&fs::read(package.join("share.json")).unwrap()).unwrap();
    share["files"]["task.json"] = json!({"bytes":bytes.len(),"hash":hash(&bytes)});
    share["snapshot_hash"] = json!(hash(
        &serde_json::to_vec(&json!([1, share["files"]])).unwrap()
    ));
    fs::write(
        package.join("share.json"),
        serde_json::to_vec(&share).unwrap(),
    )
    .unwrap();
    assert!(verify(&package).is_ok()); // Byte integrity; source semantics checked on import.
    let mut empty = Recorder::open(&dir.path().join("empty")).unwrap();
    assert!(
        empty
            .import(&package)
            .unwrap_err()
            .to_string()
            .contains("graph differs")
    );
    assert!(empty.list().unwrap().is_empty());
}
