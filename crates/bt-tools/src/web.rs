mod direct_http;
mod exa;
mod fetch_result;
mod html;
mod http;
mod openai;
mod openai_alpha;

use crate::text::MAX_TOOL_RESULT_BYTES;
use bt_core::{
    ApprovalRequirement, BelltowerConfig, BelltowerError, Result, SessionId, ToolCallId,
    ToolContext, ToolDisplayGroup, ToolExecutionMode, ToolExecutor, ToolFuture,
    ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope, ToolRiskClass, ToolSpec,
    WebBackendConfig, WebBackendKind, WebFetchBackendConfig, WebFetchFormat, WebRetrievalConfig,
    WebSearchRequest, WebSearchResponse,
};
use direct_http::DirectHttpFetchBackend;
pub use direct_http::{DownloadedFile, download_https};
use exa::ExaBackend;
use fetch_result::FetchResult;
pub use http::is_blocked_ip;
use openai::OpenAiSearchBackend;
use openai_alpha::OpenAiAlphaBackend;
use reqwest::Url;
use serde_json::{Value, json};
use std::env;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

trait WebSearchBackend: Send + Sync {
    fn name(&self) -> &str;
    fn search(
        &self,
        request: WebSearchRequest,
        session: Option<SessionId>,
    ) -> BackendFuture<'_, WebSearchResponse>;
}

struct FetchOptions {
    format: WebFetchFormat,
    max_bytes: usize,
    line: Option<u32>,
}

trait WebFetchBackend: Send + Sync {
    fn name(&self) -> &str;
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        options: FetchOptions,
        session: Option<SessionId>,
    ) -> BackendFuture<'a, FetchResult>;
}

#[derive(Clone)]
pub struct WebSearchTool {
    config: WebRetrievalConfig,
    credentials: Arc<dyn WebCredentials>,
}

/// Resolved in-memory credential data for a configured web backend.
///
/// Credential resolution belongs to the server/launcher/auth seam. The tool
/// crate receives only this execution-time snapshot so `bt-agent` can depend on
/// built-in tools without inheriting auth-store behavior.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WebSearchCredential {
    pub backend_id: String,
    pub api_key: String,
}

/// Resolve only at dispatch. A long-lived registry must not pin a host secret.
pub trait WebCredentials: Send + Sync {
    fn resolve<'a>(
        &'a self,
        config: &'a WebRetrievalConfig,
        backend: Option<&'a str>,
    ) -> bt_core::traits::BoxFuture<'a, Result<Vec<WebSearchCredential>>>;
}

impl WebCredentials for Vec<WebSearchCredential> {
    fn resolve<'a>(
        &'a self,
        _: &'a WebRetrievalConfig,
        _: Option<&'a str>,
    ) -> bt_core::traits::BoxFuture<'a, Result<Vec<WebSearchCredential>>> {
        Box::pin(async { Ok(self.clone()) })
    }
}

impl WebSearchTool {
    #[must_use]
    pub fn new(config: WebRetrievalConfig) -> Self {
        Self::new_with_credentials(config, Vec::new())
    }

    #[must_use]
    pub fn new_with_credentials(
        config: WebRetrievalConfig,
        credentials: impl WebCredentials + 'static,
    ) -> Self {
        Self {
            config,
            credentials: Arc::new(credentials),
        }
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new(
            BelltowerConfig::from_embedded()
                .expect("embedded Belltower config should be valid")
                .web,
        )
    }
}

