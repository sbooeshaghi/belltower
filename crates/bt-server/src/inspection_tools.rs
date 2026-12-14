use base64::Engine;
use bt_core::{
    ApprovalRequirement, BelltowerError, BranchId, Result, SessionId, ToolCallId, ToolContext,
    ToolDisplayGroup, ToolExecutionMode, ToolExecutor, ToolInterruptBehavior, ToolMetadata,
    ToolResultEnvelope, ToolRiskClass, ToolSpec, TurnId, TurnInspection,
};
use bt_runtime::BelltowerRuntime;
use bt_tools::{BuiltInToolRegistry, truncate_text};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

const MESSAGE_PAGE_CHARS: usize = 2048;
const DEFAULT_TURN_LIMIT: usize = 10;
const MAX_TURN_LIMIT: usize = 50;
const DEFAULT_RAW_LIMIT: usize = 20;
const MAX_RAW_LIMIT: usize = 100;
const RAW_PREVIEW_LINES: usize = 64;
const RAW_PREVIEW_BYTES: usize = 4_096;

type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<ToolResultEnvelope>> + Send + 'a>>;

pub fn register_inspection_tools(
    registry: &mut BuiltInToolRegistry,
    runtime: Arc<BelltowerRuntime>,
    session_id: SessionId,
    branch_id: BranchId,
) {
    registry.register_arc(Arc::new(InspectionTool::new(
        runtime, session_id, branch_id,
    )));
}

#[derive(Clone, Copy)]
enum InspectionQuery {
    Session,
    Trace,
    Event,
    Message,
    Queue,
    Errors,
    Tool,
    Plan,
    Turns,
    Execution,
    RawTurn,
    Mcp,
    Lineage,
    Workflow,
}

impl InspectionQuery {
    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "session" => Ok(Self::Session),
            "trace" => Ok(Self::Trace),
            "event" => Ok(Self::Event),
            "message" => Ok(Self::Message),
            "queue" => Ok(Self::Queue),
            "errors" => Ok(Self::Errors),
            "tool" => Ok(Self::Tool),
            "plan" | "current_plan" => Ok(Self::Plan),
            "turns" => Ok(Self::Turns),
            "execution" => Ok(Self::Execution),
            "raw_turn" => Ok(Self::RawTurn),
            "mcp" => Ok(Self::Mcp),
            "lineage" => Ok(Self::Lineage),
            "workflow" => Ok(Self::Workflow),
            _ => Err(BelltowerError::InvalidState(format!(
                "unsupported inspect query `{raw}`"
            ))),
        }
    }
}

pub(super) fn trace_target(
    runtime: &BelltowerRuntime,
    caller: SessionId,
    branch: BranchId,
    args: &Value,
) -> Result<(SessionId, BranchId)> {
    if args.get("target_session_id").is_none() {
        return Ok((caller, branch));
    }
    let id = history_id(args, "target_session_id")?;
    if id == caller {
        return Ok((caller, branch));
    }
    crate::agent_tools::ensure_same_lineage(runtime, caller, id)?;
    let active = runtime
        .default_branch(id)?
        .ok_or_else(|| missing_session(id))?;
    Ok((id, active.branch_id))
}

struct InspectionTool {
    runtime: Arc<BelltowerRuntime>,
    session_id: SessionId,
    branch_id: BranchId,
}

impl InspectionTool {
    fn new(runtime: Arc<BelltowerRuntime>, session_id: SessionId, branch_id: BranchId) -> Self {
        Self {
            runtime,
            session_id,
            branch_id,
        }
    }

