//! Offline human review is a derived view of verified snapshots, never a score writer.
use crate::{storage, *};
use bt_core::{Message, MessagePart};
use serde_json::{Value, json};
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn pretty(value: &impl serde::Serialize) -> String {
    escape(&serde_json::to_string_pretty(value).expect("serializable review data"))
}
fn uri(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
fn link(path: &Path, label: &str) -> String {
    format!(
        "<a href=\"file://{}\">{}</a>",
        uri(&path.to_string_lossy()),
        escape(label)
    )
}
fn transcript(messages: &[Message]) -> String {
    let mut html = String::new();
    for message in messages {
        write!(
            html,
            "<article class=message><strong>{:?}</strong> <small>{}</small>",
            message.role, message.message_id
        )
        .unwrap();
        for part in &message.parts {
            match part {
                MessagePart::Text { text } => write!(html,"<pre>{}</pre>",escape(text)).unwrap(),
                MessagePart::Reasoning { text, .. } => write!(html,"<details><summary>Reasoning (not the final answer)</summary><pre>{}</pre></details>",escape(text.as_deref().unwrap_or("Opaque or redacted reasoning"))).unwrap(),
                _ => write!(html,"<pre>{}</pre>",pretty(part)).unwrap(),
            }
        }
        html.push_str("</article>");
    }
    html
}
fn needs_attention(row: &Value) -> bool {
    !row["score_disagreements"]
        .as_array()
        .is_none_or(Vec::is_empty)
        || row["status"] != "completed"
        || row["self_check_error"].is_string()
        || row["answer_warning"].is_string()
        || row["assessment_warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty())
        || row["checks"]
            .as_array()
            .is_some_and(|checks| checks.iter().any(|c| c["passed"].is_null()))
        || row["assessments"]
            .as_array()
            .is_some_and(|scores| scores.iter().any(|a| a["error"].is_string()))
        || row["unfinished_graders"]
            .as_array()
            .is_some_and(|attempts| !attempts.is_empty())
}

fn actor_label(assessment: &Value) -> String {
    let actor = &assessment["assessor"];
    if actor["kind"] == "human" {
        format!("Human {}", actor["name"].as_str().unwrap_or(""))
    } else {
        format!("Grader {}", actor["target"]["model"].as_str().unwrap_or(""))
    }
}

fn score_cell(grade: &Value, criterion: &str, observed: Option<u64>) -> String {
    let score = grade["scores"]
        .as_array()
        .and_then(|scores| scores.iter().find(|s| s["criterion"] == criterion));
    let value = score.and_then(|s| s["score"].as_u64());
    let conflict = value.zip(observed).is_some_and(|(a, b)| a != b);
    format!(
        "<td class=\"{}\" title=\"{}\">{}</td>",
        if conflict { "warn" } else { "" },
        escape(
            score
                .and_then(|s| s["reason"].as_str())
                .unwrap_or("No valid assessment")
        ),
        value.map(|s| s.to_string()).unwrap_or_else(|| "—".into())
    )
}

pub fn report(runs: &[PathBuf], out: &Path) -> Result<()> {
    if runs.is_empty() {
        return Err("report requires at least one run".into());
    }
    let mut rows = Vec::new();
    for run in runs {
        let run = run.canonicalize()?;
        let comparison = compare(&run)?;
        for row in comparison["trials"]
            .as_array()
            .ok_or("missing trial rows")?
        {
            rows.push((
                run.clone(),
                comparison["task"]["id"].as_str().unwrap_or("").to_owned(),
                row.clone(),
            ));
        }
    }
    rows.sort_by_key(|(_, _, row)| {
        (
            row["score_disagreements"]
                .as_array()
                .is_none_or(Vec::is_empty),
            !needs_attention(row),
        )
    });
    let mut html = String::from(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><title>Belltower · Coding review</title><style>
body{font:16px/1.55 system-ui,sans-serif;background:#f5f4ef;color:#192a32;margin:0}main{max-width:1120px;margin:auto;padding:36px 24px}h1{font-size:36px;margin:0}h2{font-size:23px}h3{font-size:18px}a{color:#075b71}header p{max-width:780px;color:#465962}.queue,section.trial{background:white;border:1px solid #d7dfdf;border-radius:12px;padding:24px;margin:24px 0}.attention{border-left:6px solid #bb582c!important}.badge{display:inline-block;font-size:13px;padding:3px 9px;border-radius:6px;background:#e4eeec;margin-right:8px}.warn{background:#fff0df;color:#7a3517}table{border-collapse:collapse;width:100%;font-size:14px}th,td{text-align:left;border-bottom:1px solid #dce3e4;padding:10px 8px;vertical-align:top}pre{white-space:pre-wrap;overflow-wrap:anywhere;background:#f4f7f8;padding:14px;border-radius:6px;font:13px/1.5 ui-monospace,monospace}details{margin:12px 0;border:1px solid #dbe3e5;border-radius:8px;padding:12px}summary{cursor:pointer;font-weight:600}small,.muted{color:#5c7078;font-size:13px}.message{border-left:3px solid #a5bfc5;padding-left:12px;margin:14px 0}.links{display:flex;gap:18px;flex-wrap:wrap}.snapshot{overflow-wrap:anywhere}nav ol{padding-left:22px}nav li{margin:8px 0}.columns{display:grid;grid-template-columns:1fr 1fr;gap:12px}@media(max-width:720px){.columns{grid-template-columns:1fr}main{padding:20px 12px}table{display:block;overflow:auto}}</style><main><header><span class=badge>BELLTOWER / LOCAL EVALUATIONS</span><h1>Review the code. Follow the evidence.</h1><p>Disagreements and incomplete assessments appear first. Execution status, test outcomes and model judgments are separate. All scores remain unchanged; only you can submit a human review.</p></header><nav class=queue><h2>Review queue</h2><ol>"#,
    );
    for (index, (_, task, row)) in rows.iter().enumerate() {
        let target = &row["trial"]["target"];
        let conflicts = row["score_disagreements"].as_array().map_or(0, Vec::len);
        let checks = row["checks"].as_array();
        let passed = checks.map_or(0, |cs| cs.iter().filter(|c| c["passed"] == true).count());
        let total = checks.map_or(0, Vec::len);
        let grader_errors = row["assessments"].as_array().map_or(0, |assessments| {
            assessments
                .iter()
                .filter(|a| a["error"].is_string())
                .count()
        });
        write!(html,"<li><a href=\"#trial-{index}\">{} · {} · seed {}</a> <span class=badge>{passed}/{total} checks passed</span> <span class=\"badge {}\">{conflicts} conflicts · {grader_errors} failed assessments</span> <small>{}</small></li>",escape(task),escape(target["model"].as_str().unwrap_or("")),row["trial"]["requested_seed"],if needs_attention(row){"warn"}else{""},if row["human_reviewed"]==true{"human reviewed"}else{"human review pending"}).unwrap();
    }
    html.push_str("</ol></nav>");
    for (index, (run, task, row)) in rows.iter().enumerate() {
        let id = row["trial"]["id"].as_str().ok_or("missing trial id")?;
        let dir = run.join(id);
        write!(html,"<section id=\"trial-{index}\" class=\"trial {}\"><h2>{} · {}</h2><p class=muted>Trial {} · requested seed {} / effective {} · repeat {}</p>",if needs_attention(row){"attention"}else{""},escape(task),escape(row["trial"]["target"]["model"].as_str().unwrap_or("")),escape(id),row["trial"]["requested_seed"],row["trial"]["effective_seed"],row["trial"]["repeat"]).unwrap();
        if row["status"] == "unfrozen" {
            write!(html, "<pre>{}</pre></section>", pretty(row)).unwrap();
            continue;
        }
        let (snapshot, evidence) = storage::load_frozen(&dir)?;
        write!(html,"<p>Execution: <strong>{}</strong> · Human review: <strong>{}</strong></p><p class=snapshot><small>Snapshot {}</small></p><div class=links>{} {} {}</div><h3>Rubric and observed tests</h3><table><tr><th>Criterion</th><th>Requirement</th><th>Observed</th><th>Self</th>",escape(&evidence.outcome),if row["human_reviewed"]==true{"submitted"}else{"pending"},snapshot.snapshot_hash,link(&dir.join("frozen/evidence.json"),"Frozen evidence JSON"),link(&dir.join("frozen/trace.bt/manifest.json"),"Runner trace manifest"),link(&dir.join("frozen/trace.bt/events.jsonl"),"Canonical events and partial streams")).unwrap();
        let assessments = row["assessments"].as_array().ok_or("missing assessments")?;
        for assessment in assessments {
            write!(html, "<th>{}</th>", escape(&actor_label(assessment))).unwrap();
        }
        html.push_str("</tr>");
        for criterion in &evidence.task.rubric {
            let check = row["checks"]
                .as_array()
                .and_then(|cs| cs.iter().find(|c| c["criterion"] == criterion.id));
            let score = check
                .and_then(|c| c["score"].as_u64())
                .map(|s| format!("{s}/{}", criterion.max_score))
                .unwrap_or_else(|| "unknown / manual".into());
            write!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td>",
                escape(&criterion.id),
                escape(&criterion.description),
                score
            )
            .unwrap();
            let observed = check.and_then(|c| c["score"].as_u64());
            html.push_str(&score_cell(&row["self_check"], &criterion.id, observed));
            for assessment in assessments {
                html.push_str(&score_cell(&assessment["grade"], &criterion.id, observed));
            }
            html.push_str("</tr>");
        }
        html.push_str("</table>");
        if row["assessment_warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty())
        {
            write!(html,"<details open><summary>Assessment quality warnings</summary><pre>{}</pre></details>",pretty(&row["assessment_warnings"])).unwrap();
        }
        if row["unfinished_graders"]
            .as_array()
            .is_some_and(|attempts| !attempts.is_empty())
        {
            write!(html,"<details open><summary>Unfinished grader attempts</summary><pre>{}</pre></details>",pretty(&row["unfinished_graders"])).unwrap();
        }
        if let Some(conflicts) = row["score_disagreements"]
            .as_array()
            .filter(|c| !c.is_empty())
        {
            html.push_str("<h3>Disagreements to resolve</h3><ul>");
            for c in conflicts {
                let label = assessments
                    .iter()
                    .find(|a| a["id"] == c["assessor"])
                    .map(actor_label)
                    .unwrap_or_else(|| "Runner self-assessment".into());
                write!(
                    html,
                    "<li><strong>{}</strong>: {} assigned {}; observed check assigned {}.<p>{}</p></li>",
                    escape(c["criterion"].as_str().unwrap_or("")),
                    escape(&label),
                    c["assessment_score"],
                    c["check_score"],
                    escape(c["reason"].as_str().unwrap_or(""))
                )
                .unwrap();
            }
            html.push_str("</ul>");
        }
        for check in &evidence.command_checks {
            write!(html,"<details><summary>Test {} · {}</summary><p>Terminal event: {}</p><pre>{}</pre></details>",escape(&check.criterion),escape(&check.status),check.event_id.map(|id|id.to_string()).unwrap_or_else(||"none".into()),pretty(check)).unwrap();
        }
        if let Some(warning) = row["answer_warning"].as_str() {
            write!(html,"<p class=warn>{}</p><p>Answer derived from the last task message:</p><pre>{}</pre>",escape(warning),escape(row["task_answer"].as_str().unwrap_or(""))).unwrap();
        }
        html.push_str("<details><summary>Task, captured code and task answer</summary>");
        write!(
            html,
            "<pre>{}</pre><h3>Captured task answer</h3><pre>{}</pre>",
            escape(&evidence.task.prompt),
            escape(&evidence.answer)
        )
        .unwrap();
        for (path, contents) in &evidence.artifacts {
            write!(html,"<h3>{}</h3><div class=columns><div>Starter<pre>{}</pre></div><div>Captured outcome<pre>{}</pre></div></div>",escape(path),escape(evidence.task.files.get(path).map(String::as_str).unwrap_or("(new file)")),escape(contents.as_deref().unwrap_or("(missing)"))).unwrap();
        }
        html.push_str("</details>");
        write!(html,"<details><summary>Runner transcript · {} task messages</summary>{}</details><details><summary>Runner self-assessment</summary><pre>{}</pre></details>",evidence.task_message_count,transcript(&evidence.messages[..evidence.task_message_count]),pretty(&json!({"grade":evidence.self_check,"error":evidence.self_check_error}))).unwrap();
        for assessment in row["assessments"].as_array().ok_or("missing assessments")? {
            let actor = &assessment["assessor"];
            let label = actor_label(assessment);
            write!(
                html,
                "<details><summary>{} · {}</summary><pre>{}</pre>",
                escape(&label),
                if assessment["grade"].is_null() {
                    "unsuccessful"
                } else {
                    "assessment"
                },
                pretty(assessment)
            )
            .unwrap();
            if actor["kind"] == "grader" {
                let grader = dir
                    .join("graders")
                    .join(assessment["id"].as_str().ok_or("assessment id missing")?)
                    .join("trace.bt");
                write!(html,"{} {}<details><summary>Grader transcript and exact evidence packet</summary>{}</details>",link(&grader.join("manifest.json"),"Grader trace manifest"),link(&grader.join("events.jsonl"),"Canonical events and partial streams"),transcript(&bt_session::read_session_bundle_messages(&grader)?)).unwrap();
            }
            html.push_str("</details>");
        }
        let template = json!({"scores":evidence.task.rubric.iter().map(|c|json!({"criterion":c.id,"score":null,"reason":""})).collect::<Vec<_>>(),"summary":""});
        let command = format!(
            "belltower eval review {} {} --snapshot {} --reviewer 'YOUR NAME' --scores {}",
            crate::checks::shell_quote(&run.to_string_lossy()),
            crate::checks::shell_quote(id),
            snapshot.snapshot_hash,
            crate::checks::shell_quote(&format!("review-{id}.json"))
        );
        write!(html,"<details><summary>Submit your human review</summary><p>Save the template as review-{}.json, fill every score and reason, then run the command. This report never submits reviews.</p><pre>{}</pre><pre>{}</pre></details><p><a href=#>Back to queue</a></p></section>",escape(id),pretty(&template),escape(&command)).unwrap();
    }
    html.push_str("</main></html>");
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, html)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence_and_file_links_cannot_inject_active_html() {
        assert_eq!(escape("<script>\"&'"), "&lt;script&gt;&quot;&amp;&#39;");
        assert!(link(Path::new("/tmp/a\" onmouseover=\"bad"), "<click>").contains("%22"));
        assert!(
            transcript(&[Message::text(
                bt_core::Role::Assistant,
                "</pre><script>alert(1)</script>"
            )])
            .contains("&lt;script&gt;")
        );
    }
}
