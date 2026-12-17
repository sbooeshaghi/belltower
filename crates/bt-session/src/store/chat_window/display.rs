//! Bounded presentation of canonical event envelopes. Full records remain addressable by ID.
use crate::store::{storage_error, to_sql_conversion};
use bt_core::{ChatDisplayEvent, EventEnvelope, FINAL_REPORT_ATTRIBUTE, FinalReportRef, Result};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_PREVIEW_BYTES: usize = 4096;

pub(super) fn display_at(conn: &Connection, id: &str, seq: i64) -> Result<ChatDisplayEvent> {
    // Let SQLite omit a giant tool body before crossing the DB boundary. Do
    // not allocate or deserialize megabytes of nested output merely to show
    // the path, call ID and exit status in a collapsed tool row.
    let sql = "SELECT CASE WHEN large AND event_kind='tool.execution.finished' THEN
        json_set(json_remove(event_json,'$.attributes','$.payload.ToolExecutionFinished.result.images'),
          '$.attributes',json_object('tool.request_event_id',json_extract(event_json,'$.attributes.\"tool.request_event_id\"')),'$.payload.ToolExecutionFinished.result.output',
          json_object('path',substr(json_extract(event_json,'$.payload.ToolExecutionFinished.result.output.path'),1,160),
          'command',substr(json_extract(event_json,'$.payload.ToolExecutionFinished.result.output.command'),1,160),
          'exit_code', CASE WHEN json_type(event_json,'$.payload.ToolExecutionFinished.result.output.exit_code')='integer'
                            THEN json_extract(event_json,'$.payload.ToolExecutionFinished.result.output.exit_code') END))
        WHEN large AND event_kind='tool.call.requested' THEN
        json_set(event_json,'$.attributes',json('{}'),'$.payload.ToolCallRequested.arguments',
          json_object('path',substr(json_extract(event_json,'$.payload.ToolCallRequested.arguments.path'),1,160),
          'command',substr(json_extract(event_json,'$.payload.ToolCallRequested.arguments.command'),1,160),
          'question',substr(json_extract(event_json,'$.payload.ToolCallRequested.arguments.question'),1,160)))
        ELSE event_json END, large AND event_kind IN ('tool.call.requested','tool.execution.finished')
        FROM (SELECT event_kind,event_json,length(cast(event_json AS blob))>8192 AS large
              FROM events WHERE session_id=?1 AND seq_id=?2)";
    let mut stmt = conn.prepare_cached(sql).map_err(storage_error)?;
    stmt.query_row(params![id, seq], |r| {
        let raw = r.get_ref(0)?.as_str().map_err(to_sql_conversion)?;
        let mut event: EventEnvelope = serde_json::from_str(raw).map_err(to_sql_conversion)?;
        crate::store::reports::annotate(conn, &mut event).map_err(to_sql_conversion)?;
        let mut view = display_event(event, seq).map_err(to_sql_conversion)?;
        view.deferred |= r.get::<_, bool>(1)?;
        Ok(view)
    })
    .map_err(storage_error)
}

