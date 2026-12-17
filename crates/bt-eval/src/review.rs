use crate::{runner, storage, *};
use bt_client::BelltowerClient;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

pub fn inspect(dir: &Path, trial: &str) -> Result<Value> {
    relative_path(trial)?;
    let (snapshot, evidence) = storage::load_frozen(&dir.join(trial))?;
    Ok(json!({"snapshot": snapshot, "evidence": evidence}))
}

/// Only an explicit human command writes a human assessment. Model output cannot choose its actor.
pub fn review(
    dir: &Path,
    trial: &str,
    expected_hash: &str,
    name: String,
    grade: Grade,
) -> Result<Assessment> {
    relative_path(trial)?;
    if name.trim().is_empty() {
        return Err("reviewer name is required".into());
    }
    let _lock = storage::lock(dir)?;
    let trial_dir = dir.join(trial);
    let (snapshot, evidence) = storage::load_frozen(&trial_dir)?;
    if snapshot.snapshot_hash != expected_hash {
        return Err("review targets a different snapshot".into());
    }
    grade.validate(&evidence.task)?;
    let assessment = Assessment {
        version: VERSION,
        id: uuid::Uuid::new_v4().to_string(),
        snapshot_hash: snapshot.snapshot_hash,
        assessor: Assessor::Human { name },
        grade: Some(grade),
        error: None,
    };
    storage::write_new(
        &trial_dir
            .join("assessments")
            .join(format!("{}.json", assessment.id)),
        &assessment,
    )?;
    Ok(assessment)
}

