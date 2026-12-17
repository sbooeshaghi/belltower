//! Installation administration for an explicitly enabled local web server.
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State, rejection::JsonRejection},
    http::{HeaderMap, Method, StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bt_core::BelltowerConfig;
use bt_readiness::installation_keys::{KeyAction, KeyError, KeyKind, manage_if_current};
use serde_json::json;
use std::{collections::BTreeMap, net::IpAddr, sync::Arc};

pub(super) fn router(token: String, port: u16) -> Router {
    Router::new()
        .route("/api/admin/credentials", get(list))
        .route("/api/admin/credentials/custom", post(custom))
        .route("/api/admin/credentials/{kind}/{id}/{action}", post(change))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .route_layer(middleware::from_fn_with_state(
            (Arc::new(token), port),
            authorize,
        ))
}

pub(super) fn local_origin(headers: &HeaderMap, method: &Method, port: u16) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let Ok(address) = host.parse::<Authority>() else {
        return false;
    };
    let name = address.host().trim_start_matches('[').trim_end_matches(']');
    if address.port_u16().unwrap_or(80) != port
        || !(name.eq_ignore_ascii_case("localhost")
            || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
    {
        return false;
    }
    match headers.get(header::ORIGIN) {
        Some(origin) => origin.as_bytes() == format!("http://{host}").as_bytes(),
        None => method == Method::GET || method == Method::HEAD,
    }
}

async fn authorize(
    State((token, port)): State<(Arc<String>, u16)>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = if !local_origin(request.headers(), request.method(), port) {
        StatusCode::FORBIDDEN.into_response()
    } else if !super::identity::bearer(request.headers(), &token) {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        next.run(request).await
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

async fn execute(action: KeyAction<'_>, scope: Option<&str>) -> Response {
    let result = match BelltowerConfig::load(None) {
        Ok(config) => manage_if_current(&config, action, scope).await,
        Err(_) => Err(KeyError::Unavailable),
    };
    match result {
        Ok(public) => Json(public).into_response(),
        Err(error) => {
            let status = match error {
                KeyError::Unknown => StatusCode::NOT_FOUND,
                KeyError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
                KeyError::ReadOnly | KeyError::ApprovalMismatch => StatusCode::CONFLICT,
                _ => StatusCode::BAD_REQUEST,
            };
            (status, Json(json!({"message": error.to_string()}))).into_response()
        }
    }
}

async fn list() -> Response {
    execute(KeyAction::List, None).await
}

async fn custom(body: Result<Json<serde_json::Value>, JsonRejection>) -> Response {
    match body {
        Ok(Json(body)) => execute(KeyAction::Custom(&body), None).await,
        Err(error) => error.status().into_response(),
    }
}

async fn change(
    Path((kind, id, action)): Path<(String, String, String)>,
    body: Result<Json<BTreeMap<String, String>>, JsonRejection>,
) -> Response {
    let kind = match kind.as_str() {
        "model" => KeyKind::Model,
        "search" => KeyKind::Search,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mut body = match body {
        Ok(Json(body)) => body,
        Err(error) => return error.status().into_response(),
    };
    let scope = body.remove("if_scope");
    let action = match (action.as_str(), body.len(), body.get("key")) {
        ("set", 1, Some(key)) => KeyAction::Set(kind, &id, key),
        ("connect", 1, Some(key)) if kind == KeyKind::Model => {
            KeyAction::ConnectModel(&id, Some(key))
        }
        ("connect", 0, _) if kind == KeyKind::Model => KeyAction::ConnectModel(&id, None),
        ("allow", 0, _) => KeyAction::Allow(kind, &id),
        ("disconnect", 0, _) => KeyAction::Disconnect(kind, &id),
        ("test", 0, _) => KeyAction::Test(kind, &id),
        #[cfg(target_os = "macos")]
        ("unlock", 0, _) => KeyAction::Unlock(kind, &id),
        ("remove", 0, _) => KeyAction::Remove(kind, &id),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    execute(action, scope.as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_separate_administrator_token_can_open_settings() {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let app = router("admin-fixture".into(), addr.port());
        let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
        let client = reqwest::Client::new();
        let origin = format!("http://{addr}");
        let url = format!("{origin}/api/admin/credentials/model/unknown/test");
        let request = |token: &str| client.post(&url).bearer_auth(token).json(&json!({}));
        let member = request("workspace-member")
            .header(header::ORIGIN, &origin)
            .send()
            .await
            .unwrap();
        assert_eq!(member.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(member.headers()[header::CACHE_CONTROL], "no-store");
        for foreign in [None, Some("http://example.org")] {
            let mut draft = request("admin-fixture");
            if let Some(value) = foreign {
                draft = draft.header(header::ORIGIN, value);
            }
            assert_eq!(draft.send().await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        // A malformed body stops after authorization, before opening an operator's store.
        let admin = client
            .post(&url)
            .bearer_auth("admin-fixture")
            .header(header::ORIGIN, &origin)
            .json(&json!({"unknown": "private-fixture"}))
            .send()
            .await
            .unwrap();
        assert_eq!(admin.status(), StatusCode::BAD_REQUEST);
        assert!(!admin.text().await.unwrap().contains("private-fixture"));
        server.abort();
    }
}
