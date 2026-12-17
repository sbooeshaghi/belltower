//! Executable checks use captured outputs and the canonical operator tool path.
use crate::{storage, *};
use bt_client::BelltowerClient;
use bt_core::{EventId, EventPayload, ToolResultEnvelope};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, time::Duration};

pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(crate) fn reconstruct(
    root: &Path,
    task: &Task,
    artifacts: &BTreeMap<String, Option<String>>,
) -> Result<()> {
    task.validate()?;
    fs::create_dir(root)?;
    // Never fall back to starter code when a selected output is missing.
    for (path, content) in task
        .files
        .iter()
        .filter(|(p, _)| !task.artifacts.contains(p))
        .chain(
            artifacts
                .iter()
                .filter_map(|(p, text)| text.as_ref().map(|t| (p, t))),
        )
        .chain(task.verification_files.iter())
    {
        relative_path(path)?;
        let path = root.join(path);
        fs::create_dir_all(path.parent().ok_or("file needs parent")?)?;
        fs::write(path, content)?;
    }
    Ok(())
}

pub(crate) fn terminal_status(result: &ToolResultEnvelope) -> (&'static str, Option<String>) {
    let output = &result.output;
    if output["timed_out"] == true || output["cancelled"] == true {
        return (
            "error",
            Some("check timed out or was cancelled; no conclusive test result".into()),
        );
    }
    match output["status"].as_i64() {
        Some(0) if !result.is_error => ("passed", None),
        Some(126 | 127 | 9009) | None => (
            "error",
            Some("check could not execute; inspect tool output".into()),
        ),
        Some(_) => ("failed", None),
    }
}

