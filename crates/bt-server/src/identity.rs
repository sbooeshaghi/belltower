//! The private API authenticates a controller. Only the enrolled gateway may
//! supply another participant after checking their ORCID and per-chat access.
use axum::{
    body::Body,
    extract::{FromRequest, Request},
    http::{HeaderMap, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use bt_auth::account::{Account, active};
use bt_core::{ApprovalDecision, ApprovalDecisionSource, ApprovalScope, ParticipantName};
use futures_util::StreamExt;
use serde_json::json;
use std::{
    io::{IsTerminal, Write},
    sync::{LazyLock, OnceLock},
};
use tokio::sync::watch;

// One controller owns all listeners and journals in this process.
pub(super) static SUSPENDED: LazyLock<watch::Sender<bool>> =
    LazyLock::new(|| watch::Sender::new(false));

pub(super) fn check_dispatch() -> bt_core::Result<()> {
    if *SUSPENDED.borrow() {
        return Err(bt_core::BelltowerError::AccountUnavailable);
    }
    Ok(())
}

/// Cover the entire listener, including desktop, admin and message-only routes.
/// A stream opened under a previous verification must reconnect explicitly.
pub(super) async fn verified(request: Request, next: Next) -> Response {
    let mut gate = SUSPENDED.subscribe();
    if *gate.borrow() {
        return super::ApiError(bt_core::BelltowerError::AccountUnavailable).into_response();
    }
    let response = next.run(request).await;
    response.map(|body| {
        Body::from_stream(body.into_data_stream().take_until(async move {
            let _ = gate.changed().await;
        }))
    })
}

static GATEWAY: OnceLock<String> = OnceLock::new();

pub(super) fn register_gateway(token: String) {
    GATEWAY.set(token).expect("one gateway per process");
}

pub(super) fn bearer(headers: &HeaderMap, secret: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        == Some(secret)
}

pub(super) fn gateway(headers: &HeaderMap) -> bool {
    GATEWAY.get().is_some_and(|secret| bearer(headers, secret))
}

pub(super) fn actor(headers: &HeaderMap) -> Option<&'static str> {
    active()
        .filter(|_| !gateway(headers))
        .map(|i| i.subject.as_str())
}

/// Shared attribution for JSON operations and raw file uploads.
pub(super) fn verified_actor(headers: &HeaderMap) -> Result<ParticipantName, super::ApiError> {
    let subject = if gateway(headers) {
        headers
            .get("x-belltower-actor")
            .and_then(|value| value.to_str().ok())
    } else {
        let subject = actor(headers);
        #[cfg(test)]
        let subject = subject.or(Some("operator"));
        subject
    };
    let subject = subject
        .ok_or_else(|| bt_core::BelltowerError::Protocol("Missing verified actor".into()))?;
    Ok(ParticipantName::try_from(subject.to_owned())
        .map_err(|message| bt_core::BelltowerError::Protocol(message.to_owned()))?)
}

/// Operations carrying author or decision fields must obtain them from the
/// authenticated controller, even when a caller submitted another name.
pub(super) struct ActorJson<T>(pub T);

struct Actor {
    subject: ParticipantName,
    hosted: bool,
}

trait Attribute {
    fn attribute(&mut self, actor: Actor);
}

impl<S: Send + Sync, T: serde::de::DeserializeOwned + Attribute> FromRequest<S> for ActorJson<T> {
    type Rejection = super::ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let headers = request.headers();
        let hosted = gateway(headers);
        // Only in-process tests can start the API without an installation.
        #[cfg(test)]
        if !hosted && active().is_none() {
            return super::ApiJson::<T>::from_request(request, state)
                .await
                .map(|request| Self(request.0));
        }
        let subject = verified_actor(headers)?;
        let super::ApiJson(mut body) = super::ApiJson::<T>::from_request(request, state).await?;
        body.attribute(Actor { subject, hosted });
        Ok(Self(body))
    }
}

macro_rules! participant_requests {
    ($($request:ty),+ $(,)?) => {$(
        impl Attribute for $request {
            fn attribute(&mut self, actor: Actor) {
                self.participant = actor.subject;
            }
        }
    )+};
}
participant_requests!(
    bt_protocol::PostChatRequest,
    bt_protocol::ChatApprovalModeRequest,
    bt_protocol::AnswerToolRequest,
    bt_protocol::OpenTerminalRequest,
    bt_protocol::ControlTerminalRequest,
);

