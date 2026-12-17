//! Read-only HTTP views of the session journal for workspace chats.
use super::{ApiError, AppState, not_found_error, require_session};
use axum::Json;
use axum::extract::{Path, Query, State};
use bt_core::{BelltowerError, SessionId};
use bt_protocol::ChatSearchResponse;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct ChatSearchQuery {
    q: String,
    before: Option<i64>,
}

pub(super) async fn search(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    Query(parameters): Query<ChatSearchQuery>,
) -> Result<Json<ChatSearchResponse>, ApiError> {
    require_session(&state, session_id)?;
    let query = parameters.q.trim();
    if query.is_empty() || query.chars().count() > 512 {
        return Err(BelltowerError::Protocol("Search for 1–512 characters.".into()).into());
    }
    let query = query.to_owned();
    let (results, older) = tokio::task::spawn_blocking(move || {
        state
            .runtime
            .search_chat_page(session_id, &query, parameters.before)
    })
    .await
    .map_err(|error| BelltowerError::Runtime(format!("could not search chat: {error}")))??;
    Ok(Json(ChatSearchResponse { results, older }))
}

#[derive(Deserialize)]
pub(super) struct ChatHistoryQuery {
    through: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct ChatTarget {
    session_id: SessionId,
    branch_id: Option<bt_core::BranchId>,
}

pub(super) async fn window(
    State(state): State<AppState>,
    Path(ChatTarget {
        session_id,
        branch_id,
    }): Path<ChatTarget>,
    Query(query): Query<ChatHistoryQuery>,
) -> Result<Json<bt_protocol::ChatWindowResponse>, ApiError> {
    require_session(&state, session_id)?;
    if let Some(branch) = branch_id {
        super::require_branch(&state, session_id, branch, "branch")?;
    }
    let runtime = state.runtime.clone();
    let page = tokio::task::spawn_blocking(move || {
        runtime.chat_window(session_id, branch_id, query.through)
    })
    .await
    .map_err(|e| bt_core::BelltowerError::Runtime(format!("could not read chat: {e}")))??;
    Ok(Json(page))
}

pub(super) async fn source(
    State(state): State<AppState>,
    Path((session_id, event_id)): Path<(SessionId, bt_core::EventId)>,
) -> Result<Json<bt_core::EventEnvelope>, ApiError> {
    require_session(&state, session_id)?;
    let runtime = state.runtime.clone();
    let event =
        tokio::task::spawn_blocking(move || runtime.chat_display_source(session_id, event_id))
            .await
            .map_err(|e| {
                bt_core::BelltowerError::Runtime(format!("could not read chat source: {e}"))
            })??;
    Ok(Json(event.ok_or_else(|| not_found_error("chat event"))?))
}

pub(super) async fn history(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    Query(query): Query<ChatHistoryQuery>,
) -> Result<Json<bt_protocol::ChatHistoryResponse>, ApiError> {
    require_session(&state, session_id)?;
    let page = state.runtime.chat_history(session_id, query.through)?;
    Ok(Json(bt_protocol::ChatHistoryResponse {
        events: page.items,
        cursor: page.newest_seq_id.unwrap_or(0),
        older: page.oldest_seq_id,
    }))
}