impl ToolExecutor for WebSearchTool {
    fn spec(&self) -> ToolSpec {
        let enabled: Vec<_> = self
            .config
            .backends
            .iter()
            .filter(|backend| backend.enabled)
            .map(|backend| backend.id.as_str())
            .collect();
        let mut backend_help = String::from("Optional configured search backend ID.");
        if !enabled.is_empty() {
            backend_help.push_str(&format!(" Enabled: {}.", enabled.join(", ")));
        }
        ToolSpec {
            name: "web_search".to_owned(),
            description: "Search the public web and return ranked, source-attributed results."
                .to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Natural-language or keyword search query."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 10,
                        "description": "Maximum number of results to return. Defaults to 5."
                    },
                    "site": {
                        "type": "string",
                        "description": "Optional domain constraint such as example.org."
                    },
                    "backend": { "type": "string", "description": backend_help },
                }
            }),
            metadata: web_metadata(vec![
                "web".to_owned(),
                "search".to_owned(),
                "external".to_owned(),
            ]),
        }
    }

    fn approval_requirement(&self, arguments: &Value) -> ApprovalRequirement {
        let description = arguments
            .get("query")
            .and_then(Value::as_str)
            .map(|query| format!("Search the public web for `{query}`"))
            .unwrap_or_else(|| "Search the public web".to_owned());
        ApprovalRequirement::Conditional { description }
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = context.call_id;
            let query = required_string(&arguments, "query")?;
            let max_results = arguments
                .get("max_results")
                .and_then(Value::as_u64)
                .map(|value| value.clamp(1, 10) as u8);
            let site = arguments
                .get("site")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned);
            let backend = arguments
                .get("backend")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned);

            let request = WebSearchRequest {
                query,
                max_results,
                site,
                backend: backend.clone(),
            };
            let selected = requested_backend(backend.as_deref(), &self.config);
            let keys = self
                .credentials
                .resolve(&self.config, selected.as_deref())
                .await?;
            let backend = select_search_backend(selected.as_deref(), &self.config, &keys)?;
            let response = match backend.search(request, context.session_id).await {
                Ok(response) => response,
                Err(error) => {
                    return Ok(web_tool_error("web_search", call_id, backend.name(), error));
                }
            };
            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "web_search".to_owned(),
                is_error: false,
                output: serde_json::to_value(response).map_err(json_error)?,
                duration_ms: None,
            })
        })
    }
}

pub struct WebFetchTool {
    config: WebRetrievalConfig,
    credentials: Arc<dyn WebCredentials>,
}

impl WebFetchTool {
    #[must_use]
    pub fn new_with_credentials(
        config: WebRetrievalConfig,
        credentials: impl WebCredentials + 'static,
    ) -> Self {
        Self {
            config,
            credentials: Arc::new(credentials),
        }
    }
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new_with_credentials(
            BelltowerConfig::from_embedded()
                .expect("valid embedded config")
                .web,
            Vec::new(),
        )
    }
}

