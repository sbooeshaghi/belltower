//! Read-only client projections of the session journal.
use crate::{BranchId, EventId, SessionId, TurnId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChatDisplayEvent {
    pub seq_id: i64,
    pub event_id: EventId,
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub turn_id: Option<TurnId>,
    #[schemars(schema_with = "crate::schema_support::offset_date_time_schema")]
    pub occurred_at: OffsetDateTime,
    /// Display payload, using the original journal variant and field names.
    pub payload: Value,
    /// Selected evidence references and attribution for this display event.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub attributes: std::collections::BTreeMap<String, Value>,
    /// Presentation content was shortened; fetch the source by event_id.
    pub deferred: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChatPartialReply {
    pub event: ChatDisplayEvent,
    pub llm_call_ordinal: u32,
    pub text: String,
    pub reasoning: String,
    pub summary: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChatWindowResponse {
    pub events: Vec<ChatDisplayEvent>,
    /// Handoff at the beginning of a branch transcript, outside the journal rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_summary: Option<String>,
    /// Out-of-window records. Merge by event_id in journal order.
    pub context: Vec<ChatDisplayEvent>,
    pub partial: Option<ChatPartialReply>,
    /// Original enqueue eligible at the head of the controller queue in a latest window.
    #[serde(default)]
    pub pending_queue_event_id: Option<EventId>,
    /// Resume SSE strictly after this journal sequence.
    pub cursor: i64,
    /// Inclusive upper bound for the preceding page.
    pub older: Option<i64>,
}
