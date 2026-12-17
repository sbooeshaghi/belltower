//! One authenticated operator owns each short-lived workspace PTY. Its display
//! goes through the journal before the corresponding bytes reach the browser.
use super::{
    ApiError, AppState, identity::ActorJson, not_found_error, require_branch, require_session,
};
use axum::{
    Extension, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use bt_core::{BelltowerError, BranchId, ParticipantName, SessionId};
use bt_protocol::{ControlTerminalRequest, OpenTerminalRequest, TerminalAction};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};
use uuid::Uuid;

#[derive(Clone)]
struct Connection {
    session: SessionId,
    branch: BranchId,
    actor: ParticipantName,
    input: mpsc::Sender<TerminalAction>,
}
type Connections = Arc<Mutex<HashMap<Uuid, Connection>>>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/sessions/{session}/terminal", post(open))
        .route("/sessions/{session}/terminal/{id}", post(control))
        .layer(DefaultBodyLimit::max(96 * 1024))
        .layer(Extension(Connections::default()))
}

fn validate_size(cols: u16, rows: u16) -> Result<(), ApiError> {
    if !(2..=500).contains(&cols) || !(1..=300).contains(&rows) {
        return Err(ApiError(BelltowerError::Protocol(
            "Invalid terminal dimensions.".into(),
        )));
    }
    Ok(())
}

struct Recording {
    id: Uuid,
    connections: Connections,
    state: AppState,
    session: SessionId,
    branch: BranchId,
}

impl Recording {
    fn record(&self, operation: &str, output: String) -> bt_core::Result<()> {
        self.state.runtime.record_operator_command(
            self.session,
            self.branch,
            format!("terminal.{operation}"),
            self.id.to_string(),
            output,
            true,
        )?;
        Ok(())
    }

    fn close(&self, reason: &str) -> bt_core::Result<()> {
        // Removing the control handle claims the only close attempt, including
        // when the client disconnects before the stream reaches its final frame.
        if self.connections.lock().unwrap().remove(&self.id).is_some() {
            self.record("close", reason.into())?;
        }
        Ok(())
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Err(error) = self.close("Disconnected") {
            tracing::error!(%error, terminal=%self.id, "could not record terminal closure");
        }
    }
}

async fn open(
    State(state): State<AppState>,
    Extension(connections): Extension<Connections>,
    Path(session_id): Path<SessionId>,
    ActorJson(request): ActorJson<OpenTerminalRequest>,
) -> Result<Response, ApiError> {
    validate_size(request.cols, request.rows)?;
    let session = require_session(&state, session_id)?;
    require_branch(&state, session_id, request.branch_id, "branch")?;
    let id = Uuid::new_v4();
    let (send, mut receive) = mpsc::channel(32);
    {
        let mut owners = connections.lock().unwrap();
        if owners.len() >= 8 {
            return Ok(StatusCode::TOO_MANY_REQUESTS.into_response());
        }
        owners.insert(
            id,
            Connection {
                session: session_id,
                branch: request.branch_id,
                actor: request.participant.clone(),
                input: send,
            },
        );
    }
    let offline = state.runtime.workspace().shell_offline();
    let proxy = state.runtime.workspace().shell_proxy();
    let recording = Recording {
        id,
        connections,
        state,
        session: session_id,
        branch: request.branch_id,
    };
    let details = serde_json::json!({
        "participant": request.participant,
        "cols": request.cols,
        "rows": request.rows,
        "offline": offline,
    });
    if let Err(error) = recording.record("open", details.to_string()) {
        recording.connections.lock().unwrap().remove(&id);
        return Err(error.into());
    }
    let mut child = match recording.state.runtime.workspace().open_terminal(
        &session.project_root,
        request.cols,
        request.rows,
    ) {
        Ok(child) => child,
        Err(error) => {
            recording.close("Shell failed to start")?;
            return Err(error.into());
        }
    };
    let mut stdin = child.stdin.take().expect("piped terminal input");
    let mut stdout = child.stdout.take().expect("piped terminal output");
    let output = async_stream::stream! {
        yield Ok::<String,std::io::Error>(format!("{}\n",serde_json::json!({"id":id, "offline":offline,"proxy":proxy})));
        let mut buffer = [0u8; 16384];
        let mut sent = 0usize;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
        let idle = tokio::time::sleep(Duration::from_secs(900));
        tokio::pin!(idle);
        let reason = loop {
            tokio::select! {
                action = receive.recv() => {
                    let Some(action) = action else {break "Disconnected"};
                    if matches!(action, TerminalAction::Close) { break "Closed by participant"; }
                    let mut line = serde_json::to_vec(&action).expect("serializable terminal action");
                    line.push(b'\n');
                    if stdin.write_all(&line).await.is_err() {break "Shell exited";}
                    idle.as_mut().reset(tokio::time::Instant::now()+Duration::from_secs(900));
                }
                read = stdout.read(&mut buffer) => {
                    let n = match read { Ok(0) => break "Shell exited", Ok(n) => n, Err(_) => break "Terminal output interrupted" };
                    sent += n;
                    if sent > 8 * 1024 * 1024 { break "Terminal reached its 8 MiB display limit"; }
                    let data = STANDARD.encode(&buffer[..n]);
                    if recording.record("output",data.clone()).is_err() { break "Could not record terminal output"; }
                    yield Ok(format!("{{\"output\":\"{data}\"}}\n"));
                }
                _ = heartbeat.tick() => { yield Ok("\n".to_owned()); }
                _ = &mut idle => break "Closed after 15 minutes without input",
            }
        };
        drop(stdin);
        // EOF releases the helper inside Docker as well as the host-side client.
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        if let Err(error) = recording.close(reason) {
            tracing::error!(%error, terminal=%id, "could not record terminal closure");
            yield Err(std::io::Error::other("Could not record terminal closure"));
            return;
        }
        yield Ok(format!("{}\n", serde_json::json!({"closed":reason})));
    };
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "application/x-ndjson"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(output),
    )
        .into_response())
}

async fn control(
    Extension(connections): Extension<Connections>,
    Path((session, id)): Path<(SessionId, Uuid)>,
    ActorJson(request): ActorJson<ControlTerminalRequest>,
) -> Result<StatusCode, ApiError> {
    let owner = connections
        .lock()
        .unwrap()
        .get(&id)
        .filter(|owner| {
            owner.session == session
                && owner.branch == request.branch_id
                && owner.actor == request.participant
        })
        .cloned()
        .ok_or_else(|| not_found_error("terminal"))?;
    match &request.action {
        TerminalAction::Resize { cols, rows } => validate_size(*cols, *rows)?,
        TerminalAction::Input { text } if text.len() > 16 * 1024 => {
            return Err(ApiError(BelltowerError::Protocol(
                "Terminal input exceeds 16 KiB.".into(),
            )));
        }
        _ => {}
    }
    match owner.input.try_send(request.action) {
        Ok(()) => Ok(StatusCode::ACCEPTED),
        Err(mpsc::error::TrySendError::Closed(_)) => Err(not_found_error("terminal").into()),
        Err(mpsc::error::TrySendError::Full(_)) => Ok(StatusCode::TOO_MANY_REQUESTS),
    }
}