    async fn execute_inner(&self, query: InspectionQuery, arguments: Value) -> Result<Value> {
        match query {
            InspectionQuery::Session => {
                let inspection = self
                    .runtime
                    .inspect_session(self.session_id)?
                    .ok_or_else(|| missing_session(self.session_id))?;
                Ok(json!({ "inspection": inspection }))
            }
            InspectionQuery::Trace => self.inspect_trace(&arguments),
            InspectionQuery::Event => self.inspect_event(&arguments),
            InspectionQuery::Message => self.inspect_message(&arguments),
            InspectionQuery::Queue => {
                let inspection = self
                    .runtime
                    .inspect_queue(self.session_id)?
                    .ok_or_else(|| missing_session(self.session_id))?;
                Ok(json!({ "inspection": inspection }))
            }
            InspectionQuery::Errors => {
                let limit = parse_limit(&arguments, "limit", DEFAULT_TURN_LIMIT, MAX_TURN_LIMIT)?;
                let errors = self
                    .runtime
                    .session_errors(self.session_id)?
                    .ok_or_else(|| missing_session(self.session_id))?
                    .into_iter()
                    .rev()
                    .take(limit)
                    .collect::<Vec<_>>();
                Ok(json!({
                    "session_id": self.session_id,
                    "limit": limit,
                    "errors": errors
                }))
            }
            InspectionQuery::Tool => {
                let target_call_id = parse_target_call_id(&arguments)?;
                if let Some(inspection) = self
                    .runtime
                    .inspect_tool_call(self.session_id, target_call_id.clone())?
                {
                    return Ok(json!({ "inspection": inspection }));
                }

                let recent = self.recent_tool_call_ids()?;
                let suffix = if recent.is_empty() {
                    "no tool calls are recorded in this session".to_owned()
                } else {
                    format!("recent tool call ids: {}", recent.join(", "))
                };
                Err(BelltowerError::InvalidState(format!(
                    "tool call `{target_call_id}` not found in session `{}`; {suffix}",
                    self.session_id
                )))
            }
            InspectionQuery::Plan => {
                let inspection = self
                    .runtime
                    .current_plan(self.session_id, self.branch_id)?
                    .ok_or_else(|| {
                        BelltowerError::InvalidState("no active plan for this branch".to_owned())
                    })?;
                Ok(json!({ "inspection": inspection }))
            }
            InspectionQuery::Turns => {
                let limit = parse_limit(&arguments, "limit", DEFAULT_TURN_LIMIT, MAX_TURN_LIMIT)?;
                let turns = self
                    .runtime
                    .turn_history(self.session_id)?
                    .into_iter()
                    .rev()
                    .take(limit)
                    .collect::<Vec<_>>();
                Ok(json!({
                    "session_id": self.session_id,
                    "limit": limit,
                    "turns": turns
                }))
            }
            InspectionQuery::Execution => {
                let limit = parse_limit(&arguments, "limit", DEFAULT_TURN_LIMIT, MAX_TURN_LIMIT)?;
                let inspection = self
                    .runtime
                    .recent_session_execution(self.session_id, limit)?
                    .ok_or_else(|| missing_session(self.session_id))?;
                let turns = inspection.turns.into_iter().rev().collect::<Vec<_>>();
                Ok(json!({
                    "session_id": inspection.session_id,
                    "total_events": inspection.total_events,
                    "event_counts": inspection.event_counts,
                    "related_sessions": inspection.related_sessions,
                    "limit": limit,
                    "turns": turns
                }))
            }
            InspectionQuery::RawTurn => self.inspect_raw_turn(arguments),
            InspectionQuery::Mcp => {
                let inventory = self.runtime.mcp_inventory().await?;
                let tools = inventory
                    .tools
                    .into_iter()
                    .map(|tool| {
                        json!({
                            "server_name": tool.server_name,
                            "tool_name": tool.tool_name,
                            "qualified_name": tool.qualified_name,
                            "description": tool.description,
                            "parameters_schema": tool.parameters_schema,
                            "risk_class": "high",
                            "display_group": "external",
                            "approval_requirement": "conditional",
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "servers": inventory.servers,
                    "tools": tools,
                }))
            }
            InspectionQuery::Lineage => {
                let inspection = self
                    .runtime
                    .session_lineage(self.session_id)?
                    .ok_or_else(|| missing_session(self.session_id))?;
                Ok(json!({ "inspection": inspection }))
            }
            InspectionQuery::Workflow => {
                let inspection = self
                    .runtime
                    .session_workflow(self.session_id)?
                    .ok_or_else(|| missing_session(self.session_id))?;
                Ok(json!({ "inspection": inspection }))
            }
        }
    }

    fn history_branch(&self, arguments: &Value) -> Result<BranchId> {
        match arguments.get("branch_id") {
            Some(_) => history_id(arguments, "branch_id"),
            None => Ok(self.branch_id),
        }
    }

    fn inspect_message(&self, arguments: &Value) -> Result<Value> {
        let message_id = history_id(arguments, "message_id")?;
        let branch_id = self.history_branch(arguments)?;
        let message = self
            .runtime
            .branch_message_by_id(self.session_id, branch_id, message_id)?
            .ok_or_else(|| {
                BelltowerError::InvalidState(format!(
                    "message {message_id} not found in branch history"
                ))
            })?;
        message_page(
            &message,
            parse_index(arguments, "part_index")?,
            parse_index(arguments, "offset")?,
        )
    }

    fn inspect_trace(&self, arguments: &Value) -> Result<Value> {
        let branch = self.history_branch(arguments)?;
        let before = arguments
            .get("before_seq_id")
            .map(|v| {
                v.as_i64().filter(|n| *n > 0).ok_or_else(|| {
                    BelltowerError::InvalidState("before_seq_id must be a positive integer".into())
                })
            })
            .transpose()?;
        let limit = parse_limit(arguments, "limit", 10, 50)?;
        let (records, cursor) =
            self.runtime
                .branch_trace_page(self.session_id, branch, before, limit)?;
        let mut events = Vec::new();
        // Keep previews bounded even when tool output contains another trace.
        // Stable event / part IDs allow exact continuation via query=event.
        for record in records {
            let mut event = json!({"event_id":record.event_id,"seq_id":record.seq_id,"turn_id":record.turn_id,
                "branch_id":record.branch_id,"kind":record.payload.kind(),"occurred_at":record.occurred_at});
            let count = match &record.payload {
                bt_core::EventPayload::MessageAppended { message } => message.parts.len(),
                _ => 1,
            };
            let mut parts = Vec::new();
            for index in 0..count.min(8) {
                let page = Self::event_page(&record, index, 0)?;
                if let Some(role) = page.get("role") {
                    event["role"] = role.clone();
                }
                if let Some(source) = page.get("source_session_id") {
                    event["source_session_id"] = source.clone();
                }
                if let Some(person) = page.get("participant").filter(|p| !p.is_null()) {
                    event["participant"] = person.clone();
                }
                let text = page["text"].as_str().unwrap_or_default();
                let preview: String = text.chars().take(400).collect();
                parts.push(
                    json!({"part_index":index,"type":page["part_type"],"text":preview,
                    "truncated": preview.len()<text.len() || !page["next_offset"].is_null()}),
                );
            }
            event["part_count"] = json!(count);
            event["parts"] = json!(parts);
            events.push(event);
        }
        Ok(
            json!({"session_id":self.session_id,"branch_id":branch,"events":events,"next_before_seq_id":cursor}),
        )
    }

    fn inspect_event(&self, arguments: &Value) -> Result<Value> {
        let event_id = history_id(arguments, "event_id")?;
        let event = self
            .runtime
            .branch_search_event(self.session_id, self.history_branch(arguments)?, event_id)?
            .ok_or_else(|| {
                BelltowerError::InvalidState(format!(
                    "event {event_id} not found in searchable branch history"
                ))
            })?;
        let part_index = parse_index(arguments, "part_index")?;
        let offset = parse_index(arguments, "offset")?;
        Self::event_page(&event, part_index, offset)
    }

    fn event_page(
        event: &bt_core::EventEnvelope,
        part_index: usize,
        offset: usize,
    ) -> Result<Value> {
        let event_id = event.event_id;
        let kind = event.payload.kind();
        let mut page = match &event.payload {
            bt_core::EventPayload::MessageAppended { message } => {
                message_page(message, part_index, offset)?
            }
            bt_core::EventPayload::RelatedSessionMessageRecorded { message, .. } => {
                let source_session_id = message.source_session_id;
                let mut page =
                    message_page(&message.clone().into_history_message(), part_index, offset)?;
                page["source_session_id"] = json!(source_session_id);
                page
            }
            payload => {
                if part_index != 0 {
                    return Err(BelltowerError::InvalidState(
                        "part_index only addresses message parts".into(),
                    ));
                }
                let (text, next_offset) = text_page(&serde_json::to_string(&payload)?, offset)?;
                json!({ "part_type": "event_payload", "text": text, "offset": offset, "next_offset": next_offset })
            }
        };
        page["event_id"] = json!(event_id);
        page["event_kind"] = json!(kind);
        page["branch_id"] = json!(event.branch_id);
        page["session_id"] = json!(event.session_id);
        Ok(page)
    }

    fn recent_tool_call_ids(&self) -> Result<Vec<String>> {
        let Some(execution) = self.runtime.session_execution(self.session_id)? else {
            return Ok(Vec::new());
        };

        let mut ids = execution
            .turns
            .iter()
            .rev()
            .flat_map(|turn| turn.tool_calls.iter().rev())
            .map(|tool| tool.call_id.to_string())
            .take(5)
            .collect::<Vec<_>>();
        ids.dedup();
        Ok(ids)
    }

    fn inspect_raw_turn(&self, arguments: Value) -> Result<Value> {
        let limit = parse_limit(&arguments, "limit", DEFAULT_RAW_LIMIT, MAX_RAW_LIMIT)?;
        let llm_call_ordinal = parse_llm_call_ordinal(&arguments)?;
        let before_chunk_id = arguments
            .get("before_chunk_id")
            .map(|value| {
                value.as_i64().filter(|id| *id > 0).ok_or_else(|| {
                    BelltowerError::InvalidState(
                        "before_chunk_id must be a positive integer".into(),
                    )
                })
            })
            .transpose()?;
        let turns = self.runtime.turn_history(self.session_id)?;
        let (selected_turn_id, selected_branch_id, selected_turn) =
            select_turn(&turns, self.branch_id, parse_turn_id(&arguments)?)?;

        let page = self.runtime.turn_raw_chunks_page(
            self.session_id,
            selected_branch_id,
            selected_turn_id,
            llm_call_ordinal,
            before_chunk_id,
            limit,
        )?;

        let chunks = page
            .items
            .into_iter()
            .map(|record| {
                let (preview_kind, preview) = render_raw_preview(&record.content);
                json!({
                    "chunk_id": record.chunk_id,
                    "branch_id": record.branch_id,
                    "turn_id": record.turn_id,
                    "llm_call_ordinal": record.llm_call_ordinal,
                    "event_id": record.event_id,
                    "provider": record.provider,
                    "stream_name": record.stream_name,
                    "received_at": record.received_at,
                    "preview_kind": preview_kind,
                    "preview": preview
                })
            })
            .collect::<Vec<_>>();

        Ok(json!({
            "session_id": self.session_id,
            "selected_turn": selected_turn,
            "llm_call_ordinal": llm_call_ordinal,
            "limit": limit,
            "has_more_before": page.has_more_before,
            "oldest_chunk_id": page.oldest_chunk_id,
            "newest_chunk_id": page.newest_chunk_id,
            "chunks": chunks
        }))
    }
}

impl ToolExecutor for InspectionTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "inspect".to_owned(),
            description:
                "Use query=trace to read committed messages, provider-disclosed reasoning, tools, approvals and errors. Use list_agents for a parent, child or sibling target_session_id. Page back with next_before_seq_id. Read a full part with query=event, same target, event_id, part_index and offset. Use query=message for a compaction pointer. Also inspect your own harness state."
                    .to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["query", "call_id"],
                "properties": {
                    "call_id": {"type": "string"},
                    "query": {
                        "type": "string",
                        "enum": ["session", "trace", "event", "message", "queue", "errors", "tool", "plan", "current_plan", "turns", "execution", "raw_turn", "mcp", "lineage", "workflow"]
                    },
                    "target_session_id":{"type":"string","description":"For trace and event only. Session ID in this agent tree, defaulting to your own."},
                    "before_seq_id":{"type":"integer","minimum":1,"description":"For trace, pass next_before_seq_id to read earlier records."},
                    "event_id": {"type": "string", "description": "Event ID from trace or session_search (query=event)."},
                    "message_id": {"type": "string", "description": "Original message ID from a context summary or search (query=message)."},
                    "branch_id": {"type": "string", "description": "For trace, event or message reads, defaults to the target active branch and its inherited history. Pass the hit’s branch_id after an all-branches search."},
                    "part_index": {"type": "integer", "minimum": 0, "description": "Zero-based message part, defaults to zero."},
                    "offset": {"type": "integer", "minimum": 0, "description": "Unicode character offset for an event or message page. Pass next_offset to continue."},
                    "target_call_id": {"type": "string"},
                    "tool_call_id": {"type": "string"},
                    "id": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_RAW_LIMIT, "description": "Raw chunk pages allow up to 100 entries. Other queries allow up to 50."},
                    "turn_id": {"type": "string"},
                    "llm_call_ordinal": {"type": "integer", "minimum": 1},
                    "before_chunk_id": {"type": "integer", "minimum": 1, "description": "For raw_turn, pass the previous page’s oldest_chunk_id with the same turn_id and optional llm_call_ordinal to read earlier chunks."}
                },
                "additionalProperties": false
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec![
                    "inspect".to_owned(),
                    "execution".to_owned(),
                    "errors".to_owned(),
                    "workflow".to_owned(),
                    "raw".to_owned(),
                    "plan".to_owned(),
                    "mcp".to_owned(),
                ],
                display_group: ToolDisplayGroup::Inspection,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, _context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = parse_call_id(&arguments)?;
            let query = parse_query(&arguments)?;
            let (target, default_branch) =
                trace_target(&self.runtime, self.session_id, self.branch_id, &arguments)?;
            let output = if target == self.session_id {
                self.execute_inner(query, arguments).await?
            } else {
                let reader = Self::new(self.runtime.clone(), target, default_branch);
                match query {
                    InspectionQuery::Trace => reader.inspect_trace(&arguments)?,
                    InspectionQuery::Event => {
                        let id = history_id(&arguments, "event_id")?;
                        let event = self
                            .runtime
                            .trace_event(target, reader.history_branch(&arguments)?, id)?
                            .ok_or_else(|| {
                                BelltowerError::InvalidState(
                                    "Event not available in agent trace".into(),
                                )
                            })?;
                        Self::event_page(
                            &event,
                            parse_index(&arguments, "part_index")?,
                            parse_index(&arguments, "offset")?,
                        )?
                    }
                    _ => {
                        return Err(BelltowerError::InvalidState(
                            "Use trace or event for another agent".into(),
                        ));
                    }
                }
            };
            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "inspect".to_owned(),
                is_error: false,
                output,
                duration_ms: None,
            })
        })
    }
}

