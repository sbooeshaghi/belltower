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

// An interrupted worker exchange can lose the acknowledgment after publication.
// A known rejection (including a name conflict) is safe to report as such.
fn upload_result(result: io::Result<()>, path: &str) -> (Response, serde_json::Value) {
    let mut response = match result {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(error) => file_error(error),
    };
    let status = response.status();
    let mut output = serde_json::json!({"status":status.as_u16(), "path":path});
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        output["outcome"] = "unknown".into();
        response = upload_failure(status);
    }
    (response, output)
}

// A receipt failure cannot undo a published file. Preserve what the worker
// confirmed and never ask the caller to repeat a write blindly.
fn upload_failure(status: StatusCode) -> Response {
    let (outcome, message) = match status {
        StatusCode::CREATED => (
            "created",
            "File saved. There was a problem recording the upload. Check the folder before trying again.",
        ),
        StatusCode::INTERNAL_SERVER_ERROR => (
            "unknown",
            "Upload unconfirmed. Check the folder before trying again.",
        ),
        _ => (
            "rejected",
            "Upload rejected. There was a problem recording the attempt.",
        ),
    };
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "message":message, "outcome":outcome })),
    )
        .into_response()
}

#[tokio::test]
async fn receipt_failure_preserves_the_upload_outcome() {
    for (status, expected) in [
        (StatusCode::CREATED, "created"),
        (StatusCode::INTERNAL_SERVER_ERROR, "unknown"),
        (StatusCode::CONFLICT, "rejected"),
    ] {
        let response = upload_failure(status);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(error["outcome"], expected);
        if expected != "rejected" {
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains("Check the folder")
            );
        }
    }
}

#[test]
fn lost_upload_acknowledgment_is_distinct_from_a_rejected_write() {
    let (reply, output) = upload_result(Err(io::ErrorKind::TimedOut.into()), "a.csv");
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(output["outcome"], "unknown");
    let (reply, output) = upload_result(Err(io::ErrorKind::AlreadyExists.into()), "a.csv");
    assert_eq!(reply.status(), StatusCode::CONFLICT);
    assert!(output.get("outcome").is_none());
}

pub(super) async fn upload(
    State(state): State<AppState>,
    Path(id): Path<SessionId>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, super::ApiError> {
    use bt_core::{ToolCallId, ToolOperationContext, ToolOperationInitiator, ToolResultEnvelope};
    use sha2::{Digest, Sha256};
    let actor = super::identity::verified_actor(&headers)?;
    let session = require_session(&state, id)?;
    let branch = state
        .runtime
        .default_branch(id)?
        .ok_or_else(|| super::not_found_error("branch"))?
        .branch_id;
    if let Err(error) = bt_workspace::Workspace::validate_upload(&query.path, body.len()) {
        return Ok(file_error(error));
    }
    let call = ToolCallId::new(format!("operator-{}", uuid::Uuid::new_v4()));
    let name = "upload_file";
    let metadata = serde_json::json!({
        "participant":actor, "path":query.path, "size_bytes":body.len(),
        "sha256":format!("{:x}", Sha256::digest(&body)),
    });
    state.runtime.record_tool_operation_request_transition(
        id,
        branch,
        call.clone(),
        name.into(),
        metadata,
        ToolOperationContext {
            initiator: ToolOperationInitiator::Human,
            is_read_only: Some(false),
            ..Default::default()
        },
        None,
    )?;
    // The HTTP client may disappear while the worker is publishing the file.
    let task = tokio::spawn(async move {
        let write = state
            .runtime
            .workspace()
            .create_file(&session.project_root, &query.path, body.to_vec())
            .await;
        let (response, output) = upload_result(write, &query.path);
        let status = response.status();
        let result = ToolResultEnvelope {
            call_id: call,
            tool_name: name.into(),
            is_error: !status.is_success(),
            output,
            images: Vec::new(),
            duration_ms: None,
        };
        if let Err(error) = super::operator_routes::finish_operator_tool(
            &state,
            id,
            branch,
            result,
            name,
            query.path,
            status.to_string(),
        ) {
            tracing::error!(error = %error.0, session = %id, "could not record upload normally");
            return upload_failure(status);
        }
        response
    });
    Ok(task.await.unwrap_or_else(|error| {
        tracing::error!(%error, session = %id, "upload task failed");
        upload_failure(StatusCode::INTERNAL_SERVER_ERROR)
    }))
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
