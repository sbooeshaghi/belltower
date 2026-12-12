use crate::{RANGE, Result, SOURCE, VERSION, digest};
use bt_core::{
    BranchId, BranchRecord, ConnectionId, EventEnvelope, EventPayload, SessionId, SessionRecord,
    SessionStatus, SessionToolMode, SpanKind,
};
use bt_session::{RawChunkInsert, SqliteSessionStore};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::Path,
};
use time::OffsetDateTime;
const CHUNK: usize = 64 * 1024;
pub const MAX_SOURCE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Auto,
    Codex,
    Claude,
    #[value(skip)]
    Belltower,
}
impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Belltower => "belltower",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub version: u32,
    pub format: Format,
    pub path: String,
    pub name: String,
    pub adapter_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redaction: Option<Redaction>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redaction {
    pub source_session: SessionId,
    pub source_hash: String,
    pub policy: String,
    pub replacements: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    start: u64,
    end: u64,
    hash: String,
}
pub struct Capture {
    pub session: SessionRecord,
    pub source: Source,
    pub bytes: Vec<u8>,
    pub head: i64,
    pub branch: BranchId,
}
#[derive(Clone, Debug, Serialize)]
pub struct Receipt {
    pub session_id: SessionId,
    pub format: Format,
    pub captured_bytes: u64,
    pub added_bytes: u64,
    pub source_hash: String,
    pub head: i64,
}
pub struct Recorder {
    pub(crate) store: SqliteSessionStore,
    _lock: File,
}
impl Recorder {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        let path = parent.join(path.file_name().ok_or("database requires a filename")?);
        let path = if path.exists() {
            path.canonicalize()?
        } else {
            path
        };
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("recorder.lock"))?;
        // A review/export overlapping a poll should delay capture, not terminate
        // the follower. The OS releases this advisory lock after process exit.
        fs2::FileExt::lock_exclusive(&lock)?;
        Ok(Self {
            store: SqliteSessionStore::open_durable(path)?,
            _lock: lock,
        })
    }
    /// Include native sessions, which have no attached JSONL source.
    pub fn list_sessions(&self) -> Result<Vec<(SessionRecord, Option<Source>)>> {
        self.store
            .list_sessions()?
            .into_iter()
            .map(|session| {
                let source = self.source(session.session_id)?;
                Ok((session, source))
            })
            .collect()
    }

    /// Only attachments participate in capture and external lineage discovery.
    pub fn list(&self) -> Result<Vec<(SessionRecord, Source)>> {
        Ok(self
            .list_sessions()?
            .into_iter()
            .filter_map(|(session, source)| Some((session, source?)))
            .collect())
    }
    pub(crate) fn source(&self, id: SessionId) -> Result<Option<Source>> {
        for event in self
            .store
            .load_events_of_kind(id, "session.started", None)?
        {
            if let Some(value) = event.attributes.get(SOURCE) {
                let source: Source = serde_json::from_value(value.clone())?;
                if source.version != VERSION
                    || !matches!(source.format, Format::Codex | Format::Claude)
                {
                    return Err("unsupported recorder source version/format".into());
                }
                return Ok(Some(source));
            }
        }
        Ok(None)
    }
    pub fn load(&self, id: SessionId) -> Result<Capture> {
        let session = self.store.load_session(id)?.ok_or("session not found")?;
        let source = self
            .source(id)?
            .ok_or("session is not a recorder attachment")?;
        let events = self.store.load_all_events(id)?;
        let branch = self
            .store
            .load_branches(id)?
            .into_iter()
            .find(|b| b.is_default)
            .ok_or("missing default branch")?
            .branch_id;
        let mut chunks: std::collections::HashMap<_, _> = self
            .store
            .load_all_raw_chunks(id)?
            .into_iter()
            .map(|c| (c.chunk_id, c))
            .collect();
        let mut bytes = Vec::new();
        for event in &events {
            if let EventPayload::RawChunkPersisted {
                chunk_index,
                provider,
                stream,
                ..
            } = &event.payload
            {
                let range: Range = serde_json::from_value(
                    event
                        .attributes
                        .get(RANGE)
                        .ok_or("source range missing")?
                        .clone(),
                )?;
                let chunk = chunks
                    .remove(chunk_index)
                    .ok_or("source chunk missing or repeated")?;
                if range.start != bytes.len() as u64
                    || range.end
                        != range
                            .start
                            .checked_add(chunk.content.len() as u64)
                            .ok_or("source range overflow")?
                    || range.end > MAX_SOURCE_BYTES
                    || range.hash != digest(&chunk.content)
                    || provider != source.format.name()
                    || stream != "source"
                    || chunk.event_id.as_deref() != Some(&event.event_id.to_string())
                {
                    return Err("source evidence has an invalid range, hash or identity".into());
                }
                bytes.extend_from_slice(&chunk.content);
            }
        }
        if !chunks.is_empty() {
            return Err("unreferenced source chunks".into());
        }
        Ok(Capture {
            session,
            source,
            bytes,
            head: events.last().and_then(|e| e.seq_id).unwrap_or(0),
            branch,
        })
    }
    pub fn attach(&mut self, path: &Path, requested: Format) -> Result<Receipt> {
        self.attach_with_redaction(path, requested, None)
    }
    pub(crate) fn attach_with_redaction(
        &mut self,
        path: &Path,
        requested: Format,
        redaction: Option<Redaction>,
    ) -> Result<Receipt> {
        if requested == Format::Belltower {
            return Err("native tasks are already in the session store".into());
        }
        let path = path.canonicalize()?;
        let path_text = path.to_str().ok_or("source path must be UTF-8")?.to_owned();
        let mut input = File::open(&path)?;
        let metadata = input.metadata()?;
        if !metadata.is_file() {
            return Err("source must be a regular file".into());
        }
        let end = metadata.len();
        if end > MAX_SOURCE_BYTES {
            return Err("source exceeds the 512 MiB attachment limit".into());
        }
        let existing = self.list()?.into_iter().find(|(_, s)| s.path == path_text);
        let id = if let Some((session, source)) = existing {
            if requested != Format::Auto && requested != source.format {
                return Err("source format differs from existing attachment".into());
            }
            session.session_id
        } else {
            let mut prefix = vec![0; end.min(128 * 1024) as usize];
            input.read_exact(&mut prefix)?;
            let detected = crate::adapters::detect(&prefix);
            let format = match requested {
                Format::Auto => detected.ok_or("could not detect Codex or Claude JSONL; supply --format for empty/partial files")?,
                format if detected.is_some_and(|d| d != format) => return Err("source does not match the requested format".into()),
                format => format,
            };
            let now = OffsetDateTime::now_utc();
            let id = SessionId::new();
            let branch = BranchRecord {
                branch_id: BranchId::new(),
                session_id: id,
                parent_branch_id: None,
                parent_event_id: None,
                head_event_id: None,
                summary: None,
                created_at: now,
                is_default: true,
            };
            let source = Source {
                version: VERSION,
                format,
                path: path_text,
                name: path.file_name().unwrap().to_string_lossy().into_owned(),
                adapter_version: VERSION,
                redaction,
            };
            let session = SessionRecord {
                provider_endpoint: None,
                session_id: id,
                project_root: path.parent().unwrap().to_str().unwrap().into(),
                connection_id: ConnectionId::new(format!("observed:{}", format.name())),
                model_id: None,
                tool_mode: SessionToolMode::Standard,
                settings_revision_id: 1,
                created_at: now,
                updated_at: now,
                status: SessionStatus::Active,
                display_name: Some(source.name.clone()),
                objective: Some(
                    "Observed external session; capture completeness is source-dependent".into(),
                ),
                parent_session_id: None,
                parent_branch_id: None,
                parent_turn_id: None,
            };
            let event = EventEnvelope::new(
                id,
                branch.branch_id,
                SpanKind::Session,
                EventPayload::SessionStarted {
                    project_root: session.project_root.to_string(),
                    connection_id: session.connection_id.to_string(),
                },
            )
            .with_attribute(SOURCE, serde_json::to_value(source)?);
            self.store
                .create_session_with_events(&session, &branch, &[event])?;
            id
        };
        let mut capture = self.load(id)?;
        if end < capture.bytes.len() as u64 {
            return Err("source was truncated; previous evidence is intact. Attach the replacement under a new path".into());
        }
        input.seek(SeekFrom::Start(0))?;
        let mut buffer = vec![0; CHUNK];
        for previous in capture.bytes.chunks(CHUNK) {
            input.read_exact(&mut buffer[..previous.len()])?;
            if previous != &buffer[..previous.len()] {
                return Err("source prefix changed; previous evidence is intact. Attach the replacement under a new path".into());
            }
        }
        let before = capture.bytes.len() as u64;
        while (capture.bytes.len() as u64) < end {
            let count = (end - capture.bytes.len() as u64).min(CHUNK as u64) as usize;
            input.read_exact(&mut buffer[..count])?;
            let start = capture.bytes.len() as u64;
            let range = serde_json::to_value(Range {
                start,
                end: start + count as u64,
                hash: digest(&buffer[..count]),
            })?;
            let provider = capture.source.format.name().to_owned();
            let raw = RawChunkInsert {
                session_id: id,
                branch_id: capture.branch,
                turn_id: None,
                llm_call_ordinal: None,
                event_id: None,
                provider: provider.clone(),
                stream_name: "source".into(),
                content: buffer[..count].to_vec(),
            };
            capture.head = self
                .store
                .append_observed_chunk(&raw, capture.head, |index| {
                    Ok(EventEnvelope::new(
                        id,
                        capture.branch,
                        SpanKind::Session,
                        EventPayload::RawChunkPersisted {
                            provider,
                            chunk_index: index,
                            stream: "source".into(),
                            llm_call_ordinal: None,
                        },
                    )
                    .with_attribute(RANGE, range))
                })?;
            capture.bytes.extend_from_slice(&buffer[..count]);
        }
        Ok(Receipt {
            session_id: id,
            format: capture.source.format,
            captured_bytes: end,
            added_bytes: end - before,
            source_hash: digest(&capture.bytes),
            head: capture.head,
        })
    }
}
