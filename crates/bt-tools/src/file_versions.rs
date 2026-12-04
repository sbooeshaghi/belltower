use bt_core::{Message, MessagePart, PortableHash, Role, ToolResultEnvelope};
use camino::{Utf8Path, Utf8PathBuf};
use serde_json::Value;
use std::collections::HashMap;

/// Read and write observations projected from one branch's tool results.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileVersions(HashMap<Utf8PathBuf, PortableHash>);

impl FileVersions {
    pub fn from_messages<'a>(messages: impl IntoIterator<Item = &'a Message>) -> Self {
        let mut versions = Self::default();
        for message in messages {
            if message.role == Role::Tool {
                for part in &message.parts {
                    if let MessagePart::ToolResult { result } = part {
                        versions.observe(result);
                    }
                }
            }
        }
        versions
    }

    pub fn observe(&mut self, result: &ToolResultEnvelope) {
        if !matches!(result.tool_name.as_str(), "read" | "write") {
            return;
        }
        let Some(path) = result.output["path"].as_str().map(Utf8Path::new) else {
            return;
        };
        if result.is_error {
            if result.tool_name == "read" && result.output["exists"] == false {
                self.0.remove(path);
            }
        } else if let Some(hash) = result.output["content_hash"]
            .as_str()
            .and_then(|h| h.parse().ok())
        {
            self.0.insert(path.to_owned(), hash);
        } else {
            // Older tool results can be replayed, but supply no write precondition.
            self.0.remove(path);
        }
    }

    pub fn for_write(&self, root: &Utf8Path, arguments: &Value) -> Option<PortableHash> {
        let path = arguments.get("path")?.as_str()?;
        // A container root belongs to the guest and may not exist on the host.
        let lookup = |base: &Utf8Path| {
            let key = crate::filesystem::workspace_path(root, base, path).ok()?;
            self.0.get(&key).cloned()
        };
        lookup(root).or_else(|| lookup(&root.canonicalize_utf8().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bt_core::ToolCallId;
    use serde_json::json;

    #[test]
    fn replay_uses_only_versioned_tool_results_for_the_requested_path() {
        let root = Utf8Path::new("/workspace");
        let path = root.join("settings");
        let args = json!({"path": "dir/../settings"});
        let hash = PortableHash::from_sha256_hex("a".repeat(64));
        let message = |role, name: &str, output| {
            Message::new(
                role,
                vec![MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        images: Vec::new(),
                        call_id: ToolCallId::new("call"),
                        tool_name: name.into(),
                        is_error: false,
                        output,
                        duration_ms: None,
                    },
                }],
            )
        };
        let current = json!({"path": path, "content_hash": hash});
        let mut history = vec![message(Role::User, "read", current.clone())];
        assert!(
            FileVersions::from_messages(&history)
                .for_write(root, &args)
                .is_none()
        );
        history.push(message(Role::Tool, "write", current));
        let versions = FileVersions::from_messages(&history);
        assert_eq!(versions.for_write(root, &args), Some(hash));
        assert!(
            versions
                .for_write(root, &json!({"path": "other"}))
                .is_none()
        );
        history.push(message(
            Role::Tool,
            "read",
            json!({"path": path, "content": "legacy"}),
        ));
        assert!(
            FileVersions::from_messages(&history)
                .for_write(root, &args)
                .is_none()
        );
    }
}
