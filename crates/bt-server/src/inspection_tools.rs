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
                    .session_execution(self.session_id)?
                    .ok_or_else(|| missing_session(self.session_id))?;
                let turns = inspection
                    .turns
                    .into_iter()
                    .rev()
                    .take(limit)
                    .collect::<Vec<_>>();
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
        let kind = event.payload.kind();
        let mut page = match event.payload {
            bt_core::EventPayload::MessageAppended { message } => {
                message_page(&message, part_index, offset)?
            }
            bt_core::EventPayload::RelatedSessionMessageRecorded { message, .. } => {
                let source_session_id = message.source_session_id;
                let mut page = message_page(&message.into_history_message(), part_index, offset)?;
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
                "Open a session_search hit with query=event and its event_id, part_index and offset when present, or a compaction pointer with query=message and its message_id. Text preserves whitespace. Also inspect recorded harness state."
                    .to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["query", "call_id"],
                "properties": {
                    "call_id": {"type": "string"},
                    "query": {
                        "type": "string",
                        "enum": ["session", "event", "message", "queue", "errors", "tool", "plan", "current_plan", "turns", "execution", "raw_turn", "mcp", "lineage", "workflow"]
                    },
                    "event_id": {"type": "string", "description": "Event ID from a session_search hit (query=event)."},
                    "message_id": {"type": "string", "description": "Original message ID from a context summary or search (query=message)."},
                    "branch_id": {"type": "string", "description": "For event or message reads, defaults to the current branch and its inherited history. Pass the hit’s branch_id after an all-branches search."},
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
            let output = self.execute_inner(query, arguments).await?;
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
            if *summary {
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
mod tests {
    use super::InspectionTool;
    use bt_core::{
        BelltowerConfig, CompletionSummary, ConnectionId, FinishReason, Role, TokenUsage,
        ToolCallId, ToolContext, TurnId, traits::ToolExecutor,
    };
    use bt_runtime::BelltowerRuntime;
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::NamedTempFile;

    fn fixture() -> (
        Arc<BelltowerRuntime>,
        bt_core::SessionRecord,
        bt_core::BranchRecord,
        NamedTempFile,
    ) {
        let config = BelltowerConfig::from_embedded().expect("config");
        let file = NamedTempFile::new().expect("tempfile");
        let runtime = Arc::new(BelltowerRuntime::open(config, file.path()).expect("runtime"));
        let (session, branch) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("local"),
                None,
                bt_core::SessionToolMode::Extended,
                Some("inspection-demo".to_owned()),
                None,
            )
            .expect("session");
        (runtime, session, branch, file)
    }

    fn tool(
        runtime: Arc<BelltowerRuntime>,
        session: bt_core::SessionRecord,
        branch: bt_core::BranchRecord,
    ) -> InspectionTool {
        InspectionTool::new(runtime, session.session_id, branch.branch_id)
    }

    fn context() -> ToolContext {
        ToolContext::new("/tmp/project".into())
    }

    #[tokio::test]
    async fn inspect_message_reads_exact_journal_parts_across_unicode_pages() {
        use bt_core::{Message, MessagePart};
        let (runtime, session, branch, _file) = fixture();
        let prefix = "".repeat(super::MESSAGE_PAGE_CHARS - 1);
        let body = format!("{prefix}🦉\t  marker\r\ne\u{301}  ");
        let mut message = Message::new(
            Role::User,
            vec![
                MessagePart::Text { text: body.clone() },
                MessagePart::Structured {
                    schema_name: None,
                    value: json!({"count": 3}),
                },
            ],
        );
        let id = message.message_id;
        message.participant = Some("Ada".to_owned().try_into().unwrap());
        runtime
            .append_raw_message(&session, &branch, message, None)
            .unwrap();
        let hits = runtime
            .search_session_history(session.session_id, Some(branch.branch_id), "marker", 8)
            .unwrap();
        assert_eq!(hits[0].message_id, Some(id));
        let inspect = tool(runtime, session, branch);
        let mut args =
            json!({"query":"message", "message_id":hits[0].message_id, "call_id":"recall"});
        let first = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(first["role"], "User");
        assert_eq!(first["participant"], "Ada");
        assert_eq!(first["part_count"], 2);
        assert_eq!(first["part_type"], "text");
        assert_eq!(first["next_offset"], super::MESSAGE_PAGE_CHARS);
        args["offset"] = first["next_offset"].clone();
        let second = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(second["text"], "\t  marker\r\ne\u{301}  ");
        assert!(second["next_offset"].is_null());
        assert_eq!(
            first["text"].as_str().unwrap().to_owned() + second["text"].as_str().unwrap(),
            body
        );
        args["offset"] = json!(body.chars().count());
        assert_eq!(
            inspect
                .execute(args.clone(), context())
                .await
                .unwrap()
                .output["text"],
            ""
        );
        args["offset"] = json!(body.chars().count() + 1);
        assert!(inspect.execute(args.clone(), context()).await.is_err());
        args["offset"] = json!(0);
        args["part_index"] = json!(1);
        assert_eq!(
            inspect
                .execute(args.clone(), context())
                .await
                .unwrap()
                .output["text"],
            r#"{"count":3}"#
        );
        args["part_index"] = json!(2);
        assert!(inspect.execute(args, context()).await.is_err());
    }

    #[tokio::test]
    async fn search_hit_opens_the_matched_part_and_passage_on_its_branch() {
        use bt_core::{Message, MessagePart};
        let (runtime, session, root, _file) = fixture();
        let sid = session.session_id;
        runtime
            .append_message(&session, &root, Role::User, "shared fork point")
            .unwrap();
        let anchor = runtime
            .search_session_history(sid, Some(root.branch_id), "fork point", 1)
            .unwrap()
            .remove(0);
        let fork = runtime
            .create_branch(sid, root.branch_id, Some(anchor.event_id), false, None)
            .unwrap();
        let body = format!("{}\r\n  source  İSTANBUL\t🦉 ", "λ".repeat(5_000));
        let message = Message::new(
            Role::User,
            vec![
                MessagePart::Structured {
                    schema_name: None,
                    value: json!({"title":"introduction"}),
                },
                MessagePart::Text { text: body.clone() },
            ],
        );
        runtime
            .append_raw_message(&session, &root, message, None)
            .unwrap();

        let mut registry = bt_tools::BuiltInToolRegistry::default();
        crate::session_search_tool::register_session_search_tool(
            &mut registry,
            runtime.clone(),
            sid,
            fork.branch_id,
        );
        super::register_inspection_tools(&mut registry, runtime.clone(), sid, fork.branch_id);
        let search = registry.get("session_search").unwrap();
        let inspect = registry.get("inspect").unwrap();
        let mut search_args = json!({"call_id": "find", "query": "source  i"});
        let hits = search
            .execute(search_args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(hits["results"], json!([]));
        search_args["include_all_branches"] = json!(true);
        let hits = search.execute(search_args, context()).await.unwrap().output;
        let hit = &hits["results"][0];
        assert_eq!(hit["part_index"], 1);
        assert_eq!(hit["branch_id"], json!(root.branch_id));
        let offset = hit["offset"].as_u64().unwrap() as usize;
        assert!(offset > super::MESSAGE_PAGE_CHARS);
        let mut args = json!({"call_id": "open", "query": "event", "event_id": hit["event_id"],
            "part_index": hit["part_index"], "offset": hit["offset"]});
        assert!(inspect.execute(args.clone(), context()).await.is_err());
        args["branch_id"] = hit["branch_id"].clone();
        let page = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(page["text"], body.chars().skip(offset).collect::<String>());
        assert!(
            page["text"]
                .as_str()
                .unwrap()
                .contains("\r\n  source  İSTANBUL\t🦉 ")
        );
        assert_eq!(page["message_id"], hit["message_id"]);
        assert_eq!(page["event_id"], hit["event_id"]);
        assert_eq!(page["event_kind"], "message.appended");
        assert!(page["next_offset"].is_null());
        let inherited = inspect
            .execute(
                json!({"call_id":"inherited","query":"event","event_id":anchor.event_id}),
                context(),
            )
            .await
            .unwrap();
        assert_eq!(inherited.output["text"], "shared fork point");

        let (other, other_root) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("local"),
                None,
                bt_core::SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap();
        let other_inspect = tool(runtime, other, other_root);
        assert!(
            other_inspect
                .execute(args.clone(), context())
                .await
                .is_err()
        );
        args["query"] = json!("message");
        args["message_id"] = hit["message_id"].clone();
        assert!(other_inspect.execute(args, context()).await.is_err());
    }

    #[tokio::test]
    async fn inspect_event_pages_the_historical_record_returned_by_search() {
        let (runtime, session, branch, _file) = fixture();
        let original = bt_core::PlanItem {
            id: "check".into(),
            content: format!("original step {}", "🦉".repeat(2_050)),
            status: bt_core::PlanStatus::Pending,
        };
        let updated = bt_core::PlanItem {
            content: "replacement step".into(),
            status: bt_core::PlanStatus::Completed,
            ..original.clone()
        };
        for item in [original.clone(), updated] {
            runtime
                .record_plan_updated(session.session_id, branch.branch_id, vec![item], None)
                .unwrap();
        }
        let hit = runtime
            .search_session_history(
                session.session_id,
                Some(branch.branch_id),
                "original step",
                1,
            )
            .unwrap()
            .remove(0);
        assert!(hit.part_index.is_none());
        let expected = serde_json::to_string(&bt_core::EventPayload::PlanUpdated {
            items: vec![original],
        })
        .unwrap();
        let inspect = tool(runtime, session, branch);
        let mut args = json!({"query":"event", "event_id":hit.event_id, "call_id":"reread"});
        let first = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(first["event_kind"], "plan.updated");
        assert_eq!(first["part_type"], "event_payload");
        assert_eq!(first["next_offset"], super::MESSAGE_PAGE_CHARS);
        args["offset"] = first["next_offset"].clone();
        let last = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(
            first["text"].as_str().unwrap().to_owned() + last["text"].as_str().unwrap(),
            expected
        );
        assert!(last["next_offset"].is_null());
        args["part_index"] = json!(1);
        assert!(inspect.execute(args, context()).await.is_err());
    }

    #[tokio::test]
    async fn inspect_session_reports_current_counts() {
        let (runtime, session, branch, _file) = fixture();
        runtime
            .append_message(&session, &branch, Role::User, "hello")
            .expect("append message");
        let expected_session_id = session.session_id;

        let result = tool(runtime, session, branch)
            .execute(
                json!({ "call_id": "call-1", "query": "session" }),
                context(),
            )
            .await
            .expect("tool result");

        assert_eq!(result.tool_name, "inspect");
        assert_eq!(result.output["inspection"]["message_count"], 1);
        assert_eq!(
            result.output["inspection"]["session"]["session_id"],
            json!(expected_session_id)
        );
    }

    #[tokio::test]
    async fn inspect_turns_returns_latest_first_with_limit() {
        let (runtime, session, branch, _file) = fixture();
        let first_turn = TurnId::new();
        let second_turn = TurnId::new();

        for turn_id in [first_turn, second_turn] {
            runtime
                .record_turn_started(
                    session.session_id,
                    branch.branch_id,
                    turn_id,
                    "openai-compatible".to_owned(),
                    "o4-mini".to_owned(),
                    1,
                    session.settings_revision_id,
                    bt_core::TurnStartSource::UserMessage,
                    None,
                )
                .expect("turn started");
            runtime
                .record_completion_requested(
                    session.session_id,
                    branch.branch_id,
                    1,
                    "openai-compatible".to_owned(),
                    "o4-mini".to_owned(),
                    1,
                    turn_id,
                )
                .expect("completion requested");
            runtime
                .record_completion_finished(
                    session.session_id,
                    branch.branch_id,
                    CompletionSummary {
                        response_model: None,
                        reported_cost_usd: None,
                        serving_provider: None,
                        provider: "openai-compatible".to_owned(),
                        model: "o4-mini".to_owned(),
                        finish_reason: FinishReason::Stop,
                        usage: TokenUsage {
                            reported: Some(true),
                            prompt_tokens: 10,
                            completion_tokens: 5,
                            total_tokens: 15,
                            cache_read_tokens: None,
                            cache_write_tokens: None,
                            reasoning_tokens: None,
                        },
                        cost: None,
                        latency_ms: 42,
                    },
                    1,
                    turn_id,
                )
                .expect("completion finished");
            runtime
                .record_turn_finished(
                    session.session_id,
                    branch.branch_id,
                    turn_id,
                    "openai-compatible".to_owned(),
                    "o4-mini".to_owned(),
                    "completed".to_owned(),
                    Some("Stop".to_owned()),
                    42,
                )
                .expect("turn finished");
        }

        let result = tool(runtime, session, branch)
            .execute(
                json!({ "call_id": "call-2", "query": "turns", "limit": 1 }),
                context(),
            )
            .await
            .expect("tool result");

        let turns = result.output["turns"].as_array().expect("turn array");
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["turn_id"], json!(second_turn));
    }

    #[tokio::test]
    async fn inspect_errors_returns_latest_canonical_errors_first() {
        let (runtime, session, branch, _file) = fixture();
        let turn_id = TurnId::new();
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn_id,
                "openai-compatible".to_owned(),
                "qwen3.5:latest".to_owned(),
                1,
                session.settings_revision_id,
                bt_core::TurnStartSource::UserMessage,
                None,
            )
            .expect("turn started");
        runtime
            .record_session_error(
                session.session_id,
                branch.branch_id,
                &bt_core::BelltowerError::Provider("first provider failure".to_owned()),
                Some(turn_id),
                bt_core::SpanKind::Llm,
            )
            .expect("first error");
        runtime
            .record_session_error(
                session.session_id,
                branch.branch_id,
                &bt_core::BelltowerError::Runtime("second runtime failure".to_owned()),
                Some(turn_id),
                bt_core::SpanKind::Agent,
            )
            .expect("second error");

        let result = tool(runtime, session, branch)
            .execute(
                json!({ "call_id": "call-errors", "query": "errors", "limit": 1 }),
                context(),
            )
            .await
            .expect("tool result");

        assert_eq!(result.tool_name, "inspect");
        let errors = result.output["errors"].as_array().expect("error array");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["code"], json!("runtime_error"));
        assert_eq!(errors[0]["turn_id"], json!(turn_id));
        assert_eq!(errors[0]["span_kind"], json!("Agent"));
    }

    #[tokio::test]
    async fn inspect_tool_returns_projection_and_event_context() {
        let (runtime, session, branch, _file) = fixture();
        let turn_id = TurnId::new();
        let call_id = ToolCallId::new("call-list");
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                1,
                session.settings_revision_id,
                bt_core::TurnStartSource::UserMessage,
                None,
            )
            .expect("turn started");
        runtime
            .record_tool_call_requested(
                session.session_id,
                branch.branch_id,
                call_id.clone(),
                "list".to_owned(),
                json!({ "path": "." }),
                Some(turn_id),
            )
            .expect("tool call requested");
        runtime
            .record_tool_execution(
                session.session_id,
                branch.branch_id,
                bt_core::ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: call_id.clone(),
                    tool_name: "list".to_owned(),
                    is_error: false,
                    output: json!({ "entries": ["Cargo.toml", "crates"] }),
                    duration_ms: Some(12),
                },
                Some(turn_id),
            )
            .expect("tool result");

        let result = tool(runtime, session, branch)
            .execute(
                json!({
                    "call_id": "call-inspect-tool",
                    "query": "tool",
                    "target_call_id": call_id,
                }),
                context(),
            )
            .await
            .expect("tool result");

        assert_eq!(result.tool_name, "inspect");
        assert_eq!(result.output["inspection"]["tool_name"], json!("list"));
        assert_eq!(result.output["inspection"]["turn_id"], json!(turn_id));
        assert_eq!(result.output["inspection"]["requested_seq_id"], json!(4));
        assert_eq!(result.output["inspection"]["completed_seq_id"], json!(5));
        assert_eq!(
            result.output["inspection"]["execution_status"],
            json!("completed")
        );
        assert_eq!(result.output["inspection"]["arguments"]["path"], json!("."));
    }

    #[tokio::test]
    async fn inspect_tool_accepts_model_facing_tool_call_id_alias() {
        let (runtime, session, branch, _file) = fixture();
        let call_id = ToolCallId::new("call-read");
        runtime
            .record_tool_call_requested(
                session.session_id,
                branch.branch_id,
                call_id.clone(),
                "read".to_owned(),
                json!({ "path": "README.md" }),
                None,
            )
            .expect("tool call requested");

        let result = tool(runtime, session, branch)
            .execute(
                json!({
                    "call_id": "call-inspect-tool",
                    "query": "tool",
                    "tool_call_id": call_id,
                }),
                context(),
            )
            .await
            .expect("tool result");

        assert_eq!(result.output["inspection"]["tool_name"], json!("read"));
        assert_eq!(
            result.output["inspection"]["arguments"]["path"],
            json!("README.md")
        );
    }

    #[tokio::test]
    async fn inspect_tool_missing_call_reports_recent_ids() {
        let (runtime, session, branch, _file) = fixture();
        let turn_id = TurnId::new();
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                1,
                session.settings_revision_id,
                bt_core::TurnStartSource::UserMessage,
                None,
            )
            .expect("turn started");
        runtime
            .record_tool_call_requested(
                session.session_id,
                branch.branch_id,
                ToolCallId::new("call-read"),
                "read".to_owned(),
                json!({ "path": "README.md" }),
                Some(turn_id),
            )
            .expect("tool call requested");

        let error = tool(runtime, session, branch)
            .execute(
                json!({
                    "call_id": "call-inspect-tool",
                    "query": "tool",
                    "tool_call_id": "call-missing",
                }),
                context(),
            )
            .await
            .expect_err("missing target call should report context");
        let message = error.to_string();

        assert!(message.contains("tool call `call-missing` not found"));
        assert!(message.contains("recent tool call ids: call-read"));
    }

    #[tokio::test]
    async fn inspect_workflow_reports_child_sessions() {
        let (runtime, session, branch, _file) = fixture();
        runtime
            .append_message(&session, &branch, Role::User, "hello")
            .expect("append message");
        let _child = runtime
            .spawn_child_session(
                session.session_id,
                branch.branch_id,
                None,
                "inspect logs".to_owned(),
                Some("child".to_owned()),
                None,
                None,
            )
            .expect("spawn child");

        let result = tool(runtime, session, branch)
            .execute(
                json!({ "call_id": "call-workflow", "query": "workflow" }),
                context(),
            )
            .await
            .expect("tool result");

        assert_eq!(result.tool_name, "inspect");
        assert_eq!(result.output["inspection"]["node_count"], json!(2));
        assert_eq!(
            result.output["inspection"]["nodes"][0]["child_session_count"],
            json!(1)
        );
    }

    #[tokio::test]
    async fn inspect_raw_turn_defaults_to_latest_turn_on_current_branch() {
        let (runtime, session, branch, _file) = fixture();
        let turn_id = TurnId::new();
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                1,
                session.settings_revision_id,
                bt_core::TurnStartSource::UserMessage,
                None,
            )
            .expect("turn started");
        runtime
            .append_raw_chunk(
                session.session_id,
                branch.branch_id,
                Some(turn_id),
                "openai-compatible",
                "response",
                Some(1),
                b"{\"delta\":\"hello\"}",
            )
            .expect("raw chunk");

        let result = tool(runtime, session, branch)
            .execute(
                json!({ "call_id": "call-3", "query": "raw_turn" }),
                context(),
            )
            .await
            .expect("tool result");

        assert_eq!(result.output["selected_turn"]["turn_id"], json!(turn_id));
        assert_eq!(result.output["chunks"][0]["llm_call_ordinal"], 1);
        assert_eq!(result.output["chunks"][0]["preview_kind"], "utf8");
    }

    #[tokio::test]
    async fn inspect_pages_a_recorded_model_call_back_to_its_first_chunk() {
        let archive = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/recording/multiplayer-plate-reader.bttrace");
        let tmp = tempfile::tempdir().unwrap();
        let fork =
            bt_recorder::fork_archive(&archive, &tmp.path().join("assay"), None, false).unwrap();
        let runtime = Arc::new(
            BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), &fork.database)
                .unwrap(),
        );
        let session_id = fork.continuation.session_id;
        let branch_id = fork.continuation.parent_branch_id;
        let turn_id: TurnId = "8dec066b-269e-44e0-ad82-1300455fe14a".parse().unwrap();
        let expected: Vec<_> = bt_session::SqliteSessionStore::open(&fork.database)
            .unwrap()
            .load_all_raw_chunks(session_id)
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.branch_id == Some(branch_id)
                    && row.turn_id == Some(turn_id)
                    && row.llm_call_ordinal == Some(3)
            })
            .map(|row| (row.chunk_id, super::render_raw_preview(&row.content).1))
            .collect();
        assert_eq!(expected.len(), 98);
        let inspect = InspectionTool::new(runtime, session_id, branch_id);
        let mut args = json!({"call_id":"read-page", "query":"raw_turn", "turn_id":turn_id, "llm_call_ordinal":3});
        let mut pages = Vec::new();
        loop {
            let page = inspect
                .execute(args.clone(), context())
                .await
                .unwrap()
                .output;
            let rows = page["chunks"].as_array().unwrap();
            assert!(!rows.is_empty() && rows.len() <= super::DEFAULT_RAW_LIMIT);
            pages.push(
                rows.iter()
                    .map(|row| {
                        (
                            row["chunk_id"].as_i64().unwrap(),
                            row["preview"].as_str().unwrap().to_owned(),
                        )
                    })
                    .collect::<Vec<_>>(),
            );
            if page["has_more_before"] == false {
                break;
            }
            let oldest = page["oldest_chunk_id"].as_i64().unwrap();
            assert!(
                args["before_chunk_id"]
                    .as_i64()
                    .is_none_or(|previous| oldest < previous)
            );
            args["before_chunk_id"] = json!(oldest);
        }
        assert_eq!(
            pages.into_iter().rev().flatten().collect::<Vec<_>>(),
            expected
        );
        for invalid in [json!(0), json!(-1), json!("last")] {
            args["before_chunk_id"] = invalid;
            assert!(inspect.execute(args.clone(), context()).await.is_err());
        }
    }

    #[tokio::test]
    async fn inspect_mcp_returns_server_and_tool_inventory() {
        let (runtime, session, branch, _file) = fixture();

        let result = tool(runtime, session, branch)
            .execute(json!({ "call_id": "call-mcp", "query": "mcp" }), context())
            .await
            .expect("tool result");

        assert_eq!(result.tool_name, "inspect");
        assert!(result.output.get("servers").is_some());
        assert!(result.output.get("tools").is_some());
        assert!(result.output["servers"].is_array());
        assert!(result.output["tools"].is_array());
    }
}