fn parse_call_id(arguments: &Value) -> Result<ToolCallId> {
    arguments
        .get("call_id")
        .and_then(Value::as_str)
        .map(ToolCallId::new)
        .ok_or_else(|| BelltowerError::InvalidState("missing string argument `call_id`".to_owned()))
}

fn history_id<T: FromStr>(arguments: &Value, field: &str) -> Result<T>
where
    T::Err: std::fmt::Display,
{
    arguments
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| BelltowerError::InvalidState(format!("missing {field}")))?
        .parse()
        .map_err(|error| BelltowerError::InvalidState(format!("invalid {field}: {error}")))
}

fn message_page(message: &bt_core::Message, part_index: usize, offset: usize) -> Result<Value> {
    let part = message.parts.get(part_index).ok_or_else(|| {
        BelltowerError::InvalidState(format!(
            "part_index {part_index} exceeds message part count {}",
            message.parts.len()
        ))
    })?;
    use bt_core::MessagePart;
    use std::borrow::Cow;
    let (part_type, body): (&str, Cow<'_, str>) = match part {
        MessagePart::Text { text } => ("text", Cow::Borrowed(text)),
        MessagePart::Reasoning {
            text,
            redacted,
            summary,
            ..
        } => (
            if *redacted {
                "reasoning_redacted"
            } else if *summary {
                "reasoning_summary"
            } else {
                "reasoning"
            },
            Cow::Borrowed(if *redacted {
                ""
            } else {
                text.as_deref().unwrap_or("")
            }),
        ),
        MessagePart::Refusal { text, .. } => {
            ("refusal", Cow::Borrowed(text.as_deref().unwrap_or("")))
        }
        MessagePart::ToolCall { call } => ("tool_call", Cow::Owned(serde_json::to_string(call)?)),
        MessagePart::ToolResult { result } => {
            ("tool_result", Cow::Owned(serde_json::to_string(result)?))
        }
        MessagePart::Structured { value, .. } => {
            ("structured", Cow::Owned(serde_json::to_string(value)?))
        }
        MessagePart::Image { image } => ("image", Cow::Owned(serde_json::to_string(image)?)),
    };
    let (text, next_offset) = text_page(&body, offset)?;
    Ok(json!({
        "message_id": message.message_id, "role": message.role, "participant": message.participant,
        "part_count": message.parts.len(), "part_index": part_index, "part_type": part_type,
        "offset": offset, "next_offset": next_offset, "text": text
    }))
}

