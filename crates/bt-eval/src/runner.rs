use crate::{storage, *};
use bt_client::BelltowerClient;
use bt_core::{Message, Role, SessionExecutionConfig, SessionRuntimeState, SessionToolMode};
use bt_protocol::{CancelSessionRequest, CreateSessionRequest, SendMessageRequest};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path, time::Duration};

pub struct RunOptions {
    pub targets: Vec<Target>,
    pub seeds: Vec<i64>,
    pub repeats: u32,
    pub timeout: Duration,
}
#[derive(Serialize, Deserialize)]
struct TaskResult {
    outcome: String,
    answer: String,
    task_message_count: usize,
    artifacts: BTreeMap<String, Option<String>>,
    artifact_errors: BTreeMap<String, String>,
}

pub async fn run(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    task: Task,
    options: RunOptions,
) -> Result<()> {
    task.validate()?;
    if options.repeats == 0 || options.targets.is_empty() || options.timeout.is_zero() {
        return Err("targets, repeats and timeout must be nonzero".into());
    }
    let count = options
        .targets
        .len()
        .checked_mul(options.seeds.len().max(1))
        .and_then(|n| n.checked_mul(options.repeats as usize))
        .ok_or("trial count overflow")?;
    if count > 1024 {
        return Err("one run is limited to 1024 trials".into());
    }
    let _lock = storage::lock(dir)?;
    if dir.join("run.json").exists() {
        return Err("run already exists; use eval recover or choose a new output directory".into());
    }
    let connections = client.connections().await?.connections;
    let mut trials = vec![];
    let seeds: Vec<Option<i64>> = if options.seeds.is_empty() {
        vec![None]
    } else {
        options.seeds.iter().copied().map(Some).collect()
    };
    for target in options.targets {
        let provider = connections
            .iter()
            .find(|c| c.id.0 == target.connection)
            .ok_or("target connection not configured")?;
        if provider.provider == "claude-cli" {
            return Err(
                "native evaluations require a native provider, not an external agent CLI".into(),
            );
        }
        if target.model.trim().is_empty() {
            return Err("target model must be explicit".into());
        }
        for repeat in 0..options.repeats {
            for requested_seed in &seeds {
                let supported =
                    bt_core::model_capability::supports_seed(&provider.provider, &target.model);
                trials.push(TrialSpec {
                    id: uuid::Uuid::new_v4().to_string(),
                    target: target.clone(),
                    provider: provider.clone(),
                    repeat,
                    requested_seed: *requested_seed,
                    effective_seed: requested_seed.filter(|_| supported),
                    seed_note: if requested_seed.is_none() {
                        "not requested"
                    } else if supported {
                        "sent to provider; determinism is not guaranteed"
                    } else {
                        "omitted: provider profile has no verified seed support"
                    }
                    .into(),
                });
            }
        }
    }
    let manifest = RunManifest {
        version: VERSION,
        task,
        trials,
    };
    storage::write_new(&dir.join("run.json"), &manifest)?;
    execute(
        client,
        database,
        dir,
        &manifest,
        options.timeout,
        false,
        false,
    )
    .await
}

/// Continue unstarted trials; freeze interrupted work without silently replaying it.
pub async fn recover(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    timeout: Duration,
) -> Result<()> {
    recover_mode(client, database, dir, timeout, false).await
}

/// Freeze existing attempts while leaving the unstarted matrix untouched.
pub async fn recover_started(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    timeout: Duration,
) -> Result<()> {
    recover_mode(client, database, dir, timeout, true).await
}

