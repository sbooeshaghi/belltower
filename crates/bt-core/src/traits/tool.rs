use crate::{
    ApprovalDecision, ApprovalRequest, ApprovalRequirement, Result, ToolResultEnvelope, ToolSpec,
};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI64, Ordering},
};

pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<ToolResultEnvelope>> + Send + 'a>>;

/// A cheap, runtime-owned signal for interrupting one exact active turn.
///
/// The durable event log remains the authority for whether cancellation was
/// requested. This process-local signal only wakes work that is currently in
/// flight so it can converge on that canonical state promptly.
#[derive(Clone, Debug)]
pub struct CancellationSignal {
    cancelled: Arc<AtomicBool>,
    deadline_ms: Arc<AtomicI64>,
}

impl Default for CancellationSignal {
    fn default() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            deadline_ms: Arc::new(AtomicI64::new(i64::MAX)),
        }
    }
}

impl CancellationSignal {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        let deadline_ms = self.deadline_ms.load(Ordering::Acquire);
        self.cancelled.load(Ordering::Acquire)
            || (deadline_ms != i64::MAX
                && time::OffsetDateTime::now_utc().unix_timestamp_nanos()
                    >= i128::from(deadline_ms) * 1_000_000)
    }

    /// The runtime installs the earliest durable deadline for this active turn.
    pub fn set_deadline(&self, deadline: Option<time::OffsetDateTime>) {
        let millis = deadline
            .map(|deadline| {
                if deadline <= time::OffsetDateTime::now_utc() {
                    i128::from(i64::MIN)
                } else {
                    (deadline.unix_timestamp_nanos() + 999_999) / 1_000_000
                }
            })
            .and_then(|ms| i64::try_from(ms).ok())
            .unwrap_or(i64::MAX);
        self.deadline_ms.store(millis, Ordering::Release);
    }
}

#[derive(Clone, Debug)]
pub struct ToolContext {
    /// Protocol identity for the result. All argument fields belong to the tool.
    pub call_id: crate::ToolCallId,
    pub project_root: camino::Utf8PathBuf,
    /// The native session executing this call, when invoked by the harness.
    pub session_id: Option<crate::SessionId>,
    pub cancellation: Option<CancellationSignal>,
    /// Version observed by this branch before requesting a whole-file write.
    pub expected_file_hash: Option<crate::PortableHash>,
}

impl ToolContext {
    #[must_use]
    pub fn new(project_root: camino::Utf8PathBuf, call_id: crate::ToolCallId) -> Self {
        Self {
            call_id,
            project_root,
            session_id: None,
            cancellation: None,
            expected_file_hash: None,
        }
    }

    #[must_use]
    pub fn with_cancellation(mut self, cancellation: CancellationSignal) -> Self {
        self.cancellation = Some(cancellation);
        self
    }
}

pub trait ToolExecutor: Send + Sync {
    fn spec(&self) -> ToolSpec;
    /// Stable identity and schema of a dynamically discovered executor.
    fn registry_schema_hash(&self) -> Option<String> {
        None
    }
    fn approval_requirement(&self, arguments: &Value) -> ApprovalRequirement;
    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_>;
}

pub trait ApprovalEvaluator: Send + Sync {
    fn evaluate(&self, request: &ApprovalRequest) -> Result<Option<ApprovalDecision>>;
}
