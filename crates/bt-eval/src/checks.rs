//! Executable checks use captured outputs and the canonical operator tool path.
use crate::{storage, *};
use bt_client::BelltowerClient;
use bt_core::{EventPayload, ToolResultEnvelope};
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
        Some(126 | 127) | None => (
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
        if interrupted {
            result.error = Some("check not completed before interruption; not replayed".into());
            let intent_path = dir.join("checks").join(format!("{index}.intent.json"));
            if intent_path.exists() {
                let intent: Value = storage::read_json(&intent_path)?;
                let command = intent["command"]
                    .as_str()
                    .ok_or("check intent command missing")?;
                // Operator shell requests are bounded but not model turns.
                // Settle the original request before freezing, without replay.
                let deadline =
                    tokio::time::Instant::now() + Duration::from_secs(timeout_seconds + 5);
                loop {
                    let events = client.all_session_events(session.session_id).await?;
                    if let Some((event, terminal)) =
                        events.iter().rev().find_map(|event| match &event.payload {
                            EventPayload::ToolExecutionFinished {
                                tool_name, result, ..
                            } if tool_name == "shell" && result.output["command"] == command => {
                                Some((event, result))
                            }
                            _ => None,
                        })
                    {
                        result.event_id = Some(event.event_id);
                        result.output = terminal.output.clone();
                        break;
                    }
                    let requested = events.iter().any(|event| {
                        matches!(&event.payload,
                        EventPayload::ToolCallRequested { tool_name, arguments, .. }
                            if tool_name == "shell" && arguments["command"] == command)
                    });
                    if !requested || tokio::time::Instant::now() >= deadline {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        } else {
            let execution = async {
                fs::create_dir_all(dir.join("checks"))?;
                let workspace = dir.join("checks").join(uuid::Uuid::new_v4().to_string());
                reconstruct(&workspace, task, artifacts)?;
                let command = format!(
                    "cd {} && {}",
                    shell_quote(&workspace.canonicalize()?.to_string_lossy()),
                    command
                );
                storage::write_new(&dir.join("checks").join(format!("{index}.intent.json")),
                    &json!({"command":command,"timeout_seconds":timeout_seconds,"criterion":criterion.id}))?;
                client
                    .run_shell_command(
                        session.session_id,
                        &bt_protocol::RunShellCommandRequest {
                            branch_id: session.branch_id,
                            raw_input: format!("eval check {} / {}", task.id, criterion.id),
                            command: command.clone(),
                            timeout_seconds: Some(*timeout_seconds),
                        },
                    )
                    .await?;
                let events = client
                    .all_session_events(session.session_id).await?;
                let (event, terminal) = events
                    .iter()
                    .rev()
                    .find_map(|event| match &event.payload {
                        EventPayload::ToolExecutionFinished {
                            tool_name, result, ..
                        } if tool_name == "shell" && result.output["command"] == command => {
                            Some((event, result))
                        }
                        _ => None,
                    })
                    .ok_or("check has no matching committed terminal tool event")?;
                result.event_id = Some(event.event_id);
                let (status, error) = terminal_status(terminal);
                result.status = status.into();
                result.error = error;
                result.output = terminal.output.clone();
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            }
            .await;
            if let Err(error) = execution {
                result.error = Some(error.to_string());
            }
        }
        storage::write_new(&record, &result)?;
        results.push(result);
    }
    Ok(results)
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
