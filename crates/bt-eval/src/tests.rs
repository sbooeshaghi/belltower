use crate::storage;
use crate::*;
use bt_core::*;
use bt_session::{
    PortableSessionBundleExporter, PortableSessionBundleImporter, SqliteSessionStore,
};
use serde_json::json;
use std::collections::BTreeMap;

fn task() -> Task {
    serde_json::from_value(json!({"version":1,"id":"test","prompt":"Say OK","rubric":[{"id":"exact","description":"Answer OK","max_score":2,"check":{"kind":"answer_equals","expected":"OK"}}]})).unwrap()
}
fn grade() -> Grade {
    Grade {
        scores: vec![Score {
            criterion: "exact".into(),
            score: 2,
            reason: "Task answer is exactly OK".into(),
        }],
        summary: "Correct".into(),
    }
}

#[test]
fn task_and_rubric_reject_ambiguous_or_escaping_inputs() {
    let mut t = task();
    t.validate().unwrap();
    t.rubric.push(t.rubric[0].clone());
    assert!(t.validate().is_err());
    t.rubric.pop();
    t.files.insert("../outside".into(), "bad".into());
    assert!(t.validate().is_err());
    for path in ["/absolute", "../parent", "nested/../../parent", "", "."] {
        assert!(relative_path(path).is_err());
    }
    relative_path("src/test.rs").unwrap();
}
#[test]
fn grades_require_exact_coverage_bounds_and_reasons() {
    let task = task();
    let mut g = grade();
    g.validate(&task).unwrap();
    g.scores[0].score = 3;
    assert!(g.validate(&task).is_err());
    g = grade();
    g.scores.push(g.scores[0].clone());
    assert!(g.validate(&task).is_err());
    g = grade();
    g.scores[0].reason.clear();
    assert!(g.validate(&task).is_err());
    assert!(Grade::parse("{\"scores\":[],\"summary\":\"fine\"}", &task).is_err());
    assert!(Grade::parse("not json", &task).is_err());
    assert!(
        Grade::parse(
            &format!("```json\n{}\n```", serde_json::to_string(&grade()).unwrap()),
            &task
        )
        .is_ok()
    );
    let fenced = format!("```json\n{}\n```", serde_json::to_string(&grade()).unwrap());
    assert_eq!(
        Grade::parse(&format!("Assessment follows.\n{fenced}\nEnd."), &task).unwrap(),
        grade()
    );
    assert!(Grade::parse(&format!("{fenced}\n{fenced}"), &task).is_err());
    assert!(Grade::parse(&fenced.replace("```json", "```python"), &task).is_err());
    assert_eq!(
        Grade::parse(
            &format!("Source:\n```python\nprint('OK')\n```\nGrade:\n{fenced}"),
            &task
        )
        .unwrap(),
        grade()
    );
    assert!(Grade::parse(&format!("{fenced}\n```json\n"), &task).is_err());
    let mut literal_fence = grade();
    literal_fence.scores[0].reason = "Observed literal ``` in the source".into();
    assert_eq!(
        Grade::parse(&serde_json::to_string(&literal_fence).unwrap(), &task).unwrap(),
        literal_fence
    );
    let mut copied = grade();
    copied.scores[0].reason="Cite concrete evidence from the outcome, message IDs, or artifact paths; explain missing evidence.".into();
    assert!(Grade::parse(&serde_json::to_string(&copied).unwrap(), &task).is_err());
    // Historical records remain readable, while new parsing rejects scaffolding.
    copied.validate(&task).unwrap();
    assert!(copied.copied_scaffolding());
    let prompt = grading_prompt(&task).unwrap();
    let template = prompt.split("RUBRIC:").next().unwrap();
    assert!(template.contains("\"score\": null"));
}
#[test]
fn seed_support_is_explicit_and_does_not_follow_model_names() {
    assert!(model_capability::supports_seed("ollama", "any-model"));
    for provider in [
        "kimi",
        "anthropic",
        "openai-chatgpt",
        "openai-compatible",
        "openai",
    ] {
        assert!(!model_capability::supports_seed(provider, "kimi-k3"));
    }
}

