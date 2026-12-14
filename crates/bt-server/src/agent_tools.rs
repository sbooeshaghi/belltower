//! Model-facing tools for durable same-lineage session coordination.
//!
//! These executors adapt the canonical runtime/session graph to the agent tool
//! loop. They do not own lineage, mailbox, admission, or turn semantics.

use crate::AppState;
use bt_core::{
    ApprovalRequirement, BelltowerError, BranchId, EventPayload, RelatedSessionDeliveryMode,
    RelatedSessionMessageDirection, RelatedSessionMessageId, RelatedSessionMessageKind,
    RelatedSessionMessageStatus, Result, SessionId, ToolCallId, ToolContext, ToolDisplayGroup,
    ToolExecutionMode, ToolExecutor, ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope,
    ToolRiskClass, ToolSpec,
};
use bt_runtime::{AdmittedTurn, BelltowerRuntime, ChildSessionOptions};
use bt_tools::BuiltInToolRegistry;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_WAIT_SECONDS: u64 = 30;
const MAX_WAIT_SECONDS: u64 = 120;
const MAX_RETURNED_MESSAGES: usize = 100;

type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<ToolResultEnvelope>> + Send + 'a>>;

pub(super) fn register_agent_tools(
    registry: &mut BuiltInToolRegistry,
    state: AppState,
    session_id: SessionId,
    branch_id: BranchId,
) {
    registry.register_arc(Arc::new(SpawnAgentTool {
        state: state.clone(),
        session_id,
        branch_id,
    }));
    registry.register_arc(Arc::new(SendAgentMessageTool {
        state: state.clone(),
        session_id,
        branch_id,
    }));
    registry.register_arc(Arc::new(ListAgentsTool {
        runtime: state.runtime.clone(),
        session_id,
    }));
    registry.register_arc(Arc::new(WaitAgentTool {
        runtime: state.runtime,
        session_id,
        branch_id,
    }));
}

struct SpawnAgentTool {
    state: AppState,
    session_id: SessionId,
    branch_id: BranchId,
}

