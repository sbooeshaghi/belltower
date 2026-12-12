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
    pub(super) fn question_panel_is_active(&self) -> bool {
        !self.has_pending_request()
            && !self.composer.input.trim_start().starts_with('/')
            && !self.pending_inputs.is_empty()
    }

    pub(super) fn approval_menu_is_active(&self) -> bool {
        self.pending_approval.is_none() && !self.pending_approvals.is_empty()
    }

    pub(super) fn clamp_approval_menu_selection(&mut self) {
        let len = ApprovalMenuChoice::all().len();
        if self.pending_approvals.is_empty() || len == 0 {
            self.bottom_shell.approval_menu_selection = 0;
        } else if self.bottom_shell.approval_menu_selection >= len {
            self.bottom_shell.approval_menu_selection = len - 1;
        }
    }

    pub(super) fn clamp_question_choice_selection(&mut self) {
        let len = self
            .pending_inputs
            .first()
            .map(|pending| pending.choices.len())
            .unwrap_or(0);
        if len == 0 {
            self.bottom_shell.question_choice_selection = 0;
        } else if self.bottom_shell.question_choice_selection >= len {
            self.bottom_shell.question_choice_selection = len - 1;
        }
    }

    pub(super) fn select_previous_question_choice(&mut self) {
        if !self.question_panel_is_active() {
            return;
        }
        let len = self
            .pending_inputs
            .first()
            .map(|pending| pending.choices.len())
            .unwrap_or(0);
        if len == 0 {
            return;
        }
        self.bottom_shell.question_choice_selection = self
            .bottom_shell
            .question_choice_selection
            .saturating_sub(1);
    }

    pub(super) fn select_next_question_choice(&mut self) {
        if !self.question_panel_is_active() {
            return;
        }
        let len = self
            .pending_inputs
            .first()
            .map(|pending| pending.choices.len())
            .unwrap_or(0);
        if len == 0 {
            return;
        }
        self.bottom_shell.question_choice_selection =
            (self.bottom_shell.question_choice_selection + 1).min(len - 1);
    }

    pub(super) fn selected_question_choice(&self) -> Option<String> {
        if !self.question_panel_is_active() {
            return None;
        }
        self.pending_inputs.first().and_then(|pending| {
            pending
                .choices
                .get(self.bottom_shell.question_choice_selection)
                .cloned()
        })
    }

    pub(super) fn select_previous_approval_choice(&mut self) {
        let len = ApprovalMenuChoice::all().len();
        if !self.approval_menu_is_active() || len == 0 {
            return;
        }
        self.bottom_shell.approval_menu_selection =
            self.bottom_shell.approval_menu_selection.saturating_sub(1);
    }

    pub(super) fn select_next_approval_choice(&mut self) {
        let len = ApprovalMenuChoice::all().len();
        if !self.approval_menu_is_active() || len == 0 {
            return;
        }
        self.bottom_shell.approval_menu_selection =
            (self.bottom_shell.approval_menu_selection + 1).min(len - 1);
    }

    pub(super) fn selected_approval_choice(&self) -> Option<ApprovalMenuChoice> {
        self.approval_menu_is_active()
            .then(|| {
                ApprovalMenuChoice::all()
                    .get(self.bottom_shell.approval_menu_selection)
                    .copied()
            })
            .flatten()
    }
}