pub(super) fn display_event(
    event: EventEnvelope,
    seq: i64,
) -> serde_json::Result<ChatDisplayEvent> {
    let mut payload = serde_json::to_value(event.payload)?;
    if let Some(message) = payload
        .pointer_mut("/MessageAppended/message/parts")
        .and_then(Value::as_array_mut)
    {
        message.retain_mut(|p| {
            if let Some(r) = p.get_mut("Reasoning").and_then(Value::as_object_mut) {
                r.remove("opaque_replay");
                return r.get("redacted") != Some(&Value::Bool(true))
                    && r.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
            }
            if let Some(r) = p.get_mut("Refusal").and_then(Value::as_object_mut) {
                r.remove("opaque_metadata");
            }
            if let Some(r) = p.pointer_mut("/Image/image").and_then(Value::as_object_mut) {
                r.remove("data");
            }
            p.get("Text").is_some() || p.get("Image").is_some() || p.get("Refusal").is_some()
        });
    }
    if let Some(chunk) = payload
        .pointer_mut("/CompletionChunk")
        .and_then(Value::as_object_mut)
    {
        chunk.retain(|k, _| matches!(k.as_str(), "deltas" | "llm_call_ordinal"));
        if let Some(ds) = chunk.get_mut("deltas").and_then(Value::as_array_mut) {
            ds.retain(|d| {
                d.get("Finished").is_some()
                    || d.get("OpenToolCall").is_some()
                    || d.get("AppendToolCallArguments").is_some()
            });
        }
    }
    let deferred = serde_json::to_vec(&payload)?.len() > MAX_PREVIEW_BYTES;
    if deferred {
        let (tag, data) = payload.as_object().unwrap().iter().next().unwrap();
        payload = json!({(tag): thin_payload(tag,data)});
    }
    let mut attributes = BTreeMap::new();
    if payload.get("CompletionChunk").is_some()
        && let Some(at) = event
            .attributes
            .get(bt_core::PROVIDER_RETRY_ATTRIBUTE)
            .and_then(Value::as_i64)
    {
        attributes.insert(bt_core::PROVIDER_RETRY_ATTRIBUTE.to_owned(), at.into());
        if let Some(reason) = event
            .attributes
            .get(bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE)
            .and_then(Value::as_str)
            .and_then(bt_core::ProviderLimit::from_code)
        {
            attributes.insert(
                bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE.to_owned(),
                reason.code().into(),
            );
        }
    }
    if payload.get("CompletionFinished").is_some()
        && let Some(model) = event
            .attributes
            .get(bt_core::RESPONSE_MODEL_ATTRIBUTE)
            .and_then(Value::as_str)
    {
        attributes.insert(
            bt_core::RESPONSE_MODEL_ATTRIBUTE.to_owned(),
            prefix(model, 256).into(),
        );
    }
    if payload["RelatedSessionMessageRecorded"]["message"]["kind"] == "result"
        && let Some(value) = event.attributes.get(FINAL_REPORT_ATTRIBUTE)
        && let Ok(source) = serde_json::from_value::<FinalReportRef>(value.clone())
    {
        attributes.insert(FINAL_REPORT_ATTRIBUTE.to_owned(), json!(source));
    }
    if event.attributes.get(bt_core::TOOL_NOT_STARTED_ATTRIBUTE) == Some(&Value::Bool(true)) {
        attributes.insert(bt_core::TOOL_NOT_STARTED_ATTRIBUTE.to_owned(), true.into());
    }
    if let Some(id) = event.attributes.get(bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE)
        && let Ok(id) = serde_json::from_value::<bt_core::EventId>(id.clone())
    {
        attributes.insert(bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE.to_owned(), json!(id));
    }
    if payload.get("SessionSpawned").is_some()
        && let Some(actor) = event.attributes.get("belltower.spawn.actor")
        && actor.is_object()
        && serde_json::to_vec(actor)?.len() <= 1024
    {
        attributes.insert("belltower.spawn.actor".to_owned(), actor.clone());
    }
    Ok(ChatDisplayEvent {
        seq_id: seq,
        event_id: event.event_id,
        session_id: event.session_id,
        branch_id: event.branch_id,
        turn_id: event.turn_id,
        occurred_at: event.occurred_at,
        payload,
        attributes,
        deferred,
    })
}