pub(crate) async fn run_checks(
    client: &BelltowerClient,
    session: &SessionRef,
    dir: &Path,
    task: &Task,
    artifacts: &BTreeMap<String, Option<String>>,
    interrupted: bool,
) -> Result<Vec<CommandCheckResult>> {
    let mut results = Vec::new();
    for (index, criterion) in task.rubric.iter().enumerate() {
        let Some(Check::Command {
            command,
            timeout_seconds,
        }) = &criterion.check
        else {
            continue;
        };
        let record = dir.join("checks").join(format!("{index}.json"));
        if record.exists() {
            let result: CommandCheckResult = storage::read_json(&record)?;
            if result.criterion != criterion.id || result.command != *command {
                return Err("check record differs from task definition".into());
            }
            results.push(result);
            continue;
        }
        let mut result = CommandCheckResult {
            criterion: criterion.id.clone(),
            command: command.clone(),
            event_id: None,
            status: "error".into(),
            output: Value::Null,
            error: None,
        };
        let intent_path = dir.join("checks").join(format!("{index}.intent.json"));
        let execution = async {
            let (command, submission) = if interrupted {
                if !intent_path.exists() {
                    return Ok(None);
                }
                let intent: Value = storage::read_json(&intent_path)?;
                let command = intent["command"]
                    .as_str()
                    .ok_or("check intent command missing")?;
                (command.to_owned(), Ok(()))
            } else {
                let checks = dir.join("checks");
                fs::create_dir_all(&checks)?;
                let name = uuid::Uuid::new_v4().to_string();
                reconstruct(&checks.join(&name), task, artifacts)?;
                let command = in_check_workspace(&name, command);
                storage::write_new(
                    &intent_path,
                    &json!({"command": command, "timeout_seconds": timeout_seconds, "criterion": criterion.id}),
                )?;
                let submission = client
                    .run_shell_command(
                        session.session_id,
                        &bt_protocol::RunShellCommandRequest {
                            branch_id: session.branch_id,
                            raw_input: format!("eval check {} / {}", task.id, criterion.id),
                            command: command.clone(),
                            timeout_seconds: Some(*timeout_seconds),
                        },
                    )
                    .await
                    .map(|_| ());
                (command, submission)
            };
            let terminal = settle_check(client, session, &command, *timeout_seconds).await?;
            if terminal.is_none() {
                submission?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(terminal)
        }
        .await;
        match execution {
            Ok(Some((event_id, terminal))) => {
                let (status, error) = terminal_status(&terminal);
                result.event_id = Some(event_id);
                result.status = status.into();
                result.error = error;
                result.output = terminal.output;
            }
            Ok(None) => {
                result.error = Some(if interrupted {
                    "check not completed before interruption; not replayed".into()
                } else {
                    "check has no matching committed terminal tool event".into()
                });
            }
            Err(error) if interrupted => return Err(error),
            Err(error) => result.error = Some(error.to_string()),
        }
        storage::write_new(&record, &result)?;
        results.push(result);
    }
    Ok(results)
}

// The trial session starts in the sibling `workspace` directory. Only the
// generated UUID crosses the shell boundary, regardless of the run path.
fn in_check_workspace(name: &str, command: &str) -> String {
    if cfg!(windows) {
        format!("cd /d \"..\\checks\\{name}\" || exit /b 126\r\n{command}")
    } else {
        format!("cd ../checks/{name} || exit 126\n{command}")
    }
}

async fn settle_check(
    client: &BelltowerClient,
    session: &SessionRef,
    command: &str,
    timeout_seconds: u64,
) -> Result<Option<(EventId, ToolResultEnvelope)>> {
    // A lost response may follow a durable admission. Read the same call's
    // terminal from the journal and give an admitted request time to settle.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds + 5);
    loop {
        let events = client.all_session_events(session.session_id).await?;
        let branch = events.iter().filter(|e| e.branch_id == session.branch_id);
        let call_id = branch.clone().rev().find_map(|event| match &event.payload {
            EventPayload::ToolCallRequested {
                call_id,
                tool_name,
                arguments,
            } if event.turn_id.is_none()
                && tool_name == "shell"
                && arguments["command"] == command =>
            {
                Some(call_id)
            }
            _ => None,
        });
        let Some(call_id) = call_id else {
            return Ok(None);
        };
        if let Some(terminal) = branch.rev().find_map(|event| match &event.payload {
            EventPayload::ToolExecutionFinished {
                call_id: finished,
                tool_name,
                result,
            } if event.turn_id.is_none() && finished == call_id && tool_name == "shell" => {
                Some((event.event_id, result.clone()))
            }
            _ => None,
        }) {
            return Ok(Some(terminal));
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub(crate) fn outcomes(evidence: &Evidence) -> Vec<Value> {
    evidence.task.rubric.iter().filter_map(|criterion| {
        let check = criterion.check.as_ref()?;
        let (passed, detail) = match check {
            Check::AnswerEquals { expected } => (Some(crate::runner::answer(&evidence.messages[..evidence.task_message_count]) == *expected), Value::Null),
            Check::FileEquals { path, expected } => (Some(evidence.artifacts.get(path).and_then(|s| s.as_ref()) == Some(expected)), Value::Null),
            Check::Command { .. } => {
                let result = evidence.command_checks.iter().find(|r| r.criterion == criterion.id);
                let passed = result.and_then(|r| match r.status.as_str() { "passed" => Some(true), "failed" => Some(false), _ => None });
                (passed, serde_json::to_value(result).expect("check record"))
            }
        };
        Some(json!({"criterion": criterion.id, "passed": passed, "score": passed.map(|p| if p { criterion.max_score } else { 0 }), "max_score": criterion.max_score, "detail": detail}))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::get};
    use bt_core::{BranchId, SessionId, SpanKind, ToolCallId};
    use bt_protocol::SessionEventsResponse;

    #[tokio::test]
    async fn interrupted_checks_keep_committed_dispositions_without_resubmitting() {
        let temp = tempfile::tempdir().unwrap();
        let session = SessionRef {
            session_id: SessionId::new(),
            branch_id: BranchId::new(),
        };
        let mut task: Task = serde_json::from_value(json!({
            "version": 1, "id": "recover-check", "prompt": "Complete the trial",
            "rubric": []
        }))
        .unwrap();
        let mut events = Vec::new();
        let mut terminals = Vec::new();
        for (index, (expected, code, timed_out)) in [
            ("passed", Some(0), false),
            ("failed", Some(1), false),
            ("error", None, true),
        ]
        .into_iter()
        .enumerate()
        {
            let command = format!("check {expected}");
            task.rubric.push(
                serde_json::from_value(json!({
                    "id": expected, "description": expected, "max_score": 1,
                    "check": {"kind": "command", "command": command, "timeout_seconds": 1}
                }))
                .unwrap(),
            );
            storage::write_new(
                &temp
                    .path()
                    .join("checks")
                    .join(format!("{index}.intent.json")),
                &json!({"command": command}),
            )
            .unwrap();
            let call_id = ToolCallId::new(format!("call-{index}"));
            let mut request = bt_core::EventEnvelope::new(
                session.session_id,
                session.branch_id,
                SpanKind::Tool,
                EventPayload::ToolCallRequested {
                    call_id: call_id.clone(),
                    tool_name: "shell".into(),
                    arguments: json!({"command": command}),
                },
            );
            request.seq_id = Some(2 * index as i64 + 1);
            let output = json!({"status": code, "timed_out": timed_out, "stdout": expected});
            let mut terminal = bt_core::EventEnvelope::new(
                session.session_id,
                session.branch_id,
                SpanKind::Tool,
                EventPayload::ToolExecutionFinished {
                    call_id: call_id.clone(),
                    tool_name: "shell".into(),
                    result: ToolResultEnvelope {
                        call_id,
                        tool_name: "shell".into(),
                        output: output.clone(),
                        is_error: expected != "passed",
                        duration_ms: None,
                        images: Vec::new(),
                    },
                },
            );
            terminal.seq_id = Some(2 * index as i64 + 2);
            terminals.push((expected, terminal.event_id, output));
            events.extend([request, terminal]);
        }
        let response = SessionEventsResponse {
            session_id: session.session_id,
            last_seq_id: events.last().unwrap().seq_id,
            events,
        };
        // The controller lost its check sidecars after the existing shell calls
        // committed. The fake server has only the read route, no shell endpoint.
        let router = Router::new().route(
            "/sessions/{session}/events",
            get(move || async { Json(response) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = BelltowerClient::new_with_auth_token(
            format!("http://{}/", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            "test",
        )
        .unwrap();
        let server = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
        for _ in 0..2 {
            let results = run_checks(
                &client,
                &session,
                temp.path(),
                &task,
                &BTreeMap::new(),
                true,
            )
            .await
            .unwrap();
            assert_eq!(results.len(), terminals.len());
            for (result, (expected, id, output)) in results.iter().zip(&terminals) {
                assert_eq!(&result.status, expected);
                assert_eq!(result.event_id.as_ref(), Some(id));
                assert_eq!(&result.output, output);
                assert_eq!(result.error.is_some(), *expected == "error");
            }
        }
        server.abort();
    }

    #[test]
    fn check_command_reads_reconstructed_files_under_a_run_path_with_spaces() {
        let run = tempfile::Builder::new()
            .prefix("eval run ")
            .tempdir()
            .unwrap();
        let workspace = run.path().join("workspace");
        let checks = run.path().join("checks");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&checks).unwrap();
        let mut fixture = serde_json::from_value::<Task>(json!({
            "version": 1, "id": "cwd", "prompt": "Generate evidence",
            "rubric": [{"id": "content", "description": "Check content", "max_score": 1}]
        }))
        .unwrap();
        fixture
            .verification_files
            .insert("fixture.txt".into(), "evidence".into());
        reconstruct(&checks.join("reconstruction"), &fixture, &BTreeMap::new()).unwrap();
        let output = if cfg!(windows) {
            let script = run.path().join("check.cmd");
            fs::write(
                &script,
                format!(
                    "@echo off\r\n{}",
                    in_check_workspace("reconstruction", "type fixture.txt")
                ),
            )
            .unwrap();
            std::process::Command::new("cmd.exe")
                .args(["/D", "/C", "..\\check.cmd"])
                .current_dir(&workspace)
                .output()
        } else {
            std::process::Command::new("/bin/sh")
                .args([
                    "-lc",
                    &in_check_workspace("reconstruction", "cat fixture.txt"),
                ])
                .current_dir(&workspace)
                .output()
        }
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"evidence");
    }
}
