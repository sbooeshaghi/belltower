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
        llm_call_ordinal: None,
        deltas: Vec::new(),
        usage: None,
        raw: Some(raw),
    }
}

pub(crate) fn finished(reason: FinishReason, provider_reason: &str) -> CompletionChunk {
    CompletionChunk {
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
        yield SseItem::Evidence(evidence(json!({"kind":"http_request", "version":1,
            "method":request.method().as_str(), "url": request.url().as_str(), "body":body})));
        let response = crate::shared_http_client().execute(request).await.map_err(|error| provider_error(error, "waiting for response headers"))?;
        let status = response.status();
        yield SseItem::Evidence(evidence(json!({"kind":"http_response", "version":1, "status":status.as_u16()})));
        let mut bytes = response.bytes_stream();
        let mut parser = SseParser::new();
        let mut offset = 0_u64;
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(|error| provider_error(error, "reading the response body"))?;
            yield SseItem::Evidence(evidence(json!({"kind":"http_response_bytes", "version":1,
                "offset":offset, "bytes":chunk.as_ref()})));
            offset += chunk.len() as u64;
            if status.is_success() {
                for event in parser.push(&chunk)? { yield SseItem::Event(event); }
            }
        }
        if !status.is_success() {
            Err(BelltowerError::Provider(format!("streaming completion failed with status {status}; response body retained in raw evidence")))?;
        }
        parser.finish()?;
    })
}

fn provider_error(error: reqwest::Error, phase: &'static str) -> BelltowerError {
    if error.is_timeout() {
        BelltowerError::ProviderTimeout(phase)
    } else {
        BelltowerError::Provider(error.to_string())
    }
}

/// Forward every chunk for durable capture. The agent dispatches tools only
/// after the complete stream has been consumed successfully.
pub(crate) fn require_reasoning(
    mut stream: BoxStream<Result<CompletionChunk>>,
    model: String,
) -> BoxStream<Result<CompletionChunk>> {
    Box::pin(try_stream! {
        let mut disclosed = false;
        while let Some(item) = stream.next().await {
            let chunk = item?;
            disclosed |= chunk.deltas.iter().any(|delta| matches!(
                delta, CompletionDelta::AppendReasoning { text: Some(text), redacted: false, .. }
                    if !text.trim().is_empty()
            ));
            yield chunk;
        }
        if !disclosed {
            Err(BelltowerError::MissingReasoning(model))?;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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
