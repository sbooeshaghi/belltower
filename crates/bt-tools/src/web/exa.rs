//! Exa search and extraction of text from a known public URL.
use super::http::{extraction_url, provider_json, provider_post};
use super::{
    BackendFuture, FetchOptions, FetchResult, WebFetchBackend, WebSearchBackend,
    WebSearchCredential, domain_constraint, stable_content_digest, web_api_key,
};
use bt_core::{
    BelltowerError, Result, WebBackendConfig, WebFetchFormat, WebFetchResponse, WebSearchRequest,
    WebSearchResponse, WebSearchResult,
};
use reqwest::Url;
use serde_json::{Value, json};

pub(super) struct ExaBackend {
    backend_id: String,
    base_url: Url,
    api_key: String,
}

impl ExaBackend {
    pub(super) fn from_config(
        config: &WebBackendConfig,
        credentials: &[WebSearchCredential],
    ) -> Result<Self> {
        Ok(Self {
            backend_id: config.id.clone(),
            base_url: config.base_url.clone(),
            api_key: web_api_key(config, credentials)?.to_owned(),
        })
    }
}

impl WebSearchBackend for ExaBackend {
    fn name(&self) -> &str {
        &self.backend_id
    }

    fn search(
        &self,
        request: WebSearchRequest,
        _session: Option<bt_core::SessionId>,
    ) -> BackendFuture<'_, WebSearchResponse> {
        Box::pin(async move {
            let max_results = usize::from(request.max_results.unwrap_or(5).clamp(1, 10));
            let mut payload = json!({
                "query": request.query,
                "numResults": max_results,
            });
            if let Some(site) = request.site.as_deref() {
                payload["includeDomains"] = json!([domain_constraint(site)?]);
            }

            let value = provider_json(
                provider_post(&self.base_url, "search")?
                    .header("x-api-key", &self.api_key)
                    .json(&payload),
            )
            .await?;
            if !value["results"].is_array() {
                return Err(BelltowerError::Tool(
                    "Exa search returned no results array".into(),
                ));
            }
            Ok(normalize_exa_response(
                &self.backend_id,
                &request.query,
                max_results,
                &value,
            ))
        })
    }
}

impl WebFetchBackend for ExaBackend {
    fn name(&self) -> &str {
        &self.backend_id
    }

    fn fetch<'a>(
        &'a self,
        url: &'a str,
        options: FetchOptions,
        _session: Option<bt_core::SessionId>,
    ) -> BackendFuture<'a, FetchResult> {
        Box::pin(async move {
            let FetchOptions {
                format,
                max_bytes,
                line,
            } = options;
            if line.is_some() {
                return Err(BelltowerError::Tool(
                    "Exa Contents does not supply numbered passages".into(),
                ));
            }
            if format == WebFetchFormat::Raw {
                return Err(BelltowerError::Tool(
                    "Exa Contents supplies extracted text; raw fetch requires direct_http".into(),
                ));
            }
            let url = extraction_url(url).await?;
            // One extra character lets us detect clipping at our byte limit.
            let payload =
                json!({ "urls": [url.as_str()], "text": { "maxCharacters": max_bytes + 1 } });
            let value = provider_json(
                provider_post(&self.base_url, "contents")?
                    .header("x-api-key", &self.api_key)
                    .json(&payload),
            )
            .await?;
            if let Some(status) = value["statuses"]
                .as_array()
                .and_then(|statuses| statuses.first())
                && status["status"] != "success"
            {
                return Err(BelltowerError::Tool(format!(
                    "Exa could not retrieve {url} ({})",
                    status["error"]["tag"]
                        .as_str()
                        .unwrap_or("retrieval failed")
                )));
            }
            let page = &value["results"][0];
            let text = page["text"]
                .as_str()
                .ok_or_else(|| BelltowerError::Tool("Exa Contents returned no page text".into()))?;
            let kept = &text[..text.floor_char_boundary(max_bytes.min(text.len()))];
            // Contents supplies Markdown. The receipt hashes that provider excerpt,
            // before rendering the representation requested by the caller.
            Ok(FetchResult::from_markdown(
                WebFetchResponse {
                    backend: self.backend_id.clone(),
                    requested_url: url.into(),
                    final_url: None,
                    status: None,
                    source_url: string_field(page, &["url"]),
                    content_type: None,
                    title: string_field(page, &["title"]),
                    format,
                    bytes: kept.len() as u64,
                    truncated: kept.len() < text.len(),
                    content_digest: stable_content_digest(kept.as_bytes()),
                    verified_https: Vec::new(),
                    body: String::new(),
                    lines: None,
                },
                kept,
                max_bytes,
            ))
        })
    }
}

fn normalize_exa_response(
    backend: &str,
    query: &str,
    max_results: usize,
    payload: &Value,
) -> WebSearchResponse {
    let results = payload
        .get("results")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(max_results)
                .filter_map(normalize_exa_result)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    WebSearchResponse {
        backend: backend.to_owned(),
        query: query.to_owned(),
        result_count: results.len(),
        results,
    }
}

fn normalize_exa_result(value: &Value) -> Option<WebSearchResult> {
    let url = string_field(value, &["url"])?;
    Some(WebSearchResult {
        title: string_field(value, &["title"]),
        url,
        snippet: string_field(value, &["text", "summary", "snippet"]),
        source: "exa".to_owned(),
        published_at: string_field(value, &["publishedDate", "published_at"]),
        score: value.get("score").and_then(Value::as_f64),
    })
}

fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exa_results_normalize_to_public_web_shape() {
        let payload = json!({
            "results": [
                {
                    "title": "Example",
                    "url": "https://example.com",
                    "text": "Example snippet",
                    "publishedDate": "2026-01-01",
                    "score": 0.42
                }
            ]
        });
        let response = normalize_exa_response("exa", "example query", 5, &payload);
        assert_eq!(response.backend, "exa");
        assert_eq!(response.query, "example query");
        assert_eq!(response.result_count, 1);
        assert_eq!(response.results[0].source, "exa");
        assert_eq!(response.results[0].url, "https://example.com");
        assert_eq!(
            response.results[0].snippet.as_deref(),
            Some("Example snippet")
        );
    }
}
