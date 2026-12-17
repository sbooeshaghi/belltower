use crate::{
    ApprovalState, ConnectionRegistry, MarkdownInstructionResolver, PolicyApprovalEvaluator,
};
use bt_context::ContextAssembler;
use bt_core::{
    ApprovalDecision, ApprovalEvaluator, ApprovalRequest, BelltowerConfig, BranchId,
    BranchInspection, BranchRecord, BudgetConfig, CompletionDelta, CompletionSummary,
    ConnectionDescriptor, ConnectionId, CostBreakdown, EventEnvelope, EventPayload,
    McpServerDescriptor, McpToolDescriptor, Message, MessagePart, ModelBackendDescriptor,
    ModelRecommendationsReport, PendingApprovalInspection, PendingInputInspection, PlanInspection,
    PlanItem, PricingEntry, QueuedMessageInspection, QueuedMessageResolutionOutcome,
    RelatedSessionDeliveryMode, RelatedSessionMessage, RelatedSessionMessageDirection,
    RelatedSessionMessageId, RelatedSessionMessageKind, RelatedSessionMessageReceipt,
    RelatedSessionMessageRecord, RelatedSessionMessageStatus, RelatedSessionSummary, Result, Role,
    SessionBudgetInspection, SessionCostSummary, SessionErrorInspection,
    SessionExecutionInspection, SessionId, SessionInspection, SessionLineageInspection,
    SessionLineageNode, SessionQueueInspection, SessionRecord, SessionRelationKind,
    SessionRuntimeState, SessionSettingsSnapshot, SessionStatus, SessionToolCallInspection,
    SessionToolMode, SessionTreeInspection, SessionWorkflowInspection, SpanKind, StartupTrace,
    SteerResolutionOutcome, ThinkingConfig, TokenUsage, ToolCall, ToolCallId, ToolResultEnvelope,
    ToolSpec, TraceEventCounts, TraceTurnInspection, TurnId, TurnInspection, TurnStartSource,
    TurnToolCallSummary, WorkflowRuntimeCounts, WorkflowSessionNode, WorkflowStatusCounts,
    default_settings_revision_id, render_queue_message_input,
};
use bt_mcp::{McpRegisteredTool, McpRegistry};
use bt_models::LocalModelManager;
use bt_session::{
    ChunkPage, ContextMessageRecord, ContinuationClaim, LegacySessionExportBundle,
    LegacySessionExporter, QueuedMessageProjection, RawChunkRecord, RecordedOperatorCommandRecord,
    SequencedMessageRecord, SessionBudgetProjection, SessionControlProjection,
    SessionTurnAdmission, SqliteSessionStore, SteerProjection, TranscriptPage,
};
use camino::Utf8PathBuf;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

mod budget;
mod cancellation;
mod chat;
mod context;
pub use context::SessionPrompt;
mod control_plane;
mod images;
mod inspection;
mod lifecycle;
mod lineage;
mod queries;
mod records;
mod related_sessions;
mod report_context;
mod services;
mod sessions;
mod support;
#[cfg(test)]
#[path = "tests/runtime.rs"]
mod tests;
mod types;

pub(crate) use context::{
    ObservedContextSize, ObservedContextTokensInput, TurnContextCompactionInputs, TurnContextPlan,
};
pub use types::{
    ActiveTurnFinishOutcome, AdmittedTurn, BranchTranscriptPage, BudgetEnforcementOutcome,
    ChildSessionOptions, ContextCompactionReport, PostTurnControlAction, PreparedTurnContext,
    QueuedDispatch, ResumableToolCall, SpawnActor, UserMessageAdmission,
};
pub(super) use types::{
    PendingToolCallContext, ResolvedTool, ResumableToolCallKind, TurnBudgetWindow,
};

pub struct BelltowerRuntime {
    workspace: bt_workspace::Workspace,
    config: BelltowerConfig,
    store: Mutex<SqliteSessionStore>,
    /// Let simultaneous dashboards share one cold replay without holding the journal writer.
    usage_reports: Mutex<()>,
    #[cfg(any(test, feature = "test-support"))]
    store_append_fault: Mutex<Option<(usize, bt_core::BelltowerError)>>,
    approvals: Arc<ApprovalState>,
    approval_evaluator: Arc<PolicyApprovalEvaluator>,
    image_capabilities: Arc<bt_agent::ImageCapabilities>,
    endpoints: crate::EndpointCache,
    replay_sizer_for_profile: fn(&str) -> Option<bt_core::ReplaySizer>,
    connections: ConnectionRegistry,
    mcp: McpRegistry,
    models: LocalModelManager,
    instructions: MarkdownInstructionResolver,
    event_bus: broadcast::Sender<EventEnvelope>,
    active_cancellations: Mutex<HashMap<SessionId, ActiveCancellationEntry>>,
}

#[derive(Clone)]
struct ActiveCancellationEntry {
    branch_id: BranchId,
    turn_id: TurnId,
    signal: bt_core::CancellationSignal,
}

/// Keeps one process-local signal aligned with one canonical active-turn
/// claim. Dropping the guard cannot alter durable control state.
pub struct ActiveTurnCancellation<'runtime> {
    runtime: &'runtime BelltowerRuntime,
    session_id: SessionId,
    branch_id: BranchId,
    turn_id: TurnId,
    signal: bt_core::CancellationSignal,
}

impl ActiveTurnCancellation<'_> {
    #[must_use]
    pub fn signal(&self) -> bt_core::CancellationSignal {
        self.signal.clone()
    }
}

impl Drop for ActiveTurnCancellation<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.runtime.active_cancellations.lock()
            && active.get(&self.session_id).is_some_and(|entry| {
                entry.branch_id == self.branch_id && entry.turn_id == self.turn_id
            })
        {
            active.remove(&self.session_id);
        }
    }
}

#[cfg(test)]
pub(crate) use context::TurnContextSummarizationPlan;

impl BelltowerRuntime {
    /// Unrestricted controllers follow account registrations while running.
    /// A pinned controller keeps its startup catalog.
    #[must_use]
    pub fn with_account_models(mut self, follow: bool) -> Self {
        if follow {
            self.connections.follow_account();
        }
        self
    }

    /// Supply the adapter projection for offline context preparation.
    #[must_use]
    pub fn with_replay_sizer_for_profile(
        mut self,
        selector: fn(&str) -> Option<bt_core::ReplaySizer>,
    ) -> Self {
        self.replay_sizer_for_profile = selector;
        self
    }

    pub fn endpoint_cache(&self) -> &crate::EndpointCache {
        &self.endpoints
    }

    pub fn image_capabilities(&self) -> &Arc<bt_agent::ImageCapabilities> {
        &self.image_capabilities
    }
}
