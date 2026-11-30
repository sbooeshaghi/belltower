//! Recovery closes interrupted grader attempts without repeating inference.
use crate::{runner, storage, *};
use bt_client::BelltowerClient;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Serialize, Deserialize)]
struct GraderIntent {
    snapshot_hash: String,
    target: Target,
    session: Option<SessionRef>,
}

pub(crate) async fn recover_graders(
    client: &BelltowerClient,
    database: &Path,
    dir: &Path,
    run: &RunManifest,
) -> Result<()> {
    let mut errors = Vec::new();
    for trial in &run.trials {
        let trial_dir = dir.join(&trial.id);
        let graders = trial_dir.join("graders");
        if !graders.exists() {
            continue;
        }
        let (snapshot, _) = storage::load_frozen(&trial_dir)?;
        for entry in fs::read_dir(graders)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let assessment_path = trial_dir.join("assessments").join(format!("{id}.json"));
            if assessment_path.exists() {
                continue;
            }
            let result: Result<()> = async {
                let grader_dir = entry.path();
                let mut intent: GraderIntent = storage::read_json(&grader_dir.join("intent.json"))?;
                if intent.snapshot_hash != snapshot.snapshot_hash { return Err("grader intent targets a different snapshot".into()); }
                if intent.session.is_none() {
                    let name = format!("eval:grader:{id}");
                    let matches: Vec<_> = client.list_sessions().await?.sessions.into_iter().filter(|s| s.display_name.as_deref() == Some(&name)).collect();
                    if matches.len() != 1 { return Err("interrupted grader has no unique server session; retained as unexecuted".into()); }
                    let session = &matches[0];
                    let branch = client.branches(session.session_id).await?.branches.into_iter().find(|b| b.is_default).ok_or("grader branch missing")?;
                    intent.session = Some(SessionRef { session_id: session.session_id, branch_id: branch.branch_id });
                    storage::replace(&grader_dir.join("intent.json"), &intent)?;
                }
                let session = intent.session.ok_or("grader session missing")?;
                runner::stop(client, &session, "evaluation grader controller interrupted").await?;
                let trace = grader_dir.join("trace.bt");
                // Retain incomplete exports from older controllers as evidence, then freeze afresh.
                if trace.exists() && bt_session::validate_session_bundle_directory(&trace).is_err() {
                    fs::rename(&trace, grader_dir.join(format!("incomplete-{}.bt", uuid::Uuid::new_v4())))?;
                }
                let bundle_hash = if trace.exists() {
                    bt_session::validate_session_bundle_directory(&trace)?.bundle_hash.to_string()
                } else { storage::freeze_trace(database, session.session_id, &trace)?.bundle_hash.to_string() };
                let assessment = Assessment { version: VERSION, id: id.clone(), snapshot_hash: snapshot.snapshot_hash.clone(),
                    assessor: Assessor::Grader { target: intent.target, session, bundle_hash }, grade: None,
                    error: Some("grader controller interrupted; trace frozen without accepting a score".into()) };
                storage::write_new(&assessment_path, &assessment)
            }.await;
            if let Err(error) = result {
                errors.push(format!("grader {id}: {error}"));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n").into())
    }
}
