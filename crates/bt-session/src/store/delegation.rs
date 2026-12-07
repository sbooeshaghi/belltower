//! Derive lifetime delegation limits from session starts and the recorded tree.
use super::*;
use bt_core::SPAWN_MAX_DESCENDANTS_ATTRIBUTE;

pub(super) enum SpawnCapacity {
    Available { remaining: u32, child_max: u32 },
    Exhausted(String),
}

impl SpawnCapacity {
    pub(super) fn admit(self, requested: Option<u32>) -> Result<()> {
        match self {
            Self::Exhausted(reason) => Err(BelltowerError::Protocol(reason)),
            Self::Available { child_max, .. } if requested.is_some_and(|n| n > child_max) => {
                Err(BelltowerError::Protocol(format!(
                    "max_descendants exceeds the available allowance. After creating this child the maximum is {child_max}."
                )))
            }
            Self::Available { .. } => Ok(()),
        }
    }
}

impl SqliteSessionStore {
    pub fn remaining_descendants(&self, id: SessionId) -> Result<u32> {
        Ok(match Self::spawn_capacity_with(&self.connection, id)? {
            SpawnCapacity::Available { remaining, .. } => remaining,
            SpawnCapacity::Exhausted(_) => 0,
        })
    }

    pub fn check_subagent_spawn(&self, id: SessionId, requested: Option<u32>) -> Result<()> {
        Self::spawn_capacity_with(&self.connection, id)?.admit(requested)
    }

    // One snapshot for preflight and inspection. Admission runs the identical
    // query inside the IMMEDIATE transaction that creates the new session.
    pub(super) fn spawn_capacity_with(db: &Connection, parent: SessionId) -> Result<SpawnCapacity> {
        let mut query = db
            .prepare_cached(
                "WITH RECURSIVE ancestors(id, parent) AS (
                 SELECT session_id, parent_session_id FROM sessions WHERE session_id = ?1
                 UNION
                 SELECT s.session_id, s.parent_session_id
                 FROM sessions s JOIN ancestors a ON s.session_id = a.parent
             ), subtrees(owner, id) AS (
                 SELECT id, id FROM ancestors
                 UNION
                 SELECT t.owner, s.session_id
                 FROM sessions s JOIN subtrees t ON s.parent_session_id = t.id
             )
             SELECT a.id, a.parent IS NULL,
                    (SELECT event_json -> ?2 FROM events WHERE session_id = a.id
                     AND event_kind = 'session.started' ORDER BY seq_id LIMIT 1),
                    (SELECT count(*) - 1 FROM subtrees WHERE owner = a.id) AS descendants
             FROM ancestors a ORDER BY descendants DESC",
            )
            .map_err(storage_error)?;
        let path = format!("$.attributes.\"{SPAWN_MAX_DESCENDANTS_ATTRIBUTE}\"");
        let rows = query
            .query_map(params![parent.to_string(), path], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, u32>(3)?,
                ))
            })
            .map_err(storage_error)?;

        let mut ancestors = 0;
        let mut found_root = false;
        let task_limit = MAX_RELATED_SESSION_DESCENDANTS as u32;
        let mut remaining = task_limit;
        let mut exhausted = None;
        for row in rows {
            let (owner, is_root, allowance, descendants) = row.map_err(storage_error)?;
            ancestors += 1;
            found_root |= is_root;
            if is_root {
                remaining = remaining.min(task_limit.saturating_sub(descendants));
                if descendants >= task_limit {
                    exhausted = Some(format!("subagent lineage limit of {task_limit} reached"));
                }
            }
            if let Some(raw) = allowance {
                let limit: u32 = serde_json::from_str(&raw)?;
                remaining = remaining.min(limit.saturating_sub(descendants));
                if descendants >= limit {
                    exhausted = Some(format!(
                        "subagent descendant limit of {limit} reached for session {owner}"
                    ));
                }
            }
        }
        if ancestors == 0 {
            return Err(BelltowerError::NotFound(format!("session `{parent}`")));
        }
        if !found_root {
            return Err(BelltowerError::InvalidState(
                "session lineage has no reachable root session".into(),
            ));
        }
        // The ancestor count includes the parent, so it is also the new child's depth.
        if ancestors > MAX_RELATED_SESSION_DEPTH {
            return Ok(SpawnCapacity::Exhausted(format!(
                "subagent depth limit of {MAX_RELATED_SESSION_DEPTH} reached"
            )));
        }
        if let Some(reason) = exhausted {
            return Ok(SpawnCapacity::Exhausted(reason));
        }
        let child_max = if ancestors == MAX_RELATED_SESSION_DEPTH {
            0
        } else {
            remaining - 1
        };
        Ok(SpawnCapacity::Available {
            remaining,
            child_max,
        })
    }
}
