//! The private API authenticates a controller. Only the enrolled gateway may
//! supply another participant after checking their ORCID and per-chat access.
use axum::http::{HeaderMap, header};
use bt_auth::account::{Account, active};
use serde_json::{Value, json};
use std::{
    io::{IsTerminal, Write},
    sync::OnceLock,
};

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

pub(super) fn attribute(body: &mut Value, subject: &str) {
    if let Some(field) = body.get_mut("participant") {
        *field = json!(subject);
    }
    if let Some(message) = body.get_mut("message").filter(|m| m["role"] == "User") {
        message["participant"] = json!(subject);
    }
    if let Some(decision) = body.get_mut("decision").and_then(Value::as_object_mut) {
        for detail in decision.values_mut().filter(|d| d.is_object()) {
            detail["decided_by"] = json!(subject);
            detail["source"] = json!({"kind":"human"});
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
        return Ok(account.watch(&session).await?);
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
    #[test]
    fn private_actor_comes_from_verified_identity() {
        let mut post = json!({"message":{"role":"User","participant":"fake","parts":[{"Text":{"text":"test"}}]},
            "participant":"other","decision":{"Approved":{"decided_by":"fake","scope":"Once","source":{"kind":"policy"}}}});
        attribute(&mut post, "user");
        assert_eq!(post["message"]["participant"], "user");
        assert_eq!(post["participant"], "user");
        assert_eq!(
            post["decision"]["Approved"],
            json!({"source":{"kind":"human"},"scope":"Once","decided_by":"user"})
        );
    }
}