impl ToolExecutor for SpawnAgentTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "spawn_agent".to_owned(),
            description: "Start an agent on a bounded objective using your current model and route. Continue your own work. Its final answer returns automatically. Children share your project root and require explicit workspace consent and tool approval.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["objective", "allow_shared_workspace", "call_id"],
                "properties": {
                    "call_id": {"type": "string"},
                    "objective": {
                        "type": "string",
                        "description": "A concrete, self-contained objective for the child agent."
                    },
                    "display_name": {
                        "type": "string",
                        "description": "Optional short name for the agent's tab and graph entry. Use its role when clear, for example Proof checker."
                    },
                    "max_descendants": {
                        "type": "integer", "minimum": 0,
                        "description": "How many more agents the child and all its helpers may create in total. Set 0 for a reviewer that works alone. Omit to inherit the remaining task and parent limits."
                    },
                    "allow_shared_workspace": {
                        "type": "boolean",
                        "description": "Must be true to acknowledge that parent and child currently share one project root."
                    },
                    "budget": {
                        "type": "object",
                        "description": "Optional limits for this child and its descendants. Ancestor limits always apply.",
                        "additionalProperties": false,
                        "properties": {
                            "max_wall_clock_seconds": {"type": "integer", "minimum": 0},
                            "max_cost_usd": {"type": "number", "minimum": 0}
                        }
                    },
                    "approval_mode": {
                        "type": "string",
                        "enum": ["inherit", "auto", "prompt"],
                        "description": "Child tool-approval policy. inherit (default) copies the parent session's mode; auto resolves every child approval as a recorded policy decision; prompt requires human approval."
                    }
                },
                "additionalProperties": false
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::High,
                is_read_only: false,
                is_concurrency_safe: false,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec![
                    "agent".to_owned(),
                    "subagent".to_owned(),
                    "delegate".to_owned(),
                    "workflow".to_owned(),
                ],
                display_group: ToolDisplayGroup::Workflow,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Always
    }

    fn execute(&self, arguments: Value, _context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = ToolCallId::new(required_string(&arguments, "call_id")?);
            if !arguments
                .get("allow_shared_workspace")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err(BelltowerError::Tool(
                    "spawn_agent requires allow_shared_workspace=true because child sessions currently share the parent's project root"
                        .to_owned(),
                ));
            }
            let objective = required_string(&arguments, "objective")?;
            let display_name = optional_string(&arguments, "display_name");
            let parent_turn_id = Some(active_turn_id(
                &self.state.runtime,
                self.session_id,
                self.branch_id,
            )?);
            let child_auto_approval = match optional_string(&arguments, "approval_mode")
                .as_deref()
                .unwrap_or("inherit")
            {
                "inherit" => self
                    .state
                    .runtime
                    .child_inherits_auto_approval(self.session_id),
                "auto" => true,
                "prompt" => false,
                value => {
                    return Err(BelltowerError::Tool(format!(
                        "unsupported approval_mode `{value}`; expected inherit, auto, or prompt"
                    )));
                }
            };
            let budget = arguments
                .get("budget")
                .cloned()
                .map(serde_json::from_value::<bt_core::BudgetConfig>)
                .transpose()?;
            let max_descendants = arguments
                .get("max_descendants")
                .map(|value| {
                    serde_json::from_value::<u32>(value.clone()).map_err(|_| {
                        BelltowerError::Tool("max_descendants must be a nonnegative integer".into())
                    })
                })
                .transpose()?;
            let (child, child_branch, receipt) =
                self.state.runtime.spawn_child_session_configured(
                    self.session_id,
                    self.branch_id,
                    parent_turn_id,
                    objective,
                    ChildSessionOptions {
                        display_name,
                        budget,
                        max_descendants,
                        dispatch: true,
                        ..Default::default()
                    },
                    bt_runtime::SpawnActor::AgentTool {
                        session_id: self.session_id,
                    },
                )?;
            let receipt = receipt.expect("dispatched objective has a receipt");
            if child_auto_approval {
                self.state
                    .runtime
                    .set_session_approval_auto(child.session_id, true);
                self.state.runtime.record_operator_command(
                    child.session_id,
                    child_branch.branch_id,
                    "approval_mode".to_owned(),
                    "approval_mode auto (from spawn)".to_owned(),
                    "Child session approvals resolve automatically as recorded policy decisions."
                        .to_owned(),
                    true,
                )?;
            }
            let status = if let Some(admitted) = self
                .state
                .runtime
                .claim_next_related_session_message(child.session_id)?
            {
                dispatch_agent_turn(self.state.clone(), admitted)?;
                "running"
            } else {
                // The objective is durable. The wake dispatcher can claim it first.
                "submitted"
            };

            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "spawn_agent".to_owned(),
                is_error: false,
                output: json!({
                    "child_session_id": child.session_id,
                    "child_branch_id": child_branch.branch_id,
                    "display_name": child.display_name,
                    "connection_id": child.connection_id,
                    "model_id": child.model_id,
                    "objective": child.objective,
                    "message_id": receipt.message_id,
                    "wait_after_seq_id": receipt.sent_seq_id,
                    "status": status
                }),
                duration_ms: None,
            })
        })
    }
}

struct SendAgentMessageTool {
    state: AppState,
    session_id: SessionId,
    branch_id: BranchId,
}

