//! The invitation is exchanged once. Only same-origin workspace requests use the cookie.
use super::AppState;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::hmac;

const COOKIE: &str = "bt_workspace";
const LIFETIME: i64 = 12 * 60 * 60;

fn key(invite: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, invite.as_bytes())
}

pub(super) fn bearer(headers: &HeaderMap, invite: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        == Some(invite)
}

fn mint(invite: &str, now: i64) -> String {
    let payload = format!("bt1.{}.{}", now + LIFETIME, uuid::Uuid::new_v4());
    let signature = hmac::sign(&key(invite), payload.as_bytes());
    format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()))
}

fn valid(token: &str, invite: &str, now: i64) -> bool {
    let Some((payload, signature)) = token.rsplit_once('.') else {
        return false;
    };
    let Some((expiry, _)) = payload.strip_prefix("bt1.").and_then(|s| s.split_once('.')) else {
        return false;
    };
    let Ok(expiry) = expiry.parse::<i64>() else {
        return false;
    };
    if expiry <= now {
        return false;
    }
    URL_SAFE_NO_PAD
        .decode(signature)
        .is_ok_and(|tag| hmac::verify(&key(invite), payload.as_bytes(), &tag).is_ok())
}

pub(super) fn authenticated(headers: &HeaderMap, invite: &str) -> bool {
    if headers
        .get("x-belltower-workspace")
        .and_then(|v| v.to_str().ok())
        != Some("1")
    {
        return false;
    }
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .filter_map(|c| c.trim().split_once('='))
                .find(|(name, _)| *name == COOKIE)
        })
        .is_some_and(|(_, token)| {
            valid(
                token,
                invite,
                time::OffsetDateTime::now_utc().unix_timestamp(),
            )
        })
}

pub(super) async fn join(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !bearer(&headers, &state.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let secure = if headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|o| o.starts_with("https://"))
    {
        "; Secure"
    } else {
        ""
    };
    let token = mint(
        &state.token,
        time::OffsetDateTime::now_utc().unix_timestamp(),
    );
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE,format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={LIFETIME}{secure}")),
        (header::CACHE_CONTROL, "no-store".into())]).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_credential_is_bounded_and_bound_to_the_invitation() {
        let token = mint("original", 100);
        assert!(valid(&token, "original", 101));
        assert!(!valid(&token, "original", 100 + LIFETIME));
        assert!(!valid(&token, "replacement", 101));
        assert!(!valid(&token.replace("43300", "943300"), "original", 101));
    }
}
