//! Local, ephemeral viewing over the same validated archive used by CLI import.
#[path = "web/chat.rs"]
mod chat;
#[path = "web/workspace.rs"]
mod workspace;
use crate::{Result, portable::review_archive};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Path, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use bt_core::SessionId;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::Semaphore;

const UPLOAD_LIMIT: usize = 256 * 1024 * 1024;
const PREVIEW_LIMIT: usize = 1024 * 1024;
struct LoadedTask {
    snapshot: String,
    json: Bytes,
    sources: BTreeMap<SessionId, Bytes>,
}
#[derive(Clone)]
struct Viewer {
    host: String,
    task: CurrentTask,
    upload: Arc<Semaphore>,
}
fn error(status: StatusCode, message: impl ToString) -> Response {
    (
        status,
        axum::Json(serde_json::json!({"error":message.to_string()})),
    )
        .into_response()
}
fn content(mime: &'static str, bytes: impl Into<Bytes>) -> Response {
    ([(header::CONTENT_TYPE, mime)], Body::from(bytes.into())).into_response()
}
async fn guard(State(state): State<Viewer>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let expected_origin = format!("http://{}", state.host);
    let allowed = headers.get(header::HOST).and_then(|h| h.to_str().ok())
        == Some(state.host.as_str())
        && headers
            .get(header::ORIGIN)
            .is_none_or(|h| h.to_str().ok() == Some(expected_origin.as_str()))
        && (matches!(request.method(), &Method::GET | &Method::HEAD)
            || headers.get("x-bt-viewer").is_some_and(|v| v == "1"));
    let response = if allowed {
        next.run(request).await
    } else {
        error(
            StatusCode::FORBIDDEN,
            "This viewer accepts local, same-origin requests only.",
        )
    };
    security_headers(response)
}

fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert("content-security-policy", HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"));
    response
}
async fn current(State(state): State<Viewer>) -> Response {
    match state.task.read().unwrap().as_ref() {
        Some(task) => content("application/json", task.json.clone()),
        None => error(StatusCode::NOT_FOUND, "Open a .bttrace to begin."),
    }
}

/// Attribute replies from completed provider calls in source order. The session's
/// current model can change after a reply, including after the last turn.
fn reply_models(
    reviewed: &crate::portable::ReviewArchive,
) -> Result<BTreeMap<SessionId, BTreeMap<&str, String>>> {
    let mut sessions = BTreeMap::new();
    for session in &reviewed.document.sessions {
        if session.harness != crate::Format::Belltower {
            continue;
        }
        let source = &reviewed.sources[&session.session_id];
        let mut turns = BTreeMap::new();
        let mut replies = BTreeMap::new();
        for entry in session.events.iter().map(|event| &event.entry) {
            let Some(turn) = entry.parent_id.as_deref() else {
                continue;
            };
            if entry.kind == "usage" && entry.title == "completion.finished" {
                let record: bt_session::SessionBundleEventRecord =
                    serde_json::from_slice(&source[entry.start..entry.end])?;
                if let bt_session::PortableEventPayload::CompletionFinished {
                    model,
                    serving_provider,
                    ..
                } = record.event.payload
                {
                    let label = serving_provider
                        .map_or_else(|| model.clone(), |name| format!("{model} · {name}"));
                    turns.insert(turn, label);
                }
            } else if entry.kind == "assistant"
                && let Some(model) = turns.get(turn)
            {
                replies.insert(entry.id.as_str(), model.clone());
            }
        }
        sessions.insert(session.session_id, replies);
    }
    Ok(sessions)
}

async fn upload(State(state): State<Viewer>, request: Request) -> Response {
    open_upload(state.upload, Some(state.task), request).await
}

type CurrentTask = Arc<RwLock<Option<Arc<LoadedTask>>>>;