impl ToolExecutor for SendAgentMessageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "send_agent_message".to_owned(),
            description: "Message another agent and continue working. list_agents shows session and branch IDs. The recipient sees the message at its next model call. Direct messages wake an idle agent by default. Progress is a quiet update. Your final answer automatically returns to the requester. An explicit answer can resolve a question. Use in_reply_to to disambiguate multiple assignments.".to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["target_session_id", "target_branch_id", "kind", "text", "call_id"],
                "properties": {
                    "call_id": {"type": "string"},
                    "target_session_id": {"type": "string"},
                    "target_branch_id": {
                        "type": "string",
                        "description": "Explicit destination branch. For a reply, it must equal the original message's source branch."
                    },
                    "text": {"type": "string"},
                    "kind": {
                        "type": "string",
                        "enum": ["instruction", "question", "answer", "progress", "result", "error"]
                    },
                    "delivery_mode": {
                        "type": "string",
                        "enum": ["notify", "wake"],
                        "description": "Optional. wake starts an idle recipient; notify leaves it idle. Progress defaults to notify, other messages to wake. A final assignment report always wakes its requester."
                    },
                    "in_reply_to": {
                        "type": "string",
                        "description": "ID of the received message you are answering. Its sender and branch must match your target. Optional for a result or error with one matching assignment."
                    }
                },
                "additionalProperties": false
            }),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Moderate,
                is_read_only: false,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: vec![
                    "agent".to_owned(),
                    "subagent".to_owned(),
                    "message".to_owned(),
                    "workflow".to_owned(),
                ],
                display_group: ToolDisplayGroup::Workflow,
            },
        }
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, _context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = ToolCallId::new(required_string(&arguments, "call_id")?);
            let target_session_id = parse_session_id(&arguments, "target_session_id")?;
            ensure_same_lineage(&self.state.runtime, self.session_id, target_session_id)?;
            let kind = parse_message_kind(&required_string(&arguments, "kind")?)?;
            let delivery_mode = parse_delivery_mode(
                optional_string(&arguments, "delivery_mode").as_deref(),
                kind,
            )?;
            let in_reply_to = optional_string(&arguments, "in_reply_to")
                .map(|value| parse_related_message_id(&value))
                .transpose()?;
            let target_branch_id =
                parse_branch_id_value(&required_string(&arguments, "target_branch_id")?)?;
            let caused_by_turn_id = Some(active_turn_id(
                &self.state.runtime,
                self.session_id,
                self.branch_id,
            )?);
            let receipt = self.state.runtime.send_related_session_message(
                self.session_id,
                self.branch_id,
                caused_by_turn_id,
                target_session_id,
                target_branch_id,
                kind,
                delivery_mode,
                in_reply_to,
                required_string(&arguments, "text")?,
                Vec::new(),
            )?;
            let mut dispatched = false;
            if receipt.status == RelatedSessionMessageStatus::Pending
                && let Some(admitted) = self
                    .state
                    .runtime
                    .claim_next_related_session_message(target_session_id)?
            {
                dispatch_agent_turn(self.state.clone(), admitted)?;
                dispatched = true;
            }
            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "send_agent_message".to_owned(),
                is_error: false,
                output: json!({
                    "target_session_id": target_session_id,
                    "target_branch_id": target_branch_id,
                    "message_id": receipt.message_id,
                    "kind": kind,
                    "status": receipt.status,
                    "dispatched": dispatched
                }),
                duration_ms: None,
            })
        })
    }
}

struct ListAgentsTool {
    runtime: Arc<BelltowerRuntime>,
    session_id: SessionId,
}

impl ToolExecutor for ListAgentsTool {
    fn spec(&self) -> ToolSpec {
        read_tool_spec(
            "list_agents",
            "Inspect the session tree, runtime states, remaining descendant allowance and durable messages. Pass target_session_id for another agent’s mailbox. Use inspect(query=trace, target_session_id=...) or session_search for its recorded work and disclosed reasoning. remaining_descendants always describes your own available places.",
            json!({
                "type": "object",
                "required": ["call_id"],
                "properties": {
                    "call_id": {"type": "string"},
                    "target_session_id": {
                        "type": "string",
                        "description": "Optional session in this lineage tree whose mailbox to return instead of the caller's."
                    }
                },
                "additionalProperties": false
            }),
        )
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, _context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = ToolCallId::new(required_string(&arguments, "call_id")?);
            let mailbox_session_id = optional_string(&arguments, "target_session_id")
                .as_deref()
                .map(parse_session_id_value)
                .transpose()?
                .unwrap_or(self.session_id);
            if mailbox_session_id != self.session_id {
                ensure_same_lineage(&self.runtime, self.session_id, mailbox_session_id)?;
            }
            let workflow = self
                .runtime
                .session_workflow(self.session_id)?
                .ok_or_else(|| BelltowerError::NotFound("session workflow".to_owned()))?;
            let messages = latest_messages(
                self.runtime.related_session_messages(mailbox_session_id)?,
                MAX_RETURNED_MESSAGES,
            );
            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "list_agents".to_owned(),
                is_error: false,
                output: json!({
                    "workflow": workflow,
                    "remaining_descendants": self.runtime.remaining_descendants(self.session_id)?,
                    "mailbox_session_id": mailbox_session_id,
                    "messages": messages
                }),
                duration_ms: None,
            })
        })
    }
}

struct WaitAgentTool {
    runtime: Arc<BelltowerRuntime>,
    session_id: SessionId,
    branch_id: BranchId,
}

