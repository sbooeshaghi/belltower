use super::OpenAiStreamDelta;
use bt_core::CompletionDelta;
use serde_json::{Value, json};

/// OpenRouter streams fragments of indexed reasoning blocks. Preserve the
/// order and provider fields for the next tool round on the same model.
#[derive(Default)]
pub(super) struct ReasoningDetails(Vec<Value>);

impl ReasoningDetails {
    fn push(&mut self, detail: Value) {
        let previous = self.0.iter_mut().find(|item| {
            item["type"] == detail["type"]
                && (detail["id"].is_string() && detail["id"] == item["id"]
                    || detail["index"].is_number()
                        && detail["index"] == item["index"]
                        && (detail["id"].is_null()
                            || item["id"].is_null()
                            || detail["id"] == item["id"]))
        });
        let (Some(previous), Value::Object(fragment)) = (previous, &detail) else {
            self.0.push(detail);
            return;
        };
        for (key, value) in fragment {
            if value.is_null() {
                continue;
            }
            if matches!(key.as_str(), "text" | "summary" | "signature" | "data")
                && let (Value::String(text), Some(next)) = (&mut previous[key], value.as_str())
            {
                text.push_str(next);
            } else {
                previous[key] = value.clone();
            }
        }
    }

    pub(super) fn replay(
        self,
        model: &str,
        provider_endpoint: Option<&str>,
    ) -> Option<CompletionDelta> {
        if self.0.is_empty() {
            return None;
        }
        let redacted = self
            .0
            .iter()
            .all(|detail| detail["type"] == "reasoning.encrypted");
        let mut replay = json!({"provider":"openrouter", "model":model, "details":self.0});
        if let Some(tag) = provider_endpoint {
            replay["provider_endpoint"] = json!(tag);
        }
        Some(CompletionDelta::AppendReasoning {
            text: None,
            summary: false,
            redacted,
            opaque_replay: Some(replay),
        })
    }
}

pub(super) fn visible_deltas(
    delta: &mut OpenAiStreamDelta,
    mut replay: Option<&mut ReasoningDetails>,
) -> Vec<CompletionDelta> {
    let visible = |text: String, summary| CompletionDelta::AppendReasoning {
        text: Some(text),
        summary,
        redacted: false,
        opaque_replay: None,
    };
    let mut deltas = Vec::new();
    if let Some(details) = delta.reasoning_details.take().filter(|d| !d.is_empty()) {
        // A gateway can mirror a summary into its flat field. The typed
        // record determines which text to display and prevents duplicates.
        for detail in details {
            let (field, summary) = match detail["type"].as_str() {
                Some("reasoning.text") => ("text", false),
                Some("reasoning.summary") => ("summary", true),
                _ => ("", false),
            };
            if let Some(text) = detail
                .get(field)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                deltas.push(visible(text.to_owned(), summary));
            }
            if let Some(replay) = replay.as_deref_mut() {
                replay.push(detail);
            }
        }
    } else if let Some(text) = delta
        .reasoning
        .take()
        .into_iter()
        .chain(delta.reasoning_content.take())
        .find(|s| !s.is_empty())
    {
        deltas.push(visible(text, false));
    }
    deltas
}
