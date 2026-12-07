// The journal and portable bundle share all event facts. Only SQLite lookup
// fields and the context manifest representation change at the storage boundary.
#[doc(hidden)]
#[macro_export]
macro_rules! define_event_payload {
    (
        $(#[$attr:meta])* $name:ident,
        manifest: $manifest:ty,
        completion_chunk_ref: { $($delta_ref:tt)* },
        raw_chunk_ref: { $($raw_ref:tt)* },
        $(store_sequence: $seq:ty,)?
    ) => {
        $crate::define_event_payload! { @variants ($(#[$attr])*) $name
            SessionStarted => "session.started" {
                project_root: String,
                connection_id: String,
            },
            SessionParticipantsRecorded => "session.participants.recorded" {
                participants: $crate::ParticipantDirectory,
            },
            SessionSpawnRequested => "session.spawn.requested" {
                child_session_id: $crate::SessionId,
                objective: String,
                connection_id: String,
                model_id: Option<String>,
            },
            SessionSpawned => "session.spawned" {
                child_session_id: $crate::SessionId,
                child_branch_id: $crate::BranchId,
                objective: String,
            },
            SessionHandoffRecorded => "session.handoff.recorded" {
                parent_session_id: $crate::SessionId,
                parent_branch_id: $crate::BranchId,
                parent_turn_id: Option<$crate::TurnId>,
                objective: String,
                summary: String,
            },
            SessionResultImported => "session.result.imported" {
                child_session_id: $crate::SessionId,
                status: String,
                summary: String,
            },
            SessionResultRejected => "session.result.rejected" {
                child_session_id: $crate::SessionId,
                reason: String,
            },
            RelatedSessionMessageRecorded => "session.related_message.recorded" {
                direction: $crate::RelatedSessionMessageDirection,
                counterpart_event_id: $crate::EventId,
                message: $crate::RelatedSessionMessage,
            },
            RelatedSessionMessageResolved => "session.related_message.resolved" {
                message_id: $crate::RelatedSessionMessageId,
                status: $crate::RelatedSessionMessageStatus,
                resulting_turn_id: Option<$crate::TurnId>,
                reason: Option<String>,
            },
            RelatedSessionMessageSettled => "session.related_message.settled" {
                message_id: $crate::RelatedSessionMessageId,
                reply_message_id: $crate::RelatedSessionMessageId,
                reply_kind: $crate::RelatedSessionMessageKind,
                settling_turn_id: $crate::TurnId,
            },
            SessionSettingsUpdated => "session.settings.updated" {
                #[serde(default = "default_settings_revision_id")]
                settings_revision_id: u64,
                connection_id: String,
                model_id: Option<String>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                provider_endpoint: Option<String>,
                tool_mode: String,
            },
            SessionEnded => "session.ended" {
                reason: String,
            },
            BranchCreated => "branch.created" {
                parent_branch_id: Option<$crate::BranchId>,
                parent_event_id: Option<$crate::EventId>,
            },
            BranchActivated => "branch.activated" {
                branch_id: $crate::BranchId,
            },
            BranchSummarized => "branch.summarized" {
                branch_id: $crate::BranchId,
                summary: String,
                files_read: Vec<String>,
                files_modified: Vec<String>,
            },
            MessageAppended => "message.appended" {
                message: $crate::Message,
            },
            TurnStarted => "turn.started" {
                turn_id: $crate::TurnId,
                provider: String,
                model: String,
                message_count: u32,
                #[serde(default = "default_settings_revision_id")]
                settings_revision_id: u64,
                #[serde(default)]
                source: $crate::TurnStartSource,
                resumed_from_call_id: Option<$crate::ToolCallId>,
            },
            TurnInstructionProvenanceRecorded => "turn.instructions.recorded" {
                provenance: $crate::TurnInstructionProvenance,
            },
            TurnContextManifestRecorded => "turn.context_manifest.recorded" {
                manifest: $manifest,
            },
            CompletionRequested => "completion.requested" {
                llm_call_ordinal: u32,
                provider: String,
                model: String,
                message_count: u32,
            },
            /// Parsed model deltas and their optional link to captured provider bytes.
            CompletionChunk => "completion.chunk" {
                llm_call_ordinal: Option<u32>,
                deltas: Vec<$crate::CompletionDelta>,
                $($delta_ref)*
            },
            CompletionFinished => "completion.finished" {
                #[serde(default, skip_serializing_if = "Option::is_none")]
                serving_provider: Option<String>,
                llm_call_ordinal: u32,
                provider: String,
                model: String,
                usage: $crate::TokenUsage,
                cost: Option<$crate::CostBreakdown>,
                finish_reason: String,
                latency_ms: u64,
            },
            SessionError => "session.error" {
                class: $crate::ErrorClass,
                code: String,
                message: String,
                retryable: bool,
            },
            TurnFinished => "turn.finished" {
                turn_id: $crate::TurnId,
                provider: String,
                model: String,
                status: String,
                finish_reason: Option<String>,
                latency_ms: u64,
            },
            ToolCallRequested => "tool.call.requested" {
                call_id: $crate::ToolCallId,
                tool_name: String,
                arguments: ::serde_json::Value,
            },
            ToolOperationRecorded => "tool.operation.recorded" {
                call_id: $crate::ToolCallId,
                tool_name: String,
                #[serde(default)]
                operation: $crate::ToolOperationContext,
            },
            ToolApprovalRequested => "tool.approval.requested" {
                call_id: $crate::ToolCallId,
                tool_name: String,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                snapshot: Option<$crate::ApprovalRequestSnapshot>,
            },
            ToolApprovalResolved => "tool.approval.resolved" {
                call_id: $crate::ToolCallId,
                tool_name: String,
                request_fingerprint: Option<String>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                resolution: Option<$crate::ApprovalResolution>,
                decision: $crate::ApprovalDecision,
            },
            ToolExecutionFinished => "tool.execution.finished" {
                call_id: $crate::ToolCallId,
                tool_name: String,
                result: $crate::ToolResultEnvelope,
            },
            PlanUpdated => "plan.updated" {
                items: Vec<$crate::PlanItem>,
            },
            BudgetConfigured => "budget.configured" {
                budget: $crate::BudgetConfig,
            },
            ContextCompacted => "context.compacted" {
                #[serde(default = "CompactionId::legacy_missing")]
                compaction_id: $crate::CompactionId,
                /// 1-based compaction window ordinal on this branch: how many
                /// compactions (including this one) have been recorded on the branch.
                #[serde(default, skip_serializing_if = "Option::is_none")]
                window_number: Option<u64>,
                /// `compaction_id` of the previous `context.compacted` event on this
                /// branch, forming the window chain.
                #[serde(default, skip_serializing_if = "Option::is_none")]
                previous_compaction_id: Option<$crate::CompactionId>,
                /// `compaction_id` of the first `context.compacted` event in this
                /// branch's window chain (self-referential for the first window).
                #[serde(default, skip_serializing_if = "Option::is_none")]
                first_compaction_id: Option<$crate::CompactionId>,
                #[serde(default)]
                trigger: $crate::ContextCompactionTrigger,
                #[serde(default)]
                phase: $crate::ContextCompactionPhase,
                #[serde(default)]
                status: $crate::ContextCompactionStatus,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                reason: Option<String>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                provider: Option<String>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                model: Option<String>,
                $(
                    /// Local context cursor. The portable record omits store sequence IDs.
                    #[serde(default, skip_serializing_if = "Option::is_none")]
                    context_boundary_seq_id: Option<$seq>,
                )?
                #[serde(default, skip_serializing_if = "Option::is_none")]
                summary_message_id: Option<$crate::MessageId>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                checkpoint: Option<$crate::ContextCheckpoint>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                first_kept_message_id: Option<$crate::MessageId>,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                first_kept_branch_id: Option<$crate::BranchId>,
                $(
                    /// Local message cursor. The portable record retains message and branch IDs.
                    #[serde(default, skip_serializing_if = "Option::is_none")]
                    first_kept_seq_id: Option<$seq>,
                )?
                #[serde(default, skip_serializing_if = "Option::is_none")]
                latency_ms: Option<u64>,
                #[serde(default)]
                summary: String,
                messages_before: u32,
                messages_after: u32,
                tokens_before: u64,
                tokens_after: u64,
                files_read: Vec<String>,
                files_modified: Vec<String>,
            },
            BudgetCheckpoint => "budget.checkpoint" {
                tokens_used: u64,
                turns_used: u32,
                elapsed_seconds: u64,
                cost_used_usd: Option<f64>,
            },
            SessionQueuedMessageEnqueued => "session.queued_message.enqueued" {
                message: $crate::Message,
                #[serde(default = "default_settings_revision_id")]
                settings_revision_id: u64,
            },
            SessionQueuedMessageResolved => "session.queued_message.resolved" {
                queue_event_id: $crate::EventId,
                outcome: $crate::QueuedMessageResolutionOutcome,
                reason: Option<String>,
            },
            SessionCancelled => "session.cancelled" {
                reason: String,
            },
            SessionCancelCleared => "session.cancel.cleared" {
                reason: String,
            },
            SessionSteered => "session.steered" {
                message: String,
                #[serde(default = "default_settings_revision_id")]
                settings_revision_id: u64,
            },
            SessionSteersResolved => "session.steers.resolved" {
                steer_event_ids: Vec<$crate::EventId>,
                outcome: $crate::SteerResolutionOutcome,
                combined_message: Option<String>,
                reason: Option<String>,
            },
            OperatorCommandRecorded => "operator.command.recorded" {
                command_type: String,
                raw_input: String,
                output: String,
                success: bool,
            },
            /// The provider bytes committed for one stream occurrence.
            RawChunkPersisted => "raw_chunk.persisted" {
                provider: String,
                $($raw_ref)*
                stream: String,
                llm_call_ordinal: Option<u32>,
            },
        }
    };
    (@variants ($($attrs:tt)*) $name:ident
        $($(#[$doc:meta])* $variant:ident => $kind:literal { $($fields:tt)* },)*
    ) => {
        $($attrs)*
        pub enum $name {
            $($(#[$doc])* $variant { $($fields)* },)*
        }
        impl $name {
            #[must_use]
            pub fn kind(&self) -> &'static str {
                match self { $(Self::$variant { .. } => $kind,)* }
            }
        }
    };
}
