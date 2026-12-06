use super::{OpenAiCompatibleProvider, reqwest_error};
use bt_core::{
    BelltowerError, CompletionChunk, ConnectionDescriptor, Result, RuntimeCredential,
    billing_receipt::{OpenRouterReceiptReader, openrouter_lookup_cost, valid_generation_id},
    traits::BoxStream,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::time::Duration;

/// Recover the original platform charge without generating another completion.
/// An absent generation may still be indexing. The caller can retry later.
pub async fn openrouter_generation_receipt(
    connection: &ConnectionDescriptor,
    credential: Option<RuntimeCredential>,
    original_request_url: &str,
    generation_id: &str,
) -> Result<Option<Value>> {
    if connection.provider_profile() != "openrouter" {
        return Err(BelltowerError::Unsupported(
            "generation receipts require an OpenRouter connection".into(),
        ));
    }
    let provider = OpenAiCompatibleProvider::new(
        "openrouter",
        connection.base_url.clone(),
        crate::openai_auth_token(credential)?,
    )?;
    provider
        .generation_receipt(original_request_url, generation_id)
        .await
}

impl OpenAiCompatibleProvider {
    async fn generation_receipt(
        &self,
        original_request_url: &str,
        generation_id: &str,
    ) -> Result<Option<Value>> {
        if !valid_generation_id(generation_id)
            || self.chat_completions_url()?.as_str() != original_request_url
        {
            return Err(BelltowerError::InvalidState(
                "generation lookup does not match the recorded OpenRouter request".into(),
            ));
        }
        let mut url = self.endpoint("generation")?;
        url.query_pairs_mut().append_pair("id", generation_id);
        let response = self
            .authorized(self.http.get(url.clone()))
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(reqwest_error)?;
        if response.url() != &url {
            return Err(BelltowerError::Provider(
                "OpenRouter generation lookup redirected to another endpoint".into(),
            ));
        }
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response.error_for_status().map_err(reqwest_error)?;
        // Match the SSE frame bound and retain the exact UTF-8 body, including
        // decimal spelling, for independent verification after export.
        let mut body_bytes = Vec::new();
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(reqwest_error)?;
            if chunk.len() > 16 * 1024 * 1024 - body_bytes.len() {
                return Err(BelltowerError::Provider(
                    "OpenRouter generation receipt exceeds 16 MiB".into(),
                ));
            }
            body_bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(body_bytes).map_err(|_| {
            BelltowerError::Provider("OpenRouter generation receipt contains invalid UTF-8".into())
        })?;
        let cost = openrouter_lookup_cost(&body, generation_id).ok_or_else(|| {
            BelltowerError::Provider(
                "OpenRouter generation lookup omitted a matching ID and valid account charge"
                    .into(),
            )
        })?;
        Ok(Some(json!({
            "kind": "openrouter_generation_receipt", "version": 1,
            "request_url": original_request_url, "generation_id": generation_id,
            "total_cost": cost, "body": body,
        })))
    }

    /// Raw request/response records have identical identities and framing in
    /// replay and live operation. A lookup failure must preserve the generation's
    /// original result so the durable reconciler can retry independently.
    pub(super) fn recover_stream_receipt(
        &self,
        mut stream: BoxStream<Result<CompletionChunk>>,
    ) -> BoxStream<Result<CompletionChunk>> {
        let provider = self.clone();
        Box::pin(async_stream::try_stream! {
            let mut billing = OpenRouterReceiptReader::default();
            let mut error = None;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(chunk) => {
                        if let Some(raw) = &chunk.raw { billing.observe(raw); }
                        yield chunk;
                    }
                    Err(cause) => { error = Some(cause); break; }
                }
            }
            drop(stream);
            let single_attempt = billing.attempts().count() == 1;
            for (number, attempt) in billing.attempts().filter(|(_, a)| a.receipt().is_none()) {
                if let (Some(url), Some(id)) = (attempt.request_url(), attempt.generation_id())
                    && let Ok(Some(mut receipt)) = provider.generation_receipt(url, id).await
                {
                    receipt["attempt"] = Value::from(number);
                    let amount = receipt["total_cost"].as_str().and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite());
                    let mut chunk = crate::transport::evidence(receipt);
                    // The legacy completion field holds one call-wide amount.
                    // Multiple attempts remain independently scoped in the raw evidence.
                    if single_attempt { chunk.reported_cost_usd = amount; }
                    yield chunk;
                }
            }
            if let Some(cause) = error { Err(cause)?; }
        })
    }
}