fn frozen_fixture(root: &std::path::Path, answer: &str) -> (Snapshot, Evidence) {
    let trial_dir = root.join("trial");
    std::fs::create_dir(&trial_dir).unwrap();
    let database = root.join("test.sqlite");
    let mut store = SqliteSessionStore::open(&database).unwrap();
    let now = serde_json::json!([2026, 293, 0, 0, 0, 0, 0, 0, 0]);
    let session: SessionRecord = serde_json::from_value(json!({
        "session_id":SessionId::new(),"project_root":root.to_str().unwrap(),"connection_id":"local","model_id":"fixture","tool_mode":"standard","settings_revision_id":1,
        "created_at":now,"updated_at":now,"status":"Active","display_name":null,"objective":null,"parent_session_id":null,"parent_branch_id":null,"parent_turn_id":null
    })).unwrap();
    let branch: BranchRecord = serde_json::from_value(json!({"branch_id":BranchId::new(),"session_id":session.session_id,"parent_branch_id":null,"parent_event_id":null,"head_event_id":null,"summary":null,"created_at":now,"is_default":true})).unwrap();
    let mut start = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Session,
        EventPayload::SessionStarted {
            project_root: root.display().to_string(),
            connection_id: "local".into(),
        },
    );
    start.attributes.insert(
        SESSION_EXECUTION_ATTRIBUTE.into(),
        json!({"seed":42,"tools_enabled":false,"load_instructions":false}),
    );
    store
        .create_session_with_events(&session, &branch, &[start])
        .unwrap();
    let answer_message = Message::text(Role::Assistant, answer);
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: answer_message.clone(),
            },
        ))
        .unwrap();
    let config = BelltowerConfig::from_embedded().unwrap();
    let provider = config
        .connections
        .iter()
        .find(|c| c.id.0 == "local")
        .unwrap()
        .clone();
    let trial = TrialSpec {
        id: "trial".into(),
        target: Target {
            connection: "local".into(),
            model: "fixture".into(),
        },
        provider,
        repeat: 0,
        requested_seed: Some(42),
        effective_seed: Some(42),
        seed_note: "fixture".into(),
    };
    let evidence = Evidence {
        task: task(),
        trial: trial.clone(),
        session: SessionRef {
            session_id: session.session_id,
            branch_id: branch.branch_id,
        },
        outcome: "completed".into(),
        answer: answer.into(),
        messages: vec![answer_message],
        task_message_count: 1,
        artifacts: BTreeMap::new(),
        artifact_errors: BTreeMap::new(),
        self_check: Some(grade()),
        self_check_error: None,
        command_checks: vec![],
    };
    storage::write_new(
        &root.join("run.json"),
        &RunManifest {
            version: 1,
            task: task(),
            trials: vec![trial],
        },
    )
    .unwrap();
    let snapshot = storage::freeze(&trial_dir, &database, &evidence).unwrap();
    (snapshot, evidence)
}
#[test]
fn frozen_evidence_roundtrips_and_reviews_remain_bound() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (snapshot, evidence) = frozen_fixture(root, "OK");
    let trial = root.join("trial");
    let messages = bt_session::read_session_bundle_messages(trial.join("frozen/trace.bt")).unwrap();
    assert_eq!(messages, evidence.messages);
    assert!(storage::freeze(&trial, &root.join("test.sqlite"), &evidence).is_err());
    assert!(review(root, "trial", "wrong", "test reviewer".into(), grade()).is_err());
    let assessment = review(
        root,
        "trial",
        &snapshot.snapshot_hash,
        "synthetic test reviewer".into(),
        grade(),
    )
    .unwrap();
    assert!(matches!(assessment.assessor, Assessor::Human { .. }));
    assert!(
        compare(root).unwrap()["trials"][0]["human_reviewed"]
            .as_bool()
            .unwrap()
    );
    let mut imported = SqliteSessionStore::open(root.join("import.sqlite")).unwrap();
    let report = imported
        .import_session_bundle_directory(trial.join("frozen/trace.bt"))
        .unwrap();
    let exported = imported
        .export_session_bundle_directory(report.session_id, root.join("reexport.bt"))
        .unwrap();
    assert_eq!(exported.bundle_hash.as_str(), snapshot.bundle_hash);
    let start = imported
        .load_all_events(report.session_id)
        .unwrap()
        .remove(0);
    assert_eq!(start.attributes[SESSION_EXECUTION_ATTRIBUTE]["seed"], 42);
    std::fs::write(trial.join("frozen/evidence.json"), b"{}").unwrap();
    assert!(compare(root).is_err());
}
#[test]
fn append_only_records_and_run_lock_prevent_overwrite() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("review.json");
    write_new(&path, &grade()).unwrap();
    assert!(write_new(&path, &grade()).is_err());
    let lock = storage::lock(temp.path()).unwrap();
    assert!(storage::lock(temp.path()).is_err());
    drop(lock);
    storage::lock(temp.path()).unwrap();
}
#[cfg(unix)]
#[test]
fn artifact_capture_rejects_symlink_escape() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "secret").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
    assert!(storage::artifact(root.path(), "escape/secret").is_err());
    assert_eq!(storage::artifact(root.path(), "missing").unwrap(), None);
}

