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

impl ChatApp {
    // A question owns literal input until Ctrl+O opens a separate command draft.
    pub(super) fn composing_answer(&self) -> bool {
        !self.pending_inputs.is_empty() && self.bottom_shell.menu_draft.is_none()
    }

    pub(super) fn question_panel_is_active(&self) -> bool {
        !self.has_pending_request() && self.composing_answer()
    }

    pub(super) fn approval_menu_is_active(&self) -> bool {
        self.pending_approval.is_none() && !self.pending_approvals.is_empty()
    }

    // Only the foreground prompt can receive a keyboard choice.
    pub(super) fn prompt_seq(&self) -> Option<i64> {
        self.pending_approvals
            .first()
            .map(|p| p.request_seq)
            .or_else(|| self.pending_inputs.first().map(|p| p.request_seq))
    }

    pub(super) fn move_prompt_selection(&mut self, step: isize) -> bool {
        let len = if self.approval_menu_is_active() {
            ApprovalMenuChoice::all().len()
        } else if self.question_panel_is_active() && self.composer.input.is_empty() {
            self.pending_inputs[0].choices.len()
        } else {
            return false;
        };
        let Some(last) = len.checked_sub(1) else {
            return false;
        };
        self.bottom_shell.prompt_selection = Some(match self.bottom_shell.prompt_selection {
            None if step < 0 => last,
            None => 0,
            Some(index) => index.saturating_add_signed(step).min(last),
        });
        true
    }

    pub(super) fn selected_question_choice(&self) -> Option<String> {
        if !self.question_panel_is_active() {
            return None;
        }
        self.pending_inputs
            .first()?
            .choices
            .get(self.bottom_shell.prompt_selection?)
            .cloned()
    }
}
