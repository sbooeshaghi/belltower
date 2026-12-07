//! Versioned, reproducible projection for readers. Original bytes remain authoritative.
use crate::{Entry, Format, Recorder, Result, Task, timeline};
use bt_core::SessionId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
pub enum TaskFormat {
    #[serde(rename = "belltower.task")]
    BelltowerTask,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContentScope {
    SessionLogsOnly,
    SessionLogsAndWorkspaceFiles,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskDocument {
    pub format: TaskFormat,
    #[schemars(range(min = 1, max = 3))]
    pub version: u32,
    #[schemars(range(min = 1, max = 2))]
    pub adapter_version: u32,
    pub content_scope: ContentScope,
    pub task: Task,
    pub sessions: Vec<SessionDocument>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionDocument {
    pub session_id: SessionId,
    pub harness: Format,
    pub evidence_path: String,
    /// Most recent directory recorded in this session. Absent in v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participants: Option<bt_core::ParticipantDirectory>,
    pub models: Vec<String>,
    pub lifecycle: Lifecycle,
    pub health: CaptureHealth,
    pub coverage: String,
    pub events: Vec<TraceEvent>,
}
/// This describes observed lifecycle signals, never whether the task succeeded.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Lifecycle {
    Unknown,
    Open { line: usize },
    TerminalObserved { line: usize, signal: String },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureHealth {
    pub incomplete_tail: bool,
    pub malformed_records: usize,
    pub pending_tools: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    SourceRecord,
    InheritedContext,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceEvent {
    pub origin: Origin,
    pub entry: Entry,
}
pub fn task_schema() -> schemars::Schema {
    let mut schema = schemars::schema_for!(TaskDocument);
    schema.insert(
        "if".into(),
        serde_json::json!({"properties":{"version":{"const":1}}}),
    );
    schema.insert(
        "then".into(),
        serde_json::json!({
            "properties":{"sessions":{"items":{"not":{"required":["participants"]}}}}
        }),
    );
    schema
}
pub(crate) fn evidence_path(id: SessionId) -> String {
    format!("evidence/{id}")
}
impl Recorder {
    pub fn task_document(&self, root: SessionId) -> Result<TaskDocument> {
        let task = self.task(root)?;
        let mut sessions = Vec::new();
        for member in &task.members {
            let capture = self.load(member.session_id)?;
            let view = timeline(&capture);
            let mut lifecycle = Lifecycle::Unknown;
            let mut inherited_lines = BTreeSet::new();
            let mut inherited = false;
            let mut copied_turn = None;
            let malformed_records = view.counts.get("malformed").copied().unwrap_or(0);
            for record in &view.records {
                let Ok(v) =
                    serde_json::from_slice::<Value>(&capture.bytes[record.start..record.end])
                else {
                    if inherited {
                        inherited_lines.insert(record.line);
                    }
                    continue;
                };
                let payload = &v["payload"];
                if capture.source.format == Format::Codex {
                    // A fork may embed another session's history. Keep every byte,
                    // but do not count copied tool calls or lifecycle as new work.
                    if v["type"] == "session_meta"
                        && record.line > 1
                        && payload["id"].as_str().is_some()
                        && payload["id"].as_str() != member.identity.id.as_deref()
                    {
                        inherited = true;
                    }
                    if inherited
                        && v["type"] == "event_msg"
                        && payload["type"] == "task_started"
                        && let Some(turn) = payload["turn_id"].as_str()
                    {
                        if copied_turn.as_deref().is_some_and(|old| old != turn)
                            && payload["root_turn_id"].as_str() == copied_turn.as_deref()
                        {
                            inherited = false;
                        } else if copied_turn.is_none() {
                            copied_turn = Some(turn.to_owned());
                        }
                    }
                }
                if inherited {
                    inherited_lines.insert(record.line);
                    continue;
                }
                let signal = match capture.source.format {
                    Format::Codex if v["type"] == "event_msg" => payload["type"].as_str(),
                    Format::Claude if v["type"] == "result" => Some("result"),
                    _ => None,
                };
                match signal {
                    Some("task_started") => lifecycle = Lifecycle::Open { line: record.line },
                    Some(
                        signal @ ("task_complete" | "task_completed" | "turn_aborted" | "result"),
                    ) => {
                        lifecycle = Lifecycle::TerminalObserved {
                            line: record.line,
                            signal: signal.into(),
                        };
                    }
                    _ => {}
                }
                // Later user input invalidates an earlier terminal signal even
                // when a harness does not emit an explicit task_started record.
                if (v["type"] == "user"
                    || (v["type"] == "response_item" && payload["role"] == "user"))
                    && matches!(lifecycle, Lifecycle::TerminalObserved { .. })
                {
                    lifecycle = Lifecycle::Open { line: record.line };
                }
            }
            let mut pending = BTreeSet::new();
            let events = view
                .entries
                .into_iter()
                .map(|entry| {
                    let origin = if inherited_lines.contains(&entry.line) {
                        Origin::InheritedContext
                    } else {
                        if let Some(call) = &entry.call_id {
                            if entry.kind == "tool_call" {
                                pending.insert(call.clone());
                            }
                            if entry.kind == "tool_result" {
                                pending.remove(call);
                            }
                        }
                        Origin::SourceRecord
                    };
                    TraceEvent { origin, entry }
                })
                .collect();
            sessions.push(SessionDocument {
                session_id: member.session_id,
                harness: capture.source.format,
                participants: None,
                evidence_path: evidence_path(member.session_id),
                models: view.models,
                lifecycle,
                health: CaptureHealth {
                    incomplete_tail: view.incomplete_tail,
                    malformed_records,
                    pending_tools: pending.len(),
                },
                coverage: view.coverage,
                events,
            });
        }
        Ok(TaskDocument {
            format: TaskFormat::BelltowerTask,
            version: 1,
            adapter_version: 1,
            content_scope: ContentScope::SessionLogsOnly,
            task,
            sessions,
        })
    }
}
