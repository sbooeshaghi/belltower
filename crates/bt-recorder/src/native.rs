//! A reader projection over the same canonical event bytes that the archive carries.
use crate::{
    CaptureHealth, ContentScope, Entry, Format, Lifecycle, Origin, Result, SessionDocument, Task,
    TaskDocument, TaskFormat, TaskMember, TraceEvent, contract::evidence_path, digest,
    lineage::Identity,
};
use bt_core::{EventPayload, MessagePart, Role, SessionBundleManifest, SessionId};
use bt_session::{PortableEventPayload as P, SessionBundleEventRecord};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use time::format_description::well_known::Rfc3339;

#[derive(serde::Serialize)]
pub(crate) struct ReportLabel {
    branch_id: bt_core::BranchId,
    source_branch_id: bt_core::BranchId,
    turn_id: bt_core::TurnId,
    #[serde(flatten)]
    source: bt_core::FinalReportRef,
}

/// Reader hints stay separate from the canonical task document and original events.
pub(crate) fn report_labels(
    store: &bt_session::SqliteSessionStore,
    session: SessionId,
) -> Result<BTreeMap<bt_core::EventId, ReportLabel>> {
    let mut labels = BTreeMap::new();
    for receipt in store.load_related_session_messages(session)? {
        if receipt.direction == bt_core::RelatedSessionMessageDirection::Received
            && let Some(turn_id) = receipt.message.caused_by_turn_id
            && let Some(source) = store.final_report(&receipt.message)?
        {
            labels.insert(
                receipt.event_id,
                ReportLabel {
                    branch_id: receipt.message.destination_branch_id,
                    source_branch_id: receipt.message.source_branch_id,
                    turn_id,
                    source,
                },
            );
        }
    }
    Ok(labels)
}