impl Attribute for bt_protocol::SpawnSessionRequest {
    fn attribute(&mut self, actor: Actor) {
        self.participant = Some(actor.subject);
    }
}

impl Attribute for bt_protocol::SendMessageRequest {
    fn attribute(&mut self, actor: Actor) {
        self.message.participant = Some(actor.subject);
    }
}

impl Attribute for bt_protocol::ApproveToolRequest {
    fn attribute(&mut self, actor: Actor) {
        let (ApprovalDecision::Approved {
            decided_by,
            source,
            scope,
            ..
        }
        | ApprovalDecision::Denied {
            decided_by,
            source,
            scope,
            ..
        }) = &mut self.decision;
        *decided_by = actor.subject.to_string();
        *source = ApprovalDecisionSource::Human;
        if actor.hosted {
            *scope = ApprovalScope::Once;
        }
    }
}

/// Only a native parent receives the browser cookie via a private pipe.
/// The refresh credential remains in the OS store and never enters WebKit.
pub(super) async fn desktop(
    account: Account,
    action: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if std::io::stdout().is_terminal() {
        return Err("Desktop sign-in requires a private pipe.".into());
    }
    if action == "handoff" {
        let session = account.require().await?;
        let reply = account.request(&session, "handoff", json!({})).await?;
        println!(
            "{}",
            reply["ticket"]
                .as_str()
                .ok_or_else(bt_auth::account::required)?
        );
        return Ok(());
    }
    if action == "controller" {
        let mut ticket = String::new();
        std::io::stdin().read_line(&mut ticket)?;
        let session = if ticket.trim().is_empty() {
            account.require().await?
        } else {
            account.claim(ticket.trim()).await?
        };
        println!("{}", session.subject);
        std::io::stdout().flush()?;
        return Ok(account.watch(&session, None).await?);
    }
    if action == "logout" {
        account.logout().await?;
        println!("{}", json!({"signedOut":true}));
        return Ok(());
    }
    let session = match account.current().await? {
        Some(session) => session,
        None if action == "login" => {
            let login = account.start().await?;
            let mut url = login.url.clone();
            url.set_fragment(Some(&login.code));
            println!("{}", json!({"url":url.as_str(),"code":login.code}));
            std::io::stdout().flush()?;
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = std::io::Read::read(&mut std::io::stdin(), &mut [0]);
                let _ = tx.send(());
            });
            tokio::select! {
                session=account.poll(&login)=>session?,
                _=rx=>{account.cancel(&login).await; return Ok(())}
            }
        }
        None => {
            println!("{}", json!({"signedOut":true}));
            return Ok(());
        }
    };
    let cookie = account.web_cookie(&session).await?;
    println!(
        "{}",
        json!({"subject":session.subject,"profile":session.profile(),"cookie":cookie})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hosted_decisions_require_a_verified_actor_and_only_grant_once() {
        let token = uuid::Uuid::new_v4().to_string();
        register_gateway(token.clone());
        let request = || {
            let decision = bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "impersonated".into(),
                source: bt_core::ApprovalDecisionSource::Runtime,
                scope: bt_core::ApprovalScope::Always,
            };
            let body =
                json!({"decision":decision,"request_seq":8,"tool_name":"shell","call_id":"call"});
            Request::builder()
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        type Approval = ActorJson<bt_protocol::ApproveToolRequest>;
        assert!(Approval::from_request(request(), &()).await.is_err());
        let mut verified = request();
        verified
            .headers_mut()
            .insert("x-belltower-actor", "Mira".parse().unwrap());
        let ActorJson(approval) = Approval::from_request(verified, &()).await.unwrap();
        assert!(
            matches!(approval.decision, bt_core::ApprovalDecision::Approved {
            decided_by,
            scope: bt_core::ApprovalScope::Once,
            source: bt_core::ApprovalDecisionSource::Human, ..
        } if decided_by == "Mira")
        );
    }

    #[test]
    fn private_actor_comes_from_verified_identity() {
        let mut post = bt_protocol::SendMessageRequest {
            branch_id: bt_core::BranchId::new(),
            message: bt_core::Message::text(bt_core::Role::User, "test"),
        };
        post.message.participant = Some("fake".to_owned().try_into().unwrap());
        post.attribute(Actor {
            subject: "user".to_owned().try_into().unwrap(),
            hosted: false,
        });
        assert_eq!(post.message.participant.unwrap().to_string(), "user");
    }
}
