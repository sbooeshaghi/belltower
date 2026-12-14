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

// An explicit server delay takes precedence, including one too long for an
// interactive retry. Never guess for quota exhaustion or unknown rate limits.
fn retry_delay(header: Option<&str>, metadata: &Value, attempt: usize) -> Option<u64> {
    let seconds = if let Some(header) = header {
        header.parse::<u64>().ok()?
    } else if let Some(delay) = metadata
        .get("retry_after_seconds")
        .filter(|value| !value.is_null())
    {
        delay.as_u64()?
    } else if metadata["provider_error_code"] == "engine_overloaded" {
        return [2, 4].get(attempt).copied();
    } else {
        return None;
    };
    (attempt == 0 && seconds <= 10).then_some(seconds)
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
        let mut attempt = request;
        let mut index = 0;
        loop {
            let retry = attempt.try_clone();
            yield SseItem::Evidence(evidence(json!({"kind":"http_request", "version":1, "attempt": index + 1,
                "method":attempt.method().as_str(), "url":attempt.url().as_str(), "body":body})));
            let response = crate::shared_http_client().execute(attempt).await.map_err(|error| provider_error(error, "waiting for response headers"))?;
            let status = response.status();
            let retry_header = response.headers().get(reqwest::header::RETRY_AFTER)
                .map(|v| v.to_str().unwrap_or_default().to_owned());
            let mut response_evidence = json!({"kind":"http_response", "version":1, "status":status.as_u16(), "attempt":index + 1});
            if let Some(seconds) = retry_header.as_deref().and_then(|v| v.parse::<u64>().ok()) {
                response_evidence["retry_after_seconds"] = Value::from(seconds);
            }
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
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && let Some(seconds) = retry_delay(retry_header.as_deref(), metadata, index)
                && let Some(next) = retry {
                tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
                index += 1;
                attempt = next;
                continue;
            }
            let route = metadata["provider_name"].as_str().filter(|s| s.len() <= 80 && !s.chars().any(char::is_control));
            let route = route.map_or(String::new(), |name| format!(" from {name}"));
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS && metadata["provider_error_code"] == "engine_overloaded" {
                Err(BelltowerError::Provider(format!("The model{route} is busy (HTTP 429). Try again shortly or choose another model.")))?;
            }
            Err(BelltowerError::Provider(format!("streaming completion failed with status {status}{route}; response body retained in raw evidence")))?;
            break;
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

    #[test]
    fn overload_fallback_respects_explicit_delays_and_quota_errors() {
        let busy = json!({"provider_error_code":"engine_overloaded","retry_after_seconds":null});
        assert_eq!(retry_delay(None, &busy, 0), Some(2));
        assert_eq!(retry_delay(None, &busy, 1), Some(4));
        assert_eq!(retry_delay(None, &busy, 2), None);
        assert_eq!(retry_delay(Some("60"), &busy, 0), None);
        assert_eq!(retry_delay(Some("invalid"), &busy, 0), None);
        assert_eq!(retry_delay(Some("1"), &busy, 0), Some(1));
        assert_eq!(
            retry_delay(None, &json!({"provider_error_code":"quota_exceeded"}), 0),
            None
        );
    }

    #[tokio::test]
    async fn a_short_upstream_429_retries_once_and_keeps_both_responses() {
        check_retry(
            r#"{"error":{"metadata":{"provider_name":"fixture","retry_after_seconds":0}}}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn shared_provider_overload_with_no_delay_recovers_before_streaming() {
        check_retry(r#"{"error":{"metadata":{"provider_name":"DeepInfra","provider_error_code":"engine_overloaded","limit_source":"upstream_provider_shared_pool"}}}"#).await;
    }

    async fn check_retry(busy: &'static str) {
        use axum::{Router, extract::State, http::StatusCode, routing::post};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        const OK: &str = "data: accepted\n\n";
        async fn reply(
            State((count, busy)): State<(Arc<AtomicUsize>, &'static str)>,
        ) -> (StatusCode, &'static str) {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                (StatusCode::TOO_MANY_REQUESTS, busy)
            } else {
                (StatusCode::OK, OK)
            }
        }
        let count = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/", post(reply))
            .with_state((count.clone(), busy));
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
        assert_eq!(bodies, [busy.as_bytes(), OK.as_bytes()]);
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
