//! A read-only view over validated Belltower session bundles and selected task files.
use super::{content, error};
use crate::Result;
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::Response,
    routing::get,
};
use bt_core::{EventPayload, SessionId};
use bt_session::{PortableSessionBundleImporter, SqliteSessionStore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const PAGE_SIZE: usize = 500;
const FILE_LIMIT: u64 = 1024 * 1024;
const ARCHIVE_LIMIT: u64 = 64 * FILE_LIMIT;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceManifest {
    bundles: Vec<PathBuf>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    checks: Vec<Check>,
    #[serde(default)]
    files: Vec<PathBuf>,
    archive: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Check {
    name: String,
    metrics: Vec<Metric>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Metric {
    label: String,
    expected: f64,
    observed: f64,
}

#[derive(Clone)]
struct Workspace {
    document: Bytes,
    archive: Option<Bytes>,
}

impl Workspace {
    fn load(manifest: &Path) -> Result<Self> {
        let manifest = manifest.canonicalize()?;
        let directory = manifest
            .parent()
            .ok_or("workspace manifest has no directory")?;
        let spec: WorkspaceManifest =
            serde_json::from_slice(&read_limited(&manifest, FILE_LIMIT)?)?;
        if spec.bundles.is_empty() {
            return Err("workspace requires at least one native bundle".into());
        }
        let mut store = SqliteSessionStore::open_in_memory()?;
        let mut root = None;
        let mut seen = BTreeSet::new();
        let mut sessions = Vec::new();
        for bundle in &spec.bundles {
            let report = store.import_session_bundle_directory(resolve(directory, bundle)?)?;
            let record = store
                .load_session(report.session_id)?
                .ok_or("imported session missing")?;
            match record.parent_session_id {
                None if root.is_none() => root = Some(record.session_id),
                Some(parent) if seen.contains(&parent) => {}
                _ => {
                    return Err(
                        "list the root first, followed by children after their parents".into(),
                    );
                }
            }
            if !seen.insert(record.session_id) {
                return Err("duplicate workspace session".into());
            }
            let events = conversation_events(&store, record.session_id)?;
            sessions.push(json!({
                "session": record, "events": events, "hash": report.bundle_hash,
                "eventCount": report.event_count,
            }));
        }
        let root = root.ok_or("missing workspace root")?;
        let files = spec
            .files
            .iter()
            .map(|path| -> Result<_> {
                let file = resolve(directory, path)?;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("invalid file name")?;
                let text = String::from_utf8(read_limited(&file, FILE_LIMIT)?)?;
                Ok(json!({"name":name,"text":text}))
            })
            .collect::<Result<Vec<_>>>()?;
        let archive = spec
            .archive
            .as_ref()
            .map(|path| read_limited(&resolve(directory, path)?, ARCHIVE_LIMIT).map(Bytes::from))
            .transpose()?;
        let document = serde_json::to_vec(&json!({
            "root": root, "summary": spec.summary, "checks": spec.checks, "files": files,
            "sessions": sessions, "hasArchive": archive.is_some()
        }))?
        .into();
        Ok(Self { document, archive })
    }
}

fn resolve(directory: &Path, path: &Path) -> Result<PathBuf> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("workspace paths must be relative to the manifest".into());
    }
    let path = directory.join(path).canonicalize()?;
    if !path.starts_with(directory) {
        return Err("workspace path resolves outside the manifest directory".into());
    }
    Ok(path)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("workspace attachment must be a regular file".into());
    }
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(format!("workspace attachment exceeds {limit} bytes").into());
    }
    Ok(data)
}

fn conversation_events(
    store: &SqliteSessionStore,
    session: SessionId,
) -> Result<Vec<bt_core::EventEnvelope>> {
    let mut events = Vec::new();
    let mut after = None;
    loop {
        let page = store.load_events_after(session, after, PAGE_SIZE)?;
        let count = page.len();
        after = page.last().and_then(|event| event.seq_id);
        events.extend(page.into_iter().filter(|e| {
            matches!(&e.payload, EventPayload::CompletionChunk { deltas, .. } if deltas.iter().any(|d| matches!(d, bt_core::CompletionDelta::Finished { .. } | bt_core::CompletionDelta::OpenToolCall { .. } | bt_core::CompletionDelta::AppendToolCallArguments { .. }))) || matches!(
                e.payload,
                EventPayload::MessageAppended { .. }
                    | EventPayload::TurnStarted { .. }
                    | EventPayload::TurnFinished { .. }
                    | EventPayload::ToolCallRequested { .. }
                    | EventPayload::ToolExecutionFinished { .. }
                    | EventPayload::ToolApprovalRequested { .. }
                    | EventPayload::ToolApprovalResolved { .. }
                    | EventPayload::SessionSpawned { .. }
                    | EventPayload::SessionQueuedMessageEnqueued { .. }
                    | EventPayload::SessionQueuedMessageResolved { .. }
                    | EventPayload::CompletionFinished { .. }
                    | EventPayload::SessionError { .. }
                    | EventPayload::RelatedSessionMessageRecorded { .. }
            )
        }));
        if count < PAGE_SIZE {
            return Ok(events);
        }
    }
}

async fn archive(State(workspace): State<Workspace>) -> Response {
    match workspace.archive {
        Some(bytes) => {
            let mut response = content("application/octet-stream", bytes);
            response.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                header::HeaderValue::from_static(
                    "attachment; filename=\"belltower-workspace.tar.gz\"",
                ),
            );
            response
        }
        None => error(StatusCode::NOT_FOUND, "No archive is attached."),
    }
}

pub(super) fn router(manifest: &Path) -> Result<Router> {
    let workspace = Workspace::load(manifest)?;
    Ok(Router::new()
        .route(
            "/api/workspace",
            get(|State(workspace): State<Workspace>| async {
                content("application/json", workspace.document)
            }),
        )
        .route("/api/workspace/archive", get(archive))
        .with_state(workspace)
        .merge(bt_web::router()))
}