#[test]
fn comparison_flags_disagreement_without_overwriting_judgments() {
    let root = tempfile::tempdir().unwrap();
    let (snapshot, _) = frozen_fixture(root.path(), "WRONG");
    review(
        root.path(),
        "trial",
        &snapshot.snapshot_hash,
        "synthetic test".into(),
        grade(),
    )
    .unwrap();
    let _writer = storage::lock(root.path()).unwrap();
    let report = compare(root.path()).unwrap();
    let row = &report["trials"][0];
    assert_eq!(row["checks"][0]["score"], 0);
    assert_eq!(row["self_check"]["scores"][0]["score"], 2);
    assert_eq!(row["assessments"][0]["grade"]["scores"][0]["score"], 2);
    assert_eq!(row["score_disagreements"].as_array().unwrap().len(), 2);
}

#[test]
fn executable_checks_reconstruct_only_captured_outputs_and_trusted_tests() {
    let temp = tempfile::tempdir().unwrap();
    let mut task = task();
    task.files.insert("main.py".into(), "broken starter".into());
    task.files.insert("README".into(), "input".into());
    task.artifacts.push("main.py".into());
    task.verification_files
        .insert("verify.py".into(), "trusted test".into());
    task.rubric[0].check = Some(Check::Command {
        command: "private-verifier --secret-case".into(),
        timeout_seconds: 5,
    });
    assert!(!task.runner_prompt().unwrap().contains("private-verifier"));
    assert!(!grading_prompt(&task).unwrap().contains("private-verifier"));
    let artifacts = BTreeMap::from([("main.py".into(), Some("captured code".into()))]);
    let root = temp.path().join("fresh");
    crate::checks::reconstruct(&root, &task, &artifacts).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("main.py")).unwrap(),
        "captured code"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("verify.py")).unwrap(),
        "trusted test"
    );
    let missing = temp.path().join("missing");
    crate::checks::reconstruct(&missing, &task, &BTreeMap::from([("main.py".into(), None)]))
        .unwrap();
    assert!(!missing.join("main.py").exists());
    task.verification_files
        .insert("main.py".into(), "overwrite".into());
    assert!(task.validate().is_err());
    task.verification_files.remove("main.py");
    task.verification_files
        .insert("main.py/nested".into(), "collision".into());
    assert!(task.validate().is_err());
}

#[test]
fn unavailable_or_timed_out_checks_are_unknown_not_zero_or_pass() {
    for (output, is_error, expected) in [
        (json!({"status":0}), false, "passed"),
        (json!({"status":1}), true, "failed"),
        (json!({"status":127}), true, "error"),
        (json!({"status":0,"timed_out":true}), true, "error"),
        (json!({"status":null,"cancelled":true}), true, "error"),
        (json!({"status":null}), true, "error"),
    ] {
        let result = ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new("check"),
            tool_name: "shell".into(),
            is_error,
            output,
            duration_ms: None,
        };
        assert_eq!(crate::checks::terminal_status(&result).0, expected);
    }
    let root = tempfile::tempdir().unwrap();
    let (_, mut evidence) = frozen_fixture(root.path(), "OK");
    evidence.task.rubric[0].check = Some(Check::Command {
        command: "python3 verify.py".into(),
        timeout_seconds: 10,
    });
    assert!(crate::checks::outcomes(&evidence)[0]["score"].is_null());
    evidence.command_checks.push(CommandCheckResult {
        criterion: "exact".into(),
        command: "python3 verify.py".into(),
        event_id: None,
        status: "error".into(),
        output: json!({}),
        error: Some("interrupted".into()),
    });
    assert!(crate::checks::outcomes(&evidence)[0]["score"].is_null());
}