// Preserve semantic fields by variant. Independently budget each kind of
// message part so extensive reasoning cannot displace the actual reply.
fn thin_payload(tag: &str, v: &Value) -> Value {
    match tag {
        "MessageAppended" | "SessionQueuedMessageEnqueued" => {
            let msg = &v["message"];
            let mut out = fields(msg, &["role", "participant", "message_id"]);
            let mut parts = Vec::new();
            let mut counts = [0; 5];
            for part in msg["parts"].as_array().into_iter().flatten() {
                let (index, key) = if part.get("Text").is_some() {
                    (0, "Text")
                } else if part.get("Refusal").is_some() {
                    (1, "Refusal")
                } else if part.get("Reasoning").is_some() {
                    (
                        if part["Reasoning"]["summary"] == true {
                            2
                        } else {
                            3
                        },
                        "Reasoning",
                    )
                } else if part.get("Image").is_some() {
                    (4, "Image")
                } else {
                    continue;
                };
                if counts[index] >= 2 {
                    continue;
                }
                let body = if key == "Image" {
                    json!({"image":fields(&part[key]["image"],&["hash","media_type"])})
                } else {
                    fields(&part[key], &["text", "summary", "redacted"])
                };
                parts.push(json!({(key):body}));
                counts[index] += 1;
            }
            out["parts"] = Value::Array(parts);
            json!({"message":out})
        }
        "ToolCallRequested" => {
            let mut out = fields(v, &["tool_name", "call_id"]);
            out["arguments"] = fields(&v["arguments"], &["path", "command", "question"]);
            out
        }
        "ToolExecutionFinished" => {
            let mut out = fields(v, &["tool_name", "call_id"]);
            let mut result = fields(
                &v["result"],
                &["is_error", "duration_ms", "tool_name", "call_id"],
            );
            result["output"] = fields(
                &v["result"]["output"],
                &["path", "command", "status", "exit_code"],
            );
            out["result"] = result;
            out
        }
        "ToolApprovalRequested" => fields(v, &["tool_name", "call_id"]),
        "ToolApprovalResolved" => {
            let mut out = fields(v, &["tool_name", "call_id"]);
            if let Some((name, d)) = v["decision"].as_object().and_then(|d| d.iter().next()) {
                let mut decision = fields(d, &["decided_by", "scope"]);
                decision["source"] = fields(&d["source"], &["kind"]);
                out["decision"] = json!({(name):decision});
            }
            out
        }
        "CompletionChunk" => {
            let mut out = fields(v, &["llm_call_ordinal"]);
            out["deltas"]=Value::Array(v["deltas"].as_array().into_iter().flatten().take(4).filter_map(|delta|{
                let (name,d)=delta.as_object()?.iter().next()?;
                Some(json!({(name):fields(d,&["call_id","tool_name","partial_json","provider_reason"])}))
            }).collect());
            out
        }
        "RelatedSessionMessageRecorded" => {
            let mut out = fields(v, &["direction"]);
            out["message"] = fields(
                &v["message"],
                &[
                    "kind",
                    "message_id",
                    "in_reply_to",
                    "delivery_mode",
                    "source_session_id",
                    "source_branch_id",
                    "caused_by_turn_id",
                    "destination_session_id",
                    "destination_branch_id",
                    "text",
                ],
            );
            out
        }
        "ContextCompacted" => fields(
            v,
            &["reason", "status", "messages_before", "messages_after"],
        ),
        "SessionParticipantsRecorded" => {
            let mut names = serde_json::Map::new();
            if let Some(dir) = v["participants"].as_object() {
                for (k, v) in dir.iter().filter(|(k, _)| k.len() <= 256).take(16) {
                    if let Some(s) = v.as_str() {
                        names.insert(k.clone(), Value::String(prefix(s, 128).into()));
                    }
                }
            }
            json!({"participants":names})
        }
        // Scalar fields used by turn/model/queue/error/spawn/settings rows.
        _ => fields(
            v,
            &[
                "turn_id",
                "model",
                "provider",
                "serving_provider",
                "llm_call_ordinal",
                "status",
                "source",
                "finish_reason",
                "child_session_id",
                "objective",
                "message",
                "queue_event_id",
                "outcome",
                "settings_revision_id",
                "connection_id",
                "model_id",
                "provider_endpoint",
            ],
        ),
    }
}

fn fields(value: &Value, names: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for &name in names {
        let Some(v) = value.get(name) else {
            continue;
        };
        let visible = match v {
            Value::String(s) if name.ends_with("_id") || name == "hash" => {
                // The exact event remains available by its typed UUID.
                if s.len() <= 512 {
                    v.clone()
                } else {
                    Value::Null
                }
            }
            Value::String(s) => Value::String(prefix(s, 384).to_owned()),
            Value::Null | Value::Bool(_) | Value::Number(_) => v.clone(),
            _ => continue,
        };
        out.insert(name.to_owned(), visible);
    }
    Value::Object(out)
}

pub(super) fn prefix(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
