use super::json_error;
use bt_core::{Result, ToolCallId, ToolResultEnvelope, WebFetchFormat, WebFetchResponse};
use serde_json::json;

pub(super) fn into_tool_result(
    call_id: String,
    mut response: WebFetchResponse,
) -> Result<ToolResultEnvelope> {
    let http_error = response.status.is_some_and(|s| !(200..400).contains(&s));
    let pdf_excerpt = response.backend == "direct_http"
        && matches!(response.status, Some(200..=299))
        && response.format != WebFetchFormat::Raw
        && (response.body.starts_with("%PDF-")
            || response.content_type.as_deref().is_some_and(|header| {
                let mime = header.split_once(';').map_or(header, |(mime, _)| mime);
                mime.trim().eq_ignore_ascii_case("application/pdf")
            }));
    if pdf_excerpt {
        response.body.clear();
    }
    let mut output = serde_json::to_value(response).map_err(json_error)?;
    if pdf_excerpt {
        output["error"] = json!({
            "class": "tool",
            "code": "pdf_requires_download",
            "retryable": false,
            "message": "This URL returned a PDF. To read it in a workspace, call web_fetch with only an HTTPS url and a new save_to path, then extract the relevant pages with pdftotext."
        });
    }
    Ok(ToolResultEnvelope {
        call_id: ToolCallId::new(call_id),
        tool_name: "web_fetch".to_owned(),
        is_error: http_error || pdf_excerpt,
        output,
        duration_ms: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use WebFetchFormat::{Markdown, Raw, Text};

    fn fetch(
        backend: &str,
        status: Option<u16>,
        mime: &str,
        body: &str,
        format: WebFetchFormat,
    ) -> ToolResultEnvelope {
        let response = WebFetchResponse {
            backend: backend.into(),
            requested_url: "https://example.org/paper.pdf".into(),
            final_url: None,
            status,
            source_url: None,
            content_type: Some(mime.into()),
            title: None,
            format,
            body: body.into(),
            bytes: 1024,
            truncated: true,
            content_digest: "test-digest".into(),
            verified_https: Vec::new(),
        };
        into_tool_result("call".into(), response).unwrap()
    }

    #[test]
    fn pdf_text_requests_return_a_download_hint_and_the_http_receipt() {
        for (format, mime, body) in [
            (Text, "Application/PDF; version=1.7", "binary"),
            (Markdown, "application/octet-stream", "%PDF-1.7\nstream"),
        ] {
            let result = fetch("direct_http", Some(200), mime, body, format);
            assert!(result.is_error);
            let out = result.output;
            assert_eq!(out["body"], "");
            assert_eq!(out["error"]["code"], "pdf_requires_download");
            assert_eq!(out["status"], 200);
            assert_eq!(out["bytes"], 1024);
            assert_eq!(out["truncated"], true);
            assert_eq!(out["content_digest"], "test-digest");
        }
    }

    #[test]
    fn raw_previews_extracted_text_and_http_errors_keep_their_bodies() {
        for (backend, status, mime, body, format, error) in [
            (
                "direct_http",
                Some(200),
                "application/pdf",
                "%PDF-1.7",
                Raw,
                false,
            ),
            ("exa", None, "application/pdf", "Theorem 4", Text, false),
            ("direct_http", Some(404), "text/html", "Missing", Text, true),
            (
                "direct_http",
                Some(200),
                "text/plain",
                "Theorem 4",
                Text,
                false,
            ),
        ] {
            let result = fetch(backend, status, mime, body, format);
            assert_eq!(result.is_error, error);
            assert_eq!(result.output["body"], body);
            assert!(result.output.get("error").is_none());
        }
    }
}
