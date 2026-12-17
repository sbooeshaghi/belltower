//! Detached turns outlive HTTP requests. A worker may advance through queued
//! and related turns, but its watchdog can recover only its last exact claim.
use crate::{BelltowerRuntime, TurnExecutionAdapters, TurnRunRequest};
use bt_core::{
    BelltowerError, EventPayload, RelatedSessionDeliveryMode, RelatedSessionMessageDirection,
    Result, SessionId,
};
use std::{collections::HashSet, sync::Arc};
use tokio::sync::broadcast::error::RecvError;

impl BelltowerRuntime {
    pub fn detach_turn(
        self: &Arc<Self>,
        adapters: impl TurnExecutionAdapters + 'static,
        mut request: TurnRunRequest,
    ) {
        let session_id = request.session_id();
        let claim = request.watch_claim();
        let runtime = self.clone();
        let worker = tokio::spawn(async move {
            runtime
                .turn_orchestrator()
                .run_session_turns(&adapters, request)
                .await
        });
        let runtime = self.clone();
        tokio::spawn(async move {
            let outcome = worker.await;
            let (branch_id, turn_id) = *claim.borrow();
            let failure_reason = match outcome {
                Ok(Ok(_)) => return,
                Ok(Err(error)) => {
                    tracing::error!(
                        %session_id, %turn_id, %error,
                        "detached turn task ended with failure"
                    );
                    "turn task ended with unrecorded failure".to_owned()
                }
                Err(join_error) => {
                    let reason = if join_error.is_panic() {
                        "panicked"
                    } else {
                        "was aborted"
                    };
                    tracing::error!(%session_id, %turn_id, "detached turn task {reason}");
                    format!("turn task {reason}")
                }
            };
            if let Err(error) =
                runtime.recover_abandoned_turn(session_id, branch_id, turn_id, &failure_reason)
            {
                tracing::error!(
                    %session_id, %turn_id, %error,
                    "failed to recover an abandoned turn"
                );
            }
        });
    }

    /// Eager delivery, the event listener and recovery compete for the same
    /// atomic FIFO claim. Only the winner may start a worker.
    pub fn dispatch_wake(
        self: &Arc<Self>,
        adapters: &(impl TurnExecutionAdapters + Clone + 'static),
        session_id: SessionId,
    ) -> Result<bool> {
        let Some(admitted) = self.claim_next_related_session_message(session_id)? else {
            return Ok(false);
        };
        let load = || {
            let session = self
                .load_session(session_id)?
                .ok_or_else(|| BelltowerError::NotFound("agent session".into()))?;
            let branch = self
                .load_branch(session_id, admitted.branch_id())?
                .ok_or_else(|| BelltowerError::NotFound("agent branch".into()))?;
            Ok((session, branch))
        };
        let (session, branch) = load().inspect_err(|error| {
            if let Err(failure) = self.fail_admitted_related_turn(&admitted, error) {
                tracing::error!(%session_id, %failure, "failed to settle a claimed wake");
            }
        })?;
        self.detach_turn(
            adapters.clone(),
            TurnRunRequest::new(session, branch, admitted)?,
        );
        Ok(true)
    }

    fn sweep_wakes(
        self: &Arc<Self>,
        adapters: &(impl TurnExecutionAdapters + Clone + 'static),
    ) -> Result<usize> {
        let mut visited = HashSet::new();
        let mut dispatched = 0;
        for record in self.all_pending_related_session_messages()? {
            let id = record.message.destination_session_id;
            if visited.insert(id) && self.dispatch_wake(adapters, id)? {
                dispatched += 1;
            }
        }
        Ok(dispatched)
    }

    /// Subscribe before the startup sweep so a quick child completion during
    /// recovery cannot strand its parent until the next restart.
    pub fn start_wake_pump(
        self: &Arc<Self>,
        adapters: impl TurnExecutionAdapters + Clone + 'static,
    ) -> Result<usize> {
        let mut events = self.subscribe();
        let recovered = self.sweep_wakes(&adapters)?;
        let runtime = self.clone();
        tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(RecvError::Closed) => break,
                    Err(RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "wake pump lagged; sweeping pending agent turns");
                        if let Err(error) = runtime.sweep_wakes(&adapters) {
                            tracing::warn!(%error, "wake pump sweep failed");
                        }
                        continue;
                    }
                };
                match event.payload {
                    EventPayload::RelatedSessionMessageRecorded {
                        direction: RelatedSessionMessageDirection::Received,
                        message,
                        ..
                    } if message.delivery_mode == RelatedSessionDeliveryMode::Wake => {}
                    EventPayload::TurnFinished { .. }
                    | EventPayload::SessionSettingsUpdated { .. }
                    | EventPayload::SessionCancelCleared { .. } => {}
                    _ => continue,
                }
                if let Err(error) = runtime.dispatch_wake(&adapters, event.session_id) {
                    tracing::warn!(session_id=%event.session_id, %error, "failed to dispatch pending wake");
                }
            }
        });
        Ok(recovered)
    }
}
