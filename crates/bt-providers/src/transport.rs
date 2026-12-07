//! The durable evidence boundary shared by native HTTP providers.
use crate::{SseEvent, SseParser};
use async_stream::try_stream;
use bt_core::{
    BelltowerError, CompletionChunk, CompletionDelta, FinishReason, Result, traits::BoxStream,
};
use futures_util::StreamExt;
use serde_json::{Value, json};

pub(crate) enum SseItem {
    Evidence(CompletionChunk),
    Event(SseEvent),
}

pub(crate) fn evidence(raw: Value) -> CompletionChunk {
    CompletionChunk {
        response_model: None,
        reported_cost_usd: None,
        serving_provider: None,
        llm_call_ordinal: None,
        deltas: Vec::new(),
        usage: None,
        raw: Some(raw),
    }
}

pub(crate) fn finished(reason: FinishReason, provider_reason: &str) -> CompletionChunk {
    CompletionChunk {
        response_model: None,
        reported_cost_usd: None,
        serving_provider: None,
        llm_call_ordinal: None,
        deltas: vec![CompletionDelta::Finished {
            reason,
            provider_reason: provider_reason.to_owned(),
        }],
        usage: None,
        raw: None,
    }
}

/// Yielding suspends before network I/O/parsing. The runtime must commit each
/// yielded evidence chunk before asking for the next item. Bytes are exact,
/// including invalid UTF-8, comments, framing and terminal markers. Offsets are
/// relative to this call's response; call ordinal + ordered deltas link the
/// derived view to its original stream. Authentication headers are never recorded.
pub(crate) fn stream_sse(
    request: reqwest::RequestBuilder,
    body: Value,
) -> BoxStream<Result<SseItem>> {
    Box::pin(try_stream! {
        let request = request.json(&body).build().map_err(|error| BelltowerError::Provider(error.to_string()))?;
        let retry = request.try_clone();
        let can_retry = retry.is_some();
        for (index, attempt) in std::iter::once(request).chain(retry).enumerate() {
            yield SseItem::Evidence(evidence(json!({"kind":"http_request", "version":1, "attempt": index + 1,
                "method":attempt.method().as_str(), "url":attempt.url().as_str(), "body":body})));
            let response = crate::shared_http_client().execute(attempt).await.map_err(|error| provider_error(error, "waiting for response headers"))?;
            let status = response.status();
            let retry_header = response.headers().get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()).map(str::to_owned);
            let mut response_evidence = json!({"kind":"http_response", "version":1, "status":status.as_u16(), "attempt":index + 1});
            if let Some(id) = response.headers().get("x-generation-id").and_then(|v| v.to_str().ok())
                .filter(|id| bt_core::billing_receipt::valid_generation_id(id))
            {
                response_evidence["generation_id"] = Value::from(id);
            }
            yield SseItem::Evidence(evidence(response_evidence));
            let mut bytes = response.bytes_stream();
            let mut parser = SseParser::new();
            let mut offset = 0_u64;
            let mut error_preview = Vec::new();
            while let Some(chunk) = bytes.next().await {
                let chunk = chunk.map_err(|error| provider_error(error, "reading the response body"))?;
                yield SseItem::Evidence(evidence(json!({"kind":"http_response_bytes", "version":1, "attempt":index + 1,
                    "offset":offset, "bytes":chunk.as_ref()})));
                offset += chunk.len() as u64;
                if status.is_success() {
                    for event in parser.push(&chunk)? { yield SseItem::Event(event); }
                } else {
                    error_preview.extend_from_slice(&chunk[..chunk.len().min(8192 - error_preview.len())]);
                }
            }
            if status.is_success() { parser.finish()?; break; }
            let details = serde_json::from_slice::<Value>(&error_preview).unwrap_or(Value::Null);
            let metadata = &details["error"]["metadata"];
            let delay = match retry_header.as_deref() {
                Some(value) => value.parse::<u64>().ok(),
                None => metadata["retry_after_seconds"].as_u64(),
            };
            if can_retry && index == 0 && status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && let Some(seconds @ 0..=10) = delay {
                tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
                continue;
            }
            let route = metadata["provider_name"].as_str().filter(|s| s.len() <= 80 && !s.chars().any(char::is_control));
            let route = route.map_or(String::new(), |name| format!(" from {name}"));
            Err(BelltowerError::Provider(format!("streaming completion failed with status {status}{route}; response body retained in raw evidence")))?;
        }
    })
}

fn provider_error(error: reqwest::Error, phase: &'static str) -> BelltowerError {
    if error.is_timeout() {
        BelltowerError::ProviderTimeout(phase)
    } else {
        BelltowerError::Provider(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_short_upstream_429_retries_once_and_keeps_both_responses() {
        use axum::{Router, extract::State, http::StatusCode, routing::post};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        const BUSY: &str =
            r#"{"error":{"metadata":{"provider_name":"fixture","retry_after_seconds":0}}}"#;
        const OK: &str = "data: accepted\n\n";
        async fn reply(State(count): State<Arc<AtomicUsize>>) -> (StatusCode, &'static str) {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                (StatusCode::TOO_MANY_REQUESTS, BUSY)
            } else {
                (StatusCode::OK, OK)
            }
        }
        let count = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/", post(reply))
            .with_state(count.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut stream = stream_sse(reqwest::Client::new().post(url), json!({"model":"fixture"}));
        let mut bodies = [Vec::new(), Vec::new()];
        let mut statuses = Vec::new();
        let mut parsed = Vec::new();
        while let Some(item) = stream.next().await {
            match item.unwrap() {
                SseItem::Event(event) => parsed.push(event.data),
                SseItem::Evidence(chunk) => {
                    let raw = chunk.raw.unwrap();
                    match raw["kind"].as_str().unwrap() {
                        "http_response" => statuses.push(raw["status"].as_u64().unwrap()),
                        "http_response_bytes" => {
                            let attempt = raw["attempt"].as_u64().unwrap() as usize;
                            bodies[attempt - 1].extend(
                                serde_json::from_value::<Vec<u8>>(raw["bytes"].clone()).unwrap(),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        server.abort();
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert_eq!(statuses, [429, 200]);
        assert_eq!(bodies, [BUSY.as_bytes(), OK.as_bytes()]);
        assert_eq!(parsed, ["accepted"]);
    }

    #[tokio::test]
    async fn timeout_waiting_for_provider_headers_is_identifiable_and_retryable() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = reqwest::Client::builder()
            .read_timeout(Duration::from_millis(50))
            .build()
            .unwrap();
        let error = client
            .get(format!("http://{}", server.local_addr().unwrap()))
            .send()
            .await
            .unwrap_err();
        let error = provider_error(error, "waiting for response headers");
        assert_eq!(error.code(), "provider_timeout");
        assert!(error.retryable());
        assert!(error.to_string().contains("response headers"));
    }
}
