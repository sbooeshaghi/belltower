use bt_core::{
    ApprovalDecision, BelltowerError, BranchId, BranchInspection, BranchRecord, BudgetConfig,
    CompactionId, ConnectionDescriptor, ConnectionId, ConnectionModelInventory,
    ContextCompactionPhase, ContextCompactionStatus, ContextCompactionTrigger, ErrorClass,
    EventEnvelope, EventId, McpServerDescriptor, McpToolDescriptor, Message, MessageId,
    ModelBackendDescriptor, ModelRecommendationsReport, QueuedMessageInspection,
    SessionExecutionInspection, SessionId, SessionInspection, SessionLineageInspection,
    SessionQueueInspection, SessionRecord, SessionSearchMatch, SessionToolCallInspection,
    SessionToolMode, SessionTreeInspection, SessionWorkflowInspection, StatusInspection,
    ToolCallId, TurnId, TurnInspection,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ErrorEnvelope {
    pub class: ErrorClass,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub details: Option<Value>,
}

impl ErrorEnvelope {
    #[must_use]
    pub fn from_core(error: &BelltowerError) -> Self {
        Self {
            class: error.class(),
            code: error.code().to_owned(),
            message: error.to_string(),
            retryable: error.retryable(),
            details: None,
        }
    }

    #[must_use]
    pub fn new(
        class: ErrorClass,
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            class,
            code: code.into(),
            message: message.into(),
            retryable,
            details: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[serde(rename = "legacy-bundle")]
    LegacyBundle,
    Jsonl,
    Html,
    #[serde(rename = "sharegpt")]
    ShareGpt,
    Otlp,
}

impl ExportFormat {
    pub const NAMES: [&'static str; 5] = ["legacy-bundle", "jsonl", "html", "sharegpt", "otlp"];

    pub fn parse(value: &str) -> bt_core::Result<Self> {
        serde_json::from_value(value.into()).map_err(|_| {
            BelltowerError::Protocol(format!(
                "unsupported export format `{value}`. Choose one of {}.",
                Self::NAMES.join(", ")
            ))
        })
    }

    #[must_use]
    pub fn content_type(&self) -> &'static str {
        match self {
            Self::LegacyBundle => "application/json",
            Self::Jsonl => "application/jsonl",
            Self::Html => "text/html; charset=utf-8",
            Self::ShareGpt => "application/json",
            Self::Otlp => "application/json",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CreateSessionRequest {
    /// Reuse the same UUID and creation inputs to recover a lost response.
    /// The host chooses the session ID independently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<bt_core::SessionExecutionConfig>,
    /// An absolute directory, or empty to allocate a new chat folder on a host with a managed base.
    pub project_root: String,
    pub connection_id: ConnectionId,
    pub model_id: Option<String>,
    pub tool_mode: Option<SessionToolMode>,
    pub display_name: Option<String>,
    pub objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetConfig>,
    /// "auto" puts the session into auto-approval mode: every tool approval
    /// resolves as a recorded policy decision instead of prompting. Omit (or
    /// "prompt") for the default human-in-the-loop behavior. Process-local
    /// and fail-safe: a server restart falls back to prompting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CreateSessionResponse {
    pub session: SessionRecord,
    pub branch: BranchRecord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpawnSessionRequest {
    /// Maximum further sessions the child and its descendants may create together.
    /// Zero permits no further delegation. Omission keeps the ancestor limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_descendants: Option<u32>,
    /// Additional limits for the child and its descendants. Parent limits always apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant: Option<bt_core::ParticipantName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<bt_core::SessionExecutionConfig>,
    pub parent_branch_id: BranchId,
    pub parent_turn_id: Option<TurnId>,
    pub objective: String,
    pub display_name: Option<String>,
    pub connection_id: Option<ConnectionId>,
    pub model_id: Option<String>,
    /// Whether to deliver the objective as a wake instruction so the child
    /// starts working immediately (default true, matching the model-facing
    /// spawn_agent tool). Set false to create a prepared-but-idle child that
    /// only runs once it is messaged directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpawnSessionResponse {
    pub parent_session_id: SessionId,
    pub parent_branch_id: BranchId,
    pub parent_turn_id: Option<TurnId>,
    pub child_session: SessionRecord,
    pub child_branch: BranchRecord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListSessionsResponse {
    pub sessions: Vec<SessionRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming: Option<BTreeMap<SessionId, i64>>,
    /// Incoming heads that are the final reply of a completed root turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_replies: Option<BTreeMap<SessionId, i64>>,
    /// Addressable sessions without a message, omitted from recent conversations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub empty: Vec<SessionId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionInspectionResponse {
    pub inspection: SessionInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTurnsResponse {
    pub session_id: SessionId,
    pub turns: Vec<TurnInspection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionExecutionResponse {
    pub inspection: SessionExecutionInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionQueueResponse {
    pub inspection: SessionQueueInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionQueueClearResponse {
    pub session_id: SessionId,
    pub cleared_messages: Vec<QueuedMessageInspection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionToolCallResponse {
    pub inspection: SessionToolCallInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionSearchResponse {
    pub session_id: SessionId,
    pub branch_id: Option<BranchId>,
    pub query: String,
    pub limit: usize,
    pub results: Vec<SessionSearchMatch>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ChatSearchResponse {
    pub results: Vec<SessionSearchMatch>,
    /// Search strictly before this sequence for the next page.
    /// A sparse search can have another page even when this one has no matches.
    pub older: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionLineageResponse {
    pub inspection: SessionLineageInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionWorkflowResponse {
    pub inspection: SessionWorkflowInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionBranchInspectionResponse {
    pub session_id: SessionId,
    pub active_branch_id: Option<BranchId>,
    pub branches: Vec<BranchInspection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTreeResponse {
    pub inspection: SessionTreeInspection,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateReasoningRequest {
    pub branch_id: BranchId,
    pub settings_revision_id: u64,
    pub effort: Option<bt_core::ThinkingEffort>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ChatReasoningResponse {
    pub effort: Option<bt_core::ThinkingEffort>,
    pub revision: u64,
    pub pinned: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateSessionRequest {
    /// The retention disclosure the picker displayed for this route selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picker_retention: Option<bt_core::PickerRetention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_endpoint: Option<String>,
    pub branch_id: BranchId,
    pub connection_id: Option<ConnectionId>,
    pub model_id: Option<String>,
    pub tool_mode: Option<SessionToolMode>,
    pub reset_model_to_default: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateSessionBudgetRequest {
    pub branch_id: BranchId,
    pub budget: BudgetConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PostChatRequest {
    pub branch_id: BranchId,
    pub message_id: MessageId,
    pub participant: bt_core::ParticipantName,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<bt_core::ImageInput>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PostChatResponse {
    pub event_id: EventId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SendMessageRequest {
    pub branch_id: BranchId,
    pub message: Message,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SendMessageOutcome {
    Dispatched,
    Queued { position: usize },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SendMessageResponse {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    #[serde(flatten)]
    pub outcome: SendMessageOutcome,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateBranchRequest {
    pub from_branch_id: BranchId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_event_id: Option<EventId>,
    pub activate: bool,
    pub carry_summary: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateBranchResponse {
    pub branch: BranchRecord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactSessionRequest {
    pub branch_id: BranchId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextCompactionDto {
    pub compaction_id: CompactionId,
    pub trigger: ContextCompactionTrigger,
    pub phase: ContextCompactionPhase,
    pub status: ContextCompactionStatus,
    pub reason: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub context_boundary_seq_id: Option<i64>,
    pub summary_message_id: Option<MessageId>,
    pub first_kept_message_id: Option<MessageId>,
    pub first_kept_branch_id: Option<BranchId>,
    pub first_kept_seq_id: Option<i64>,
    pub latency_ms: Option<u64>,
    pub summary: String,
    pub messages_before: u32,
    pub messages_after: u32,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactSessionResponse {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub model_id: String,
    pub compaction: Option<ContextCompactionDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivateBranchRequest {
    pub carry_summary: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatApprovalModeRequest {
    pub branch_id: BranchId,
    pub participant: bt_core::ParticipantName,
    pub automatic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ApproveToolRequest {
    pub call_id: ToolCallId,
    pub tool_name: String,
    /// Sequence of the ToolApprovalRequested event the operator saw.
    pub request_seq: i64,
    pub decision: ApprovalDecision,
    /// Enable automatic approval only when this human approval succeeds.
    #[serde(default)]
    pub automatic_for_chat: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AnswerToolRequest {
    pub call_id: ToolCallId,
    /// Sequence of the ask ToolCallRequested event the operator saw.
    pub request_seq: i64,
    pub participant: bt_core::ParticipantName,
    pub response: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CancelSessionRequest {
    pub branch_id: BranchId,
    /// When present, stop only the turn the operator actually saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SteerSessionRequest {
    pub branch_id: BranchId,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordOperatorCommandRequest {
    pub branch_id: BranchId,
    pub command_type: String,
    pub raw_input: String,
    pub output: String,
    pub success: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunShellCommandRequest {
    pub branch_id: BranchId,
    pub raw_input: String,
    pub command: String,
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OpenTerminalRequest {
    pub branch_id: BranchId,
    pub participant: bt_core::ParticipantName,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ControlTerminalRequest {
    pub branch_id: BranchId,
    pub participant: bt_core::ParticipantName,
    #[serde(flatten)]
    pub action: TerminalAction,
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TerminalAction {
    Input { text: String },
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ChatHistoryResponse {
    pub events: Vec<EventEnvelope>,
    /// Resume the live stream after this journal sequence.
    pub cursor: i64,
    /// Inclusive upper bound for the preceding page.
    pub older: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionEventsResponse {
    pub session_id: SessionId,
    pub events: Vec<EventEnvelope>,
    pub last_seq_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BranchOperatorCommandsResponse {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub events: Vec<EventEnvelope>,
    pub last_seq_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SequencedMessageDto {
    pub seq_id: i64,
    pub message: Message,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RecordedOperatorCommandDto {
    pub seq_id: i64,
    #[schemars(schema_with = "bt_core::schema_support::offset_date_time_schema")]
    pub occurred_at: time::OffsetDateTime,
    pub command_type: String,
    pub raw_input: String,
    pub output: String,
    pub success: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BranchMessagesPageResponse {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub messages: Vec<SequencedMessageDto>,
    pub oldest_seq_id: Option<i64>,
    pub newest_seq_id: Option<i64>,
    pub has_more_before: bool,
    pub last_seq_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BranchOperatorCommandsPageResponse {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub commands: Vec<RecordedOperatorCommandDto>,
    pub oldest_seq_id: Option<i64>,
    pub newest_seq_id: Option<i64>,
    pub has_more_before: bool,
    pub last_seq_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionMessagesResponse {
    pub session_id: SessionId,
    pub branch_id: Option<BranchId>,
    pub messages: Vec<Message>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RawChunkDto {
    pub chunk_id: i64,
    pub branch_id: Option<BranchId>,
    pub turn_id: Option<TurnId>,
    pub llm_call_ordinal: Option<u32>,
    pub event_id: Option<String>,
    pub provider: String,
    pub stream_name: String,
    pub content_base64: String,
    #[schemars(extend("format" = "date-time"))]
    pub received_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRawChunksResponse {
    pub session_id: SessionId,
    pub chunks: Vec<RawChunkDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TurnRawChunksPageResponse {
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub turn_id: TurnId,
    pub chunks: Vec<RawChunkDto>,
    pub oldest_chunk_id: Option<i64>,
    pub newest_chunk_id: Option<i64>,
    pub has_more_before: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionExportResponse {
    pub session_id: SessionId,
    pub format: ExportFormat,
    pub content_type: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushOtlpExportRequest {
    pub endpoint: Option<String>,
    pub project_name: Option<String>,
    pub api_key: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushOtlpExportResponse {
    pub session_id: SessionId,
    pub request_url: String,
    pub content_type: String,
    pub bytes_sent: usize,
    pub status_code: u16,
    pub rejected_spans: Option<i64>,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BranchesResponse {
    pub session_id: SessionId,
    pub branches: Vec<BranchRecord>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectionsResponse {
    pub default_connection: ConnectionId,
    pub connections: Vec<ConnectionDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusInspectionResponse {
    pub inspection: StatusInspection,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpServersResponse {
    pub servers: Vec<McpServerDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpToolsResponse {
    pub tools: Vec<McpToolDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpInventoryResponse {
    pub servers: Vec<McpServerDescriptor>,
    pub tools: Vec<McpToolDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelBackendsResponse {
    pub backends: Vec<ModelBackendDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRecommendationsResponse {
    pub report: ModelRecommendationsReport,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ConnectionModelsResponse {
    pub connections: Vec<ConnectionModelInventory>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModelEndpointsResponse {
    pub model_id: String,
    pub endpoints: Vec<bt_core::ModelEndpoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub protocol_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    pub approvals: bool,
    pub pending_input: bool,
    pub session_queue: bool,
    pub workflow_inspection: bool,
    pub lineage_inspection: bool,
    pub raw_chunk_paging: bool,
    pub exports: bool,
    pub mcp_inventory: bool,
    pub mcp_reload: bool,
    pub spawn_session: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfoResponse {
    pub server_version: String,
    pub protocol_version: String,
    pub supported_protocol_versions: Vec<String>,
    pub capabilities: ServerCapabilities,
    /// The fixed container root. Native filesystems have no server-selected project base.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::ErrorEnvelope;
    use bt_core::ErrorClass;

    #[test]
    fn error_envelope_round_trips() {
        let envelope = ErrorEnvelope {
            class: ErrorClass::Storage,
            code: "storage_error".to_owned(),
            message: "boom".to_owned(),
            retryable: false,
            details: None,
        };
        let raw = serde_json::to_string(&envelope).expect("serialize");
        let parsed: ErrorEnvelope = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(parsed, envelope);
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RenameSessionRequest {
    pub branch_id: bt_core::BranchId,
    pub display_name: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectFilesResponse {
    pub files: Vec<String>,
    pub limited: bool,
}