#[test]
fn new_optional_fields_preserve_legacy_snapshot_serialization() {
    let root = tempfile::tempdir().unwrap();
    let (_, evidence) = frozen_fixture(root.path(), "OK");
    let value = serde_json::to_value(&evidence).unwrap();
    assert!(value.get("command_checks").is_none());
    assert!(value["task"].get("verification_files").is_none());
    let output = root.path().join("review.html");
    report(&[root.path().to_path_buf()], &output).unwrap();
    let html = std::fs::read_to_string(output).unwrap();
    assert!(html.contains("Review queue"));
    assert!(html.contains("belltower eval review"));
    assert!(html.contains("human review pending"));
}

#[tokio::test]
async fn freeze_only_recovery_does_not_start_unstarted_trials() {
    let root = tempfile::tempdir().unwrap();
    let (_, evidence) = frozen_fixture(root.path(), "OK");
    let mut manifest: RunManifest = read_json(&root.path().join("run.json")).unwrap();
    let mut unstarted = evidence.trial;
    unstarted.id = "unstarted".into();
    manifest.trials.push(unstarted);
    storage::replace(&root.path().join("run.json"), &manifest).unwrap();
    let client = bt_client::BelltowerClient::new_with_auth_token(
        "http://127.0.0.1:1".parse().unwrap(),
        "fixture",
    )
    .unwrap();
    recover_started(
        &client,
        &root.path().join("test.sqlite"),
        root.path(),
        std::time::Duration::from_secs(1),
    )
    .await
    .unwrap();
    assert!(!root.path().join("unstarted").exists());
}

#[test]
fn task_answer_does_not_promote_progress_or_reasoning_to_a_final_answer() {
    let mut messages = vec![
        Message::text(Role::User, "Fix the code"),
        Message::text(Role::Assistant, "Now I will test it."),
    ];
    messages.push(Message::from_part(
        Role::Assistant,
        MessagePart::Reasoning {
            text: Some("The code works".into()),
            summary: false,
            redacted: false,
            opaque_replay: None,
        },
    ));
    assert_eq!(crate::runner::answer(&messages), "");
    messages.push(Message::from_part(
        Role::Assistant,
        MessagePart::ToolCall {
            call: ToolCall {
                tool_name: "shell".into(),
                call_id: "call".into(),
                arguments: json!({}),
            },
        },
    ));
    assert_eq!(crate::runner::answer(&messages), "");
    messages.push(Message::text(Role::Assistant, "Done"));
    assert_eq!(crate::runner::answer(&messages), "Done");
}

#[test]
fn historical_answer_mismatch_is_audited_without_changing_the_snapshot() {
    let source = tempfile::tempdir().unwrap();
    let (_, mut evidence) = frozen_fixture(source.path(), "OK");
    let reasoning = Message::from_part(
        Role::Assistant,
        MessagePart::Reasoning {
            text: Some("internal only".into()),
            summary: false,
            redacted: false,
            opaque_replay: None,
        },
    );
    let database = source.path().join("test.sqlite");
    SqliteSessionStore::open(&database)
        .unwrap()
        .append_event(&EventEnvelope::new(
            evidence.session.session_id,
            evidence.session.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: reasoning.clone(),
            },
        ))
        .unwrap();
    evidence.messages.push(reasoning);
    evidence.task_message_count += 1;
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("trial")).unwrap();
    write_new(
        &root.path().join("run.json"),
        &RunManifest {
            version: 1,
            task: evidence.task.clone(),
            trials: vec![evidence.trial.clone()],
        },
    )
    .unwrap();
    let snapshot = storage::freeze(&root.path().join("trial"), &database, &evidence).unwrap();
    let report = compare(root.path()).unwrap();
    let row = &report["trials"][0];
    assert_eq!(row["answer"], "OK");
    assert_eq!(row["task_answer"], "");
    assert!(row["answer_warning"].is_string());
    assert_eq!(row["checks"][0]["score"], 0);
    assert_eq!(row["snapshot_hash"], snapshot.snapshot_hash);
    assert_eq!(
        storage::load_frozen(&root.path().join("trial"))
            .unwrap()
            .1
            .answer,
        "OK"
    );
}
