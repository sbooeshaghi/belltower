//! Bounded HTML source acquisition and visible-text extraction for direct HTTP.
use bt_core::WebFetchFormat;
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

pub(super) fn read(source: &str, extract_body: bool) -> (Option<String>, Option<String>) {
    static TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("head title").unwrap());
    static MAIN: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse("main, [role=main]").unwrap());
    static ARTICLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("article").unwrap());
    static BODY: LazyLock<Selector> = LazyLock::new(|| Selector::parse("body").unwrap());
    let document = Html::parse_document(source);
    let title = document
        .select(&TITLE)
        .next()
        .map(|el| {
            el.text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty());
    let body = extract_body.then(|| {
        // Multiple articles can be siblings. Use the body to preserve them all.
        for selector in [&*MAIN, &*ARTICLE] {
            let mut matches = document.select(selector).filter(|el| {
                !std::iter::once(*el)
                    .chain(el.ancestors().filter_map(ElementRef::wrap))
                    .any(hidden)
            });
            if let Some(el) = matches.next()
                && matches.next().is_none()
            {
                let text = visible_text(el);
                if !text.is_empty() {
                    return text;
                }
            }
        }
        document
            .select(&BODY)
            .next()
            .filter(|el| !hidden(*el))
            .map(visible_text)
            .unwrap_or_default()
    });
    (title, body)
}

fn hidden(el: ElementRef<'_>) -> bool {
    matches!(
        el.value().name(),
        "head" | "script" | "style" | "noscript" | "template" | "nav" | "footer"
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

fn visible_text(root: ElementRef<'_>) -> String {
    let mut out = String::new();
    let mut stack = vec![(root.children(), false, false)];
    while let Some((children, pre, block)) = stack.last_mut() {
        let Some(node) = children.next() else {
            if *block {
                line_break(&mut out);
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
        } else if let Some(el) = ElementRef::wrap(node)
            && !hidden(el)
        {
            let name = el.value().name();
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
            if block {
                line_break(&mut out);
            }
            let in_pre = *pre || name == "pre";
            stack.push((el.children(), in_pre, block));
        }
    }
    out.trim().to_owned()
}
