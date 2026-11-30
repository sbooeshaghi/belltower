//! Source-owned relationships. Never infer executable Belltower ancestry.
use crate::{Format, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub(crate) const MAX_MEMBERS: usize = 256;
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct Identity {
    pub id: Option<String>,
    pub task_name: Option<String>,
    pub parent: Option<String>,
    pub owner: Option<String>,
    pub children: BTreeSet<String>,
    pub named_children: BTreeSet<String>,
}
pub(crate) fn identity(bytes: &[u8], format: Format) -> Identity {
    let mut result = Identity::default();
    let mut spawn_calls = BTreeSet::new();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if format == Format::Codex {
            let p = &v["payload"];
            if v["type"] == "session_meta" && result.id.is_none() {
                result.id = p["id"].as_str().map(str::to_owned);
                result.task_name = p["agent_path"]
                    .as_str()
                    .or_else(|| {
                        p.pointer("/source/subagent/thread_spawn/agent_path")
                            .and_then(Value::as_str)
                    })
                    .map(str::to_owned);
                result.parent = p
                    .pointer("/source/subagent/thread_spawn/parent_thread_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if v["type"] == "response_item" {
                if p["type"] == "function_call"
                    && p["name"]
                        .as_str()
                        .is_some_and(|n| n.ends_with("spawn_agent"))
                    && let Some(id) = p["call_id"].as_str()
                {
                    spawn_calls.insert(id.to_owned());
                }
                if p["type"] == "function_call_output"
                    && p["call_id"]
                        .as_str()
                        .is_some_and(|id| spawn_calls.contains(id))
                {
                    let parsed = p["output"]
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok());
                    let output = parsed.as_ref().unwrap_or(&p["output"]);
                    if let Some(id) = output["agent_id"].as_str() {
                        result.children.insert(id.to_owned());
                    }
                    if let Some(name) = output["task_name"].as_str() {
                        result.named_children.insert(name.to_owned());
                    }
                }
            }
        } else if format == Format::Claude {
            if result.id.is_none()
                && let Some(owner) = v["sessionId"].as_str()
            {
                if let Some(agent) = v["agentId"].as_str() {
                    result.id = Some(format!("{owner}/agent/{agent}"));
                    result.owner = Some(owner.into());
                } else {
                    result.id = Some(owner.into());
                }
            }
            if let (Some(owner), Some(agent)) = (
                v["sessionId"].as_str(),
                v.pointer("/toolUseResult/agentId").and_then(Value::as_str),
            ) {
                result.children.insert(format!("{owner}/agent/{agent}"));
            }
        }
    }
    result
}

pub(crate) fn search_root(
    source: &Path,
    format: Format,
    explicit: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.canonicalize()?);
    }
    if format == Format::Codex {
        // Conventional Codex layout spans date directories. Custom layouts stay
        // local unless the operator supplies a wider search root.
        if let Some(root) = source
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "sessions"))
        {
            return Ok(root.to_owned());
        }
        Ok(source.parent().ok_or("source has no parent")?.to_owned())
    } else {
        Ok(source.with_extension(""))
    }
}
pub(crate) fn candidates(root: &Path) -> Result<Vec<PathBuf>> {
    fn visit(path: &Path, depth: usize, count: &mut usize, out: &mut Vec<PathBuf>) -> Result<()> {
        if depth > 16 {
            return Err("session discovery exceeds 16 directory levels".into());
        }
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            *count += 1;
            if *count > 50_000 {
                return Err(
                    "session discovery exceeds 50000 entries; use a narrower --search-root".into(),
                );
            }
            let ty = entry.file_type()?;
            if ty.is_symlink() {
                continue;
            }
            if ty.is_dir() {
                visit(&entry.path(), depth + 1, count, out)?;
            } else if ty.is_file() && entry.path().extension().is_some_and(|e| e == "jsonl") {
                out.push(entry.path());
            }
        }
        Ok(())
    }
    if !root.exists() {
        return Ok(vec![]);
    }
    if fs::symlink_metadata(root)?.file_type().is_symlink() {
        return Err("discovery root cannot be a symlink".into());
    }
    let mut out = vec![];
    visit(root, 0, &mut 0, &mut out)?;
    out.sort();
    Ok(out)
}
pub(crate) fn header(path: &Path, format: Format) -> Result<Identity> {
    let mut reader = BufReader::new(fs::File::open(path)?).take(256 * 1024);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        let identity = identity(&line, format);
        if identity.id.is_some() {
            return Ok(identity);
        }
        line.clear();
    }
    Ok(Identity::default())
}

/// A Claude sidecar with no explicit spawning record belongs to the owning
/// session, but its immediate delegator is unknown. Keep that distinction visible.
pub(crate) fn claude_sidecar(owner_path: &Path, candidate: &Path) -> bool {
    let directory = owner_path.with_extension("").join("subagents");
    candidate.parent() == Some(directory.as_path())
        && candidate
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("agent-") && s.ends_with(".jsonl"))
}
