use super::*;
use bt_core::{
    BelltowerConfig, CancellationSignal, CompletionChunk, ConnectionId, ConnectionStatus,
    EventPayload, SessionToolMode, TurnStartSource,
    traits::{BoxFuture, BoxStream},
};
use bt_session::{
    PortableSessionBundleExporter, PortableSessionBundleImporter, SqliteSessionStore,
};
use serde_json::json;

struct PartialProvider {
    cancel: Option<CancellationSignal>,
    capped: bool,
}
impl Provider for PartialProvider {
    fn provider_id(&self) -> &str {
        "fixture"
    }
    fn validate(&self) -> BoxFuture<'_, Result<ConnectionStatus>> {
        Box::pin(async { Ok(ConnectionStatus::Healthy) })
    }
    fn list_models(&self) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async { Ok(vec!["fixture".into()]) })
    }
    fn stream_completion(
        &self,
        _: CompletionRequest,
    ) -> BoxFuture<'_, Result<BoxStream<Result<CompletionChunk>>>> {
        let cancel = self.cancel.clone();
        let capped = self.capped;
        Box::pin(async move {
            let stream =
                futures_util::stream::unfold((0, cancel), move |(step, cancel)| async move {
                    match step {
                        0 => Some((
                            Ok(CompletionChunk {
                                response_model: None,
                                reported_cost_usd: None,
                                serving_provider: None,
                                llm_call_ordinal: None,
                                deltas: vec![if capped {
                                    CompletionDelta::AppendReasoning {
                                        text: Some("reasoning with no answer".into()),
                                        summary: false,
                                        redacted: false,
                                        opaque_replay: None,
                                    }
                                } else {
                                    CompletionDelta::AppendText {
                                        text: "partial 科学 🧬".into(),
                                    }
                                }],
                                usage: None,
                                raw: Some(json!({"exact":"partial evidence"})),
                            }),
                            (1, cancel),
                        )),
                        1 => {
                            if capped {
                                return Some((
                                    Ok(CompletionChunk {
                                        deltas: vec![CompletionDelta::Finished {
                                            reason: FinishReason::MaxTokens,
                                            provider_reason: "length".into(),
                                        }],
                                        response_model: None,
                                        reported_cost_usd: None,
                                        serving_provider: None,
                                        llm_call_ordinal: None,
                                        usage: None,
                                        raw: None,
                                    }),
                                    (2, cancel),
                                ));
                            }
                            if let Some(signal) = &cancel {
                                signal.cancel();
                                std::future::pending::<()>().await;
                            }
                            Some((
                                Err(BelltowerError::Provider("fixture disconnect".into())),
                                (2, cancel),
                            ))
                        }
                        _ => None,
                    }
                });
            Ok(Box::pin(stream) as BoxStream<Result<CompletionChunk>>)
        })
    }
}

#[tokio::test]
async fn failed_and_cancelled_compactions_keep_partial_evidence_across_restart_and_bundle_roundtrip()
 {
    for (cancel, capped) in [(false, false), (true, false), (false, true)] {
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("source.sqlite");
        let config = BelltowerConfig::from_embedded().unwrap();
        let runtime = BelltowerRuntime::open(config.clone(), &database).unwrap();
        let (session, branch) = runtime
            .create_session(
                "/tmp/evidence-fixture".into(),
                ConnectionId::new("local"),
                Some("fixture".into()),
                SessionToolMode::Standard,
                None,
                None,
            )
            .unwrap();
        let turn = TurnId::new();
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn,
                "openai-compatible".into(),
                "fixture".into(),
                1,
                session.settings_revision_id,
                TurnStartSource::UserMessage,
                None,
            )
            .unwrap();
        let signal = CancellationSignal::new();
        let provider = PartialProvider {
            cancel: cancel.then(|| signal.clone()),
            capped,
        };
        let plan = TurnContextPlan {
            boundary: None,
            observed_context_tokens: Some(1024),
            summarization: Some(crate::runtime::TurnContextSummarizationPlan {
                transcript: "exact history to summarize".into(),
                summary_budget_tokens: 256,
                summarizer_model: "fixture".into(),
            }),
        };
        let connection = runtime.connection(&session.connection_id).unwrap();
        let result = runtime
            .turn_orchestrator()
            .run_planned_summarization(
                &bt_context::ContextAssembler::new(config.clone()).unwrap(),
                &provider,
                &connection,
                &session,
                &branch,
                turn,
                &plan,
                &signal,
                bt_core::CONTEXT_MAINTENANCE_LLM_CALL_ORDINAL,
                &tokio::sync::OnceCell::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.is_none(), cancel);
        if let Some(result) = result {
            assert!(result.summary_override.is_none());
            if capped {
                assert!(
                    result
                        .reason_suffix
                        .unwrap()
                        .contains("finish_reason=MaxTokens")
                );
            }
        }
        let events = runtime.all_events(session.session_id).unwrap();
        let requested = events
            .iter()
            .position(|e| matches!(e.payload, EventPayload::CompletionRequested { .. }))
            .unwrap();
        let chunk = events
            .iter()
            .position(|e| matches!(e.payload, EventPayload::CompletionChunk { .. }))
            .unwrap();
        let finished = events
            .iter()
            .position(|e| matches!(e.payload, EventPayload::CompletionFinished { .. }))
            .unwrap();
        assert!(requested < chunk && chunk < finished);
        assert!(events.iter().any(|e| e.attributes.get("context.window_tokens") == Some(&json!(32768))
            && e.attributes.get("context.window_source") == Some(&json!("default"))
            && matches!(&e.payload, EventPayload::TurnContextManifestRecorded {manifest}
            if manifest.request.as_ref().unwrap()["messages"][0]["parts"][0]["Text"]["text"] == "exact history to summarize")));
        assert!(
            matches!(&events[finished].payload, EventPayload::CompletionFinished { finish_reason, usage, .. }
            if finish_reason == if cancel { "Cancelled" } else if capped { "MaxTokens" } else { "Error" } && usage.reported == Some(false))
        );
        if capped {
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e.payload, EventPayload::SessionError { .. }))
            );
        }
        let raw = runtime.raw_chunks(session.session_id, 100).unwrap();
        assert_eq!(raw.len(), 1);
        drop(runtime);
        let runtime = BelltowerRuntime::open(config, &database).unwrap();
        assert_eq!(
            runtime.raw_chunks(session.session_id, 100).unwrap()[0].content,
            raw[0].content
        );
        assert_eq!(
            runtime
                .all_events(session.session_id)
                .unwrap()
                .iter()
                .filter(|e| matches!(e.payload, EventPayload::CompletionFinished { .. }))
                .count(),
            1
        );
        drop(runtime);
        let store = SqliteSessionStore::open(&database).unwrap();
        let first = temp.path().join("first.bt");
        let original = store
            .export_session_bundle_directory(session.session_id, &first)
            .unwrap();
        let mut imported = SqliteSessionStore::open(temp.path().join("imported.sqlite")).unwrap();
        imported.import_session_bundle_directory(&first).unwrap();
        assert!(imported.load_all_events(session.session_id).unwrap().iter().any(|e| matches!(&e.payload,
            EventPayload::TurnContextManifestRecorded { manifest } if manifest.request.as_ref().unwrap()["messages"][0]["parts"][0]["Text"]["text"] == "exact history to summarize")));
        let roundtrip = imported
            .export_session_bundle_directory(session.session_id, temp.path().join("roundtrip.bt"))
            .unwrap();
        assert_eq!(original.bundle_hash, roundtrip.bundle_hash);
    }
}
