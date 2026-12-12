//! Bounded source acquisition and rendering of human-readable web excerpts.
use bt_core::WebFetchFormat;
use htmd::element_handler::{Element, Handlers};
use scraper::{ElementRef, Html, Node, Selector};
use std::sync::LazyLock;

const MAX_HTML_SOURCE_BYTES: usize = 1024 * 1024;

pub(super) fn source_limit(mime: Option<&str>, format: WebFetchFormat, excerpt: usize) -> usize {
    let mime = mime
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if format != WebFetchFormat::Raw
        && [
            "",
            "text/html",
            "application/xhtml+xml",
            "application/octet-stream",
        ]
        .iter()
        .any(|kind| mime.eq_ignore_ascii_case(kind))
    {
        MAX_HTML_SOURCE_BYTES
    } else {
        excerpt
    }
}

pub(super) fn title(document: &Html) -> Option<String> {
    static TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("head title").unwrap());
    document
        .select(&TITLE)
        .next()
        .map(|el| {
            el.text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
}

pub(super) fn render(
    mut document: Html,
    format: WebFetchFormat,
    base: &str,
) -> std::io::Result<String> {
    static BODY: LazyLock<Selector> = LazyLock::new(|| Selector::parse("body").unwrap());
    let Some(body) = document.select(&BODY).next().filter(|el| {
        !std::iter::once(*el)
            .chain(el.ancestors().filter_map(ElementRef::wrap))
            .any(hidden)
    }) else {
        return Ok(String::new());
    };
    let id = body.id();
    let mut omit = Vec::new();
    let mut stack = vec![body.children()];
    while let Some(children) = stack.last_mut() {
        let Some(node) = children.next() else {
            stack.pop();
            continue;
        };
        if matches!(node.value(), Node::Comment(_)) || ElementRef::wrap(node).is_some_and(hidden) {
            omit.push(node.id());
        } else if node.has_children() {
            // The Markdown library renders nested elements recursively.
            if format == WebFetchFormat::Markdown && stack.len() >= 128 {
                return Err(std::io::Error::other(
                    "HTML is too deeply nested to render as Markdown. Request text or raw.",
                ));
            }
            stack.push(node.children());
        }
    }
    for id in omit {
        document.tree.get_mut(id).unwrap().detach();
    }
    let body = ElementRef::wrap(document.tree.get(id).unwrap()).unwrap();
    if format == WebFetchFormat::Markdown {
        htmd::HtmlToMarkdown::builder()
            .options(htmd::options::Options {
                bare_pre_as_code_block: true,
                pad_table_cells: false,
                ..Default::default()
            })
            // CommonMark uses inline HTML for superscripts, subscripts and MathML.
            .add_handler(
                vec!["sup", "sub", "math"],
                |_: &dyn Handlers, el: &Element| Some(el.node.html().into()),
            )
            .build()
            .convert(body.inner_html().as_str())
    } else {
        Ok(visible_text(body, reqwest::Url::parse(base).ok()))
    }
}

fn hidden(el: ElementRef<'_>) -> bool {
    matches!(
        el.value().name(),
        "head" | "script" | "style" | "noscript" | "template" | "nav"
    ) || el.attr("hidden").is_some()
        || el
            .attr("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        || el.attr("role") == Some("navigation")
}

fn line_break(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn visible_text(root: ElementRef<'_>, base: Option<reqwest::Url>) -> String {
    let mut out = String::new();
    let mut stack = vec![(root.children(), false, None, None::<reqwest::Url>)];
    while let Some((children, pre, suffix, href)) = stack.last_mut() {
        let Some(node) = children.next() else {
            if let Some(url) = href.as_ref() {
                out.push_str(" (");
                out.push_str(url.as_str());
                out.push(')');
            }
            match suffix {
                Some('\n') => line_break(&mut out),
                Some(ch) => out.push(*ch),
                None => {}
            }
            stack.pop();
            continue;
        };
        if let Node::Text(text) = node.value() {
            if *pre {
                out.push_str(text);
            } else {
                for ch in text.chars() {
                    if ch.is_whitespace() {
                        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                            out.push(' ');
                        }
                    } else {
                        out.push(ch);
                    }
                }
            }
        } else if let Some(el) = ElementRef::wrap(node) {
            let name = el.value().name();
            match name {
                "math" => {
                    // Preserve grouping even when the author supplied no text alternative.
                    if let Some(alt) = el.attr("alttext") {
                        out.push_str(alt);
                    } else {
                        out.push_str(&el.html());
                    }
                    continue;
                }
                "img" => {
                    out.push_str(el.attr("alt").unwrap_or_default());
                    continue;
                }
                _ => {}
            }
            let block = matches!(
                name,
                "address"
                    | "article"
                    | "blockquote"
                    | "br"
                    | "div"
                    | "dt"
                    | "dd"
                    | "figcaption"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "hr"
                    | "li"
                    | "p"
                    | "pre"
                    | "section"
                    | "td"
                    | "th"
                    | "tr"
            );
            let suffix = if block {
                line_break(&mut out);
                Some('\n')
            } else if matches!(name, "sup" | "sub") {
                out.push_str(if name == "sup" { "^(" } else { "_(" });
                Some(')')
            } else {
                None
            };
            let in_pre = *pre || name == "pre";
            let href = (name == "a")
                .then(|| el.attr("href"))
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('#'))
                .and_then(|s| base.as_ref()?.join(s).ok())
                .filter(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.as_str().len() <= 2048
                });
            stack.push((el.children(), in_pre, suffix, href));
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_resolves_page_links_without_following_or_disclosing_unsafe_targets() {
        let page = Html::parse_document(
            r##"<p><a href="../download/"><b>Install</b></a> <a href="#more">Details</a></p>
                <a href="javascript:void(0)">Action</a>
                <a href="https://private:secret@site.example/">Account</a>
                <a hidden href="/hidden">Hidden</a>"##,
        );
        let text = render(
            page,
            WebFetchFormat::Text,
            "https://site.example/docs/start",
        )
        .unwrap();
        assert!(text.contains("Install (https://site.example/download/)"));
        for excluded in ["javascript:", "secret", "/hidden", "#more"] {
            assert!(!text.contains(excluded));
        }
    }
}
