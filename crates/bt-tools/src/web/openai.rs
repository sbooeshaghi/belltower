//! Source discovery using the hosted web search tool in OpenAI Responses.
use super::http::{provider_json_for_model, provider_post};
use super::{BackendFuture, WebSearchBackend, WebSearchCredential, domain_constraint, web_api_key};
use bt_core::{
    BelltowerError, Result, WebBackendConfig, WebSearchRequest, WebSearchResponse, WebSearchResult,
};
use reqwest::Url;
use serde_json::{Value, json};

pub(super) struct OpenAiSearchBackend {
    config: WebBackendConfig,
    api_key: String,
}

impl OpenAiSearchBackend {
    pub(super) fn from_config(
        config: &WebBackendConfig,
        credentials: &[WebSearchCredential],
    ) -> Result<Self> {
        Ok(Self {
            config: config.clone(),
            api_key: web_api_key(config, credentials)?.to_owned(),
        })
    }
}

impl WebSearchBackend for OpenAiSearchBackend {
    fn name(&self) -> &str {
        &self.config.id
    }

    fn search(
        &self,
        request: WebSearchRequest,
        _session: Option<bt_core::SessionId>,
    ) -> BackendFuture<'_, WebSearchResponse> {
        Box::pin(async move {
            let mut tool = json!({"type": "web_search"});
            if let Some(site) = &request.site {
                tool["filters"] = json!({"allowed_domains": [domain_constraint(site)?]});
            }
            let limit = usize::from(request.max_results.unwrap_or(5).clamp(1, 10));
            let model = self.config.model.as_deref().unwrap_or("gpt-5.4-mini");
            let payload = json!({
                "model": model,
                "tools": [tool],
                "tool_choice": "required",
                "include": ["web_search_call.action.sources"],
                "store": false,
                "instructions": format!("Search the public web. Cite up to {limit} relevant primary sources in order of relevance."),
                "input": request.query,
            });
            let value = provider_json_for_model(
                provider_post(&self.config.base_url, "responses")?
                    .bearer_auth(&self.api_key)
                    .json(&payload),
                Some(model),
            )
            .await?;
            search_results(self.name(), &request.query, limit, &value)
        })
    }
}

fn search_results(
    backend: &str,
    query: &str,
    limit: usize,
    response: &Value,
) -> Result<WebSearchResponse> {
    if response["status"] != "completed" {
        return Err(BelltowerError::Tool(format!(
            "OpenAI web search response was {}",
            response["status"].as_str().unwrap_or("missing its status")
        )));
    }
    let output = response["output"]
        .as_array()
        .ok_or_else(|| BelltowerError::Tool("OpenAI response has no output".into()))?;
    let searches: Vec<_> = output
        .iter()
        .filter(|item| {
            item["type"] == "web_search_call"
                && item["status"] == "completed"
                && item["action"]["type"] == "search"
        })
        .collect();
    if searches.is_empty() {
        return Err(BelltowerError::Tool(
            "OpenAI returned no completed web search".into(),
        ));
    }
    let mut results = Vec::new();
    let mut add_source = |source: &Value| {
        let Some(raw) = source["url"].as_str() else {
            return;
        };
        let Ok(url) = Url::parse(raw) else { return };
        if !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || results.len() >= limit
            || results.iter().any(|r: &WebSearchResult| r.url == raw)
        {
            return;
        }
        results.push(WebSearchResult {
            url: raw.to_owned(),
            title: source["title"].as_str().map(str::to_owned),
            source: "openai".to_owned(),
            snippet: None,
            published_at: None,
            score: None,
        });
    };
    // Citations carry titles. Consulted sources can include additional URLs.
    for message in output.iter().filter(|item| item["type"] == "message") {
        for part in message["content"].as_array().into_iter().flatten() {
            for citation in part["annotations"].as_array().into_iter().flatten() {
                if citation["type"] == "url_citation" {
                    add_source(citation);
                }
            }
        }
    }
    for search in searches {
        for source in search["action"]["sources"].as_array().into_iter().flatten() {
            if source["type"] == "url" {
                add_source(source);
            }
        }
    }
    Ok(WebSearchResponse {
        backend: backend.to_owned(),
        query: query.to_owned(),
        result_count: results.len(),
        results,
    })
}