fn text_page(body: &str, offset: usize) -> Result<(String, Option<usize>)> {
    let mut chars = body.chars();
    if offset > 0 && chars.nth(offset - 1).is_none() {
        return Err(BelltowerError::InvalidState(format!(
            "offset {offset} exceeds part length"
        )));
    }
    let text: String = chars.by_ref().take(MESSAGE_PAGE_CHARS).collect();
    let next_offset = chars.next().map(|_| offset + MESSAGE_PAGE_CHARS);
    Ok((text, next_offset))
}

fn parse_query(arguments: &Value) -> Result<InspectionQuery> {
    let raw = arguments
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            BelltowerError::InvalidState("missing string argument `query`".to_owned())
        })?;
    InspectionQuery::parse(raw)
}

fn parse_target_call_id(arguments: &Value) -> Result<ToolCallId> {
    arguments
        .get("target_call_id")
        .or_else(|| arguments.get("tool_call_id"))
        .or_else(|| arguments.get("lookup_call_id"))
        .or_else(|| arguments.get("id"))
        .and_then(Value::as_str)
        .map(ToolCallId::new)
        .ok_or_else(|| {
            BelltowerError::InvalidState(
                "missing string argument `target_call_id` (or `tool_call_id` / `id`)".to_owned(),
            )
        })
}