pub(crate) fn document(
    stage: &Path,
    root: SessionId,
    mut observe: impl FnMut(&bt_session::PortableEventEnvelope),
) -> Result<TaskDocument> {
    let mut members = Vec::new();
    let mut sessions = Vec::new();
    let mut seen = BTreeSet::new();
    let mut has_files = false;
    let mut todo = vec![(root, None)];
    while let Some((id, parent)) = todo.pop() {
        if !seen.insert(id) || seen.len() > crate::lineage::MAX_MEMBERS {
            return Err("duplicate, cyclic or oversized native task".into());
        }
        let path = evidence_path(id);
        let dir = stage.join(&path);
        let manifest: SessionBundleManifest =
            serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
        let session = manifest.session;
        if session.session_id != id || session.parent_session_id != parent {
            return Err("native session lineage mismatch".into());
        }
        if !manifest.artifacts.is_empty() {
            if id != root {
                return Err("workspace files must belong to the task root".into());
            }
            crate::checkout::validate_workspace_files(&manifest.artifacts)?;
            has_files = true;
        }
        let bytes = fs::read(dir.join("events.jsonl"))?;
        let mut children = BTreeSet::new();
        let mut participants = None;
        let mut models = BTreeSet::new();
        let mut pending = BTreeSet::new();
        let mut events = Vec::new();
        let mut lifecycle = Lifecycle::Unknown;
        let mut start = 0;
        for (idx, row) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
            let record: SessionBundleEventRecord = serde_json::from_slice(row)?;
            let event = record.event;
            observe(&event);
            let line = idx + 1;
            let end = start + row.len();
            let mut entry = Entry {
                id: event.event_id.to_string(),
                kind: "status".into(),
                title: record.event_kind,
                text: String::new(),
                line,
                start,
                end,
                timestamp: Some(event.occurred_at.format(&Rfc3339)?),
                call_id: None,
                status: None,
                source_id: Some(event.event_id.to_string()),
                parent_id: event.turn_id.map(|id| id.to_string()),
            };
            start = end;
            match event.payload {
                P::SessionStarted { .. } if event.attributes.contains_key(crate::SOURCE) => {
                    return Err("recorder attachment inside native task".into());
                }
                P::SessionParticipantsRecorded {
                    participants: names,
                } => {
                    participants = Some(names);
                    continue;
                }
                P::SessionSpawned {
                    child_session_id,
                    objective,
                    ..
                } => {
                    children.insert(child_session_id);
                    entry.text = objective;
                }
                P::SessionStarted { .. } => lifecycle = Lifecycle::Open { line },
                P::TurnStarted { model, .. } => {
                    models.insert(model);
                    lifecycle = Lifecycle::Open { line };
                }
                P::SessionEnded { reason } => {
                    lifecycle = Lifecycle::TerminalObserved {
                        line,
                        signal: reason,
                    }
                }
                P::TurnFinished { status, .. } => {
                    entry.status = Some(status.clone());
                    lifecycle = match status.as_str() {
                        "completed" | "cancelled" | "failed" => Lifecycle::TerminalObserved {
                            line,
                            signal: status,
                        },
                        _ => Lifecycle::Open { line },
                    };
                }
                P::MessageAppended { message } => {
                    let role = match message.role {
                        Role::User => "user",
                        Role::Assistant => "assistant",
                        _ => continue,
                    };
                    for (part, content) in message.parts.iter().enumerate() {
                        let image_label;
                        let (kind, text) = match content {
                            MessagePart::Image { image } => {
                                image_label = image.label();
                                (role, &image_label)
                            }
                            MessagePart::Text { text } => (role, text),
                            MessagePart::Refusal {
                                text: Some(text), ..
                            } => (role, text),
                            MessagePart::Reasoning {
                                text: Some(text),
                                redacted: false,
                                ..
                            } => ("reasoning", text),
                            _ => continue,
                        };
                        let mut part_entry = entry.clone();
                        part_entry.id = format!("{}-{part}", entry.id);
                        part_entry.kind = kind.into();
                        part_entry.title =
                            if matches!(content, MessagePart::Reasoning { summary: true, .. }) {
                                "Reasoning summary".into()
                            } else {
                                message
                                    .participant
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| kind.into())
                            };
                        part_entry.text = text.clone();
                        events.push(TraceEvent {
                            origin: Origin::SourceRecord,
                            entry: part_entry,
                        });
                    }
                    continue;
                }
                P::ToolCallRequested {
                    call_id,
                    tool_name,
                    arguments,
                } => {
                    pending.insert(call_id.to_string());
                    entry.call_id = Some(call_id.to_string());
                    entry.kind = "tool_call".into();
                    entry.title = tool_name;
                    entry.text = serde_json::to_string(&arguments)?;
                }
                P::ToolExecutionFinished {
                    call_id,
                    tool_name,
                    result,
                } => {
                    pending.remove(&call_id.to_string());
                    entry.call_id = Some(call_id.to_string());
                    entry.kind = "tool_result".into();
                    entry.title = tool_name;
                    entry.status = Some(if result.is_error { "error" } else { "success" }.into());
                    entry.text = serde_json::to_string(&result.output)?;
                }
                P::SessionQueuedMessageEnqueued { message, .. } => {
                    entry.title = format!(
                        "{} queued a follow-up",
                        message
                            .participant
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| "Participant".into())
                    );
                    entry.text = message.text_parts().collect::<Vec<_>>().join("\n");
                }
                P::SessionQueuedMessageResolved {
                    queue_event_id,
                    outcome,
                    reason,
                } => {
                    entry.parent_id = Some(queue_event_id.to_string());
                    entry.status = Some(format!("{outcome:?}"));
                    entry.text = reason.unwrap_or_default();
                }
                P::RelatedSessionMessageRecorded {
                    direction, message, ..
                } => {
                    entry.title = format!("{:?} · {:?}", direction, message.kind);
                    entry.text = message.text;
                }
                P::CompletionChunk { deltas, .. } => {
                    let observations = deltas
                        .into_iter()
                        .filter_map(|delta| match delta {
                            bt_core::CompletionDelta::OpenToolCall { tool_name, .. } => {
                                Some(format!("Proposed {tool_name}"))
                            }
                            bt_core::CompletionDelta::Finished {
                                provider_reason, ..
                            } => Some(format!("Provider stop: {provider_reason}")),
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    if observations.is_empty() {
                        continue;
                    }
                    entry.text = observations.join("\n");
                }
                P::SessionError { message, code, .. } => {
                    entry.kind = "error".into();
                    entry.text = message;
                    entry.status = Some(code);
                }
                P::CompletionFinished {
                    model,
                    finish_reason,
                    usage,
                    ..
                } => {
                    models.insert(model);
                    entry.kind = "usage".into();
                    entry.status = Some(finish_reason);
                    entry.text = serde_json::to_string(&usage)?;
                }
                // Raw chunks, context manifests and other native events remain in events.jsonl.
                _ => continue,
            }
            events.push(TraceEvent {
                origin: Origin::SourceRecord,
                entry,
            });
        }
        todo.extend(children.iter().rev().map(|child| (*child, Some(id))));
        members.push(TaskMember {
            session_id: id,
            parent,
            relationship: if parent.is_some() {
                "recorded spawn"
            } else {
                "task root"
            }
            .into(),
            identity: Identity {
                id: Some(id.to_string()),
                parent: parent.map(|p| p.to_string()),
                task_name: session.display_name,
                children: children.iter().map(ToString::to_string).collect(),
                ..Identity::default()
            },
            source_hash: digest(&bytes),
            captured_bytes: bytes.len(),
        });
        sessions.push(SessionDocument {
            session_id: id,
            harness: Format::Belltower,
            evidence_path: path,
            participants,
            models: models.into_iter().collect(),
            lifecycle,
            health: CaptureHealth {
                incomplete_tail: false,
                malformed_records: 0,
                pending_tools: pending.len(),
            },
            coverage: "Source ranges address canonical events.jsonl. Provider wire bytes are referenced by content hash in the evidence bundle.".into(),
            events,
        });
    }
    if fs::read_dir(stage.join("evidence"))?.count() != seen.len() {
        return Err("native task contains a session without a recorded spawn".into());
    }
    Ok(TaskDocument {
        format: TaskFormat::BelltowerTask,
        version: if has_files {
            3
        } else if sessions
            .iter()
            .any(|session| session.participants.is_some())
        {
            2
        } else {
            1
        },
        adapter_version: 2,
        content_scope: if has_files {
            ContentScope::SessionLogsAndWorkspaceFiles
        } else {
            ContentScope::SessionLogsOnly
        },
        task: Task {
            version: 1,
            root,
            members,
            warnings: Vec::new(),
        },
        sessions,
    })
}

