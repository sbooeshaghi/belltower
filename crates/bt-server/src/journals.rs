//! Private chats keep their original execution scope when a host gains isolation.
use super::{ApiError, AppState, identity};
use axum::{
    Json, Router,
    extract::{Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use bt_protocol::ListSessionsResponse;
use serde::Deserialize;
use std::sync::Arc;
use tower::ServiceExt;

#[derive(Clone)]
pub(super) struct Journals(Arc<Vec<(AppState, Router)>>);

pub(super) fn route(app: Router, primary: &AppState, secondary: Vec<(AppState, Router)>) -> Router {
    if secondary.is_empty() {
        return app;
    }
    // Dispatch before axum captures path parameters in either API router.
    Router::new()
        .fallback_service(app)
        .layer(middleware::from_fn_with_state(
            (primary.clone(), Journals(Arc::new(secondary))),
            route_session,
        ))
}

async fn route_session(
    State((primary, others)): State<(AppState, Journals)>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if matches!(path, "/chats" | "/sessions") {
        request.extensions_mut().insert(others);
        return next.run(request).await;
    }
    let Some(id) = path
        .strip_prefix("/sessions/")
        .and_then(|path| path.split('/').next())
        .and_then(|id| id.parse::<bt_core::SessionId>().ok())
    else {
        return next.run(request).await;
    };
    // Each router enforces its own policy. Don't probe journals for an
    // unauthenticated request before it reaches that check.
    let headers = request.headers();
    if !identity::bearer(headers, &primary.token) && !identity::gateway(headers) {
        return next.run(request).await;
    }
    let mut selected = None;
    for (state, routes) in others.0.iter() {
        match state.runtime.load_session(id) {
            Ok(Some(_)) if selected.is_some() => return StatusCode::CONFLICT.into_response(),
            Ok(Some(_)) => selected = Some(routes),
            Ok(None) => (),
            Err(error) => return ApiError(error).into_response(),
        }
    }
    let Some(routes) = selected else {
        return next.run(request).await;
    };
    match primary.runtime.load_session(id) {
        Ok(None) => routes
            .clone()
            .oneshot(request)
            .await
            .expect("infallible router"),
        Ok(Some(_)) => StatusCode::CONFLICT.into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ChatListQuery {
    activity_for: Option<bt_core::ParticipantName>,
}

pub(super) async fn list_chats(
    State(state): State<AppState>,
    secondary: Option<axum::Extension<Journals>>,
    Query(query): Query<ChatListQuery>,
) -> Result<Json<ListSessionsResponse>, ApiError> {
    let mut sessions = state.runtime.list_chats()?;
    let mut activity = query
        .activity_for
        .as_ref()
        .map(|p| state.runtime.chat_activity(p))
        .transpose()?;
    if let Some(axum::Extension(others)) = secondary {
        for (other, _) in others.0.iter() {
            sessions.extend(other.runtime.list_chats()?);
            if let (Some(map), Some(p)) = (&mut activity, &query.activity_for) {
                let more = other.runtime.chat_activity(p)?;
                map.incoming.extend(more.incoming);
                map.agent_replies.extend(more.agent_replies);
                map.empty.extend(more.empty);
            }
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    }
    let (incoming, agent_replies, empty) = activity
        .map(|a| (Some(a.incoming), Some(a.agent_replies), a.empty))
        .unwrap_or_default();
    Ok(Json(ListSessionsResponse {
        sessions,
        incoming,
        agent_replies,
        empty,
    }))
}

pub(super) async fn list_sessions(
    State(state): State<AppState>,
    secondary: Option<axum::Extension<Journals>>,
) -> Result<Json<ListSessionsResponse>, ApiError> {
    let mut sessions = state.runtime.list_sessions()?;
    if let Some(axum::Extension(others)) = secondary {
        for (other, _) in others.0.iter() {
            sessions.extend(other.runtime.list_sessions()?);
        }
        sessions.sort_by_key(|s| s.created_at);
    }
    Ok(Json(ListSessionsResponse {
        sessions,
        incoming: None,
        agent_replies: None,
        empty: vec![],
    }))
}
