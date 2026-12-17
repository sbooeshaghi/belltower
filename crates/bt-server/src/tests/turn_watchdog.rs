use super::*;
use bt_core::traits::{BoxFuture, BoxStream, Provider, ToolExecutor, ToolFuture};
use bt_core::{
    BranchId, CompletionChunk, CompletionRequest, ConnectionStatus, ToolContext, ToolSpec,
};
use bt_runtime::{TurnAdapterFuture, TurnExecutionAdapters, TurnRunRequest, UserMessageAdmission};
use bt_tools::BuiltInToolRegistry;
use std::time::Duration;

struct FaultingTool(Arc<AtomicUsize>);

impl ToolExecutor for FaultingTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fault_fixture".into(),
            description: "Record one fixture side effect, then interrupt the worker.".into(),
            parameters_schema: json!({"type": "object"}),
            metadata: bt_tools::WriteTool.spec().metadata,
        }
    }

    fn approval_requirement(&self, _: &Value) -> bt_core::ApprovalRequirement {
        bt_core::ApprovalRequirement::Never
    }

    fn execute(&self, _: Value, _: ToolContext) -> ToolFuture<'_> {
        Box::pin(async {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("fixture failed after the tool side effect")
        })
    }
}

#[derive(Default)]
struct FixtureProvider(AtomicUsize);

impl Provider for FixtureProvider {
    fn provider_id(&self) -> &str {
        "openai-compatible"
    }

    fn validate(&self) -> BoxFuture<'_, bt_core::Result<ConnectionStatus>> {
        Box::pin(async { Ok(ConnectionStatus::Healthy) })
    }

    fn stream_completion(
        &self,
        _: CompletionRequest,
    ) -> BoxFuture<'_, bt_core::Result<BoxStream<bt_core::Result<CompletionChunk>>>> {
        Box::pin(async {
            let (mut deltas, reason) = match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => (
                    vec![CompletionDelta::AppendText {
                        text: "First turn complete".into(),
                    }],
                    FinishReason::Stop,
                ),
                1 => (
                    vec![
                        CompletionDelta::OpenToolCall {
                            call_id: "fault-call".into(),
                            tool_name: "fault_fixture".into(),
                            arguments: Some(json!({})),
                        },
                        CompletionDelta::CloseToolCall {
                            call_id: "fault-call".into(),
                        },
                    ],
                    FinishReason::ToolUse,
                ),
                _ => panic!("an interrupted tool turn must not be retried"),
            };
            deltas.push(CompletionDelta::Finished {
                reason,
                provider_reason: "fixture".into(),
            });
            let chunk = CompletionChunk {
                deltas,
                llm_call_ordinal: None,
                raw: None,
                reported_cost_usd: None,
                response_model: None,
                serving_provider: None,
                usage: None,
            };
            let stream: BoxStream<_> = Box::pin(futures_util::stream::iter([Ok(chunk)]));
            Ok(stream)
        })
    }
}

struct FixtureAdapters {
    provider: Arc<FixtureProvider>,
    side_effects: Arc<AtomicUsize>,
}

impl TurnExecutionAdapters for FixtureAdapters {
    fn build_tool_registry<'a>(
        &'a self,
        _: &'a bt_core::SessionRecord,
        _: BranchId,
    ) -> TurnAdapterFuture<'a, BuiltInToolRegistry> {
        Box::pin(async {
            let mut tools = BuiltInToolRegistry::default();
            tools.register(FaultingTool(self.side_effects.clone()));
            Ok(tools)
        })
    }

    fn provider_for_connection<'a>(
        &'a self,
        _: &'a ConnectionDescriptor,
    ) -> TurnAdapterFuture<'a, Arc<dyn Provider>> {
        Box::pin(async { Ok(self.provider.clone() as Arc<dyn Provider>) })
    }
}

#[tokio::test]
async fn detached_worker_recovers_the_failed_queued_turn_without_replaying_its_tool() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("test.sqlite");
    let config = BelltowerConfig::from_embedded().unwrap();
    let runtime = Arc::new(BelltowerRuntime::open(config.clone(), &path).unwrap());
    let (session, branch) = runtime
        .create_session(
            root.path().to_str().unwrap().into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let admit = |text: &str| {
        runtime
            .admit_user_message(&session, &branch, Message::text(Role::User, text))
            .unwrap()
    };
    let UserMessageAdmission::Started(first) = admit("First") else {
        panic!("the first turn must claim the session");
    };
    assert!(matches!(
        admit("Second"),
        UserMessageAdmission::Queued { .. }
    ));
    let id = session.session_id;
    let branch_id = branch.branch_id;
    let first_id = first.turn_id();
    let provider = Arc::new(FixtureProvider::default());
    let side_effects = Arc::new(AtomicUsize::new(0));
    let adapters = FixtureAdapters {
        provider: provider.clone(),
        side_effects: side_effects.clone(),
    };
    let state = AppState {
        routes: Default::default(),
        runtime: runtime.clone(),
        token: Arc::new("fixture".into()),
    };
    let mut subscription = runtime.subscribe();
    let worker_runtime = runtime.clone();
    let request = TurnRunRequest::new(session.clone(), branch.clone(), first).unwrap();
    crate::detach_turn_work(&state, id, branch_id, first_id, |claims| async move {
        worker_runtime
            .turn_orchestrator()
            .run_session_turns(&adapters, request.with_claim_updates(claims))
            .await?;
        Ok(())
    });
    let second_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = subscription.recv().await.unwrap();
            if let EventPayload::TurnFinished {
                turn_id,
                status,
                finish_reason,
                ..
            } = event.payload
                && turn_id != first_id
            {
                assert_eq!(status, "failed");
                assert_eq!(finish_reason.as_deref(), Some("interrupted_worker"));
                break turn_id;
            }
        }
    })
    .await
    .expect("the watchdog must finish the queued turn");
    assert_eq!(runtime.active_turn_claim(id).unwrap(), None);
    assert_eq!(provider.0.load(Ordering::SeqCst), 2);

    let check = |runtime: &BelltowerRuntime| {
        let events = runtime.all_events(id).unwrap();
        let terminals: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::TurnFinished {
                    turn_id, status, ..
                } if *turn_id == first_id || *turn_id == second_id => {
                    Some((*turn_id, status.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(terminals, [(first_id, "completed"), (second_id, "failed")]);
        let results: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::ToolExecutionFinished { result, .. }
                    if event.turn_id == Some(second_id) =>
                {
                    Some(result)
                }
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].call_id, ToolCallId::new("fault-call"));
        assert_eq!(
            results[0].output["error"]["code"],
            "tool_outcome_unknown_after_worker_failure"
        );
        assert_eq!(results[0].output["error"]["retryable"], false);
        assert_eq!(side_effects.load(Ordering::SeqCst), 1);
    };
    check(&runtime);

    let UserMessageAdmission::Started(next) = admit("A new claim") else {
        panic!("the failed turn must release its claim");
    };
    runtime
        .recover_abandoned_turn(id, branch_id, second_id, "stale watchdog")
        .unwrap();
    assert_eq!(
        runtime.active_turn_claim(id).unwrap(),
        Some((branch_id, next.turn_id()))
    );
    runtime
        .record_active_turn_finished(
            id,
            branch_id,
            next.turn_id(),
            "local".into(),
            "fixture".into(),
            "completed".into(),
            None,
            0,
        )
        .unwrap();
    drop(state);
    drop(runtime);
    check(&BelltowerRuntime::open(config, &path).unwrap());
}