impl ToolExecutor for WebFetchTool {
    fn spec(&self) -> ToolSpec {
        let mut spec = ToolSpec {
            name: "web_fetch".to_owned(),
            description: "Fetch a public URL and return structured status, provenance, and text."
                .to_owned(),
            parameters_schema: json!({
                "type": "object",
                "required": ["url"],
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "HTTP or HTTPS URL to fetch."
                    },
                    "format": {
                        "type": "string",
                        "enum": ["text", "markdown", "raw"],
                        "description": "Use markdown for headings, links, tables and formulas, text (default) for plain text, or raw for a source excerpt. Source files keep their original formatting."
                    },
                    "max_bytes": {
                        "type": "integer",
                        "minimum": 1024,
                        "maximum": MAX_TOOL_RESULT_BYTES,
                        "description": "Maximum excerpt bytes returned to the model. Readable HTML is extracted before this limit."
                    },
                }
            }),
            metadata: web_metadata(vec![
                "http".to_owned(),
                "web".to_owned(),
                "url".to_owned(),
                "fetch".to_owned(),
            ]),
        };
        if matches!(
            self.config.selected_fetch_backend(),
            Ok(WebFetchBackendConfig::OpenAiAlpha(_))
        ) {
            let properties = &mut spec.parameters_schema["properties"];
            properties["line"] = json!({
                "type": "integer", "minimum": 0, "maximum": u32::MAX,
                "description": "Zero-based line in this URL's text. Omit to start at the beginning. To continue reading, request one past the returned lines.end. Cite the line where the quoted words appear."
            });
            properties["format"]["enum"] = json!(["text"]);
            properties["format"]["description"] = json!("Numbered text from this URL.");
        }
        spec
    }

    fn approval_requirement(&self, arguments: &Value) -> ApprovalRequirement {
        let description = arguments
            .get("url")
            .and_then(Value::as_str)
            .map(|url| format!("Fetch public URL `{url}`"))
            .unwrap_or_else(|| "Fetch a public URL".to_owned());
        ApprovalRequirement::Conditional { description }
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        Box::pin(async move {
            let call_id = context.call_id;
            let url = required_string(&arguments, "url")?;
            if !arguments["save_to"].is_null() {
                return Err(BelltowerError::Tool(
                    "Saving requires an attached workspace.".into(),
                ));
            }
            let format = parse_fetch_format(arguments.get("format"))?;
            let max_bytes = arguments
                .get("max_bytes")
                .and_then(Value::as_u64)
                .map(|value| (value as usize).clamp(1024, MAX_TOOL_RESULT_BYTES))
                .unwrap_or(MAX_TOOL_RESULT_BYTES);
            let backend: Box<dyn WebFetchBackend> = match self.config.selected_fetch_backend()? {
                WebFetchBackendConfig::DirectHttp => Box::new(DirectHttpFetchBackend::new()),
                WebFetchBackendConfig::Exa(config) => {
                    let keys = self
                        .credentials
                        .resolve(&self.config, Some(&config.id))
                        .await?;
                    Box::new(ExaBackend::from_config(config, &keys)?)
                }
                WebFetchBackendConfig::OpenAiAlpha(config) => {
                    let keys = self
                        .credentials
                        .resolve(&self.config, Some(&config.id))
                        .await?;
                    Box::new(OpenAiAlphaBackend::from_config(config, &keys)?)
                }
            };
            let line = match &arguments["line"] {
                Value::Null => None,
                value => match value.as_u64().and_then(|n| u32::try_from(n).ok()) {
                    Some(n) => Some(n),
                    None => {
                        return Ok(web_tool_error(
                            "web_fetch",
                            call_id,
                            backend.name(),
                            BelltowerError::Tool(
                                "line must be a non-negative 32-bit integer".into(),
                            ),
                        ));
                    }
                },
            };
            let options = FetchOptions {
                format,
                max_bytes,
                line,
            };
            let response = match backend.fetch(&url, options, context.session_id).await {
                Ok(response) => response,
                Err(error) => {
                    return Ok(web_tool_error("web_fetch", call_id, backend.name(), error));
                }
            };
            response.into_tool_result(call_id)
        })
    }
}

fn web_metadata(catalogue_tags: Vec<String>) -> ToolMetadata {
    ToolMetadata {
        risk_class: ToolRiskClass::Moderate,
        is_read_only: true,
        is_concurrency_safe: true,
        interrupt_behavior: ToolInterruptBehavior::Immediate,
        execution_mode: ToolExecutionMode::Immediate,
        should_defer: false,
        catalogue_tags,
        display_group: ToolDisplayGroup::Web,
    }
}

fn required_string(arguments: &Value, key: &str) -> Result<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| BelltowerError::Tool(format!("missing string argument `{key}`")))
}

fn parse_fetch_format(value: Option<&Value>) -> Result<WebFetchFormat> {
    match value.and_then(Value::as_str).unwrap_or("text") {
        "text" => Ok(WebFetchFormat::Text),
        "markdown" => Ok(WebFetchFormat::Markdown),
        "raw" => Ok(WebFetchFormat::Raw),
        other => Err(BelltowerError::Tool(format!(
            "unsupported web_fetch format `{other}`"
        ))),
    }
}

