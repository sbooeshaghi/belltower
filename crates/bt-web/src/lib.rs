#![forbid(unsafe_code)]

use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

pub const KATEX_JS: &str = include_str!("workspace/katex.mjs");

pub const PROSE_JS: &str = include_str!("workspace/prose.mjs");

pub const MENTIONS_JS: &str = include_str!("workspace/mentions.mjs");

fn asset(mime: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; img-src 'self' blob: data:; media-src blob:; frame-src blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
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
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("workspace/index.html"),
                )
            }),
        )
        .route(
            "/workspace.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_str!("workspace/style.css"),
                )
            }),
        )
        .route(
            "/workspace/{file}",
            get(|Path(file): Path<String>| async move {
                let body = match file.as_str() {
                    "app.mjs" => include_str!("workspace/app.mjs"),
                    "dom.mjs" => include_str!("workspace/dom.mjs"),
                    "model-picker.mjs" => include_str!("workspace/model-picker.mjs"),
                    "preview.mjs" => include_str!("workspace/preview.mjs"),
                    "mentions.mjs" => MENTIONS_JS,
                    "prose.mjs" => PROSE_JS,
                    "katex.mjs" => KATEX_JS,
                    "live.mjs" => include_str!("workspace/live.mjs"),
                    "file-browser.mjs" => include_str!("workspace/file-browser.mjs"),
                    "files.mjs" => include_str!("workspace/files.mjs"),
                    "thread.mjs" => include_str!("workspace/thread.mjs"),
                    _ => return StatusCode::NOT_FOUND.into_response(),
                };
                asset("text/javascript; charset=utf-8", body)
            }),
        )
}