fn parse_index(arguments: &Value, field: &str) -> Result<usize> {
    match arguments.get(field) {
        None => Ok(0),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| {
                BelltowerError::InvalidState(format!("{field} must be a nonnegative integer"))
            }),
    }
}

fn parse_limit(arguments: &Value, field: &str, default: usize, max: usize) -> Result<usize> {
    let Some(raw) = arguments.get(field) else {
        return Ok(default);
    };
    let raw = raw.as_u64().ok_or_else(|| {
        BelltowerError::InvalidState(format!("missing integer argument `{field}`"))
    })?;
    Ok(raw.clamp(1, max as u64) as usize)
}

fn parse_turn_id(arguments: &Value) -> Result<Option<TurnId>> {
    let Some(raw) = arguments.get("turn_id") else {
        return Ok(None);
    };
    let raw = raw.as_str().ok_or_else(|| {
        BelltowerError::InvalidState("missing string argument `turn_id`".to_owned())
    })?;
    let turn_id = TurnId::from_str(raw)
        .map_err(|error| BelltowerError::InvalidState(format!("invalid `turn_id`: {error}")))?;
    Ok(Some(turn_id))
}

fn parse_llm_call_ordinal(arguments: &Value) -> Result<Option<u32>> {
    let Some(raw) = arguments.get("llm_call_ordinal") else {
        return Ok(None);
    };
    let raw = raw.as_u64().ok_or_else(|| {
        BelltowerError::InvalidState("missing integer argument `llm_call_ordinal`".to_owned())
    })?;
    let ordinal = u32::try_from(raw).map_err(|error| {
        BelltowerError::InvalidState(format!("invalid `llm_call_ordinal`: {error}"))
    })?;
    if ordinal == 0 {
        return Err(BelltowerError::InvalidState(
            "`llm_call_ordinal` must be >= 1".to_owned(),
        ));
    }
    Ok(Some(ordinal))
}