async fn recover_mode(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    timeout: Duration,
    freeze_only: bool,
) -> Result<()> {
    let _lock = storage::lock(dir)?;
    let manifest: RunManifest = storage::read_json(&dir.join("run.json"))?;
    if manifest.version != VERSION {
        return Err("unsupported run version".into());
    }
    manifest.task.validate()?;
    let trials = execute(client, database, dir, &manifest, timeout, true, freeze_only).await;
    let graders = crate::recovery::recover_graders(client, database, dir, &manifest).await;
    trials?;
    graders
}
async fn execute(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    manifest: &RunManifest,
    timeout: Duration,
    recovery: bool,
    freeze_only: bool,
) -> Result<()> {
    let mut errors = vec![];
    for spec in &manifest.trials {
        let trial_dir = dir.join(&spec.id);
        if trial_dir.join("frozen").exists() {
            storage::load_frozen(&trial_dir)?;
            continue;
        }
        if freeze_only && !trial_dir.join("intent.json").exists() {
            continue;
        }
        fs::create_dir_all(&trial_dir)?;
        let interrupted = recovery && trial_dir.join("intent.json").exists();
        let result = run_trial(
            client,
            database,
            &trial_dir,
            &manifest.task,
            spec,
            timeout,
            interrupted,
        )
        .await;
        if let Err(error) = result {
            let detail = format!("{}: {error}", spec.id);
            storage::replace(&trial_dir.join("failure.json"), &detail)?;
            errors.push(detail);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("{} trials could not be frozen; details retained in failure.json. Use eval recover.\n{}", errors.len(), errors.join("\n")).into())
    }
}
async fn run_trial(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    task: &Task,
    spec: &TrialSpec,
    timeout: Duration,
    interrupted: bool,
) -> Result<()> {
    let workspace = dir.join("workspace");
    let intent_path = dir.join("intent.json");
    let mut intent = if interrupted {
        storage::read_json::<TrialIntent>(&intent_path)?
    } else {
        let intent = TrialIntent {
            spec: spec.clone(),
            session: None,
        };
        storage::write_new(&intent_path, &intent)?;
        fs::create_dir(&workspace)?;
        for (path, text) in &task.files {
            let path = workspace.join(path);
            fs::create_dir_all(path.parent().ok_or("fixture parent missing")?)?;
            fs::write(path, text)?;
        }
        intent
    };
    if intent.spec.id != spec.id {
        return Err("trial intent identity mismatch".into());
    }
    let name = format!("eval:runner:{}", spec.id);
    if interrupted && intent.session.is_none() {
        // Covers a lost create-session response. Never create a second runner.
        let sessions = client.list_sessions().await?.sessions;
        let mut matches = sessions
            .into_iter()
            .filter(|s| s.display_name.as_deref() == Some(&name));
        if let Some(session) = matches.next() {
            if matches.next().is_some() {
                return Err("ambiguous recovered runner sessions".into());
            }
            let branches = client.branches(session.session_id).await?.branches;
            let branch = branches
                .into_iter()
                .find(|b| b.is_default)
                .ok_or("runner default branch missing")?;
            intent.session = Some(SessionRef {
                session_id: session.session_id,
                branch_id: branch.branch_id,
            });
            storage::replace(&intent_path, &intent)?;
        } else {
            return Err("interrupted before session identity was confirmed; no matching server session. Retained as an unexecuted trial; start a new run to retry".into());
        }
    }
    if intent.session.is_none() {
        let session = create_agent(
            client,
            &workspace,
            &spec.target,
            &name,
            spec.effective_seed,
            task.tools,
            &format!("Evaluation task {} / trial {}", task.id, spec.id),
        )
        .await?;
        intent.session = Some(session);
        storage::replace(&intent_path, &intent)?;
    }
    let session = intent.session.clone().ok_or("missing session identity")?;
    if bt_session::SqliteSessionStore::open(database)?
        .load_session(session.session_id)?
        .is_none()
    {
        return Err("database does not contain the server's runner session; supply the local server database".into());
    }
    verify_execution(
        client,
        &session,
        &SessionExecutionConfig {
            seed: spec.effective_seed,
            reasoning_effort: None,
            tools_enabled: task.tools,
            load_instructions: false,
        },
    )
    .await?;
    let result_path = dir.join("task-result.json");
    let result = if interrupted {
        stop(client, &session, "evaluation controller interrupted").await?;
        if result_path.exists() {
            storage::read_json(&result_path)?
        } else {
            capture_result(client, &session, &workspace, task, "interrupted".into()).await?
        }
    } else {
        let outcome = dispatch(
            client,
            &session,
            Message::text(Role::User, task.runner_prompt()?),
            timeout,
        )
        .await?;
        let result = capture_result(client, &session, &workspace, task, outcome).await?;
        storage::write_new(&result_path, &result)?;
        result
    };
    let (mut self_check, mut self_check_error) = if !interrupted && result.outcome == "completed" {
        let before = client
            .session_messages(session.session_id)
            .await?
            .messages
            .len();
        let prompt = format!(
            "The task attempt is finished. Now self-assess your outcome against the rubric. Do not change files or redo the task.\nCAPTURED TASK ANSWER (JSON): {}\n{}",
            serde_json::to_string(&result.answer)?,
            grading_prompt(task)?
        );
        let status = dispatch(client, &session, Message::text(Role::User, prompt), timeout).await?;
        let messages = client.session_messages(session.session_id).await?.messages;
        let raw = answer(messages.get(before..).unwrap_or(&[]));
        if status == "completed" {
            match Grade::parse(&raw, task) {
                Ok(grade) => (Some(grade), None),
                Err(e) => (None, Some(e.to_string())),
            }
        } else {
            (None, Some(format!("self-check ended: {status}")))
        }
    } else {
        (
            None,
            Some("self-check not completed: interrupted or unsuccessful task execution".into()),
        )
    };
    let (after_artifacts, _) = capture_artifacts(&workspace, task);
    if after_artifacts != result.artifacts {
        self_check = None;
        self_check_error = Some(
            "self-check changed selected task outputs; original task outputs are retained".into(),
        );
    }
    let command_checks =
        crate::checks::run_checks(client, &session, dir, task, &result.artifacts, interrupted)
            .await?;
    let evidence = Evidence {
        task: task.clone(),
        trial: spec.clone(),
        session: session.clone(),
        outcome: result.outcome,
        answer: result.answer,
        messages: client.session_messages(session.session_id).await?.messages,
        task_message_count: result.task_message_count,
        artifacts: result.artifacts,
        artifact_errors: result.artifact_errors,
        self_check,
        self_check_error,
        command_checks,
    };
    storage::freeze(dir, database, &evidence)?;
    Ok(())
}
fn capture_artifacts(
    workspace: &Path,
    task: &Task,
) -> (BTreeMap<String, Option<String>>, BTreeMap<String, String>) {
    let mut artifacts = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for path in &task.artifacts {
        match storage::artifact(workspace, path) {
            Ok(value) => {
                artifacts.insert(path.clone(), value);
            }
            Err(e) => {
                artifacts.insert(path.clone(), None);
                errors.insert(path.clone(), e.to_string());
            }
        }
    }
    (artifacts, errors)
}
async fn capture_result(
    client: &BelltowerClient,
    session: &SessionRef,
    workspace: &Path,
    task: &Task,
    outcome: String,
) -> Result<TaskResult> {
    let messages = client.session_messages(session.session_id).await?.messages;
    let (artifacts, artifact_errors) = capture_artifacts(workspace, task);
    Ok(TaskResult {
        outcome,
        answer: answer(&messages),
        task_message_count: messages.len(),
        artifacts,
        artifact_errors,
    })
}
pub(crate) async fn create_agent(
    client: &BelltowerClient,
    workspace: &Path,
    target: &Target,
    name: &str,
    seed: Option<i64>,
    tools: bool,
    objective: &str,
) -> Result<SessionRef> {
    let created = client
        .create_session(&CreateSessionRequest {
            request_id: None,
            execution: Some(SessionExecutionConfig {
                seed,
                reasoning_effort: None,
                tools_enabled: tools,
                load_instructions: false,
            }),
            project_root: workspace
                .canonicalize()?
                .to_str()
                .ok_or("workspace must be UTF-8")?
                .into(),
            connection_id: bt_core::ConnectionId(target.connection.clone()),
            model_id: Some(target.model.clone()),
            tool_mode: Some(SessionToolMode::Standard),
            display_name: Some(name.into()),
            objective: Some(objective.into()),
            budget: None,
            approval_mode: Some("auto".into()),
        })
        .await?;
    Ok(SessionRef {
        session_id: created.session.session_id,
        branch_id: created.branch.branch_id,
    })
}
pub(crate) async fn verify_execution(
    client: &BelltowerClient,
    session: &SessionRef,
    expected: &SessionExecutionConfig,
) -> Result<()> {
    let events = client.all_session_events(session.session_id).await?;
    let value = events.iter().find(|e| matches!(e.payload, bt_core::EventPayload::SessionStarted { .. }))
        .and_then(|e| e.attributes.get(bt_core::SESSION_EXECUTION_ATTRIBUTE))
        .ok_or("server did not record execution policy; upgrade the server before running native evaluations")?;
    let actual: SessionExecutionConfig = serde_json::from_value(value.clone())?;
    if &actual != expected {
        return Err(
            "server execution policy does not match the requested evaluation policy".into(),
        );
    }
    Ok(())
}
pub(crate) fn answer(messages: &[Message]) -> String {
    messages
        .last()
        .filter(|m| m.role == Role::Assistant && m.tool_call().is_none())
        .map(|m| m.text_parts().collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}
pub(crate) async fn stop(
    client: &BelltowerClient,
    session: &SessionRef,
    reason: &str,
) -> Result<()> {
    client
        .cancel_session(
            session.session_id,
            &CancelSessionRequest {
                turn_id: None,
                branch_id: session.branch_id,
                reason: Some(reason.into()),
            },
        )
        .await?;
    let state = client
        .wait_for_session_settle(session.session_id, Duration::from_secs(30))
        .await?;
    if state != SessionRuntimeState::Idle {
        return Err(format!("cannot freeze an unsettled session: {state:?}").into());
    }
    Ok(())
}
pub(crate) async fn dispatch(
    client: &BelltowerClient,
    session: &SessionRef,
    message: Message,
    timeout: Duration,
) -> Result<String> {
    // Persisted message admission precedes the turn; an uncertain response is recovered, never retried.
    client
        .send_message(
            session.session_id,
            &SendMessageRequest {
                branch_id: session.branch_id,
                message,
            },
        )
        .await?;
    let state = client
        .wait_for_session_settle(session.session_id, timeout)
        .await;
    match state {
        Ok(SessionRuntimeState::Idle) => {
            let turns = client.session_turns(session.session_id).await?.turns;
            let turn = turns.last().ok_or("no turn was recorded")?;
            if turn.status.as_deref() == Some("completed")
                && turn.finish_reason.as_deref() == Some("Stop")
            {
                Ok("completed".into())
            } else {
                Ok(format!(
                    "{}:{}",
                    turn.status.as_deref().unwrap_or("unknown"),
                    turn.finish_reason.as_deref().unwrap_or("unknown")
                ))
            }
        }
        Ok(other) => {
            stop(client, session, "evaluation blocked on operator input").await?;
            Ok(format!("blocked:{other:?}"))
        }
        Err(error) => {
            stop(client, session, "evaluation timeout or connection failure").await?;
            Ok(format!("interrupted:{error}"))
        }
    }
}