/// Shared conversation projection for offline CLI and workspace review.
pub(crate) fn conversation(
    store: &bt_session::SqliteSessionStore,
    session: SessionId,
) -> Result<Vec<bt_core::EventEnvelope>> {
    let mut events = Vec::new();
    const PAGE_SIZE: usize = 500;
    let mut after = None;
    loop {
        let page = store.load_events_after(session, after, PAGE_SIZE)?;
        let count = page.len();
        after = page.last().and_then(|event| event.seq_id);
        events.extend(page.into_iter().filter(|e| match &e.payload {
            EventPayload::CompletionChunk { deltas, .. } => deltas.iter().any(|delta| {
                matches!(
                    delta,
                    bt_core::CompletionDelta::Finished { .. }
                        | bt_core::CompletionDelta::OpenToolCall { .. }
                        | bt_core::CompletionDelta::AppendToolCallArguments { .. }
                )
            }),
            payload => matches!(
                payload,
                EventPayload::SessionParticipantsRecorded { .. }
                    | EventPayload::MessageAppended { .. }
                    | EventPayload::TurnStarted { .. }
                    | EventPayload::TurnFinished { .. }
                    | EventPayload::ToolCallRequested { .. }
                    | EventPayload::ToolExecutionFinished { .. }
                    | EventPayload::ToolApprovalRequested { .. }
                    | EventPayload::ToolApprovalResolved { .. }
                    | EventPayload::SessionSpawned { .. }
                    | EventPayload::SessionQueuedMessageEnqueued { .. }
                    | EventPayload::SessionQueuedMessageResolved { .. }
                    | EventPayload::CompletionFinished { .. }
                    | EventPayload::SessionError { .. }
                    | EventPayload::RelatedSessionMessageRecorded { .. }
            ),
        }));
        if count < PAGE_SIZE {
            return Ok(events);
        }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct SessionReview {
    session_id: SessionId,
    parent_session_id: Option<SessionId>,
    display_name: Option<String>,
    participants: Option<bt_core::ParticipantDirectory>,
    events: Vec<bt_core::EventEnvelope>,
}

pub(crate) fn inspect(
    store: &bt_session::SqliteSessionStore,
    root: SessionId,
    children: bool,
    kind: Option<&str>,
    search: Option<&str>,
) -> Result<Vec<SessionReview>> {
    let mut sessions = Vec::new();
    let mut todo = vec![store.load_session(root)?.ok_or("session not found")?];
    let mut seen = BTreeSet::new();
    while let Some(session) = todo.pop() {
        let id = session.session_id;
        if !seen.insert(id) || seen.len() > crate::lineage::MAX_MEMBERS {
            return Err("duplicate, cyclic or oversized native task".into());
        }
        if children {
            todo.extend(store.load_child_sessions(id)?.into_iter().rev());
        }
        let mut events = conversation(store, id)?;
        let participants = events.iter().rev().find_map(|event| match &event.payload {
            EventPayload::SessionParticipantsRecorded { participants } => {
                Some(participants.clone())
            }
            _ => None,
        });
        events.retain(|event| {
            let matches_kind = match kind {
                None => true,
                Some("approval") => event.kind().starts_with("tool.approval."),
                Some("tool_call") => event.kind() == "tool.call.requested",
                Some("tool_result") => event.kind() == "tool.execution.finished",
                Some(name) => event.kind() == name,
            };
            matches_kind
                && search.is_none_or(|q| {
                    serde_json::to_string(event).is_ok_and(|text| text.to_lowercase().contains(q))
                })
        });
        sessions.push(SessionReview {
            session_id: id,
            parent_session_id: session.parent_session_id,
            display_name: session.display_name,
            participants,
            events,
        });
    }
    Ok(sessions)
}