async fn open_upload(
    gate: Arc<Semaphore>,
    current: Option<CurrentTask>,
    request: Request,
) -> Response {
    let permit = if current.is_some() {
        gate.try_acquire_owned().ok()
    } else {
        tokio::time::timeout(Duration::from_secs(60), gate.acquire_owned())
            .await
            .ok()
            .and_then(std::result::Result::ok)
    };
    let Some(permit) = permit else {
        return error(
            StatusCode::CONFLICT,
            "Another trace is being opened. Please wait.",
        );
    };
    if request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|size| size > UPLOAD_LIMIT as u64)
    {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Upload exceeds the 256 MiB limit.",
        );
    }
    if request
        .headers()
        .get(header::CONTENT_TYPE)
        .is_none_or(|v| v != "application/octet-stream")
    {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Upload a .bttrace file as application/octet-stream.",
        );
    }
    let body = match tokio::time::timeout(
        Duration::from_secs(60),
        to_bytes(request.into_body(), UPLOAD_LIMIT),
    )
    .await
    {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => {
            return error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Upload failed or exceeds the 256 MiB limit.",
            );
        }
        Err(_) => {
            return error(
                StatusCode::REQUEST_TIMEOUT,
                "Upload timed out. Please try again.",
            );
        }
    };
    let loaded = tokio::task::spawn_blocking(move || -> Result<(LoadedTask, tokio::sync::OwnedSemaphorePermit)> {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(&body)?;
        drop(body);
        let mut chat = chat::ChatLabels::default();
        let reviewed = review_archive(file.path(), |event| chat.observe(event))?;
        let snapshot = reviewed.report.snapshot_hash.as_ref().ok_or("missing snapshot")?.clone();
        Ok((LoadedTask {
            snapshot,
            json: serde_json::to_vec(&serde_json::json!({"document":reviewed.document,"verification":reviewed.report,"reply_models":reply_models(&reviewed)?,"chat_labels":chat,"images":reviewed.images}))?.into(),
            sources: reviewed.sources.into_iter().map(|(id, bytes)| (id, Bytes::from(bytes))).collect(),
        }, permit))
    }).await;
    match loaded {
        Ok(Ok((task, _permit))) => {
            let response = content("application/json", task.json.clone());
            if let Some(current) = current {
                *current.write().unwrap() = Some(Arc::new(task));
            }
            response
        }
        Ok(Err(e)) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Cannot open this trace: {e}"),
        ),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Trace validation failed.",
        ),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawQuery {
    start: Option<usize>,
    end: Option<usize>,
    download: Option<bool>,
}
async fn raw(
    State(state): State<Viewer>,
    Path((snapshot, session)): Path<(String, SessionId)>,
    Query(query): Query<RawQuery>,
) -> Response {
    let task = state.task.read().unwrap().clone();
    let Some(task) = task else {
        return error(StatusCode::NOT_FOUND, "No trace is open.");
    };
    if task.snapshot != snapshot {
        return error(
            StatusCode::CONFLICT,
            "The open trace changed. Reload to inspect the current task.",
        );
    }
    let Some(bytes) = task.sources.get(&session) else {
        return error(StatusCode::NOT_FOUND, "Session not in this task.");
    };
    let (start, end) = match (query.start, query.end) {
        (None, None) if query.download == Some(true) => (0, bytes.len()),
        (Some(start), Some(end)) if start <= end && end <= bytes.len() => (start, end),
        _ => {
            return error(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "Invalid source byte range.",
            );
        }
    };
    if query.download != Some(true) && end - start > PREVIEW_LIMIT {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Preview is limited to 1 MiB. Download the source for all bytes.",
        );
    }
    let mut response = content("application/octet-stream", bytes.slice(start..end));
    if query.download == Some(true) {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{session}.jsonl\"")).unwrap(),
        );
    }
    response
}
#[cfg(test)]
fn router(host: String) -> Router {
    guarded_router(host, Router::new())
}

fn guarded_router(host: String, extra: Router) -> Router {
    let state = Viewer {
        host,
        task: Arc::new(RwLock::new(None)),
        upload: Arc::new(Semaphore::new(1)),
    };
    assets()
        .merge(
            Router::new()
                .route("/api/task", get(current).post(upload))
                .route("/api/tasks/{snapshot}/sessions/{session}/raw", get(raw))
                .with_state(state.clone()),
        )
        .merge(extra)
        .layer(middleware::from_fn_with_state(state, guard))
}
fn assets() -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { content("text/html; charset=utf-8", include_str!("web/index.html")) }),
        )
        .route(
            "/app.css",
            get(|| async { content("text/css; charset=utf-8", include_str!("web/app.css")) }),
        )
        .route(
            "/app.js",
            get(|| async { content("text/javascript; charset=utf-8", include_str!("web/app.js")) }),
        )
        .route(
            "/timeline.js",
            get(|| async {
                content(
                    "text/javascript; charset=utf-8",
                    include_str!("web/timeline.mjs"),
                )
            }),
        )
        .route(
            "/submission.js",
            get(|| async {
                content(
                    "text/javascript; charset=utf-8",
                    include_str!("web/submission.mjs"),
                )
            }),
        )
        .route(
            "/katex.mjs",
            get(|| async { content("text/javascript; charset=utf-8", bt_web::KATEX_JS) }),
        )
        .route(
            "/prose.mjs",
            get(|| async { content("text/javascript; charset=utf-8", bt_web::PROSE_JS) }),
        )
        .route(
            "/mentions.mjs",
            get(|| async { content("text/javascript; charset=utf-8", bt_web::MENTIONS_JS) }),
        )
        .route(
            "/tool-format.mjs",
            get(|| async {
                content(
                    "text/javascript; charset=utf-8",
                    include_str!("web/tool-format.mjs"),
                )
            }),
        )
}

/// Embedded assets and a request-scoped upload validator for authenticated web hosts.
pub fn hosted_viewer() -> (Router, Router) {
    let uploads = Router::new()
        .route(
            "/api/task",
            axum::routing::post(
                |State(gate): State<Arc<Semaphore>>, request: Request| async move {
                    security_headers(open_upload(gate, None, request).await)
                },
            )
            .head(|| async { StatusCode::NO_CONTENT }),
        )
        .with_state(Arc::new(Semaphore::new(1)));
    (
        assets().layer(middleware::map_response(|response| async {
            security_headers(response)
        })),
        uploads,
    )
}
/// Serve an ephemeral viewer on loopback. Port zero asks the OS for a free port.
pub async fn serve(port: u16) -> Result<()> {
    serve_workspace(port, None).await
}

pub async fn serve_workspace(port: u16, manifest: Option<&std::path::Path>) -> Result<()> {
    let extra = manifest
        .map(workspace::router)
        .transpose()?
        .unwrap_or_default();
    let path = if manifest.is_some() { "/workspace" } else { "" };
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let address = listener.local_addr()?;
    println!(
        "{}",
        serde_json::json!({"viewer":format!("http://{address}{path}"),"storage":"temporary"})
    );
    std::io::stdout().flush()?;
    axum::serve(listener, guarded_router(address.to_string(), extra)).await?;
    Ok(())
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
