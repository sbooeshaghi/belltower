//! A task is a derived graph of independently durable observed sessions.
use crate::{
    Capture, Format, Receipt, Recorder, Result, digest,
    lineage::{self, Identity, MAX_MEMBERS},
};
use bt_core::SessionId;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskMember {
    pub session_id: SessionId,
    pub parent: Option<SessionId>,
    pub relationship: String,
    pub identity: Identity,
    pub source_hash: String,
    pub captured_bytes: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub version: u32,
    pub root: SessionId,
    pub members: Vec<TaskMember>,
    pub warnings: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct TaskReceipt {
    pub root: SessionId,
    pub captures: Vec<Receipt>,
    pub task: Task,
}
struct Candidate {
    id: SessionId,
    path: String,
    format: Format,
    identity: Identity,
    hash: String,
    bytes: usize,
}
impl From<Capture> for Candidate {
    fn from(c: Capture) -> Self {
        Self {
            id: c.session.session_id,
            identity: lineage::identity(&c.bytes, c.source.format),
            path: c.source.path,
            format: c.source.format,
            hash: digest(&c.bytes),
            bytes: c.bytes.len(),
        }
    }
}
fn relation(parent: &Candidate, child: &Candidate) -> Option<&'static str> {
    if parent.format != child.format {
        return None;
    }
    let id = parent.identity.id.as_ref()?;
    if child.format == Format::Claude
        && child.identity.id.is_none()
        && lineage::claude_sidecar(Path::new(&parent.path), Path::new(&child.path))
    {
        return Some("owning session sidecar; source identity pending");
    }
    if child.identity.parent.as_ref() == Some(id) {
        return Some("recorded parent thread");
    }
    if child
        .identity
        .id
        .as_ref()
        .is_some_and(|id| parent.identity.children.contains(id))
    {
        return Some("recorded delegation result");
    }
    if child.identity.owner.as_ref() == Some(id)
        && lineage::claude_sidecar(Path::new(&parent.path), Path::new(&child.path))
    {
        return Some("owning session sidecar; immediate delegator not recorded");
    }
    None
}
impl Recorder {
    pub fn task(&self, root: SessionId) -> Result<Task> {
        let root_capture = self.load(root)?;
        if root_capture.source.redaction.is_some() {
            return Err("task graphs require original captures".into());
        }
        let format = root_capture.source.format;
        let mut all = vec![Candidate::from(root_capture)];
        for (s, source) in self.list()? {
            if s.session_id != root && source.format == format && source.redaction.is_none() {
                all.push(Candidate::from(self.load(s.session_id)?));
            }
        }
        let mut selected = BTreeMap::from([(root, (None, "task root".to_owned()))]);
        loop {
            let before = selected.len();
            for child in &all {
                if selected.contains_key(&child.id) {
                    continue;
                }
                let parents: Vec<_> = all
                    .iter()
                    .filter(|p| selected.contains_key(&p.id))
                    .filter_map(|p| relation(p, child).map(|r| (p.id, r)))
                    .collect();
                // Prefer explicit delegation over sidecar ownership.
                let explicit: Vec<_> = parents
                    .iter()
                    .filter(|(_, r)| !r.starts_with("owning"))
                    .collect();
                let parent = if explicit.len() > 1 {
                    return Err("ambiguous child delegation".into());
                } else {
                    explicit.first().copied().or_else(|| parents.first())
                };
                if let Some((id, reason)) = parent {
                    selected.insert(child.id, (Some(*id), reason.to_string()));
                }
            }
            if selected.len() > MAX_MEMBERS {
                return Err("task exceeds 256 sessions".into());
            }
            if before == selected.len() {
                break;
            }
        }
        // Reconcile ownership fallbacks once all descendants are known.
        let selected_ids: BTreeSet<_> = selected.keys().copied().collect();
        for child in all
            .iter()
            .filter(|c| c.id != root && selected_ids.contains(&c.id))
        {
            let parents: Vec<_> = all
                .iter()
                .filter(|p| p.id != child.id && selected.contains_key(&p.id))
                .filter_map(|p| {
                    relation(p, child)
                        .filter(|r| !r.starts_with("owning"))
                        .map(|r| (p.id, r))
                })
                .collect();
            if parents.len() > 1 {
                return Err("ambiguous child delegation".into());
            }
            if let Some((id, reason)) = parents.first() {
                selected.insert(child.id, (Some(*id), reason.to_string()));
            }
        }
        let mut ids = BTreeSet::new();
        let mut members = vec![];
        for c in all.iter().filter(|c| selected.contains_key(&c.id)) {
            if let Some(id) = &c.identity.id
                && !ids.insert(id.clone())
            {
                return Err("duplicate source identity in task".into());
            }
            let (parent, relationship) = &selected[&c.id];
            let mut cursor = *parent;
            let mut seen = BTreeSet::from([c.id]);
            while let Some(id) = cursor {
                if !seen.insert(id) {
                    return Err("cyclic task lineage".into());
                }
                cursor = selected[&id].0;
            }
            members.push(TaskMember {
                session_id: c.id,
                parent: *parent,
                relationship: relationship.clone(),
                identity: c.identity.clone(),
                source_hash: c.hash.clone(),
                captured_bytes: c.bytes,
            });
        }
        members.sort_by_key(|m| (m.session_id != root, m.session_id));
        let mut warnings = vec![];
        for m in &members {
            for name in &m.identity.named_children {
                if !members.iter().any(|child| {
                    child.parent == Some(m.session_id)
                        && child.identity.task_name.as_ref() == Some(name)
                }) {
                    warnings.push(format!(
                        "{} references child task {name}, but no captured session is available",
                        m.session_id
                    ));
                }
            }
            for child in &m.identity.children {
                if !ids.contains(child) {
                    warnings.push(format!(
                        "{} references child {child}, but no captured session is available",
                        m.session_id
                    ));
                }
            }
            if m.identity.id.is_none() {
                warnings.push(format!(
                    "{} has no readable source identity yet",
                    m.session_id
                ));
            }
        }
        Ok(Task {
            version: 1,
            root,
            members,
            warnings,
        })
    }
    pub fn attach_task(
        &mut self,
        path: &Path,
        format: Format,
        search: Option<&Path>,
    ) -> Result<TaskReceipt> {
        let first = self.attach(path, format)?;
        let root = first.session_id;
        let capture = self.load(root)?;
        let source_path = Path::new(&capture.source.path);
        let directory = lineage::search_root(source_path, capture.source.format, search)?;
        let mut known = vec![Candidate::from(capture)];
        let mut candidates = vec![];
        for path in lineage::candidates(&directory)? {
            let path = path.canonicalize()?;
            if path.to_str() == Some(known[0].path.as_str()) {
                continue;
            }
            let identity = lineage::header(&path, known[0].format)?;
            candidates.push((path, identity));
        }
        let mut captures = vec![first];
        let mut captured = BTreeSet::new();
        loop {
            let before = captures.len();
            for (path, identity) in &candidates {
                if captured.contains(path) {
                    continue;
                }
                let candidate = Candidate {
                    id: root,
                    path: path.to_string_lossy().into_owned(),
                    format: known[0].format,
                    identity: identity.clone(),
                    hash: String::new(),
                    bytes: 0,
                };
                if known
                    .iter()
                    .any(|parent| relation(parent, &candidate).is_some())
                {
                    if captures.len() >= MAX_MEMBERS {
                        return Err("task exceeds 256 sessions".into());
                    }
                    let receipt = self.attach(path, known[0].format)?;
                    known.push(Candidate::from(self.load(receipt.session_id)?));
                    captures.push(receipt);
                    captured.insert(path.clone());
                }
            }
            if before == captures.len() {
                break;
            }
        }
        Ok(TaskReceipt {
            root,
            captures,
            task: self.task(root)?,
        })
    }
}
