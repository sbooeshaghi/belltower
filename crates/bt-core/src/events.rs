use crate::{
    BranchId, CompactionId, ContextManifest, EventId, SessionId, SpanId, TurnId,
    default_settings_revision_id,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use time::OffsetDateTime;

/// Unix millisecond deadline on a committed, pre-stream wait.
pub const PROVIDER_RETRY_REASON_ATTRIBUTE: &str = "belltower.provider.retry_reason";
pub const PROVIDER_RETRY_ATTRIBUTE: &str = "belltower.provider.retry_at_ms";
/// One-based dispatch within an admitted provider call.
pub const PROVIDER_ATTEMPT_ATTRIBUTE: &str = "belltower.provider.attempt";
/// Provider-reported model on a finished call. The payload retains the requested model.
pub const RESPONSE_MODEL_ATTRIBUTE: &str = "gen_ai.response.model";

/// UUID of the ToolCallRequested event for this invocation.
pub const TOOL_REQUEST_EVENT_ATTRIBUTE: &str = "tool.request_event_id";

/// A proposal abandoned before any invocation was admitted.
pub const TOOL_NOT_STARTED_ATTRIBUTE: &str = "tool.not_started";

/// Selection-time retention evidence on a session.settings.updated event.
pub const PICKER_RETENTION_ATTRIBUTE: &str = "belltower.picker.retention";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum PickerRetention {
    Catalog(crate::EndpointRetentionPolicy),
    Uncatalogued(PickerRetentionStatus),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PickerRetentionStatus {
    Unknown {},
    DependsOnRoute {},
}

/// The selected provider route and the optional precondition for saving it.
/// Only the choice and its disclosure are recorded in the journal.
#[derive(Default)]
pub struct SessionRouteSelection {
    pub expected_settings_revision: Option<u64>,
    pub provider_endpoint: Option<String>,
    pub picker_retention: Option<PickerRetention>,
}

impl From<Option<String>> for SessionRouteSelection {
    fn from(provider_endpoint: Option<String>) -> Self {
        Self {
            provider_endpoint,
            ..Self::default()
        }
    }
}

pub mod oi_attrs {
    pub const INPUT_VALUE: &str = "input.value";
    pub const OUTPUT_VALUE: &str = "output.value";
    pub const SESSION_ID: &str = "session.id";
    pub const TURN_ID: &str = "turn.id";
    pub const TOOL_NAME: &str = "tool.name";
    pub const TOOL_PARAMETERS: &str = "tool.parameters";
    pub const LLM_MODEL_NAME: &str = "llm.model_name";
    pub const LLM_PROVIDER: &str = "llm.provider";
    pub const LLM_SYSTEM: &str = "llm.system";
    pub const LLM_TOKEN_PROMPT: &str = "llm.token_count.prompt";
    pub const LLM_TOKEN_COMPLETION: &str = "llm.token_count.completion";
    pub const LLM_TOKEN_TOTAL: &str = "llm.token_count.total";
    pub const LLM_TOKEN_PROMPT_DETAILS_CACHE_READ: &str =
        "llm.token_count.prompt_details.cache_read";
    pub const LLM_TOKEN_PROMPT_DETAILS_CACHE_WRITE: &str =
        "llm.token_count.prompt_details.cache_write";
    pub const LLM_TOKEN_COMPLETION_DETAILS_REASONING: &str =
        "llm.token_count.completion_details.reasoning";
    pub const LLM_COST_PROMPT: &str = "llm.cost.prompt";
    pub const LLM_COST_COMPLETION: &str = "llm.cost.completion";
    pub const LLM_COST_TOTAL: &str = "llm.cost.total";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum SpanKind {
    Session,
    Agent,
    Llm,
    Tool,
    Chain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum QueuedMessageResolutionOutcome {
    Dispatched,
    Dropped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum SteerResolutionOutcome {
    Applied,
    Dropped,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum TurnStartSource {
    #[default]
    UserMessage,
    ApprovalResume,
    InputResume,
    SteerFollowUp,
    QueuedFollowUp,
    RelatedSessionMessage,
}

mod payload;

crate::define_event_payload! {
    /// Externally tagged canonical event payload union: exactly one key naming
    /// the variant (for example `{"SessionStarted": {...}}`). The serialized
    /// event kind strings (`session.started`, ...) are derived labels, not the
    /// serde tag.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
    #[schemars(deny_unknown_fields)]
    EventPayload,
    manifest: ContextManifest,
    completion_chunk_ref: {
        /// Store-local raw chunk row id. Bundles address the same bytes by hash.
        raw_chunk_index: Option<i64>,
    },
    raw_chunk_ref: {
        /// Store-local raw chunk row id. Bundles address the same bytes by hash.
        chunk_index: i64,
    },
    store_sequence: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct EventEnvelope {
    /// Store sequence id; transport-only. Present (possibly `null`) on the
    /// live event API, absent from `session.bt` bundle event records, and
    /// excluded from the canonical bytes that `event_hash` covers.
    pub seq_id: Option<i64>,
    pub event_id: EventId,
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub turn_id: Option<TurnId>,
    pub span_id: SpanId,
    pub parent_span_id: Option<SpanId>,
    pub span_kind: SpanKind,
    #[schemars(schema_with = "crate::schema_support::offset_date_time_schema")]
    pub occurred_at: OffsetDateTime,
    pub payload: EventPayload,
    pub attributes: BTreeMap<String, Value>,
}

impl CompactionId {
    /// Missing ID on historical compaction records. The envelope supplies its event ID on read.
    #[doc(hidden)]
    pub fn legacy_missing() -> Self {
        Self(uuid::Uuid::nil())
    }
}

#[derive(Deserialize)]
#[serde(remote = "EventEnvelope")]
struct EventEnvelopeFields {
    /// Store sequence id; transport-only. Present (possibly `null`) on the
    /// live event API, absent from `session.bt` bundle event records, and
    /// excluded from the canonical bytes that `event_hash` covers.
    pub seq_id: Option<i64>,
    pub event_id: EventId,
    pub session_id: SessionId,
    pub branch_id: BranchId,
    pub turn_id: Option<TurnId>,
    pub span_id: SpanId,
    pub parent_span_id: Option<SpanId>,
    pub span_kind: SpanKind,
    pub occurred_at: OffsetDateTime,
    pub payload: EventPayload,
    pub attributes: BTreeMap<String, Value>,
}

impl<'de> Deserialize<'de> for EventEnvelope {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let mut event = EventEnvelopeFields::deserialize(deserializer)?;
        if let EventPayload::ContextCompacted { compaction_id, .. } = &mut event.payload
            && compaction_id.0.is_nil()
        {
            *compaction_id = CompactionId(event.event_id.0);
        }
        Ok(event)
    }
}

impl EventEnvelope {
    #[must_use]
    pub fn new(
        session_id: SessionId,
        branch_id: BranchId,
        span_kind: SpanKind,
        payload: EventPayload,
    ) -> Self {
        Self {
            seq_id: None,
            event_id: EventId::new(),
            session_id,
            branch_id,
            turn_id: None,
            span_id: SpanId::new(),
            parent_span_id: None,
            span_kind,
            occurred_at: OffsetDateTime::now_utc(),
            payload,
            attributes: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_attribute(mut self, key: impl Into<String>, value: Value) -> Self {
        self.attributes.insert(key.into(), value);
        self
    }

    #[must_use]
    pub fn with_turn_id(mut self, turn_id: TurnId) -> Self {
        self.turn_id = Some(turn_id);
        self.attributes.insert(
            oi_attrs::TURN_ID.to_owned(),
            Value::String(turn_id.to_string()),
        );
        self
    }

    #[must_use]
    pub fn kind(&self) -> &'static str {
        self.payload.kind()
    }
}

#[cfg(test)]
mod tests {
    use super::{EventPayload, TurnStartSource};
    use crate::TurnId;
    use serde_json::json;

    #[test]
    fn turn_started_defaults_legacy_source_to_user_message() {
        let payload: EventPayload = serde_json::from_value(json!({
            "TurnStarted": {
                "turn_id": TurnId::new(),
                "provider": "openai-compatible",
                "model": "o4-mini",
                "message_count": 1,
                "settings_revision_id": 1,
                "resumed_from_call_id": null
            }
        }))
        .expect("legacy turn.started should deserialize");

        assert!(matches!(
            payload,
            EventPayload::TurnStarted {
                source: TurnStartSource::UserMessage,
                ..
            }
        ));
    }
}

#[cfg(test)]
mod legacy_fidelity_tests {
    use super::*;
    #[test]
    fn legacy_compaction_identity_is_stable_and_event_scoped() {
        let legacy = serde_json::json!({"ContextCompacted": {
            "summary":"legacy", "messages_before":10,"messages_after":2,
            "tokens_before":100,"tokens_after":20,"files_read":[],"files_modified":[]
        }});
        let payload: EventPayload = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(
            payload,
            serde_json::from_value::<EventPayload>(legacy.clone()).unwrap()
        );
        let event = EventEnvelope::new(SessionId::new(), BranchId::new(), SpanKind::Chain, payload);
        let mut raw = serde_json::to_value(&event).unwrap();
        raw["payload"] = legacy;
        let first: EventEnvelope = serde_json::from_value(raw.clone()).unwrap();
        let second: EventEnvelope = serde_json::from_value(raw).unwrap();
        assert_eq!(first, second);
        assert!(
            matches!(first.payload, EventPayload::ContextCompacted {compaction_id,..} if compaction_id.0 == first.event_id.0)
        );
        let roundtrip: EventEnvelope =
            serde_json::from_value(serde_json::to_value(&first).unwrap()).unwrap();
        assert_eq!(first, roundtrip);
    }
}