impl ToolExecutor for WaitAgentTool {
    fn spec(&self) -> ToolSpec {
        read_tool_spec(
            "wait_agent",
            "Wait for a new message from a related session. Use next_after_seq_id for subsequent waits. Reports can wake the parent automatically; finish your own work without polling unless you need the result now.",
            json!({
                "type": "object",
                "required": ["call_id"],
                "properties": {
                    "call_id": {"type": "string"},
                    "target_session_id": {"type": "string"},
                    "after_seq_id": {"type": "integer", "minimum": 0},
                    "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECONDS}
                },
                "additionalProperties": false
            }),
        )
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Never
    }

    fn execute(&self, arguments: Value, _context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = ToolCallId::new(required_string(&arguments, "call_id")?);
            let target_session_id = optional_string(&arguments, "target_session_id")
                .map(|value| parse_session_id_value(&value))
                .transpose()?;
            if let Some(target_session_id) = target_session_id {
                ensure_same_lineage(&self.runtime, self.session_id, target_session_id)?;
            }
            let after_seq_id = arguments
                .get("after_seq_id")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0);
            let timeout_seconds = arguments
                .get("timeout_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_WAIT_SECONDS)
                .clamp(1, MAX_WAIT_SECONDS);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds);
            let mut events = self.runtime.subscribe();
            loop {
                let messages = matching_received_messages(
                    &self.runtime,
                    self.session_id,
                    self.branch_id,
                    target_session_id,
                    after_seq_id,
                )?;
                let unclaimed_ids = messages
                    .iter()
                    .filter(|record| {
                        matches!(
                            record.status,
                            RelatedSessionMessageStatus::Pending
                                | RelatedSessionMessageStatus::Delivered
                        )
                    })
                    .map(|record| record.message.message_id)
                    .collect::<Vec<_>>();
                if !unclaimed_ids.is_empty() {
                    let turn_id = active_turn_id(&self.runtime, self.session_id, self.branch_id)?;
                    self.runtime.claim_related_messages_for_active_turn(
                        self.session_id,
                        self.branch_id,
                        turn_id,
                        &unclaimed_ids,
                    )?;
                    continue; // Reread the committed claims, including any racing deliveries.
                }
                if !messages.is_empty() || tokio::time::Instant::now() >= deadline {
                    let cursor = messages.last().map_or(after_seq_id, |record| record.seq_id);
                    return Ok(ToolResultEnvelope {
                        images: Vec::new(),
                        call_id,
                        tool_name: "wait_agent".to_owned(),
                        is_error: false,
                        output: json!({
                            "timed_out": messages.is_empty(),
                            "messages": messages,
                            "next_after_seq_id": cursor
                        }),
                        duration_ms: None,
                    });
                }
                // The subscription only wakes this reader; the journal supplies the result.
                let arrival = async {
                    while let Ok(event) = events.recv().await {
                        if event.session_id == self.session_id
                            && event.branch_id == self.branch_id
                            && matches!(event.payload, EventPayload::RelatedSessionMessageRecorded {
                                direction: RelatedSessionMessageDirection::Received, ref message, ..
                            } if target_session_id.is_none_or(|id| id == message.source_session_id))
                        {
                            break;
                        }
                    }
                };
                let _ = tokio::time::timeout_at(deadline, arrival).await;
            }
        })
    }
}

fn dispatch_agent_turn(state: AppState, admitted: AdmittedTurn) -> Result<()> {
    let session = match state.runtime.load_session(admitted.session_id()) {
        Ok(Some(session)) => session,
        Ok(None) => {
            let error = BelltowerError::NotFound("agent session".to_owned());
            state
                .runtime
                .fail_admitted_related_turn(&admitted, &error)?;
            return Err(error);
        }
        Err(error) => {
            state
                .runtime
                .fail_admitted_related_turn(&admitted, &error)?;
            return Err(error);
        }
    };
    let branch = match state
        .runtime
        .load_branch(admitted.session_id(), admitted.branch_id())
    {
        Ok(Some(branch)) => branch,
        Ok(None) => {
            let error = BelltowerError::NotFound("agent branch".to_owned());
            state
                .runtime
                .fail_admitted_related_turn(&admitted, &error)?;
            return Err(error);
        }
        Err(error) => {
            state
                .runtime
                .fail_admitted_related_turn(&admitted, &error)?;
            return Err(error);
        }
    };
    crate::detach_session_turn(&state, session, branch, admitted);
    Ok(())
}

