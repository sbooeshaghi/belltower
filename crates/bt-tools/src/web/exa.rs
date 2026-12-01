//! Exa transport and normalization for the native web_search tool.
use super::{
    BackendFuture, WebSearchBackend, WebSearchCredential, json_error,
    missing_web_search_auth_error, reqwest_error,
};
use crate::text::truncate_text;
use bt_core::{
    BelltowerError, Result, WebBackendConfig, WebSearchRequest, WebSearchResponse, WebSearchResult,
};
use reqwest::{Client, Url};
use serde_json::{Value, json};

pub(super) struct ExaSearchBackend {
    backend_id: String,
    base_url: Url,
    api_key: String,
}

impl ExaSearchBackend {
    pub(super) fn from_config(
        config: &WebBackendConfig,
        credentials: &[WebSearchCredential],
    ) -> Result<Self> {
        let credential = credentials
            .iter()
            .find(|credential| credential.backend_id.eq_ignore_ascii_case(&config.id))
            .ok_or_else(|| missing_web_search_auth_error(config))?;
        Ok(Self {
            backend_id: config.id.clone(),
            base_url: config.base_url.clone(),
            api_key: credential.api_key.clone(),
        })
    }
}

impl WebSearchBackend for ExaSearchBackend {
    fn name(&self) -> &str {
        &self.backend_id
    }

    fn search<'a>(&'a self, request: WebSearchRequest) -> BackendFuture<'a, WebSearchResponse> {
        Box::pin(async move {
            let max_results = usize::from(request.max_results.unwrap_or(5).clamp(1, 10));
            let mut payload = json!({
                "query": request.query,
                "numResults": max_results,
            });
            if let Some(site) = request.site.as_deref().map(normalize_domain_constraint) {
                payload["includeDomains"] = json!([site]);
            }

            let search_url = self
                .base_url
                .join("search")
                .map_err(|error| BelltowerError::Tool(error.to_string()))?;
            let response = Client::new()
                .post(search_url)
                .header("x-api-key", &self.api_key)
                .json(&payload)
                .send()
                .await
                .map_err(reqwest_error)?;
            let status = response.status();
            let body = response.text().await.map_err(reqwest_error)?;
            if !status.is_success() {
                return Err(BelltowerError::Tool(format!(
                    "exa web_search failed with status {status}: {}",
                    truncate_text(&body, 20, 4_096)
                )));
            }
            let value = serde_json::from_str::<Value>(&body).map_err(json_error)?;
            Ok(normalize_exa_response(
                self.name(),
                payload["query"].as_str().unwrap_or_default(),
                max_results,
                &value,
            ))
        })
    }
}

fn normalize_domain_constraint(site: &str) -> String {
    site.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_matches('/')
        .to_owned()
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
