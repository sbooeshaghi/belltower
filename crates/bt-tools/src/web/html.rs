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

pub(super) fn render(mut document: Html, format: WebFetchFormat) -> std::io::Result<String> {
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
        Ok(visible_text(body))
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

fn visible_text(root: ElementRef<'_>) -> String {
    let mut out = String::new();
    let mut stack = vec![(root.children(), false, None)];
    while let Some((children, pre, suffix)) = stack.last_mut() {
        let Some(node) = children.next() else {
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
            stack.push((el.children(), in_pre, suffix));
        }
    }
    out.trim().to_owned()
}
