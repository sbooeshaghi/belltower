//! The durable evidence boundary shared by native HTTP providers.
use crate::{
    SseEvent, SseParser,
    recovery::{MAX_RETRIES, MAX_WAIT, Route, classify},
};
use async_stream::try_stream;
use bt_core::{
    BelltowerError, CompletionChunk, CompletionDelta, FinishReason, Result, traits::BoxStream,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, sleep_until, timeout_at};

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
    route: Arc<Route>,
    request: reqwest::RequestBuilder,
    body: Value,
) -> BoxStream<Result<SseItem>> {
    Box::pin(try_stream! {
        let request = request.json(&body).build().map_err(|error| BelltowerError::Provider(error.to_string()))?;
        let mut attempt = request;
        let mut index = 0;
        let mut remaining = MAX_WAIT;
        loop {
            let mut probe = None;
            if let Some(mut wait) = route.wait() {
                let started = Instant::now();
                let limit = started + remaining;
                loop {
                    let (reason, deadline) = wait;
                    let gate = route.gate(reason);
                    if deadline > limit || Instant::now() >= limit {
                        Err(gate.stopped(reason))?;
                    }
                    let delay = deadline.saturating_duration_since(Instant::now());
                    let retry_at = (time::OffsetDateTime::now_utc() + delay).unix_timestamp_nanos() / 1_000_000;
                    yield SseItem::Evidence(evidence(json!({"kind":"http_retry","version":1,
                        "reason":reason.code(),"attempt":index + 1,"retry_at_ms":retry_at as i64})));
                    if probe.is_none() {
                        probe = Some(timeout_at(limit, gate.probe.lock()).await.map_err(|_| gate.stopped(reason))?);
                    }
                    // Never hold two probes. A concurrent refusal can change
                    // both the deadline and the scope of the next probe.
                    let wake = match route.wait() {
                        Some(next) if next.0 != reason || next.1 > deadline => {
                            if next.0 != reason { drop(probe.take()); }
                            wait = next;
                            continue;
                        }
                        Some((_, at)) => at,
                        None => Instant::now() + Duration::from_millis(200),
                    };
                    if wake > limit { Err(gate.stopped(reason))?; }
                    sleep_until(wake).await;
                    if let Some(next) = route.wait() {
                        if next.0 != reason || next.1 > Instant::now() {
                            if next.0 != reason { drop(probe.take()); }
                            wait = next;
                            continue;
                        }
                    } else {
                        drop(probe.take());
                    }
                    break;
                }
                remaining = remaining.saturating_sub(started.elapsed());
            }
            let retry = attempt.try_clone();
            yield SseItem::Evidence(evidence(json!({"kind":"http_request", "version":1, "attempt": index + 1,
                "method":attempt.method().as_str(), "url":attempt.url().as_str(), "body":body})));
            let dispatched = Instant::now();
            let response = crate::shared_http_client().execute(attempt).await.map_err(|error| provider_error(error, "waiting for response headers"))?;
            let status = response.status();
            if status.is_success() {
                route.accepted(dispatched);
                drop(probe.take());
            }
            let retry_header = response.headers().get(reqwest::header::RETRY_AFTER)
                .map(|v| v.to_str().unwrap_or_default().to_owned());
            let retry_allowed = !response.headers().get("x-should-retry")
                .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"false"));
            let mut response_evidence = json!({"kind":"http_response", "version":1, "status":status.as_u16(), "attempt":index + 1});
            if !retry_allowed { response_evidence["retry_allowed"] = Value::Bool(false); }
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
                let chunk = chunk.map_err(|error| {
                    // A truncated explanation cannot undo an explicit refusal.
                    if status == reqwest::StatusCode::UNAUTHORIZED {
                        crate::recovery::authentication_error(&Value::Null)
                    } else {
                        provider_error(error, "reading the response body")
                    }
                })?;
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
            if let Some((reason, delay)) = classify(route.openrouter, status, retry_header.as_deref(), &details, index, retry_allowed)? {
                let gate = route.gate(reason);
                gate.postpone(delay);
                if index >= MAX_RETRIES || delay > remaining {
                    Err(gate.stopped(reason))?;
                }
                if let Some(next) = retry {
                    index += 1;
                    attempt = next;
                    continue;
                }
            }
            let route = metadata["provider_name"].as_str().filter(|s| s.len() <= 80 && !s.chars().any(char::is_control));
            let route = route.map_or(String::new(), |name| format!(" from {name}"));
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
    #[tokio::test]
    async fn a_short_upstream_429_retries_once_and_keeps_both_responses() {
        check_retry(
            r#"{"error":{"metadata":{"provider_name":"fixture","retry_after_seconds":0}}}"#.into(),
            None,
        )
        .await;
    }

    #[tokio::test]
    async fn capacity_refusals_honor_the_requested_wait_before_a_single_stream() {
        for (status, code, seconds) in [(429, "model_at_capacity", 2), (503, "503", 5)] {
            let body = json!({"error":{"code":status,"message":"Provider returned error",
                "metadata":{"provider_error_code":code,"retry_after_seconds":seconds}}});
            check_recovery(body.to_string(), Some(seconds), status).await;
        }
    }

    #[tokio::test]
    async fn shared_provider_overload_with_no_delay_recovers_before_streaming() {
        check_retry(r#"{"error":{"metadata":{"provider_name":"DeepInfra","provider_error_code":"engine_overloaded","limit_source":"upstream_provider_shared_pool"}}}"#.into(), None).await;
    }

    #[tokio::test]
    async fn atlas_shared_pool_refusals_preserve_the_original_body_and_wait() {
        for seconds in [32, 19, 15, 6, 60, 53, 54, 53, 46, 46, 39, 33] {
            let error = json!({"error":{"code":429,"metadata":{
                "provider_name":"Fireworks","provider_error_code":"RATE_LIMIT_EXCEEDED",
                "limit_source":"upstream_provider_shared_pool","is_byok":false,
                "retry_after_seconds":seconds}}});
            check_retry(error.to_string(), Some(seconds)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_probe_frees_the_queue_and_rejections_extend_the_deadline() {
        use futures_util::FutureExt;
        let route = Arc::<Route>::default();
        let start = Instant::now();
        route.rate.postpone(Duration::from_secs(32));
        let call = |route| {
            stream_sse(
                route,
                reqwest::Client::new().post("http://127.0.0.1:1"),
                json!({}),
            )
        };
        let mut parent = call(route.clone());
        let mut child = call(route.clone());
        let mut other = call(Arc::default());
        let kind = |item: Option<Result<SseItem>>| match item.unwrap().unwrap() {
            SseItem::Evidence(chunk) => chunk.raw.unwrap()["kind"].clone(),
            _ => panic!("unexpected content"),
        };
        assert_eq!(kind(parent.next().await), "http_retry");
        assert!(parent.next().now_or_never().is_none());
        assert_eq!(kind(child.next().await), "http_retry");
        assert!(child.next().now_or_never().is_none());
        assert_eq!(kind(other.next().await), "http_request");
        route.rate.postpone(Duration::from_secs(6));
        tokio::time::advance(Duration::from_secs(32)).await;
        assert_eq!(kind(parent.next().await), "http_request");
        assert!(child.next().now_or_never().is_none());
        route.rate.postpone(Duration::from_secs(60));
        route.accepted(start);
        drop(parent);
        assert_eq!(kind(child.next().await), "http_retry");
        assert_eq!(kind(child.next().await), "http_request");
        assert!(start.elapsed() >= Duration::from_secs(92));
        drop(child);
        route.rate.postpone(Duration::from_secs(181));
        let mut long = call(route);
        assert!(matches!(
            long.next().await,
            Some(Err(BelltowerError::ProviderLimit(
                bt_core::ProviderLimit::Busy,
                _
            )))
        ));
    }

    #[tokio::test]
    async fn a_truncated_401_still_stops_for_authentication() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
            socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 128\r\nRetry-After: 0\r\n\r\nPRIVATE").await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let mut stream = stream_sse(
            Arc::default(),
            reqwest::Client::new().post(url),
            json!({"model":"fixture"}),
        );
        let error = loop {
            if let Err(error) = stream.next().await.unwrap() {
                break error;
            }
        };
        server.await.unwrap();
        assert_eq!(error.code(), "provider_authentication");
        assert!(!error.retryable());
        assert!(!error.to_string().contains("expired"));
        assert!(!error.to_string().contains("PRIVATE"));
    }

    #[tokio::test]
    async fn persistent_refusal_ends_after_four_requests_without_changing_the_call() {
        use axum::{Router, http::StatusCode, routing::post};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "0")],
                    r#"{"error":{"type":"rate_limit_error"}}"#,
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut stream = stream_sse(
            Arc::default(),
            reqwest::Client::new().post(url),
            json!({"model":"fixture"}),
        );
        let mut tries = vec![];
        loop {
            match stream.next().await.unwrap() {
                Ok(SseItem::Evidence(chunk)) => {
                    let raw = chunk.raw.unwrap();
                    if raw["kind"] == "http_response" {
                        tries.push(raw["attempt"].as_u64().unwrap());
                    }
                }
                Err(err) => {
                    assert_eq!(err.code(), "provider_busy");
                    break;
                }
                _ => panic!("unexpected provider content"),
            }
        }
        assert_eq!(tries, [1, 2, 3, 4]);
        server.abort();
    }

    #[tokio::test]
    async fn atlas_in_flight_refusal_waits_for_settlement_before_sending_again() {
        let error = json!({"error":{"code":402,"metadata":{
            "reason":"in_flight_budget_exhausted",
            "limit_source":"openrouter_in_flight_budget"}}});
        check_recovery(error.to_string(), Some(120), 402).await;
    }

    async fn check_retry(busy: String, seconds: Option<u64>) {
        check_recovery(busy, seconds, 429).await;
    }

    async fn check_recovery(busy: String, seconds: Option<u64>, status: u16) {
        use axum::{Router, extract::State, http::StatusCode, routing::post};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        const OK: &str = "data: accepted\n\n";
        async fn reply(
            State((count, busy, seconds, status)): State<(
                Arc<AtomicUsize>,
                String,
                Option<u64>,
                u16,
            )>,
        ) -> (StatusCode, axum::http::HeaderMap, String) {
            let mut headers = axum::http::HeaderMap::new();
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Some(seconds) = seconds {
                    headers.insert("retry-after", seconds.into());
                }
                (StatusCode::from_u16(status).unwrap(), headers, busy)
            } else {
                (StatusCode::OK, headers, OK.to_owned())
            }
        }
        let count = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route("/", post(reply)).with_state((
            count.clone(),
            busy.clone(),
            seconds,
            status,
        ));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut stream = stream_sse(
            Arc::new(Route {
                openrouter: true,
                ..Default::default()
            }),
            reqwest::Client::new().post(url),
            json!({"model":"fixture"}),
        );
        let mut bodies = [Vec::new(), Vec::new()];
        let mut statuses = Vec::new();
        let mut parsed = Vec::new();
        let mut waits = 0;
        while let Some(item) = stream.next().await {
            match item.unwrap() {
                SseItem::Event(event) => parsed.push(event.data),
                SseItem::Evidence(chunk) => {
                    let raw = chunk.raw.unwrap();
                    match raw["kind"].as_str().unwrap() {
                        "http_request" => assert_eq!(raw["body"]["model"], "fixture"),
                        "http_retry" => {
                            waits += 1;
                            assert_eq!(
                                raw["reason"],
                                if status == 402 {
                                    "provider_credit_wait"
                                } else {
                                    "provider_busy"
                                }
                            );
                            assert_eq!(raw["attempt"], 2);
                            if let Some(seconds) = seconds {
                                let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos()
                                    / 1_000_000;
                                assert!(
                                    i128::from(raw["retry_at_ms"].as_i64().unwrap()) - now
                                        >= i128::from(seconds) * 1000 - 1000
                                );
                                tokio::time::pause();
                                tokio::time::advance(Duration::from_secs(seconds)).await;
                                tokio::time::resume();
                            }
                        }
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
        assert_eq!(waits, 1);
        assert_eq!(statuses, [u64::from(status), 200]);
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
