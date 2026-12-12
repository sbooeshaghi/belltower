use super::{html, json_error};
use crate::text::{MAX_TOOL_RESULT_LINES, is_binary};
use bt_core::{Result, ToolCallId, ToolResultEnvelope, WebFetchFormat, WebFetchResponse};
use scraper::Html;
use serde_json::json;

#[derive(Debug)]
pub(super) enum FetchResult {
    Excerpt(WebFetchResponse),
    Error(WebFetchResponse, &'static str, String),
}

impl FetchResult {
    pub(super) fn from_http(mut receipt: WebFetchResponse, bytes: &[u8], limit: usize) -> Self {
        let media = representation(receipt.content_type.as_deref(), bytes);
        if media == Representation::Binary && receipt.format != WebFetchFormat::Raw {
            return if matches!(receipt.status, Some(200..=299)) {
                Self::Error(receipt, "binary_requires_download", "This resource is binary. To save the original in a workspace, call web_fetch with only an HTTPS url and a new save_to path. For PDFs, read the saved file with pdftotext when available.".into())
            } else {
                // The origin error takes precedence over a download suggestion.
                Self::Excerpt(receipt)
            };
        }

        let text = String::from_utf8_lossy(bytes);
        if media == Representation::Html {
            let document = Html::parse_document(&text);
            receipt.title = html::title(&document);
            if receipt.format != WebFetchFormat::Raw {
                return Self::rendered(receipt, document, limit);
            }
        } else if media == Representation::Markdown {
            return Self::from_markdown(receipt, &text, limit);
        }
        Self::excerpt(receipt, &text, limit)
    }

    pub(super) fn from_markdown(receipt: WebFetchResponse, source: &str, limit: usize) -> Self {
        if receipt.format != WebFetchFormat::Text {
            return Self::excerpt(receipt, source, limit);
        }
        use pulldown_cmark::{Event, Options, Parser, html::push_html};
        let events = Parser::new_ext(
            source,
            Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
        )
        .map(|event| match event {
            Event::SoftBreak => Event::HardBreak,
            other => other,
        });
        let mut fragment = String::new();
        push_html(&mut fragment, events);
        Self::rendered(receipt, Html::parse_document(&fragment), limit)
    }

    fn rendered(receipt: WebFetchResponse, document: Html, limit: usize) -> Self {
        let base = receipt
            .final_url
            .as_deref()
            .unwrap_or(&receipt.requested_url);
        match html::render(document, receipt.format, base) {
            Ok(body) if body.is_empty() && matches!(receipt.status, Some(200..=299)) => Self::Error(
                receipt, "no_readable_content", "The inspected document contains no readable body text. Request raw to inspect its source.".into()
            ),
            Ok(body) => Self::excerpt(receipt, &body, limit),
            Err(error) => Self::Error(receipt, "format_unavailable", error.to_string()),
        }
    }

    fn excerpt(mut receipt: WebFetchResponse, text: &str, limit: usize) -> Self {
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
            Self::Error(receipt, code, message) => (receipt, Some((code, message))),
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
    Markdown,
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
        "text/markdown" | "text/x-markdown" => Representation::Markdown,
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
            lines: None,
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
            let body = result.output["body"].as_str().unwrap();
            if format == Markdown {
                assert!(body.starts_with("# Results"), "{body}");
                assert!(body.contains("The *rate* was 46%."), "{body}");
                assert!(body.contains("```\nx < y\n  z\n```"), "{body}");
                for omitted in ["Menu", "Hidden", "tracking"] {
                    assert!(!body.contains(omitted));
                }
            } else {
                assert_eq!(body, "Results\nThe rate was 46%.\nx < y\n  z");
            }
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
    fn formats_keep_source_structure_and_sibling_sections_within_the_same_receipt() {
        let source = concat!(
            "<main><h2>Bound</h2><p>x<sub>i</sub> &lt; 2<sup>n−1</sup>/89</p>",
            "<table><tr><th>Group</th><th>Total</th></tr><tr><td>A</td><td>17</td></tr></table>",
            "<p><a href='/proof'>Source</a></p></main>",
            "<aside><p>Appendix B</p></aside><p hidden>Invisible</p><!-- internal -->"
        );
        let markdown = fetch(200, "text/html", source.as_bytes(), Markdown).output;
        let body = markdown["body"].as_str().unwrap();
        for element in [
            "## Bound",
            "x<sub>i</sub>",
            "2<sup>n−1</sup>/89",
            "| Group | Total |",
            "| A | 17 |",
            "[Source](/proof)",
            "Appendix B",
        ] {
            assert!(body.contains(element), "missing {element} in {body}");
        }
        assert!(!body.contains("Invisible") && !body.contains("internal"));
        let text = fetch(200, "text/html", source.as_bytes(), Text).output;
        assert!(
            text["body"]
                .as_str()
                .unwrap()
                .contains("x_(i) < 2^(n−1)/89")
        );
        assert!(text["body"].as_str().unwrap().contains("Appendix B"));
        assert!(!text["body"].as_str().unwrap().contains("[Source]"));
        assert!(
            text["body"]
                .as_str()
                .unwrap()
                .contains("Source (https://example.org/proof)")
        );
        let raw = fetch(200, "text/html", source.as_bytes(), Raw).output;
        assert_eq!(raw["body"], source);
        assert_eq!(text["content_digest"], raw["content_digest"]);
        assert_eq!(markdown["content_digest"], raw["content_digest"]);
    }

    #[test]
    fn markdown_source_is_passed_through_or_rendered_as_requested() {
        let source = "# Title\n\nA **strong** [result](/paper).\nNext line.";
        for format in [Raw, Markdown] {
            assert_eq!(
                fetch(200, "text/markdown", source.as_bytes(), format).output["body"],
                source
            );
        }
        assert_eq!(
            fetch(200, "text/markdown", source.as_bytes(), Text).output["body"],
            "Title\nA strong result (https://example.org/paper).\nNext line."
        );
        assert_eq!(
            fetch(200, "text/plain", source.as_bytes(), Text).output["body"],
            source
        );
    }

    #[test]
    fn mathematical_content_keeps_grouping_and_accessible_alternatives() {
        let source = b"<p><math alttext='a/b'><mfrac><mi>a</mi><mi>b</mi></mfrac></math>, <math><msup><mi>x</mi><mn>3</mn></msup></math>, <img src='/graph' alt='three groups'></p>";
        let text = fetch(200, "text/html", source, Text).output;
        let body = text["body"].as_str().unwrap();
        assert!(
            body.starts_with("a/b, ") && body.contains("<msup>") && body.ends_with("three groups")
        );
        let markdown = fetch(200, "text/html", source, Markdown).output;
        let body = markdown["body"].as_str().unwrap();
        assert!(
            body.contains("<mfrac>")
                && body.contains("<msup>")
                && body.contains("![three groups](/graph)")
        );
    }

    #[test]
    fn markdown_rendering_errors_keep_the_origin_receipt() {
        let source = format!(
            "<title>Nested</title>{}inside{}",
            "<div>".repeat(160),
            "</div>".repeat(160)
        );
        let markdown = fetch(200, "text/html", source.as_bytes(), Markdown);
        assert!(markdown.is_error);
        assert_eq!(markdown.output["error"]["code"], "format_unavailable");
        assert_eq!(markdown.output["title"], "Nested");
        assert_eq!(markdown.output["status"], 200);
        assert_eq!(
            markdown.output["content_digest"],
            stable_content_digest(source.as_bytes())
        );
        assert_eq!(
            fetch(200, "text/html", source.as_bytes(), Text).output["body"],
            "inside"
        );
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
