//! OpenAI Alpha Search supplies source snippets and numbered, provider-rendered passages.
use super::http::{extraction_url, provider_json, provider_post};
use super::{
    BackendFuture, FetchOptions, FetchResult, WebFetchBackend, WebSearchBackend,
    WebSearchCredential, domain_constraint, stable_content_digest, web_api_key,
};
use bt_core::{
    BelltowerError, Result, SessionId, WebBackendConfig, WebFetchFormat, WebFetchLines,
    WebFetchResponse, WebSearchRequest, WebSearchResponse, WebSearchResult,
};
use reqwest::Url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// The alpha text envelope separates search hits with this rule.
const RESULT_DIVIDER: &str =
    "\n--------------------------------------------------------------------------------\n";

pub(super) struct OpenAiAlphaBackend {
    config: WebBackendConfig,
    api_key: String,
}

impl OpenAiAlphaBackend {
    pub(super) fn from_config(
        config: &WebBackendConfig,
        credentials: &[WebSearchCredential],
    ) -> Result<Self> {
        Ok(Self {
            config: config.clone(),
            api_key: web_api_key(config, credentials)?.to_owned(),
        })
    }

    async fn command(&self, session: Option<SessionId>, mut commands: Value) -> Result<String> {
        // Keep related reads together without disclosing Belltower's session identifier.
        let digest = Sha256::new()
            .chain_update(b"belltower/openai-alpha/v1\0")
            .chain_update(session.unwrap_or_default().0.as_bytes())
            .finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        commands["response_length"] = json!("short");
        let response = provider_json(
            provider_post(&self.config.base_url, "search")?
                .bearer_auth(&self.api_key)
                .json(&json!({
                    "id": uuid::Builder::from_custom_bytes(bytes).into_uuid(),
                    "model": self.config.model.as_deref().unwrap_or("gpt-6-luna"),
                    "settings": {"external_web_access":"live"},
                    "max_output_tokens": 8192,
                    "commands": commands
                })),
        )
        .await?;
        response["output"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| BelltowerError::Tool("OpenAI alpha returned no readable output".into()))
    }
}

impl WebSearchBackend for OpenAiAlphaBackend {
    fn name(&self) -> &str {
        &self.config.id
    }

    fn search(
        &self,
        request: WebSearchRequest,
        session: Option<SessionId>,
    ) -> BackendFuture<'_, WebSearchResponse> {
        Box::pin(async move {
            let mut query = json!({"q":request.query});
            if let Some(site) = request.site.as_deref() {
                query["domains"] = json!([domain_constraint(site)?]);
            }
            let output = self
                .command(session, json!({"search_query":[query]}))
                .await?;
            let limit = usize::from(request.max_results.unwrap_or(5).clamp(1, 10));
            let mut results: Vec<WebSearchResult> = Vec::new();
            for block in output.split(RESULT_DIVIDER).map(str::trim) {
                let (heading, body) = block.split_once('\n').unwrap_or((block, ""));
                let Some((title, url)) = heading_source(heading) else {
                    continue;
                };
                if results.iter().any(|result| result.url == url) {
                    continue;
                }
                results.push(WebSearchResult {
                    title: Some(title.into()),
                    url: url.into(),
                    snippet: snippet(body).map(str::to_owned),
                    source: "openai_alpha".into(),
                    published_at: None,
                    score: None,
                });
                if results.len() == limit {
                    break;
                }
            }
            if results.is_empty() {
                return Err(BelltowerError::Tool(
                    "OpenAI alpha returned no identifiable search results".into(),
                ));
            }
            Ok(WebSearchResponse {
                backend: self.config.id.clone(),
                query: request.query,
                result_count: results.len(),
                results,
            })
        })
    }
}

// The alpha API gives each source a heading and citation metadata in a text envelope.
fn heading_source(heading: &str) -> Option<(&str, &str)> {
    let (title, reference) = heading.trim_end().strip_suffix(')')?.rsplit_once(" (")?;
    let url = reference.split(" ; ").next()?;
    let parsed = Url::parse(url).ok()?;
    (matches!(parsed.scheme(), "https" | "http") && parsed.has_host()).then_some((title, url))
}

fn snippet(body: &str) -> Option<&str> {
    let mut text = body.trim();
    if text.starts_with('\u{e200}') {
        text = text.split_once('\u{e201}')?.1.trim_start();
    }
    if text.starts_with("[wordlim:") {
        text = text.split_once(']')?.1.trim_start();
    }
    while text.starts_with("Published:") || text.starts_with("Crawled:") {
        text = text.split_once(';')?.1.trim_start();
    }
    (!text.is_empty()).then_some(text)
}

impl WebFetchBackend for OpenAiAlphaBackend {
    fn name(&self) -> &str {
        &self.config.id
    }