pub async fn grade(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    trial: &str,
    target: Target,
    timeout: Duration,
) -> Result<Assessment> {
    relative_path(trial)?;
    let _lock = storage::lock(dir)?;
    let trial_dir = dir.join(trial);
    let (snapshot, evidence) = storage::load_frozen(&trial_dir)?;
    let connection = client
        .connections()
        .await?
        .connections
        .into_iter()
        .find(|c| c.id.0 == target.connection)
        .ok_or("grader connection missing")?;
    if connection.provider == "claude-cli" {
        return Err("grader must use a native provider".into());
    }
    // Exact packet, retained in the grader trace. Never silently truncate evidence.
    let mut packet_evidence = evidence.clone();
    packet_evidence
        .messages
        .truncate(evidence.task_message_count);
    packet_evidence.self_check = None;
    packet_evidence.self_check_error = None;
    let packet = serde_json::to_string(
        &json!({"snapshot": snapshot, "task_answer": runner::answer(&packet_evidence.messages), "evidence": packet_evidence, "selection": "task messages and captured task outputs; prior scores and self-check turn excluded. task_answer is derived from the last task message; original captured evidence remains unchanged."}),
    )?;
    if packet.len() > MAX_EVIDENCE_BYTES {
        return Err("evidence exceeds the 1 MB grader packet limit; inspect manually".into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let grader_dir = trial_dir.join("graders").join(&id);
    fs::create_dir_all(&grader_dir)?;
    storage::write_new(
        &grader_dir.join("intent.json"),
        &json!({"snapshot_hash": snapshot.snapshot_hash, "session": null, "target": target}),
    )?;
    let spawned = client
        .spawn_session(
            evidence.session.session_id,
            &bt_protocol::SpawnSessionRequest {
                max_descendants: None,
                budget: None,
                participant: None,
                execution: Some(bt_core::SessionExecutionConfig {
                    seed: None,
                    reasoning_effort: None,
                    tools_enabled: false,
                    load_instructions: false,
                }),
                parent_branch_id: evidence.session.branch_id,
                parent_turn_id: None,
                objective: format!(
                    "Grade trial {trial} at frozen snapshot {}",
                    snapshot.snapshot_hash
                ),
                display_name: Some(format!("eval:grader:{id}")),
                connection_id: Some(bt_core::ConnectionId(target.connection.clone())),
                model_id: Some(target.model.clone()),
                dispatch: Some(false),
            },
        )
        .await?;
    let session = SessionRef {
        session_id: spawned.child_session.session_id,
        branch_id: spawned.child_branch.branch_id,
    };
    storage::replace(
        &grader_dir.join("intent.json"),
        &json!({"snapshot_hash": snapshot.snapshot_hash, "session": session, "target": target}),
    )?;
    runner::verify_execution(
        client,
        &session,
        &bt_core::SessionExecutionConfig {
            seed: None,
            reasoning_effort: None,
            tools_enabled: false,
            load_instructions: false,
        },
    )
    .await?;
    let prompt = format!(
        "You are an independent grader subagent. You have no tools and must evaluate only the frozen evidence.\n{}\nFROZEN EVIDENCE:\n{packet}",
        grading_prompt(&evidence.task)?
    );
    let input = bt_core::Message::text(bt_core::Role::User, prompt);
    let status = runner::dispatch(client, &session, input.clone(), timeout).await?;
    let events = client.all_session_events(session.session_id).await?;
    // The child is dedicated to one assessment. Do not let a subsequent
    // answer borrow the first turn's evidence or completion status.
    let mut turns = events.iter().filter_map(|event| match event.payload {
        bt_core::EventPayload::TurnStarted { turn_id, .. } => Some(turn_id),
        _ => None,
    });
    let turn = turns.next().filter(|_| turns.next().is_none());
    let messages: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.payload {
            bt_core::EventPayload::MessageAppended { message }
                if turn.is_some() && event.turn_id == turn =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .collect();
    let raw = runner::answer(&messages);
    let expected = messages.first().and_then(|admitted| {
        // Only the verified participant can differ from what the grader sent.
        let mut expected = input;
        expected.participant.clone_from(&admitted.participant);
        (admitted == &expected).then(|| expected.with_participant_label())
    });
    let evidence_delivered = expected.is_some_and(|expected| {
        events.iter().any(|event| match &event.payload {
            bt_core::EventPayload::TurnContextManifestRecorded { manifest }
                if event.turn_id == turn
                    && !bt_core::is_context_maintenance(manifest.llm_call_ordinal) =>
            {
                manifest
                    .request
                    .as_ref()
                    .is_some_and(|request| contains_input(request, &expected))
            }
            _ => false,
        })
    });
    let (grade, error) = if !evidence_delivered {
        (None, Some("grader did not receive the complete frozen evidence packet; inspect context manifests".into()))
    } else if status == "completed" {
        match Grade::parse(&raw, &evidence.task) {
            Ok(g) => (Some(g), None),
            Err(e) => (None, Some(e.to_string())),
        }
    } else {
        (None, Some(status))
    };
    let bundle = storage::freeze_trace(database, session.session_id, &grader_dir.join("trace.bt"))?;
    let assessment = Assessment {
        version: VERSION,
        id,
        snapshot_hash: snapshot.snapshot_hash,
        assessor: Assessor::Grader {
            target,
            session,
            bundle_hash: bundle.bundle_hash.to_string(),
        },
        grade,
        error,
    };
    storage::write_new(
        &trial_dir
            .join("assessments")
            .join(format!("{}.json", assessment.id)),
        &assessment,
    )?;
    Ok(assessment)
}

pub fn compare(dir: &Path) -> Result<Value> {
    // Immutable manifests and atomic publication make read-only comparison safe
    // while a runner or grader owns the writer lock.
    let run: RunManifest = storage::read_json(&dir.join("run.json"))?;
    let mut rows = vec![];
    for trial in &run.trials {
        relative_path(&trial.id)?;
        let trial_dir = dir.join(&trial.id);
        if !trial_dir.join("frozen").exists() {
            let error: Option<String> = if trial_dir.join("failure.json").exists() {
                Some(storage::read_json(&trial_dir.join("failure.json"))?)
            } else {
                None
            };
            rows.push(json!({"trial": trial, "status": "unfrozen", "error": error}));
            continue;
        }
        let (snapshot, evidence) = storage::load_frozen(&trial_dir)?;
        if storage::hash(&run.task)? != storage::hash(&evidence.task)?
            || storage::hash(trial)? != storage::hash(&evidence.trial)?
        {
            return Err("run definition differs from frozen trial".into());
        }
        let mut assessments = vec![];
        let assessment_dir = trial_dir.join("assessments");
        if assessment_dir.exists() {
            let mut paths = fs::read_dir(assessment_dir)?
                .map(|e| e.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            paths.sort();
            for path in paths {
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let assessment: Assessment = storage::read_json(&path)?;
                if assessment.snapshot_hash != snapshot.snapshot_hash
                    || assessment.version != VERSION
                {
                    return Err("assessment snapshot/version mismatch".into());
                }
                relative_path(&assessment.id)?;
                if path.file_stem().and_then(|s| s.to_str()) != Some(assessment.id.as_str()) {
                    return Err("assessment file identity mismatch".into());
                }
                if let Some(grade) = &assessment.grade {
                    grade.validate(&evidence.task)?;
                }
                if let Assessor::Grader { bundle_hash, .. } = &assessment.assessor {
                    let validation = bt_session::validate_session_bundle_directory(
                        trial_dir
                            .join("graders")
                            .join(&assessment.id)
                            .join("trace.bt"),
                    )?;
                    if validation.bundle_hash.as_str() != bundle_hash {
                        return Err("grader trace changed".into());
                    }
                }
                assessments.push(assessment);
            }
        }
        let mut unfinished_graders = Vec::new();
        let graders = trial_dir.join("graders");
        if graders.exists() {
            for entry in fs::read_dir(graders)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().to_string();
                if !assessments.iter().any(|a| a.id == id) {
                    let intent = entry.path().join("intent.json");
                    let intent: Option<Value> = if intent.exists() {
                        Some(storage::read_json(&intent)?)
                    } else {
                        None
                    };
                    unfinished_graders
                        .push(json!({"id": id, "status": "unfinished", "intent": intent}));
                }
            }
        }
        let checks = crate::checks::outcomes(&evidence);
        let mut score_disagreements = Vec::new();
        if let Some(grade) = &evidence.self_check {
            score_disagreements.extend(disagreements(&checks, "self_check", grade));
        }
        for assessment in &assessments {
            if let Some(grade) = &assessment.grade {
                score_disagreements.extend(disagreements(&checks, &assessment.id, grade));
            }
        }
        let mut assessment_warnings = Vec::new();
        if evidence
            .self_check
            .as_ref()
            .is_some_and(Grade::copied_scaffolding)
        {
            assessment_warnings.push(json!({"assessor":"self_check","warning":"Historical assessment copied template instructions instead of citing evidence; score retained for audit."}));
        }
        for assessment in &assessments {
            if assessment
                .grade
                .as_ref()
                .is_some_and(Grade::copied_scaffolding)
            {
                assessment_warnings.push(json!({"assessor":assessment.id,"warning":"Historical assessment copied template instructions instead of citing evidence; score retained for audit."}));
            }
        }
        let human_reviewed = assessments
            .iter()
            .any(|a| matches!(a.assessor, Assessor::Human { .. }));
        let task_answer = runner::answer(&evidence.messages[..evidence.task_message_count]);
        let answer_warning=(task_answer != evidence.answer).then_some("Historical captured answer differs from the last task message. Earlier progress text is not a final answer; the frozen snapshot is unchanged.");
        rows.push(json!({"trial": trial, "status": evidence.outcome, "snapshot_hash": snapshot.snapshot_hash, "answer": evidence.answer,
            "task_answer": task_answer, "answer_warning": answer_warning, "assessment_warnings": assessment_warnings,
            "checks": checks, "self_check": evidence.self_check, "self_check_error": evidence.self_check_error,
            "human_reviewed": human_reviewed, "assessments": assessments, "unfinished_graders": unfinished_graders, "score_disagreements": score_disagreements}));
    }
    Ok(json!({"version": VERSION, "task": run.task, "trials": rows}))
}

fn disagreements(checks: &[Value], assessor: &str, grade: &Grade) -> Vec<Value> {
    grade.scores.iter().filter_map(|score| {
        let check = checks.iter().find(|check| check["criterion"].as_str() == Some(score.criterion.as_str()))?;
        (check["score"].as_u64().is_some_and(|expected| expected != u64::from(score.score))).then(|| json!({
            "assessor": assessor, "criterion": score.criterion, "check_score": check["score"], "assessment_score": score.score, "reason": score.reason
        }))
    }).collect()
}

fn contains_input(request: &Value, expected: &bt_core::Message) -> bool {
    request
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| {
            messages.iter().any(|message| {
                serde_json::from_value::<bt_core::Message>(message.clone())
                    .is_ok_and(|m| &m == expected)
            })
        })
}

#[cfg(test)]
#[test]
fn frozen_input_requires_exact_admitted_identity_author_and_payload() {
    use bt_core::{Message, Role};
    let mut input = Message::text(Role::User, "frozen packet");
    let delivered =
        |m: &Message, expected: &Message| contains_input(&json!({"messages":[m]}), expected);
    assert!(delivered(&input, &input));
    input.participant = Some("Ada".to_string().try_into().unwrap());
    let expected = input.clone().with_participant_label();
    assert!(delivered(&expected, &expected));
    assert!(!delivered(&input, &expected));
    let mut changed = input.clone();
    changed.participant = Some("Lin".to_string().try_into().unwrap());
    assert!(!delivered(&changed.with_participant_label(), &expected));
    let mut changed = expected.clone();
    changed.message_id = bt_core::MessageId::new();
    assert!(!delivered(&changed, &expected));
    let mut truncated = expected.clone();
    truncated.parts.pop();
    assert!(!delivered(&truncated, &expected));
}