/// Background pump that dispatches Wake-mode related-session messages to
/// idle destinations. Tools claim eagerly at the send site; this pump is the
/// single mechanism that catches everything else (settled child results,
/// wakes raced against a busy destination whose turn ended before post-turn
/// controls saw the message, recovery gaps). Claiming is atomic, so a
/// duplicate trigger resolves to `None` instead of a double dispatch.
pub(super) fn spawn_wake_pump(state: AppState) {
    let mut events = state.runtime.subscribe();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let should_dispatch = match &event.payload {
                        EventPayload::RelatedSessionMessageRecorded {
                            direction, message, ..
                        } => {
                            *direction == RelatedSessionMessageDirection::Received
                                && message.delivery_mode == RelatedSessionDeliveryMode::Wake
                        }
                        EventPayload::TurnFinished { .. }
                        | EventPayload::SessionSettingsUpdated { .. }
                        | EventPayload::SessionCancelCleared { .. } => true,
                        _ => false,
                    };
                    if should_dispatch {
                        dispatch_pending_wakes(&state, event.session_id);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "wake pump lagged; sweeping pending agent turns");
                    if let Err(error) = recover_pending_agent_turns(state.clone()) {
                        tracing::warn!(error = %error, "wake pump sweep failed");
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

fn dispatch_pending_wakes(state: &AppState, destination_session_id: SessionId) {
    match state
        .runtime
        .claim_next_related_session_message(destination_session_id)
    {
        Ok(Some(admitted)) => {
            if let Err(error) = dispatch_agent_turn(state.clone(), admitted) {
                tracing::warn!(
                    session_id = %destination_session_id,
                    error = %error,
                    "failed to dispatch woken agent turn"
                );
            }
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                session_id = %destination_session_id,
                error = %error,
                "failed to claim wake message"
            );
        }
    }
}

pub(super) fn recover_pending_agent_turns(state: AppState) -> Result<usize> {
    let pending = state.runtime.all_pending_related_session_messages()?;
    let mut visited_sessions = HashSet::new();
    let mut dispatched = 0usize;
    for record in pending {
        let destination_session_id = record.message.destination_session_id;
        if !visited_sessions.insert(destination_session_id) {
            continue;
        }
        let Some(admitted) = state
            .runtime
            .claim_next_related_session_message(destination_session_id)?
        else {
            continue;
        };
        dispatch_agent_turn(state.clone(), admitted)?;
        dispatched = dispatched.saturating_add(1);
    }
    Ok(dispatched)
}

fn matching_received_messages(
    runtime: &BelltowerRuntime,
    session_id: SessionId,
    branch_id: BranchId,
    target_session_id: Option<SessionId>,
    after_seq_id: i64,
) -> Result<Vec<bt_core::RelatedSessionMessageRecord>> {
    Ok(runtime
        .related_session_messages(session_id)?
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.seq_id > after_seq_id
                && record.message.destination_branch_id == branch_id
                && target_session_id.is_none_or(|target| record.message.source_session_id == target)
        })
        .take(MAX_RETURNED_MESSAGES)
        .collect())
}

fn latest_messages(
    mut messages: Vec<bt_core::RelatedSessionMessageRecord>,
    limit: usize,
) -> Vec<bt_core::RelatedSessionMessageRecord> {
    if messages.len() > limit {
        messages.drain(..messages.len() - limit);
    }
    messages
}

/// Agent messaging and mailbox inspection are scoped to one session tree:
/// any two sessions sharing a lineage root may interact (parent-child,
/// siblings, cousins), and nothing crosses trees. Parents are deliberately
/// NOT copied on peer traffic — every message is already durable in the
/// event log, and a coordinator inspects on demand via `list_agents`.
pub(super) fn ensure_same_lineage(
    runtime: &BelltowerRuntime,
    source_session_id: SessionId,
    target_session_id: SessionId,
) -> Result<()> {
    if source_session_id == target_session_id {
        return Err(BelltowerError::Protocol(
            "agent messaging requires a related session other than the caller".to_owned(),
        ));
    }
    let source_root = lineage_root(runtime, source_session_id)?;
    let target_root = lineage_root(runtime, target_session_id)?;
    if source_root == target_root {
        Ok(())
    } else {
        Err(BelltowerError::Protocol(
            "agent access is limited to sessions in the same lineage tree".to_owned(),
        ))
    }
}