fn select_turn(
    turns: &[TurnInspection],
    current_branch_id: BranchId,
    explicit_turn_id: Option<TurnId>,
) -> Result<(TurnId, BranchId, Value)> {
    let selected = match explicit_turn_id {
        Some(turn_id) => turns.iter().find(|turn| turn.turn_id == turn_id),
        None => turns
            .iter()
            .rev()
            .find(|turn| turn.branch_id == current_branch_id),
    }
    .ok_or_else(|| {
        BelltowerError::InvalidState(match explicit_turn_id {
            Some(turn_id) => format!("turn `{turn_id}` not found in this session"),
            None => "no turns recorded yet on the current branch".to_owned(),
        })
    })?;

    Ok((
        selected.turn_id,
        selected.branch_id,
        serde_json::to_value(selected)
            .map_err(|error| BelltowerError::InvalidState(error.to_string()))?,
    ))
}

fn render_raw_preview(content: &[u8]) -> (&'static str, String) {
    match std::str::from_utf8(content) {
        Ok(text) => (
            "utf8",
            truncate_text(text, RAW_PREVIEW_LINES, RAW_PREVIEW_BYTES),
        ),
        Err(_) => (
            "base64",
            truncate_text(
                &base64::engine::general_purpose::STANDARD.encode(content),
                RAW_PREVIEW_LINES,
                RAW_PREVIEW_BYTES,
            ),
        ),
    }
}

fn missing_session(session_id: SessionId) -> BelltowerError {
    BelltowerError::InvalidState(format!("session `{session_id}` not found"))
}

#[cfg(test)]
mod tests;
