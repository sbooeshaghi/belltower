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
use bt_readiness::installation_keys::{
    AccountCopy, AccountTarget, KeyAction, KeyKind, account_target, install_account_copy, manage,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyGrant {
    subject: String,
    verifier: String,
    kind: KeyKind,
    id: String,
}

// Only the private server redeems an approved installation grant. The WebView
// gets the same status row as a manual save, never the account's API key.
async fn copy_key(Json(grant): Json<KeyGrant>) -> Result<Json<serde_json::Value>, StatusCode> {
    let KeyGrant {
        subject,
        verifier,
        kind,
        id,
    } = grant;
    if verifier.len() != 43
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || subject.is_empty()
        || subject.len() > 128
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let config =
        || bt_core::BelltowerConfig::load(None).map_err(|_| StatusCode::SERVICE_UNAVAILABLE);
    let target = account_target(&config()?, kind, &id).map_err(|_| StatusCode::BAD_REQUEST)?;
    let copy = redeem_key(
        "https://opensci.chat/connect/keys/redeem",
        &subject,
        &verifier,
        &target,
    )
    .await?;
    // Re-read the destination in case the endpoint changed during the request.
    let config = config()?;
    install_account_copy(&config, kind, &id, copy, None).map_err(|_| StatusCode::CONFLICT)?;
    manage(&config, KeyAction::Status(kind, &id))
        .await
        .map(Json)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

async fn redeem_key(
    url: &str,
    subject: &str,
    verifier: &str,
    target: &AccountTarget,
) -> Result<AccountCopy, StatusCode> {
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .post(url)
        .json(&json!({ "verifier": verifier, "target": target }))
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if response.status() != StatusCode::OK {
        return Err(StatusCode::FORBIDDEN);
    }
    let copy: AccountCopy = response.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    if copy.account != format!("https://orcid.org/{subject}") || &copy.target != target {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(copy)
}

pub(super) async fn serve(
    listener: tokio::net::TcpListener,
    app: Router,
    state: AppState,
) -> Result<(), Box<dyn std::error::Error>> {
    let port = listener.local_addr()?.port();
    let root = camino::Utf8PathBuf::try_from(std::env::current_dir()?)?;
    let project_base = axum::Extension(root.clone());
    let access = Arc::new(Access {
        port,
        launch: Uuid::new_v4().to_string(),
        user: state.token.clone(),
        admin: Uuid::new_v4().to_string(),
    });
    let app = app.merge(bt_web::router())
        .merge(admin_credentials::router(access.admin.clone(), port))
        .route("/api/desktop/preference", post(select_provider))
        .route("/api/desktop/account-key", post(copy_key))
        .route("/api/workspace", get(move || async move {
            let config = state.provider_settings()?;
            Ok::<_, ApiError>(Json(json!({"live":true, "desktop":true, "project_root":root,
                "local_key_management":true, "default_connection":config.defaults.default_connection,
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
        result = axum::serve(listener, app) => result?,
        _ = closed => (),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn private_grant_requires_current_account_target_and_completed_approval() {
        let target = AccountTarget {
            kind: KeyKind::Search,
            id: "exa".into(),
            provider: "exa".into(),
            endpoint: "https://api.exa.ai".into(),
        };
        let service = Router::new().route(
            "/redeem",
            post(|Json(request): Json<serde_json::Value>| async move {
                let mut target = request["target"].clone();
                match request["verifier"].as_str() {
                    Some("pending") => return StatusCode::ACCEPTED.into_response(),
                    Some("changed") => target["endpoint"] = json!("https://other.example"),
                    _ => {}
                }
                Json(json!({"target":target, "account":"https://orcid.org/user", "key":"fixture"}))
                    .into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/redeem", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
        for (subject, verifier) in [
            ("other", "approved"),
            ("user", "changed"),
            ("user", "pending"),
        ] {
            assert_eq!(
                redeem_key(&url, subject, verifier, &target).await.err(),
                Some(StatusCode::FORBIDDEN)
            );
        }
        let copy = redeem_key(&url, "user", "approved", &target).await.unwrap();
        assert!(copy.key == "fixture");
        server.abort();
    }
}