fn select_search_backend(
    requested: Option<&str>,
    config: &WebRetrievalConfig,
    credentials: &[WebSearchCredential],
) -> Result<Box<dyn WebSearchBackend>> {
    choose_backend(requested, config, |backend| {
        search_backend_from_config(backend, credentials)
    })
}

fn requested_backend(requested: Option<&str>, config: &WebRetrievalConfig) -> Option<String> {
    requested
        .map(str::to_ascii_lowercase)
        .or_else(|| {
            env::var("BELLTOWER_WEB_SEARCH_BACKEND")
                .ok()
                .map(|value| value.to_ascii_lowercase())
        })
        .or_else(|| {
            config
                .search_backend
                .as_ref()
                .map(|value| value.to_ascii_lowercase())
        })
}

fn choose_backend<T>(
    requested: Option<&str>,
    config: &WebRetrievalConfig,
    select: impl Fn(&WebBackendConfig) -> Result<T>,
) -> Result<T> {
    let requested = requested_backend(requested, config);
    if let Some(backend_id) = requested.as_deref() {
        let backend = config
            .backends
            .iter()
            .find(|backend| backend.id.eq_ignore_ascii_case(backend_id))
            .ok_or_else(|| {
                BelltowerError::Tool(format!("unsupported web_search backend `{backend_id}`"))
            })?;
        if !backend.enabled {
            return Err(BelltowerError::Tool(format!(
                "web_search backend `{}` is disabled in config",
                backend.id
            )));
        }
        return select(backend);
    }

    let mut first_error = None;
    for backend in config.backends.iter().filter(|backend| backend.enabled) {
        match select(backend) {
            Ok(backend) => return Ok(backend),
            Err(error) if first_error.is_none() => first_error = Some(error),
            Err(_) => {}
        }
    }
    Err(first_error.unwrap_or_else(|| {
        BelltowerError::Tool(
            "No web search provider is enabled. Open /setup search or Settings → Search."
                .to_owned(),
        )
    }))
}

/// Use the same selection order as execution without requesting provider keys.
pub fn effective_web_search_backend(
    config: &WebRetrievalConfig,
    available: &[&str],
) -> Result<String> {
    choose_backend(None, config, |backend| {
        if available.contains(&backend.id.as_str()) {
            Ok(backend.id.clone())
        } else {
            Err(missing_web_key(backend))
        }
    })
}

/// A bounded operator-initiated authentication test through the real search adapter.
pub async fn test_search_credential(config: &WebBackendConfig, api_key: String) -> Result<()> {
    let backend = search_backend_from_config(
        config,
        &[WebSearchCredential {
            backend_id: config.id.clone(),
            api_key,
        }],
    )?;
    backend
        .search(
            WebSearchRequest {
                query: "Belltower connection test".to_owned(),
                max_results: Some(1),
                backend: Some(config.id.clone()),
                site: None,
            },
            None,
        )
        .await?;
    Ok(())
}

fn search_backend_from_config(
    backend: &WebBackendConfig,
    credentials: &[WebSearchCredential],
) -> Result<Box<dyn WebSearchBackend>> {
    match backend.kind {
        WebBackendKind::Exa => Ok(Box::new(ExaBackend::from_config(backend, credentials)?)),
        WebBackendKind::OpenAi => Ok(Box::new(OpenAiSearchBackend::from_config(
            backend,
            credentials,
        )?)),
        WebBackendKind::OpenAiAlpha => Ok(Box::new(OpenAiAlphaBackend::from_config(
            backend,
            credentials,
        )?)),
    }
}

fn web_api_key<'a>(
    config: &WebBackendConfig,
    credentials: &'a [WebSearchCredential],
) -> Result<&'a str> {
    credentials
        .iter()
        .find(|c| c.backend_id.eq_ignore_ascii_case(&config.id))
        .map(|c| c.api_key.as_str())
        .ok_or_else(|| missing_web_key(config))
}