    fn fetch<'a>(
        &'a self,
        url: &'a str,
        options: FetchOptions,
        session: Option<SessionId>,
    ) -> BackendFuture<'a, FetchResult> {
        Box::pin(async move {
            if options.format != WebFetchFormat::Text {
                return Err(BelltowerError::Tool(
                    "OpenAI alpha supplies numbered text. Use format text for an excerpt or save_to for the original file.".into()
                ));
            }
            let url = extraction_url(url).await?;
            let mut open = json!({"ref_id":url});
            if let Some(line) = options.line {
                open["lineno"] = json!(line);
            }
            let output = self.command(session, json!({"open":[open]})).await?;
            passage(&self.config.id, url.as_str(), &output, options)
        })
    }
}

fn line_number(line: &str) -> Option<u32> {
    let (label, _) = line.strip_prefix('L')?.split_once(':')?;
    let number = if let Some((number, page)) = label.split_once("@P") {
        page.parse::<u32>().ok()?;
        number
    } else {
        label
    };
    number.parse().ok()
}

fn passage(backend: &str, url: &str, output: &str, options: FetchOptions) -> Result<FetchResult> {
    let malformed =
        || BelltowerError::Tool("OpenAI alpha returned no recognizable numbered passage".into());
    let (heading, rest) = output.split_once('\n').ok_or_else(malformed)?;
    let (title, source_url) = heading_source(heading).ok_or_else(malformed)?;
    let (metadata, text) = rest.split_once('\n').ok_or_else(malformed)?;
    let total = metadata
        .rsplit_once("Total lines: ")
        .and_then(|(_, n)| n.trim().parse::<u32>().ok());
    let lines = text
        .split_inclusive('\n')
        .map(|s| Ok((line_number(s).ok_or_else(malformed)?, s)))
        .collect::<Result<Vec<_>>>()?;
    if lines.is_empty() {
        return Err(malformed());
    }
    let target = options
        .line
        .and_then(|n| lines.iter().position(|(index, _)| *index == n));
    let max_lines = crate::text::MAX_TOOL_RESULT_LINES;
    let mut first = 0;
    // With a smaller caller budget, retain the requested line before spending bytes on context.
    if (text.len() > options.max_bytes || lines.len() > max_lines)
        && let Some(index) = target
    {
        first = index;
        let mut room = options.max_bytes.saturating_sub(lines[index].1.len()) / 2;
        while first > 0 && index - first < max_lines / 2 && lines[first - 1].1.len() <= room {
            first -= 1;
            room -= lines[first].1.len();
        }
    }
    let mut body = String::new();
    let mut end = lines[first].0;
    for &(index, line) in lines.iter().skip(first).take(max_lines) {
        let room = options.max_bytes - body.len();
        if line.len() > room && !body.is_empty() {
            break;
        }
        body.push_str(&line[..line.floor_char_boundary(line.len().min(room))]);
        end = index;
    }
    let start = lines[first].0;
    let receipt = WebFetchResponse {
        backend: backend.into(),
        requested_url: url.into(),
        source_url: Some(source_url.into()),
        final_url: None,
        status: None,
        content_type: None,
        title: Some(title.into()),
        format: WebFetchFormat::Text,
        bytes: body.len() as u64,
        content_digest: stable_content_digest(body.as_bytes()),
        truncated: body.len() < text.len()
            || start > 0
            || total.is_some_and(|n| end.saturating_add(1) < n),
        lines: Some(WebFetchLines { start, end, total }),
        body,
        verified_https: Vec::new(),
    };
    if let Some(line) = options.line.filter(|_| target.is_none()) {
        Ok(FetchResult::Error(
            receipt,
            "line_unavailable",
            format!(
                "Line {line} was absent. The provider returned lines {start}–{end}. \
                 If you still need the passage, use web_search to find another copy and web_fetch \
                 to open it before quoting. Each URL has its own line numbers."
            ),
        ))
    } else {
        Ok(FetchResult::Excerpt(receipt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_byte_budget_keeps_the_target_even_after_a_long_previous_line() {
        let output = format!(
            "Paper (https://example.org)\nTotal lines: 20\nL4: {}\nL5: β  x\nL6: end\n",
            "λ".repeat(800)
        );
        let options = FetchOptions {
            format: WebFetchFormat::Text,
            max_bytes: 1024,
            line: Some(5),
        };
        let result = passage("alpha", "https://example.org", &output, options)
            .unwrap()
            .into_tool_result(bt_core::ToolCallId::new("f"))
            .unwrap();
        assert_eq!(result.output["body"], "L5: β  x\nL6: end\n");
        assert_eq!(
            result.output["lines"],
            json!({"start":5,"end":6,"total":20})
        );
        assert_eq!(result.output["truncated"], true);
    }
}
