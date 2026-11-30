use crate::{
    Recorder, Result, Task, timeline,
    view::{escape, preview},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::fmt::Write;
const SCRIPT: &str = "const q=document.getElementById('query'),s=document.getElementById('session');function filter(){let n=0;for(const e of document.querySelectorAll('article')){e.hidden=!!((s.value&&e.dataset.session!==s.value)||!e.textContent.toLowerCase().includes(q.value.toLowerCase()));if(!e.hidden)n++;}document.getElementById('count').textContent=n+' events shown';}q.addEventListener('input',filter);s.addEventListener('change',filter);filter();";
pub(crate) fn render(recorder: &Recorder, task: &Task) -> Result<String> {
    let mut html = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'sha256-{}'; base-uri 'none'; form-action 'none'"><title>Belltower task review</title><style>
body{{margin:0;background:#f5f5f1;color:#202b2b;font:16px/1.6 system-ui}}main{{max-width:1100px;margin:auto;padding:32px 24px}}header{{border-top:5px solid #176a52}}h1{{font-size:36px}}h2{{font-size:19px}}a{{color:#176a52}}table{{border-collapse:collapse;width:100%;font-size:13px}}th,td{{text-align:left;border-bottom:1px solid #d8dfd9;padding:10px;overflow-wrap:anywhere}}pre{{white-space:pre-wrap;overflow-wrap:anywhere;font-size:13px}}article{{background:white;border:1px solid #d8dfd9;border-left:4px solid #176a52;padding:16px;margin:14px 0;border-radius:6px}}article[hidden]{{display:none}}.controls{{position:sticky;top:0;background:#f5f5f1;display:flex;gap:10px;padding:12px 0;flex-wrap:wrap}}input,select{{font:inherit;padding:10px;max-width:100%}}input{{flex:1}}small{{color:#586767}}.notice{{border-left:3px solid #b37c25;padding:12px;background:white}}code{{overflow-wrap:anywhere}}.table{{overflow-x:auto}}</style></head><body><main><header><p>BELLTOWER · TASK EVIDENCE</p><h1>One task, {} sessions</h1><p>Root <code>{}</code></p><p class="notice">Observed sessions and recorded relationships, not a guarantee that every child was available or that the task succeeded. Full evidence is unredacted. No network access is needed. Each session retains its own exact source and verified bundle.</p></header>"#,
        STANDARD.encode(Sha256::digest(SCRIPT.as_bytes())),
        task.members.len(),
        task.root
    );
    for warning in &task.warnings {
        write!(html, "<p class=\"notice\">{}</p>", escape(warning))?;
    }
    html.push_str("<h2>Session graph</h2><div class=\"table\"><table><thead><tr><th>Session</th><th>Parent / relationship</th><th>Evidence</th></tr></thead><tbody>");
    let mut events = vec![];
    let mut total = 0usize;
    let mut options = String::new();
    for member in &task.members {
        let capture = recorder.load(member.session_id)?;
        total += capture.bytes.len();
        if total > 64 * 1024 * 1024 {
            return Err("task review exceeds 64 MiB of source evidence".into());
        }
        let source_id = member.identity.id.as_deref().unwrap_or("identity pending");
        let label = member
            .identity
            .task_name
            .as_ref()
            .map(|name| format!("{name} · {source_id}"))
            .unwrap_or_else(|| source_id.to_owned());
        write!(
            html,
            "<tr id=\"s-{}\"><td><a href=\"sessions/{}/index.html\">{}</a></td><td>{}<br>{}</td><td>{} bytes<br><code>{}</code></td></tr>",
            member.session_id,
            member.session_id,
            escape(&label),
            member
                .parent
                .map(|p| format!("<a href=\"#s-{p}\">{p}</a>"))
                .unwrap_or_else(|| "Root".into()),
            escape(&member.relationship),
            member.captured_bytes,
            member.source_hash
        )?;
        write!(
            options,
            "<option value=\"{}\">{}</option>",
            member.session_id,
            escape(&label)
        )?;
        for entry in timeline(&capture).entries {
            events.push((member.session_id, label.to_owned(), entry));
        }
    }
    html.push_str("</tbody></table></div><h2>Task timeline</h2><p>Ordered by reported timestamps; clocks may differ. Open a session for original records and byte downloads.</p><div class=\"controls\"><input id=\"query\" type=\"search\" aria-label=\"Search task\" placeholder=\"Search across sessions\"><select id=\"session\" aria-label=\"Filter session\"><option value=\"\">All sessions</option>");
    html.push_str(&options);
    html.push_str("</select><small id=\"count\"></small></div>");
    events.sort_by(|a, b| {
        a.2.timestamp
            .cmp(&b.2.timestamp)
            .then(a.0.cmp(&b.0))
            .then(a.2.start.cmp(&b.2.start))
    });
    for (id, label, e) in events {
        write!(
            html,
            "<article data-session=\"{id}\"><small>{} · {} · <a href=\"sessions/{id}/index.html#{}\">{}</a></small><h2>{}</h2><pre>{}</pre></article>",
            escape(e.timestamp.as_deref().unwrap_or("timestamp not reported")),
            escape(&e.kind),
            escape(&e.id),
            escape(&label),
            escape(&e.title),
            preview(&e.text)
        )?;
    }
    write!(html, "</main><script>{SCRIPT}</script></body></html>")?;
    Ok(html)
}