fn missing_web_key(config: &WebBackendConfig) -> BelltowerError {
    BelltowerError::Tool(format!(
        "Web search needs a credential for `{}`. Open /setup search or Settings → API Keys.",
        config.id
    ))
}

fn web_tool_error(
    tool: &str,
    call_id: ToolCallId,
    backend: &str,
    error: BelltowerError,
) -> ToolResultEnvelope {
    ToolResultEnvelope {
        images: Vec::new(),
        call_id,
        tool_name: tool.to_owned(),
        is_error: true,
        output: json!({ "backend": backend, "error": { "class": error.class(), "code": error.code(),
            "message": error.to_string(), "retryable": error.retryable() }}),
        duration_ms: None,
    }
}

fn domain_constraint(site: &str) -> Result<String> {
    let value = if site.contains("://") {
        site.to_owned()
    } else {
        format!("https://{site}")
    };
    let url = Url::parse(&value).map_err(|_| BelltowerError::Tool("invalid site filter".into()))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(BelltowerError::Tool(
            "site filter must be a web domain".into(),
        ));
    }
    url.host_str()
        .map(str::to_owned)
        .ok_or_else(|| BelltowerError::Tool("site filter needs a domain".into()))
}

fn stable_content_digest(bytes: &[u8]) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv1a64:{hash:016x}")
}

fn json_error(error: serde_json::Error) -> BelltowerError {
    BelltowerError::Tool(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{WebFetchTool, WebSearchTool, stable_content_digest};
    use bt_core::{ApprovalRequirement, ToolRiskClass, traits::ToolExecutor};
    use serde_json::json;

    #[test]
    fn web_tools_are_moderate_risk_and_require_conditional_approval() {
        let search = WebSearchTool::default();
        let search_spec = search.spec();
        assert_eq!(search_spec.name, "web_search");
        assert_eq!(search_spec.metadata.risk_class, ToolRiskClass::Moderate);
        let requirement = search.approval_requirement(&json!({
            "query": "belltower agent harness",
        }));
        match requirement {
            ApprovalRequirement::Conditional { description } => {
                assert!(description.contains("belltower agent harness"));
            }
            other => panic!("expected conditional approval requirement, got {other:?}"),
        }

        let fetch = WebFetchTool::default();
        let fetch_spec = fetch.spec();
        assert_eq!(fetch_spec.name, "web_fetch");
        assert_eq!(fetch_spec.metadata.risk_class, ToolRiskClass::Moderate);
        let requirement = fetch.approval_requirement(&json!({
            "url": "https://example.com",
        }));
        match requirement {
            ApprovalRequirement::Conditional { description } => {
                assert!(description.contains("https://example.com"));
            }
            other => panic!("expected conditional approval requirement, got {other:?}"),
        }
    }

    #[test]
    fn search_tool_describes_and_routes_configured_backend_ids() {
        let mut config = bt_core::BelltowerConfig::from_embedded().unwrap().web;
        let mut lab = config.backends[0].clone();
        config.backends[0].enabled = false;
        lab.id = "lab-search".into();
        config.backends.push(lab);
        let credentials = vec![super::WebSearchCredential {
            backend_id: "lab-search".into(),
            api_key: "fixture".into(),
        }];
        let selected =
            super::select_search_backend(Some("lab-search"), &config, &credentials).unwrap();
        assert_eq!(selected.name(), "lab-search");
        assert!(super::select_search_backend(Some("exa"), &config, &credentials).is_err());
        let spec = WebSearchTool::new_with_credentials(config, credentials).spec();
        let help = spec.parameters_schema["properties"]["backend"]["description"]
            .as_str()
            .unwrap();
        assert!(help.contains("lab-search"));
        assert!(!help.contains("exa"));
    }

    #[test]
    fn fetch_digest_is_stable() {
        assert_eq!(stable_content_digest(b"abc"), "fnv1a64:e71fa2190541574b");
    }
}
