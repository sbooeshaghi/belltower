use super::json_error;
use crate::text::{MAX_TOOL_RESULT_LINES, is_binary};
use bt_core::{Result, ToolCallId, ToolResultEnvelope, WebFetchFormat, WebFetchResponse};
use serde_json::json;
use std::borrow::Cow;

#[derive(Debug)]
pub(super) enum FetchResult {
    Excerpt(WebFetchResponse),
    DownloadRequired(WebFetchResponse),
    EmptyHtml(WebFetchResponse),
}

impl FetchResult {
    pub(super) fn from_http(mut receipt: WebFetchResponse, bytes: &[u8], limit: usize) -> Self {
        let media = representation(receipt.content_type.as_deref(), bytes);
        if media == Representation::Binary && receipt.format != WebFetchFormat::Raw {
            return if matches!(receipt.status, Some(200..=299)) {
                Self::DownloadRequired(receipt)
            } else {
                // The origin error takes precedence over a download suggestion.
                Self::Excerpt(receipt)
            };
        }

        let mut text = String::from_utf8_lossy(bytes);
        if media == Representation::Html {
            let (title, body) = super::html::read(&text, receipt.format != WebFetchFormat::Raw);
            receipt.title = title;
            if let Some(body) = body {
                if body.is_empty() && matches!(receipt.status, Some(200..=299)) {
                    return Self::EmptyHtml(receipt);
                }
                text = Cow::Owned(body);
            }
        }
        let prefix = &text[..text.floor_char_boundary(limit.min(text.len()))];
        receipt.body = prefix
            .split_inclusive('\n')
            .take(MAX_TOOL_RESULT_LINES)
            .collect();
        receipt.truncated |= receipt.body.len() < text.len();
        Self::Excerpt(receipt)
    }

    pub(super) fn into_tool_result(self, call_id: String) -> Result<ToolResultEnvelope> {
        let (receipt, error) = match self {
            Self::Excerpt(receipt) => (receipt, None),
            Self::DownloadRequired(receipt) => (
                receipt,
                Some((
                    "binary_requires_download",
                    "This resource is binary. To save the original in a workspace, call web_fetch with only an HTTPS url and a new save_to path. For PDFs, read the saved file with pdftotext when available.",
                )),
            ),
            Self::EmptyHtml(receipt) => (
                receipt,
                Some((
                    "no_readable_content",
                    "The inspected HTML contains no readable body text. Try a plain-text version of the document or request raw to inspect its source.",
                )),
            ),
        };
        let is_error = error.is_some() || receipt.status.is_some_and(|s| !(200..400).contains(&s));
        let mut output = serde_json::to_value(receipt).map_err(json_error)?;
        if let Some((code, message)) = error {
            output["error"] =
                json!({"class":"tool", "code":code, "retryable":false, "message":message});
        }
        Ok(ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new(call_id),
            tool_name: "web_fetch".into(),
            is_error,
            output,
            duration_ms: None,
        })
    }
}

#[derive(PartialEq, Eq)]
enum Representation {
    Text,
    Html,
    Binary,
}

