use super::{AppState, require_session};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use bt_core::SessionId;
use serde::Deserialize;
use std::io;

#[derive(Deserialize)]
pub(super) struct FileQuery {
    path: String,
    download: Option<String>,
}

fn file_error(error: io::Error) -> Response {
    let (status, message) = match error.kind() {
        io::ErrorKind::FileTooLarge => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Folder exceeds the workspace download limit.",
        ),
        io::ErrorKind::StorageFull => (
            StatusCode::INSUFFICIENT_STORAGE,
            "Storage limit reached. The host owner can adjust limits in Settings → Hosts.",
        ),
        io::ErrorKind::AlreadyExists => (
            StatusCode::CONFLICT,
            "A file with this name already exists.",
        ),
        io::ErrorKind::InvalidInput => (
            StatusCode::BAD_REQUEST,
            "Choose a valid workspace file name.",
        ),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => (
            StatusCode::NOT_FOUND,
            "File is unavailable in this workspace.",
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not access the workspace file.",
        ),
    };
    (status, Json(serde_json::json!({"message":message}))).into_response()
}

pub(super) async fn preview(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
) -> Response {
    let session = match require_session(&state, id) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    if let Some(kind) = query.download.as_deref() {
        let folder = match kind {
            "folder" => true,
            "file" => false,
            _ => return file_error(io::ErrorKind::InvalidInput.into()),
        };
        let file = match state
            .runtime
            .workspace()
            .download_file(&session.project_root, &query.path, folder)
            .await
        {
            Ok(file) => file,
            Err(error) => return file_error(error),
        };
        return (
            [
                (header::CONTENT_DISPOSITION, "attachment"),
                (header::CACHE_CONTROL, "private, no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::CONTENT_TYPE,
                    if folder {
                        "application/zip"
                    } else {
                        "application/octet-stream"
                    },
                ),
            ],
            super::exports::file_body(file),
        )
            .into_response();
    }
    let known = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match state
        .runtime
        .workspace()
        .preview_file(&session.project_root, &query.path, known)
        .await
    {
        Ok(file) if file.etag == known => (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, file.etag),
                (header::CACHE_CONTROL, "private, no-store".into()),
            ],
        )
            .into_response(),
        Ok(file) => (
            [
                (header::ETAG, file.etag),
                (header::CONTENT_TYPE, "application/octet-stream".into()),
                (header::CONTENT_DISPOSITION, "attachment".into()),
                (header::CACHE_CONTROL, "private, no-store".into()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
                (
                    axum::http::HeaderName::from_static("x-workspace-file-size"),
                    file.size.to_string(),
                ),
            ],
            file.bytes,
        )
            .into_response(),
        Err(e) => file_error(e),
    }
}

pub(super) async fn upload(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    Query(query): Query<FileQuery>,
    body: Bytes,
) -> Response {
    let session = match require_session(&state, id) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    match state
        .runtime
        .workspace()
        .create_file(&session.project_root, &query.path, body.to_vec())
        .await
    {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(e) => file_error(e),
    }
}

#[derive(Deserialize)]
pub(super) struct DirectoryQuery {
    #[serde(default)]
    path: String,
    #[serde(default)]
    after: String,
}

pub(super) async fn storage(State(state): State<AppState>) -> Response {
    match state.runtime.workspace().storage_status().await {
        Ok(Some(status)) => Json(status).into_response(),
        Ok(None) => StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

pub(super) async fn update_storage(
    State(state): State<AppState>,
    super::ApiJson(limits): super::ApiJson<bt_core::StorageLimits>,
) -> Response {
    match state.runtime.workspace().set_storage_limits(limits).await {
        Ok(()) => storage(State(state)).await,
        Err(e) => match e.kind() {
            io::ErrorKind::InvalidInput => StatusCode::BAD_REQUEST.into_response(),
            io::ErrorKind::Unsupported => StatusCode::UNPROCESSABLE_ENTITY.into_response(),
            _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
    }
}

/// Browse a mounted workspace before the first chat exists. Never expose the controller filesystem.
pub(super) async fn projects(
    State(state): State<AppState>,
    Query(query): Query<DirectoryQuery>,
) -> Response {
    match state
        .runtime
        .workspace()
        .project_folders(&query.path, &query.after)
        .await
    {
        Ok((entries, more)) => {
            let after = more.then(|| entries.last().cloned()).flatten();
            let folders: Vec<_> = entries
                .into_iter()
                .filter_map(|name| name.strip_suffix('/').map(str::to_owned))
                .collect();
            Json(serde_json::json!({"folders":folders,"after":after})).into_response()
        }
        Err(e) => file_error(e),
    }
}

pub(super) async fn directory(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    Query(query): Query<DirectoryQuery>,
) -> Response {
    let session = match require_session(&state, id) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    match state
        .runtime
        .workspace()
        .directory(&session.project_root, &query.path, &query.after)
        .await
    {
        Ok((entries, more)) => {
            Json(serde_json::json!({"entries":entries,"more":more})).into_response()
        }
        Err(e) => file_error(e),
    }
}
