use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingToolView {
    pub(crate) call_id: ToolCallId,
    pub(crate) tool_name: String,
    pub(crate) detail: Option<String>,
}

pub(crate) fn pending_tool_calls(messages: &[Message]) -> Vec<PendingToolView> {
    // The latest occurrence wins. Providers can reuse an ID in a later turn.
    let mut seen = std::collections::BTreeSet::new();
    messages
        .iter()
        .rev()
        .filter_map(|message| {
            if let Some(result) = message.tool_result() {
                seen.insert(result.call_id.to_string());
                return None;
            }
            let call = message.tool_call()?;
            (seen.insert(call.call_id.clone()) && call.tool_name != "ask").then(|| {
                PendingToolView {
                    call_id: ToolCallId::new(call.call_id.clone()),
                    tool_name: call.tool_name.clone(),
                    detail: summarize_tool_detail(&call.tool_name, &call.arguments),
                }
            })
        })
        .collect()
}

pub(crate) fn summarize_tool_detail(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> Option<String> {
    match tool_name {
        "list" => Some(truncate_detail(
            arguments
                .get("path")
                .and_then(|value| value.as_str())
                .unwrap_or("."),
        )),
        "shell" => arguments
            .get("command")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        "read" | "write" | "edit" => arguments
            .get("path")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        "search" => arguments
            .get("query")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        "web_search" => arguments
            .get("query")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        "fetch" | "web_fetch" => arguments
            .get("url")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        "ask" => arguments
            .get("question")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        "inspect" => arguments
            .get("query")
            .and_then(|value| value.as_str())
            .map(truncate_detail),
        _ => None,
    }
}
