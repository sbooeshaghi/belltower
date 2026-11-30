use crate::{Capture, Result, digest, timeline};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::fmt::Write;

const SCRIPT: &str = r#"const query=document.getElementById('query'),kind=document.getElementById('kind');function filter(){let visible=0;const q=query.value.toLowerCase();for(const item of document.querySelectorAll('article')){const show=(!kind.value||item.dataset.kind===kind.value)&&item.textContent.toLowerCase().includes(q);item.hidden=!show;if(show)visible++;}document.getElementById('visible').textContent=visible+' events shown';}query.addEventListener('input',filter);kind.addEventListener('change',filter);filter();"#;
pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub(crate) fn preview(s: &str) -> String {
    let mut chars = s.chars();
    let mut result: String = chars.by_ref().take(24_000).collect();
    if chars.next().is_some() {
        result.push_str("\n[Preview shortened. Download the exact source for full content.]");
    }
    escape(&result)
}
pub fn render(capture: &Capture) -> Result<String> {
    if capture.bytes.len() > 64 * 1024 * 1024 {
        return Err(
            "offline HTML is limited to 64 MiB sources; export the full evidence bundle instead"
                .into(),
        );
    }
    let trace = timeline(capture);
    let disclosure = if capture.source.redaction.is_some() {
        "This is a redacted derivative. Common secret patterns were masked; personal information and unrecognized secrets may remain. The original capture is unchanged."
    } else {
        "Full evidence is unredacted. Review prompts, tool output and paths before sharing."
    };
    let mut html = String::new();
    let script_hash = STANDARD.encode(Sha256::digest(SCRIPT.as_bytes()));
    write!(
        html,
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'sha256-{}'; base-uri 'none'; form-action 'none'"><title>{} · Belltower</title><style>
:root{{color-scheme:light dark;--bg:#f5f5f1;--panel:#fff;--ink:#202b2b;--muted:#586767;--line:#d8dfd9;--accent:#176a52}}*{{box-sizing:border-box}}body{{margin:0;background:var(--bg);color:var(--ink);font:16px/1.6 system-ui,sans-serif}}main{{max-width:1100px;margin:auto;padding:40px 24px 80px}}header{{border-top:5px solid var(--accent);padding-top:24px}}h1{{font-size:clamp(25px,4vw,42px);line-height:1.2;overflow-wrap:anywhere;margin:12px 0}}h2{{font-size:19px;margin:0}}.eyebrow{{letter-spacing:.14em;text-transform:uppercase;font-size:12px;color:var(--accent);font-weight:700}}.muted,small{{color:var(--muted)}}.stats{{display:flex;gap:12px;flex-wrap:wrap;margin:24px 0}}.stat{{background:var(--panel);border:1px solid var(--line);border-radius:8px;padding:12px 20px}}.stat strong{{display:block;font-size:26px}}.notice{{border-left:3px solid #b37c25;padding:10px 16px;background:var(--panel)}}.controls{{position:sticky;top:0;z-index:1;background:var(--bg);display:flex;gap:10px;padding:16px 0;flex-wrap:wrap}}input,select{{font:inherit;padding:10px 12px;border:1px solid var(--line);border-radius:6px;background:var(--panel);color:var(--ink)}}input{{flex:1;min-width:180px}}article{{background:var(--panel);border:1px solid var(--line);border-left:4px solid var(--accent);border-radius:8px;margin:14px 0;padding:18px 22px}}article[data-kind=malformed],article[data-kind=incomplete]{{border-left-color:#b37c25}}article[hidden]{{display:none}}.row{{display:flex;gap:12px;align-items:baseline;flex-wrap:wrap}}.badge{{font-size:12px;text-transform:uppercase;color:var(--accent);font-weight:700}}pre{{white-space:pre-wrap;overflow-wrap:anywhere;font:13px/1.65 ui-monospace,monospace}}summary{{cursor:pointer;color:var(--muted)}}a{{color:var(--accent)}}.hash{{font:12px ui-monospace,monospace;overflow-wrap:anywhere}}footer{{margin-top:30px;color:var(--muted)}}@media(prefers-color-scheme:dark){{:root{{--bg:#151d1c;--panel:#1d2926;--ink:#e3ece7;--muted:#a4b6ab;--line:#3a4b42;--accent:#83c8ab}}}}
</style></head><body><main><header><div class="eyebrow">Belltower · session evidence</div><h1>{}</h1><p class="muted">{} attachment · {} · Adapter view v1</p><div class="stats"><div class="stat"><strong>{}</strong>source records</div><div class="stat"><strong>{}</strong>captured bytes</div><div class="stat"><strong>{}</strong>calls awaiting a result</div></div><p>{}</p><p class="notice">{} {} This view makes no claim that the agent finished successfully.</p><p><a download="source.jsonl" href="data:application/octet-stream;base64,{}">Download captured source bytes</a></p><p class="hash">Source digest: {}</p><details><summary>Source identity and capture coverage</summary><pre>{}</pre></details></header><div class="controls"><input id="query" type="search" aria-label="Search trace" placeholder="Search messages, tools and raw records"><select id="kind" aria-label="Filter event kind"><option value="">All event kinds</option>"#,
        script_hash,
        escape(&capture.source.name),
        escape(&capture.source.name),
        capture.source.format.name(),
        capture.session.session_id,
        trace.records.len(),
        capture.bytes.len(),
        trace.pending_tools,
        escape(&trace.coverage),
        if trace.incomplete_tail {
            "The source ends without a newline; its final record may still be in progress."
        } else {
            "Captured through the last observed file boundary."
        },
        disclosure,
        STANDARD.encode(&capture.bytes),
        digest(&capture.bytes),
        escape(&serde_json::to_string_pretty(&capture.source)?)
    )?;
    for (kind, count) in &trace.counts {
        write!(
            html,
            "<option value=\"{}\">{} ({count})</option>",
            escape(kind),
            escape(kind)
        )?;
    }
    html.push_str(
        "</select><small id=\"visible\"></small></div><section aria-label=\"Session timeline\">",
    );
    for e in &trace.entries {
        let raw = &trace.records[e.line - 1];
        write!(
            html,
            "<article id=\"{}\" data-kind=\"{}\"><div class=\"row\"><span class=\"badge\">{}</span><h2>{}</h2></div><small>Line {} · bytes {}–{} · {}</small><pre>{}</pre>",
            escape(&e.id),
            escape(&e.kind),
            escape(&e.kind),
            escape(&e.title),
            e.line,
            e.start,
            e.end,
            escape(e.timestamp.as_deref().unwrap_or("timestamp not recorded")),
            preview(&e.text)
        )?;
        if e.call_id.is_some()
            || e.source_id.is_some()
            || e.parent_id.is_some()
            || e.status.is_some()
        {
            write!(
                html,
                "<p class=\"hash\">Call: {} · Source ID: {} · Parent: {} · Status: {}</p>",
                escape(e.call_id.as_deref().unwrap_or("—")),
                escape(e.source_id.as_deref().unwrap_or("—")),
                escape(e.parent_id.as_deref().unwrap_or("—")),
                escape(e.status.as_deref().unwrap_or("not reported"))
            )?;
        }
        write!(
            html,
            "<details><summary>Original source record</summary><pre>{}</pre></details></article>",
            preview(&raw.raw)
        )?;
    }
    if trace.entries.is_empty() {
        html.push_str("<p>No source records captured yet.</p>");
    }
    write!(
        html,
        "</section><footer>Original bytes are authoritative. The timeline is a derived view. Unknown and partial records remain in the capture.</footer></main><script>{SCRIPT}</script></body></html>"
    )?;
    Ok(html)
}
