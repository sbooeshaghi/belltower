//! Reconcile locally dispatched OpenRouter calls after a stream ends or the
//! server restarts. The runtime verifies the original binding again at commit.
use bt_auth::{CredentialResolver, require_runtime_credential_fresh};
use bt_core::{BelltowerError, EventEnvelope, EventPayload, PendingReceipt, Result};
use bt_runtime::BelltowerRuntime;
use std::{collections::HashMap, future::pending, sync::Arc, time::Duration};
use tokio::{sync::broadcast, time::Instant};

const MAX_PER_SWEEP: usize = 4;
const FIRST_RETRY: Duration = Duration::from_secs(10);
const MAX_RETRY: Duration = Duration::from_secs(60 * 60);
const COALESCE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct Retry {
    due: Instant,
    delay: Duration,
}

impl Retry {
    fn new(now: Instant) -> Self {
        Self {
            due: now,
            delay: FIRST_RETRY,
        }
    }
    fn defer(&mut self, now: Instant) {
        self.due = now + self.delay;
        self.delay = self.delay.saturating_mul(2).min(MAX_RETRY);
    }
}

pub(super) fn spawn_reconciliation(runtime: Arc<BelltowerRuntime>) {
    if !runtime
        .connections()
        .iter()
        .any(|connection| connection.provider_profile() == "openrouter")
    {
        return;
    }
    let mut events = runtime.subscribe();
    tokio::spawn(async move {
        let mut retries = HashMap::new();
        let mut wake_at = Some(Instant::now());
        loop {
            tokio::select! {
                _ = async { match wake_at { Some(when) => tokio::time::sleep_until(when).await, None => pending().await } } => {}
                open = wait_for_finished_call(&mut events) => if !open { return; },
            }
            // Coalesce call + turn terminal events and rate-limit large backlogs.
            tokio::time::sleep(COALESCE).await;
            // The next durable read already includes every event committed so far.
            events = events.resubscribe();
            match reconcile(&runtime, &mut retries).await {
                Ok(next) => wake_at = next,
                Err(error) => {
                    tracing::warn!(%error, "could not read pending billing receipts");
                    wake_at = Some(Instant::now() + FIRST_RETRY);
                }
            }
        }
    });
}

