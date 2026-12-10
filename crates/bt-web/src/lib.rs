#![forbid(unsafe_code)]

use axum::{
    Router,
    body::Body,
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

pub const KATEX_JS: &str = include_str!("workspace/katex.mjs");

pub const PROSE_JS: &str = include_str!("workspace/prose.mjs");

pub const MENTIONS_JS: &str = include_str!("workspace/mentions.mjs");
pub const AGENT_GRAPH_JS: &str = include_str!("workspace/agent-graph.mjs");
pub const AGENT_GRAPH_CSS: &str = include_str!("workspace/agent-graph.css");

async fn asset(mime: &'static str, name: &str, embedded: &'static str) -> Response {
    let body = if cfg!(debug_assertions) && std::env::var("BELLTOWER_WEB_DEV").as_deref() == Ok("1")
    {
        // The router only passes names of shipped assets.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/workspace")
            .join(name);
        match tokio::fs::read(path).await {
            Ok(bytes) => Body::from(bytes),
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    } else {
        Body::from(embedded)
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; media-src blob:; frame-src blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
            ),
        ],
        body,
    )
        .into_response()
}

/// Static client only. The host supplies the data source and handles access.
pub fn router() -> Router {
    Router::new()
        .route(
            "/workspace",
            get(|| {
                asset(
                    "text/html; charset=utf-8",
                    "index.html",
                    include_str!("workspace/index.html"),
                )
            }),
        )
        .route(
            "/workspace.css",
            get(|| {
                asset(
                    "text/css; charset=utf-8",
                    "style.css",
                    include_str!("workspace/style.css"),
                )
            }),
        )
        .route(
            "/workspace/{file}",
            get(|Path(file): Path<String>| async move {
                if file == "agent-graph.css" {
                    return asset(
                        "text/css; charset=utf-8",
                        "agent-graph.css",
                        AGENT_GRAPH_CSS,
                    )
                    .await;
                }
                if file == "xterm.css" {
                    return asset(
                        "text/css; charset=utf-8",
                        "xterm.css",
                        include_str!("workspace/xterm.css"),
                    )
                    .await;
                }
                let body = match file.as_str() {
                    "terminal.mjs" => include_str!("workspace/terminal.mjs"),
                    "xterm-fit.mjs" => include_str!("workspace/xterm-fit.mjs"),
                    "xterm.mjs" => include_str!("workspace/xterm.mjs"),
                    "app.mjs" => include_str!("workspace/app.mjs"),
                    "agent-graph.mjs" => AGENT_GRAPH_JS,
                    "settings.mjs" => include_str!("workspace/settings.mjs"),
                    "provider-keys.mjs" => include_str!("workspace/provider-keys.mjs"),
                    "dom.mjs" => include_str!("workspace/dom.mjs"),
                    "model-picker.mjs" => include_str!("workspace/model-picker.mjs"),
                    "preview.mjs" => include_str!("workspace/preview.mjs"),
                    "direct-messages.mjs" => include_str!("workspace/direct-messages.mjs"),
                    "notifications.mjs" => include_str!("workspace/notifications.mjs"),
                    "mentions.mjs" => MENTIONS_JS,
                    "prose.mjs" => PROSE_JS,
                    "katex.mjs" => KATEX_JS,
                    "live.mjs" => include_str!("workspace/live.mjs"),
                    "chat-window.mjs" => include_str!("workspace/chat-window.mjs"),
                    "host-directory.mjs" => include_str!("workspace/host-directory.mjs"),
                    "chat-start.mjs" => include_str!("workspace/chat-start.mjs"),
                    "chat-directory.mjs" => include_str!("workspace/chat-directory.mjs"),
                    "file-browser.mjs" => include_str!("workspace/file-browser.mjs"),
                    "files.mjs" => include_str!("workspace/files.mjs"),
                    "thread.mjs" => include_str!("workspace/thread.mjs"),
                    _ => return StatusCode::NOT_FOUND.into_response(),
                };
                asset("text/javascript; charset=utf-8", &file, body).await
            }),
        )
}