fn representation(header: Option<&str>, bytes: &[u8]) -> Representation {
    if bytes.is_empty() {
        return Representation::Text;
    }
    let signature = infer::get(bytes);
    if is_binary(bytes)
        || signature.is_some_and(|kind| kind.matcher_type() != infer::MatcherType::Text)
    {
        return Representation::Binary;
    }

    let header = header.unwrap_or_default();
    let declared = header
        .split_once(';')
        .map_or(header, |(mime, _)| mime)
        .trim()
        .to_ascii_lowercase();
    let mime = match declared.as_str() {
        "" | "application/octet-stream" => signature.map(|kind| kind.mime_type()).unwrap_or(""),
        other => other,
    };
    match mime {
        "text/html" | "application/xhtml+xml" => Representation::Html,
        mime if matches!(mime, "application/xml" | "application/json")
            || mime.starts_with("text/")
            || mime.ends_with("+xml")
            || mime.ends_with("+json") =>
        {
            Representation::Text
        }
        mime if infer::is_mime_supported(mime)
            || matches!(
                mime.split_once('/'),
                Some(("image" | "audio" | "video" | "font", _))
            ) =>
        {
            Representation::Binary
        }
        _ => Representation::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::stable_content_digest;
    use WebFetchFormat::{Markdown, Raw, Text};

    fn fetch(status: u16, mime: &str, bytes: &[u8], format: WebFetchFormat) -> ToolResultEnvelope {
        let receipt = WebFetchResponse {
            backend: "direct_http".into(),
            requested_url: "https://example.org/resource".into(),
            final_url: Some("https://example.org/resource".into()),
            status: Some(status),
            source_url: None,
            content_type: Some(mime.into()),
            title: None,
            format,
            body: String::new(),
            bytes: bytes.len() as u64,
            truncated: false,
            content_digest: stable_content_digest(bytes),
            verified_https: Vec::new(),
        };
        FetchResult::from_http(receipt, bytes, 1024)
            .into_tool_result("call".into())
            .unwrap()
    }

    #[test]
    fn binary_excerpts_report_the_origin_receipt_and_how_to_save() {
        for (mime, bytes) in [
            ("Application/PDF; version=1.7", b"short prefix".as_slice()),
            ("application/octet-stream", b"%PDF-1.7\nstream"),
            ("image/png", b"\x89PNG\r\n\x1a\n"),
            ("", b"PK\x03\x04\0\0\0\0"),
            ("application/octet-stream", b"data\0more"),
        ] {
            for format in [Text, Markdown] {
                let result = fetch(200, mime, bytes, format);
                assert!(result.is_error);
                let out = result.output;
                assert_eq!(out["error"]["code"], "binary_requires_download");
                assert_eq!(out["body"], "");
                assert_eq!(out["status"], 200);
                assert_eq!(out["bytes"], bytes.len());
                assert_eq!(out["content_digest"], stable_content_digest(bytes));
            }
        }
        let raw = fetch(200, "application/pdf", b"%PDF-1.7", Raw);
        assert!(!raw.is_error);
        assert_eq!(raw.output["body"], "%PDF-1.7");
        let empty = fetch(204, "application/pdf", b"", Text);
        assert!(!empty.is_error);
        assert_eq!(empty.output["body"], "");
    }

    #[test]
    fn readable_formats_only_transform_html() {
        let source = "theorem t (a b : Nat) (h : a < b) :=\n  show a < b from h\n";
        for mime in [
            "text/plain; charset=utf-8",
            "text/markdown",
            "application/octet-stream",
            "",
        ] {
            assert_eq!(
                fetch(200, mime, source.as_bytes(), Markdown).output["body"],
                source
            );
        }
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><text>mean</text></svg>";
        assert_eq!(
            fetch(200, "image/svg+xml", svg, Markdown).output["body"],
            std::str::from_utf8(svg).unwrap()
        );
        let html = b"<!DOCTYPE html><html><title> A &amp; B </title><p>Proof</p></html>";
        for mime in ["TEXT/HTML; charset=UTF-8", "application/xhtml+xml", ""] {
            for format in [Text, Markdown] {
                let out = fetch(200, mime, html, format).output;
                assert_eq!(out["title"], "A & B");
                assert_eq!(out["body"], "Proof");
            }
            assert_eq!(
                fetch(200, mime, html, Raw).output["body"],
                std::str::from_utf8(html).unwrap()
            );
        }
    }

    #[test]
    fn origin_errors_keep_the_status_and_readable_body() {
        let text = fetch(404, "text/plain", b"Missing", Text);
        assert!(text.is_error);
        assert_eq!(text.output["body"], "Missing");
        let binary = fetch(403, "image/png", b"binary", Markdown);
        assert!(binary.is_error);
        assert_eq!(binary.output["status"], 403);
        assert_eq!(binary.output["body"], "");
        assert!(binary.output.get("error").is_none());
    }

    #[test]
    fn long_html_head_does_not_consume_the_article_excerpt() {
        let source = format!(
            "<head><title>A &amp; B</title><style>{}</style></head><body><nav>Menu</nav><main><h1>Results</h1><script>tracking</script><p hidden>Hidden</p><p>The <em>rate</em> was 46%.</p><pre>x &lt; y\n  z</pre></main></body>",
            "x".repeat(10_000)
        );
        let mime = "text/html; charset=utf-8";
        assert!(crate::web::html::source_limit(Some(mime), Text, 1024) >= source.len());
        assert_eq!(crate::web::html::source_limit(Some(mime), Raw, 1024), 1024);
        for format in [Text, Markdown] {
            let result = fetch(200, mime, source.as_bytes(), format);
            assert!(!result.is_error);
            assert_eq!(
                result.output["body"],
                "Results\nThe rate was 46%.\nx < y\n  z"
            );
            assert_eq!(result.output["title"], "A & B");
            assert_eq!(
                result.output["content_digest"],
                stable_content_digest(source.as_bytes())
            );
            assert_eq!(result.output["truncated"], false);
        }
        let long = format!("<article>{}</article>", "é".repeat(1025));
        let out = fetch(200, mime, long.as_bytes(), Text).output;
        assert_eq!(out["body"].as_str().unwrap().len(), 1024);
        assert_eq!(out["truncated"], true);
    }

    #[test]
    fn html_without_visible_text_and_xml_have_distinct_results() {
        let empty = b"<title>Loading</title><script>render()</script>";
        let result = fetch(200, "text/html", empty, Text);
        assert!(result.is_error);
        assert_eq!(result.output["error"]["code"], "no_readable_content");
        assert_eq!(
            result.output["content_digest"],
            stable_content_digest(empty)
        );
        let xml = "<?xml version=\"1.0\"?><article><p>46%</p></article>";
        for format in [Text, Markdown, Raw] {
            let result = fetch(200, "application/xml", xml.as_bytes(), format);
            assert!(!result.is_error);
            assert_eq!(result.output["body"], xml);
        }
    }
}
