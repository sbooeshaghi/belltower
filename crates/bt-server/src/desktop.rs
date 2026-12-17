//! A private, parent-owned instance. Nothing here is mounted on a shared host.
use super::{ApiError, AppState, admin_credentials};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{Read, Write},
    sync::Arc,
};
use uuid::Uuid;

struct Access {
    port: u16,
    launch: String,
    user: Arc<String>,
    admin: String,
}

// The server sends a launch secret through a pipe. The app returns it on the first request.
// A dedicated, nonpersistent WebView holds the cookie. Neither API token enters JS.
async fn authorize(
    State(access): State<Arc<Access>>,
    mut request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    if !admin_credentials::local_origin(headers, request.method(), access.port)
        || headers[header::HOST] != format!("127.0.0.1:{}", access.port)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = request.uri().path();
    let launch = request.method() == Method::GET
        && path == "/workspace"
        && headers
            .get("x-belltower-launch")
            .is_some_and(|v| v == access.launch.as_str());
    let cookie = format!("bt_desktop={}", access.launch);
    if !launch
        && !headers
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.split(';').any(|part| part.trim() == cookie))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let asset = request.method() == Method::GET
        && (matches!(path, "/workspace" | "/workspace.css" | "/api/workspace")
            || path.starts_with("/workspace/"));
    if !asset {
        if headers
            .get("x-belltower-workspace")
            .is_none_or(|v| v != "1")
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        let token = if path.starts_with("/api/admin/credentials") {
            &access.admin
        } else {
            &access.user
        };
        request.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
    }
    let mut response = next.run(request).await;
    if launch {
        response.headers_mut().insert(
            header::SET_COOKIE,
            format!("{cookie}; HttpOnly; SameSite=Strict; Path=/")
                .parse()
                .unwrap(),
        );
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

#[derive(Deserialize)]
struct Preference {
    kind: String,
    id: String,
}

async fn select_provider(
    Json(Preference { kind, id }): Json<Preference>,
) -> Result<StatusCode, ApiError> {
    let config = bt_core::BelltowerConfig::load(None)?;
    match kind.as_str() {
        "model" => {
            let Some(connection) = config
                .connections
                .iter()
                .find(|c| c.id.0 == id && bt_providers::connection_supported(c))
            else {
                return Ok(StatusCode::BAD_REQUEST);
            };
            bt_core::persist_default_connection(&connection.id)?;
        }
        "search" if config.web.backends.iter().any(|b| b.enabled && b.id == id) => {
            bt_core::persist_web_search_backend(&id)?;
        }
        _ => return Ok(StatusCode::BAD_REQUEST),
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A private view may have several account-bound journals. Only creation uses
/// an explicit location. Every subsequent operation follows the recorded ID,
/// including terminal requests, child sessions and interrupted-turn recovery.
#[derive(Clone)]
pub(super) struct Journals(pub Arc<Vec<(AppState, Router)>>);

async fn route_session(
    State(others): State<Journals>,
    mut request: Request,
    next: Next,
) -> Response {
    use tower::ServiceExt;
    if request.uri().path() == "/chats" {
        request.extensions_mut().insert(others.clone());
    }
    if let Some(id) = request
        .uri()
        .path()
        .strip_prefix("/sessions/")
        .and_then(|path| path.split('/').next())
        .and_then(|id| id.parse::<bt_core::SessionId>().ok())
    {
        for (state, routes) in others.0.iter() {
            match state.runtime.load_session(id) {
                Ok(Some(_)) => {
                    return routes
                        .clone()
                        .oneshot(request)
                        .await
                        .expect("infallible router");
                }
                Ok(None) => (),
                Err(error) => return ApiError(error).into_response(),
            }
        }
    }
    next.run(request).await
}

pub(super) async fn serve(
    listener: tokio::net::TcpListener,
    app: Router,
    state: AppState,
    secondary: Vec<(AppState, Router)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let port = listener.local_addr()?.port();
    let workspace = state.runtime.workspace();
    let root = match workspace.container_root() {
        Some(root) => camino::Utf8PathBuf::from(root),
        None => camino::Utf8PathBuf::try_from(std::env::current_dir()?)?,
    };
    let project_base = axum::Extension(root.clone());
    let access = Arc::new(Access {
        port,
        launch: Uuid::new_v4().to_string(),
        user: state.token.clone(),
        admin: Uuid::new_v4().to_string(),
    });
    let host_folders = secondary
        .iter()
        .any(|(s, _)| matches!(s.runtime.workspace(), bt_workspace::Workspace::Local));
    let journals = Journals(Arc::new(secondary));
    // Dispatch *before* axum captures path parameters in either API router.
    let app = Router::new()
        .fallback_service(app)
        .layer(middleware::from_fn_with_state(journals, route_session))
        .merge(bt_web::router())
        .merge(admin_credentials::router(access.admin.clone(), port))
        .route("/api/desktop/preference", post(select_provider))
        .route("/api/workspace", get(move || async move {
            let config = state.provider_settings()?;
            Ok::<_, ApiError>(Json(json!({"live":true, "desktop":true, "name":bt_auth::account::active().map(|i|&i.name), "subject":bt_auth::account::active().map(|i|&i.subject), "project_root":root,
                "host_folders":host_folders,"model_only":state.runtime.workspace().model_only(),"sandbox":state.runtime.workspace().container_id().is_some(),"local_key_management":true, "default_connection":config.defaults.default_connection,
                "search_backend":config.web.search_backend})))
        }))
        .layer(project_base)
        .layer(middleware::from_fn_with_state(access.clone(), authorize));

    let (stop, closed) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0]);
        let _ = stop.send(());
    });
    writeln!(
        std::io::stdout(),
        "{}",
        json!({"port":port, "secret":access.launch})
    )?;
    std::io::stdout().flush()?;
    tokio::select! {
        result = axum::serve(listener, app.layer(middleware::from_fn(super::identity::verified))) => result?,
        _ = closed => (),
    }
    Ok(())
}