fn lineage_root(runtime: &BelltowerRuntime, session_id: SessionId) -> Result<SessionId> {
    let mut visited = HashSet::new();
    let mut cursor = runtime
        .load_session(session_id)?
        .ok_or_else(|| BelltowerError::NotFound(format!("session `{session_id}`")))?;
    visited.insert(cursor.session_id);
    while let Some(parent_id) = cursor.parent_session_id {
        if !visited.insert(parent_id) {
            return Err(BelltowerError::InvalidState(
                "session lineage contains a cycle".to_owned(),
            ));
        }
        cursor = runtime.load_session(parent_id)?.ok_or_else(|| {
            BelltowerError::InvalidState(format!(
                "session lineage references missing parent `{parent_id}`"
            ))
        })?;
    }
    Ok(cursor.session_id)
}

fn read_tool_spec(name: &str, description: &str, parameters_schema: Value) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        parameters_schema,
        metadata: ToolMetadata {
            risk_class: ToolRiskClass::Safe,
            is_read_only: true,
            is_concurrency_safe: true,
            interrupt_behavior: ToolInterruptBehavior::Immediate,
            execution_mode: ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: vec![
                "agent".to_owned(),
                "subagent".to_owned(),
                "workflow".to_owned(),
                "inspection".to_owned(),
            ],
            display_group: ToolDisplayGroup::Workflow,
        },
    }
}

fn required_string(arguments: &Value, field: &str) -> Result<String> {
    optional_string(arguments, field)
        .ok_or_else(|| BelltowerError::Tool(format!("missing string argument `{field}`")))
}

fn optional_string(arguments: &Value, field: &str) -> Option<String> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_session_id(arguments: &Value, field: &str) -> Result<SessionId> {
    parse_session_id_value(&required_string(arguments, field)?)
}

fn parse_session_id_value(value: &str) -> Result<SessionId> {
    SessionId::from_str(value)
        .map_err(|error| BelltowerError::Tool(format!("invalid session id `{value}`: {error}")))
}

fn parse_branch_id_value(value: &str) -> Result<BranchId> {
    BranchId::from_str(value)
        .map_err(|error| BelltowerError::Tool(format!("invalid branch id `{value}`: {error}")))
}

fn parse_related_message_id(value: &str) -> Result<RelatedSessionMessageId> {
    RelatedSessionMessageId::from_str(value).map_err(|error| {
        BelltowerError::Tool(format!(
            "invalid related-session message id `{value}`: {error}"
        ))
    })
}

fn active_turn_id(
    runtime: &BelltowerRuntime,
    session_id: SessionId,
    branch_id: BranchId,
) -> Result<bt_core::TurnId> {
    runtime
        .active_turn_claim(session_id)?
        .filter(|(claim_branch_id, _)| *claim_branch_id == branch_id)
        .map(|(_, turn_id)| turn_id)
        .ok_or_else(|| {
            BelltowerError::InvalidState(
                "model-facing agent tools require an active caller turn".to_owned(),
            )
        })
}

fn parse_message_kind(raw: &str) -> Result<RelatedSessionMessageKind> {
    match raw {
        "instruction" => Ok(RelatedSessionMessageKind::Instruction),
        "question" => Ok(RelatedSessionMessageKind::Question),
        "answer" => Ok(RelatedSessionMessageKind::Answer),
        "progress" => Ok(RelatedSessionMessageKind::Progress),
        "result" => Ok(RelatedSessionMessageKind::Result),
        "error" => Ok(RelatedSessionMessageKind::Error),
        value => Err(BelltowerError::Tool(format!(
            "unsupported related-session message kind `{value}`"
        ))),
    }
}

fn parse_delivery_mode(
    raw: Option<&str>,
    kind: RelatedSessionMessageKind,
) -> Result<RelatedSessionDeliveryMode> {
    match raw {
        None if kind == RelatedSessionMessageKind::Progress => {
            Ok(RelatedSessionDeliveryMode::Notify)
        }
        None | Some("wake") => Ok(RelatedSessionDeliveryMode::Wake),
        Some("notify") => Ok(RelatedSessionDeliveryMode::Notify),
        Some(value) => Err(BelltowerError::Tool(format!(
            "unsupported related-session delivery mode `{value}`"
        ))),
    }
}

#[cfg(test)]
#[path = "agent_tools_branch_tests.rs"]
mod branch_tests;

#[cfg(test)]
#[path = "agent_tools_tests.rs"]
mod tests;
