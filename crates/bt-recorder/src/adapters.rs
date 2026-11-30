//! Pure, versioned views over original records. Unrecognized evidence is retained.
use crate::{Capture, Format};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub text: String,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub timestamp: Option<String>,
    pub call_id: Option<String>,
    pub status: Option<String>,
    pub source_id: Option<String>,
    pub parent_id: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Record {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub raw: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Timeline {
    pub entries: Vec<Entry>,
    pub records: Vec<Record>,
    pub counts: BTreeMap<String, usize>,
    pub models: Vec<String>,
    pub incomplete_tail: bool,
    pub pending_tools: usize,
    pub coverage: String,
}

pub(crate) fn detect(bytes: &[u8]) -> Option<Format> {
    for line in bytes.split(|b| *b == b'\n').take(100) {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if v["type"] == "session_meta" && v["payload"].is_object() {
            return Some(Format::Codex);
        }
        if v["sessionId"].is_string() && (v["message"].is_object() || v["type"] == "system") {
            return Some(Format::Claude);
        }
    }
    None
}
fn pretty(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        s.to_owned()
    } else {
        serde_json::to_string_pretty(value).unwrap_or_default()
    }
}
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(_) => value
            .get("text")
            .or_else(|| value.get("thinking"))
            .or_else(|| value.get("content"))
            .map(text)
            .unwrap_or_default(),
        _ => String::new(),
    }
}
fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}
struct Row<'a> {
    value: &'a Value,
    record: &'a Record,
    entries: Vec<Entry>,
}
impl Row<'_> {
    fn push(
        &mut self,
        kind: &str,
        title: &str,
        content: String,
        call: Option<String>,
        status: Option<String>,
    ) {
        let r = self.record;
        self.entries.push(Entry {
            id: format!("b{}-{}", r.start, self.entries.len()),
            kind: kind.into(),
            title: title.into(),
            text: content,
            line: r.line,
            start: r.start,
            end: r.end,
            timestamp: string(&self.value["timestamp"]),
            call_id: call,
            status,
            source_id: string(&self.value["uuid"]).or_else(|| string(&self.value["payload"]["id"])),
            parent_id: string(&self.value["parentUuid"]),
        });
    }
    fn simple(&mut self, kind: &str, title: &str, content: String) {
        self.push(kind, title, content, None, None);
    }
    fn codex(&mut self) {
        let v = self.value;
        let p = &v["payload"];
        let ty = p["type"].as_str().unwrap_or("unknown");
        match v["type"].as_str() {
            Some("session_meta") => {
                self.simple("metadata", "Session identity and lineage", pretty(p))
            }
            Some("turn_context") => self.simple("context", "Observed turn context", pretty(p)),
            Some("compacted") => self.simple("context", "Compaction", pretty(p)),
            Some("response_item") => match ty {
                "message" => {
                    let role = p["role"].as_str().unwrap_or("unknown");
                    self.simple(role, role, text(&p["content"]));
                    if p["content"].as_array().is_some_and(|parts| {
                        parts
                            .iter()
                            .any(|b| b["type"] == "input_image" || b["type"] == "image")
                    }) {
                        self.simple(
                            "attachment",
                            "Image content (see source record)",
                            "Image bytes/references remain in the raw record.".into(),
                        );
                    }
                }
                "reasoning" => {
                    let visible = text(&p["summary"]);
                    self.simple("reasoning", "Exposed reasoning summary", if visible.is_empty() { "No readable reasoning supplied; opaque fields remain in the source record.".into() } else { visible });
                }
                "function_call" | "custom_tool_call" | "tool_search_call" => self.push(
                    "tool_call",
                    p["name"].as_str().unwrap_or("Tool"),
                    pretty(
                        p.get("arguments")
                            .or_else(|| p.get("input"))
                            .unwrap_or(&Value::Null),
                    ),
                    string(&p["call_id"]),
                    string(&p["status"]),
                ),
                "function_call_output" | "custom_tool_call_output" | "tool_search_output" => self
                    .push(
                        "tool_result",
                        "Tool result",
                        pretty(&p["output"]),
                        string(&p["call_id"]),
                        None,
                    ),
                _ => self.simple("unknown", ty, pretty(p)),
            },
            Some("event_msg") => {
                let kind = match ty {
                    "token_count" => "usage",
                    "task_started" | "task_complete" | "task_completed" | "turn_aborted"
                    | "error" => "status",
                    // UI echoes are evidence, not duplicate conversation messages.
                    "user_message" | "agent_message" | "agent_reasoning" => "echo",
                    _ => "unknown",
                };
                self.simple(kind, ty, pretty(p));
            }
            _ => self.simple(
                "unknown",
                v["type"].as_str().unwrap_or("Unknown record"),
                pretty(v),
            ),
        }
    }
    fn claude(&mut self) {
        let v = self.value;
        if let Some(message) = v.get("message").filter(|m| m.is_object()) {
            let role = message["role"]
                .as_str()
                .or_else(|| v["type"].as_str())
                .unwrap_or("unknown");
            if let Some(content) = message["content"].as_str() {
                self.simple(role, role, content.into());
            }
            if let Some(blocks) = message["content"].as_array() {
                for block in blocks {
                    match block["type"].as_str().unwrap_or("unknown") {
                        "text" => self.simple(role, role, text(block)),
                        "thinking" | "reasoning" => {
                            self.simple("reasoning", "Exposed reasoning", text(block))
                        }
                        "redacted_thinking" => self.simple(
                            "reasoning",
                            "Redacted reasoning",
                            "Provider supplied opaque reasoning; original bytes retained.".into(),
                        ),
                        "tool_use" | "server_tool_use" => self.push(
                            "tool_call",
                            block["name"].as_str().unwrap_or("Tool"),
                            pretty(&block["input"]),
                            string(&block["id"]),
                            None,
                        ),
                        "tool_result" => self.push(
                            "tool_result",
                            "Tool result",
                            pretty(&block["content"]),
                            string(&block["tool_use_id"]),
                            block["is_error"]
                                .as_bool()
                                .map(|e| if e { "error" } else { "success" }.into()),
                        ),
                        "image" | "document" => self.simple(
                            "attachment",
                            "Attached content (see source record)",
                            "Original attachment content/references retained in the source record."
                                .into(),
                        ),
                        other => self.simple("unknown", other, pretty(block)),
                    }
                }
            }
            if let Some(usage) = message.get("usage") {
                self.simple("usage", "Reported message usage (may repeat across streamed records)", pretty(&json!({"message_id": message["id"], "model": message["model"], "usage": usage})));
            }
            if !message["stop_reason"].is_null() {
                self.simple(
                    "status",
                    "Model stop reason",
                    pretty(&message["stop_reason"]),
                );
            }
        } else {
            let ty = v["type"].as_str().unwrap_or("Unknown record");
            let kind = if ty == "system" || ty == "result" || ty == "started" {
                "status"
            } else {
                "unknown"
            };
            self.simple(kind, ty, pretty(v));
        }
        if self.entries.is_empty() {
            self.simple("unknown", "Unmapped record", pretty(v));
        }
    }
}
pub fn timeline(capture: &Capture) -> Timeline {
    let bytes = &capture.bytes;
    let mut output = Timeline { entries: vec![], records: vec![], counts: BTreeMap::new(), models: vec![], incomplete_tail: !bytes.is_empty() && !bytes.ends_with(b"\n"), pending_tools: 0, coverage: "Observed source file only. Missing requests, hidden reasoning, external files and omitted tool results cannot be reconstructed. Usage records are shown as reported, not summed: cumulative counts and streamed duplicates may overlap.".into() };
    let mut start = 0;
    for (i, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        let record = Record {
            line: i + 1,
            start,
            end: start + line.len(),
            raw: String::from_utf8_lossy(line).into_owned(),
        };
        let parsed = serde_json::from_slice::<Value>(line);
        let mut row = Row {
            value: &Value::Null,
            record: &record,
            entries: vec![],
        };
        match parsed {
            Ok(ref value) if value.is_object() => {
                row.value = value;
                for model in [
                    value.pointer("/payload/model"),
                    value.pointer("/message/model"),
                ] {
                    if let Some(model) = model.and_then(Value::as_str)
                        && !output.models.iter().any(|m| m == model)
                    {
                        output.models.push(model.into());
                    }
                }
                match capture.source.format {
                    Format::Codex => row.codex(),
                    Format::Claude => row.claude(),
                    Format::Auto | Format::Belltower => unreachable!("attachment format"),
                }
            }
            _ if line.iter().all(u8::is_ascii_whitespace) => {
                row.simple("metadata", "Whitespace record", String::new())
            }
            _ => {
                let incomplete = !line.ends_with(b"\n") && record.end == bytes.len();
                row.simple(
                    if incomplete {
                        "incomplete"
                    } else {
                        "malformed"
                    },
                    if incomplete {
                        "Unterminated or partial final record"
                    } else {
                        "Malformed or non-object JSON record"
                    },
                    record.raw.clone(),
                );
            }
        }
        output.entries.extend(row.entries);
        start = record.end;
        output.records.push(record);
    }
    // A result proves only that a result was observed, not that execution succeeded.
    let mut pending = BTreeMap::new();
    for entry in &output.entries {
        *output.counts.entry(entry.kind.clone()).or_default() += 1;
        if let Some(id) = &entry.call_id {
            if entry.kind == "tool_call" {
                pending.insert(id.clone(), ());
            }
            if entry.kind == "tool_result" {
                pending.remove(id);
            }
        }
    }
    output.pending_tools = pending.len();
    output
}