async fn wait_for_finished_call(events: &mut broadcast::Receiver<EventEnvelope>) -> bool {
    loop {
        match events.recv().await {
            Ok(event)
                if matches!(
                    event.payload,
                    EventPayload::CompletionFinished { .. } | EventPayload::TurnFinished { .. }
                ) =>
            {
                return true;
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => return true,
            Err(broadcast::error::RecvError::Closed) => return false,
        }
    }
}

async fn reconcile(
    runtime: &Arc<BelltowerRuntime>,
    retries: &mut HashMap<PendingReceipt, Retry>,
) -> Result<Option<Instant>> {
    let reader = Arc::clone(runtime);
    let requests = tokio::task::spawn_blocking(move || reader.pending_billing_receipts())
        .await
        .map_err(|err| BelltowerError::Runtime(format!("billing reader failed: {err}")))??;
    let now = Instant::now();
    // Replace finished/removed work each sweep. Readiness survives unrelated
    // completion events; newly pending requests can run ahead of delayed 404s.
    let mut next = HashMap::new();
    for request in requests {
        if runtime
            .connection(&request.connection_id)
            .is_some_and(|c| c.provider_profile() == "openrouter")
        {
            let retry = retries.remove(&request).unwrap_or_else(|| Retry::new(now));
            next.insert(request, retry);
        }
    }
    *retries = next;
    let mut due: Vec<_> = retries
        .iter()
        .filter(|(_, retry)| retry.due <= now)
        .map(|(request, retry)| (retry.due, request.clone()))
        .collect();
    due.sort_by_key(|(when, _)| *when);
    for (_, request) in due.into_iter().take(MAX_PER_SWEEP) {
        match reconcile_one(runtime, &request).await {
            Ok(true) => {
                retries.remove(&request);
            }
            outcome => {
                if let Err(error) = outcome {
                    tracing::debug!(session_id = %request.session_id, ordinal = request.ordinal, %error, "billing receipt reconciliation deferred");
                }
                if let Some(retry) = retries.get_mut(&request) {
                    retry.defer(Instant::now());
                }
            }
        }
    }
    Ok(retries.values().map(|retry| retry.due).min())
}

async fn reconcile_one(runtime: &BelltowerRuntime, request: &PendingReceipt) -> Result<bool> {
    crate::identity::check_dispatch()?;
    let connection = runtime.connection(&request.connection_id).ok_or_else(|| {
        BelltowerError::Config("original billing connection is unavailable".into())
    })?;
    let credential =
        require_runtime_credential_fresh(&CredentialResolver::new()?, &connection).await?;
    let receipt = bt_providers::openrouter_generation_receipt(
        &connection,
        credential,
        &request.request_url,
        &request.generation_id,
    )
    .await?;
    if let Some(mut receipt) = receipt {
        receipt["attempt"] = request.attempt.into();
        runtime.record_billing_receipt(request, receipt)?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_receipts_retry_with_a_capped_delay() {
        let now = Instant::now();
        let mut retry = Retry::new(now);
        assert_eq!(retry.due, now);
        for seconds in [10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600, 3600] {
            let then = retry.due;
            retry.defer(then);
            assert_eq!(retry.due - then, Duration::from_secs(seconds));
        }
    }

    #[tokio::test]
    async fn restart_settles_a_delayed_receipt_once_for_the_original_attempt() {
        use axum::{Router, extract::Query, http::StatusCode, routing::get};
        use bt_core::{
            BelltowerConfig, ConnectionId, ContextManifest, ContextSystemPromptRef,
            SessionToolMode, TurnId, TurnStartSource,
        };
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new().route(
            "/generation",
            get(move |Query(query): Query<HashMap<String, String>>| {
                let counter = counter.clone();
                async move {
                    assert_eq!(query["id"], "gen-restart");
                    match counter.fetch_add(1, Ordering::SeqCst) {
                        0 => (StatusCode::NOT_FOUND, ""),
                        _ => (
                            StatusCode::OK,
                            r#"{"data":{"id":"gen-restart","total_cost":0.012345678901}}"#,
                        ),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut config = BelltowerConfig::from_embedded().unwrap();
        let mut connection = config
            .connections
            .iter()
            .find(|c| c.provider == "openrouter")
            .unwrap()
            .clone();
        let cid = ConnectionId::new(uuid::Uuid::new_v4().to_string());
        connection.id = cid.clone();
        connection.base_url = base.parse().unwrap();
        connection.auth_sources.clear();
        config.connections.push(connection);
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("billing.sqlite");
        let runtime = BelltowerRuntime::open(config.clone(), &db).unwrap();
        let (session, branch) = runtime
            .create_session(
                temp.path().to_str().unwrap().into(),
                cid.clone(),
                None,
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap();
        let (sid, bid, tid) = (session.session_id, branch.branch_id, TurnId::new());
        runtime
            .record_turn_started(
                sid,
                bid,
                tid,
                "openrouter".into(),
                "test".into(),
                1,
                session.settings_revision_id,
                TurnStartSource::UserMessage,
                None,
            )
            .unwrap();
        runtime
            .record_context_manifest(
                sid,
                bid,
                ContextManifest {
                    request: Some(json!({"connection_id":cid})),
                    turn_id: tid,
                    branch_id: bid,
                    llm_call_ordinal: 1,
                    provider: "openrouter".into(),
                    model: "test".into(),
                    settings_revision_id: session.settings_revision_id,
                    context_boundary_seq_id: None,
                    system_prompt: ContextSystemPromptRef {
                        present: false,
                        char_count: 0,
                    },
                    messages: vec![],
                    tools: vec![],
                    attachments: vec![],
                    max_tokens: None,
                    thinking: None,
                    compacted: false,
                },
            )
            .unwrap();
        runtime
            .record_completion_requested(sid, bid, 1, "openrouter".into(), "test".into(), 0, tid)
            .unwrap();
        for raw in [
            json!({"kind":"http_request","version":1,"attempt":1,"method":"POST","url":format!("{base}chat/completions")}),
            json!({"kind":"http_response","version":1,"attempt":1,"status":200,"generation_id":"gen-restart"}),
        ] {
            runtime
                .record_raw_chunk(
                    sid,
                    bid,
                    "openrouter".into(),
                    "completion".into(),
                    Some(1),
                    &serde_json::to_vec(&raw).unwrap(),
                    Some(tid),
                )
                .unwrap();
        }
        drop(runtime);
        let runtime = Arc::new(BelltowerRuntime::open(config, &db).unwrap());
        let mut retries = HashMap::new();
        assert!(reconcile(&runtime, &mut retries).await.unwrap().is_some());
        assert!(reconcile(&runtime, &mut retries).await.unwrap().is_some());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(retries.len(), 1);
        retries.values_mut().next().unwrap().due = Instant::now();
        assert!(reconcile(&runtime, &mut retries).await.unwrap().is_none());
        assert!(reconcile(&runtime, &mut retries).await.unwrap().is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(
            runtime.session_usage(sid).unwrap().cost.usd.to_string(),
            "0.012345678901"
        );
        server.abort();
    }
}
