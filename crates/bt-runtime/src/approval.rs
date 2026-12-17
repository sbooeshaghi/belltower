use bt_core::{
    ApprovalDecision, ApprovalDecisionSource, ApprovalRequest, ApprovalRequirement, ApprovalScope,
    Result, SessionId, ToolDisplayGroup, ToolRiskClass, traits::ApprovalEvaluator,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct ApprovalState {
    inner: Mutex<ApprovalStore>,
}

#[derive(Default)]
struct ApprovalStore {
    per_session: HashMap<(SessionId, String), ApprovalDecision>,
    global: HashMap<String, ApprovalDecision>,
}

impl ApprovalState {
    fn lock_store(&self) -> Result<std::sync::MutexGuard<'_, ApprovalStore>> {
        self.inner
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("approval lock poisoned".to_owned()))
    }

    /// Only called after a resolution is committed, or when replaying the journal.
    pub(crate) fn seed_reusable_decision(
        &self,
        session_id: SessionId,
        fingerprint: String,
        decision: ApprovalDecision,
    ) -> Result<()> {
        match decision_scope(&decision) {
            // A one-time decision is applied to the current continuation directly.
            ApprovalScope::Once => {}
            ApprovalScope::Session => {
                self.lock_store()?
                    .per_session
                    .insert((session_id, fingerprint), decision);
            }
            ApprovalScope::Always => {
                self.lock_store()?.global.insert(fingerprint, decision);
            }
        }
        Ok(())
    }
}

impl ApprovalEvaluator for ApprovalState {
    fn evaluate(&self, request: &ApprovalRequest) -> Result<Option<ApprovalDecision>> {
        let fingerprint = request.fingerprint();
        let store = self.lock_store()?;
        Ok(store
            .per_session
            .get(&(request.session_id, fingerprint.clone()))
            .or_else(|| store.global.get(&fingerprint))
            .cloned())
    }
}

pub struct PolicyApprovalEvaluator {
    state: Arc<ApprovalState>,
    auto_approve_patterns: Vec<String>,
    /// Sessions running in auto-approval mode: every approval request
    /// resolves as a recorded policy decision instead of waiting on a human.
    /// The value records whether a newly spawned agent can inherit the mode.
    auto_approve_sessions: std::sync::RwLock<HashMap<SessionId, bool>>,
}

impl PolicyApprovalEvaluator {
    #[must_use]
    pub fn new(state: Arc<ApprovalState>, auto_approve_patterns: Vec<String>) -> Self {
        Self {
            state,
            auto_approve_patterns,
            auto_approve_sessions: Default::default(),
        }
    }

    pub fn set_session_auto_approval(&self, session_id: bt_core::SessionId, enabled: bool) {
        self.set_auto_approval(session_id, enabled, true);
    }

    pub fn set_auto_approval(&self, session_id: SessionId, enabled: bool, inherit: bool) {
        let mut sessions = self
            .auto_approve_sessions
            .write()
            .expect("auto-approval registry poisoned");
        if enabled {
            sessions.insert(session_id, inherit);
        } else {
            sessions.remove(&session_id);
        }
    }

    fn auto_approval_scope(&self, session_id: SessionId) -> Option<bool> {
        self.auto_approve_sessions
            .read()
            .expect("auto-approval registry poisoned")
            .get(&session_id)
            .copied()
    }

    #[must_use]
    pub fn session_auto_approval(&self, session_id: SessionId) -> bool {
        self.auto_approval_scope(session_id).is_some()
    }

    pub fn child_inherits_auto_approval(&self, session_id: SessionId) -> bool {
        self.auto_approval_scope(session_id).unwrap_or(false)
    }

    fn auto_approve(&self, request: &ApprovalRequest) -> Option<ApprovalDecision> {
        let auto = self.auto_approval_scope(request.session_id);
        // A human's chat-only policy cannot authorize a wider grant.
        if auto == Some(false)
            && request.tool_name == "spawn_agent"
            && child_auto_approval(&request.arguments, false).ok()?
        {
            return None;
        }
        if auto.is_some() {
            return Some(ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "policy:session-auto-approve".to_owned(),
                // Each call has its own policy decision. Disabling the mode leaves no reusable grant.
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Policy {
                    rule: "session_auto_approve".to_owned(),
                },
            });
        }
        if matches!(request.requirement, ApprovalRequirement::FirstUsePerSession)
            && matches!(
                request.tool_metadata.risk_class,
                ToolRiskClass::Safe | ToolRiskClass::Moderate
            )
            && !matches!(
                request.tool_metadata.display_group,
                ToolDisplayGroup::External
            )
        {
            return Some(ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "policy:first-use-session".to_owned(),
                scope: ApprovalScope::Session,
                source: ApprovalDecisionSource::Policy {
                    rule: "first_use_session".to_owned(),
                },
            });
        }

        if matches!(
            request.tool_metadata.display_group,
            ToolDisplayGroup::Execution
        ) {
            let command = request
                .arguments
                .get("command")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if let Some(pattern) = self
                .auto_approve_patterns
                .iter()
                .find(|pattern| command_matches_pattern(command, pattern))
            {
                return Some(ApprovalDecision::Approved {
                    decided_at: time::OffsetDateTime::now_utc(),
                    decided_by: "policy:shell-pattern".to_owned(),
                    scope: ApprovalScope::Session,
                    source: ApprovalDecisionSource::Policy {
                        rule: format!("command_pattern:{pattern}"),
                    },
                });
            }
        }

        None
    }
}

/// Interpret the same spawn arguments at the approval gate and on dispatch.
pub fn child_auto_approval(arguments: &serde_json::Value, inheritable: bool) -> Result<bool> {
    match arguments
        .get("approval_mode")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
    {
        None | Some("" | "inherit") => Ok(inheritable),
        Some("auto") => Ok(true),
        Some("prompt") => Ok(false),
        Some(value) => Err(bt_core::BelltowerError::Tool(format!(
            "unsupported approval_mode `{value}`; expected inherit, auto, or prompt"
        ))),
    }
}

impl ApprovalEvaluator for PolicyApprovalEvaluator {
    fn evaluate(&self, request: &ApprovalRequest) -> Result<Option<ApprovalDecision>> {
        Ok(self
            .state
            .evaluate(request)?
            .or_else(|| self.auto_approve(request)))
    }
}

fn command_matches_pattern(command: &str, pattern: &str) -> bool {
    let command = command.trim();
    let pattern = pattern.trim();
    if pattern.is_empty() || contains_shell_control_syntax(command) {
        return false;
    }

    if command == pattern {
        return true;
    }

    command.strip_prefix(pattern).is_some_and(|remainder| {
        remainder
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace())
    })
}

fn contains_shell_control_syntax(command: &str) -> bool {
    command.chars().any(|ch| {
        matches!(
            ch,
            ';' | '&' | '|' | '<' | '>' | '`' | '$' | '\\' | '\n' | '\r'
        )
    })
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::{ApprovalState, PolicyApprovalEvaluator};
    use bt_core::{
        ApprovalDecision, ApprovalDecisionSource, ApprovalRequest, ApprovalRequirement,
        ApprovalScope, SessionId, ToolCallId, ToolDisplayGroup, ToolExecutionMode,
        ToolInterruptBehavior, ToolMetadata, ToolRiskClass, traits::ApprovalEvaluator,
    };
    use serde_json::json;
    use std::sync::Arc;

    fn request(
        session_id: SessionId,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> ApprovalRequest {
        ApprovalRequest {
            registry_schema_hash: None,
            session_id,
            call_id: ToolCallId::new(format!("call-{tool_name}")),
            tool_name: tool_name.to_owned(),
            arguments,
            requirement: if matches!(tool_name, "write" | "edit") {
                ApprovalRequirement::FirstUsePerSession
            } else if tool_name == "shell" {
                ApprovalRequirement::Always
            } else {
                ApprovalRequirement::Never
            },
            tool_metadata: metadata_for(tool_name),
            requested_at: time::OffsetDateTime::now_utc(),
        }
    }

    fn metadata_for(tool_name: &str) -> ToolMetadata {
        match tool_name {
            "write" | "edit" => ToolMetadata {
                risk_class: ToolRiskClass::Moderate,
                is_read_only: false,
                is_concurrency_safe: false,
                interrupt_behavior: ToolInterruptBehavior::WaitForCompletion,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: Vec::new(),
                display_group: ToolDisplayGroup::Codebase,
            },
            "shell" => ToolMetadata {
                risk_class: ToolRiskClass::High,
                is_read_only: false,
                is_concurrency_safe: false,
                interrupt_behavior: ToolInterruptBehavior::TerminateProcess,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: Vec::new(),
                display_group: ToolDisplayGroup::Execution,
            },
            _ => ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::Immediate,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: false,
                catalogue_tags: Vec::new(),
                display_group: ToolDisplayGroup::Inspection,
            },
        }
    }

    #[test]
    fn write_is_auto_approved() {
        let evaluator =
            PolicyApprovalEvaluator::new(Arc::new(ApprovalState::default()), Vec::new());
        let session_id = SessionId::new();
        let decision = evaluator
            .evaluate(&request(session_id, "write", json!({"path": "note.txt"})))
            .expect("evaluation should succeed");
        assert!(matches!(
            decision,
            Some(ApprovalDecision::Approved {
                scope: ApprovalScope::Session,
                ..
            })
        ));
    }

    #[test]
    fn session_auto_approval_resolves_always_requirements_as_policy() {
        let evaluator =
            PolicyApprovalEvaluator::new(Arc::new(ApprovalState::default()), Vec::new());
        let auto_session = SessionId::new();
        let other_session = SessionId::new();

        let blocked = evaluator
            .evaluate(&request(other_session, "shell", json!({"command": "rm x"})))
            .expect("evaluation should succeed");
        assert!(blocked.is_none(), "non-auto session must still prompt");

        evaluator.set_session_auto_approval(auto_session, true);
        let decision = evaluator
            .evaluate(&request(auto_session, "shell", json!({"command": "rm x"})))
            .expect("evaluation should succeed");
        assert!(matches!(
            decision,
            Some(ApprovalDecision::Approved {
                source: ApprovalDecisionSource::Policy { ref rule },
                scope: ApprovalScope::Once,
                ..
            }) if rule == "session_auto_approve"
        ));

        let still_blocked = evaluator
            .evaluate(&request(other_session, "shell", json!({"command": "rm x"})))
            .expect("evaluation should succeed");
        assert!(
            still_blocked.is_none(),
            "auto mode must stay scoped to its session"
        );

        evaluator.set_session_auto_approval(auto_session, false);
        let disabled_request = request(auto_session, "shell", json!({"command": "rm x"}));
        let disabled = evaluator
            .evaluate(&disabled_request)
            .expect("evaluation should succeed");
        assert!(
            disabled.is_none(),
            "an auto decision must not become a reusable session grant"
        );
    }

    #[test]
    fn chat_only_approval_cannot_authorize_automatic_children() {
        let id = SessionId::new();
        let evaluator = PolicyApprovalEvaluator::new(Arc::new(ApprovalState::default()), vec![]);
        for (inherit, mode, allowed) in [
            (false, "auto", false),
            (false, " auto ", false),
            (true, "auto", true),
            (false, "prompt", true),
            (false, "inherit", true),
        ] {
            evaluator.set_auto_approval(id, true, inherit);
            let spawn = request(id, "spawn_agent", json!({"approval_mode":mode}));
            assert_eq!(evaluator.evaluate(&spawn).unwrap().is_some(), allowed);
        }
    }

    #[test]
    fn matching_shell_pattern_is_auto_approved() {
        let evaluator = PolicyApprovalEvaluator::new(
            Arc::new(ApprovalState::default()),
            vec!["cargo test".to_owned()],
        );
        let session_id = SessionId::new();
        let decision = evaluator
            .evaluate(&request(
                session_id,
                "shell",
                json!({"command": "cargo test --workspace"}),
            ))
            .expect("evaluation should succeed");
        assert!(matches!(
            decision,
            Some(ApprovalDecision::Approved {
                scope: ApprovalScope::Session,
                ..
            })
        ));
    }

    #[test]
    fn shell_pattern_does_not_match_suffix_smuggling() {
        let evaluator = PolicyApprovalEvaluator::new(
            Arc::new(ApprovalState::default()),
            vec!["cargo test".to_owned()],
        );
        let session_id = SessionId::new();
        let decision = evaluator
            .evaluate(&request(
                session_id,
                "shell",
                json!({"command": "cargo testevil"}),
            ))
            .expect("evaluation should succeed");
        assert!(decision.is_none());
    }

    #[test]
    fn shell_pattern_does_not_match_control_operator_smuggling() {
        let evaluator = PolicyApprovalEvaluator::new(
            Arc::new(ApprovalState::default()),
            vec!["cargo test".to_owned()],
        );
        let session_id = SessionId::new();

        for command in [
            "cargo test --workspace && rm -rf /tmp/demo",
            "cargo test --workspace; rm -rf /tmp/demo",
            "cargo test --workspace | sh",
            "cargo test --workspace\nrm -rf /tmp/demo",
            "cargo test $(cat /tmp/hidden-args)",
            "cargo test > /tmp/output",
        ] {
            let decision = evaluator
                .evaluate(&request(session_id, "shell", json!({"command": command})))
                .expect("evaluation should succeed");
            assert!(decision.is_none(), "{command} should not be auto-approved");
        }
    }

    #[test]
    fn unknown_shell_command_stays_pending() {
        let evaluator = PolicyApprovalEvaluator::new(
            Arc::new(ApprovalState::default()),
            vec!["cargo test".to_owned()],
        );
        let session_id = SessionId::new();
        let decision = evaluator
            .evaluate(&request(
                session_id,
                "shell",
                json!({"command": "rm -rf /tmp/demo"}),
            ))
            .expect("evaluation should succeed");
        assert!(decision.is_none());
    }

    #[test]
    fn recorded_request_decision_wins_over_policy() {
        let state = Arc::new(ApprovalState::default());
        let session_id = SessionId::new();
        let approval_request = ApprovalRequest {
            registry_schema_hash: None,
            session_id,
            call_id: ToolCallId::new("call-shell"),
            tool_name: "shell".to_owned(),
            arguments: json!({"command": "cargo test --workspace"}),
            requirement: ApprovalRequirement::Always,
            tool_metadata: metadata_for("shell"),
            requested_at: time::OffsetDateTime::now_utc(),
        };
        state
            .seed_reusable_decision(
                session_id,
                approval_request.fingerprint(),
                ApprovalDecision::Denied {
                    decided_at: time::OffsetDateTime::now_utc(),
                    decided_by: "user".to_owned(),
                    reason: Some("no".to_owned()),
                    scope: ApprovalScope::Session,
                    source: ApprovalDecisionSource::Human,
                },
            )
            .expect("record decision");
        let evaluator = PolicyApprovalEvaluator::new(state, vec!["cargo test".to_owned()]);
        let decision = evaluator
            .evaluate(&approval_request)
            .expect("evaluation should succeed");
        assert!(matches!(
            decision,
            Some(ApprovalDecision::Denied {
                scope: ApprovalScope::Session,
                ..
            })
        ));
    }

    #[test]
    fn approvals_follow_the_full_arguments_and_scope_even_if_provider_ids_repeat() {
        for scope in [
            ApprovalScope::Once,
            ApprovalScope::Session,
            ApprovalScope::Always,
        ] {
            let state = ApprovalState::default();
            let session = SessionId::new();
            let mut original = request(
                session,
                "lookup",
                json!({"call_id":"batch","samples":[{"call_id":"A"}]}),
            );
            original.registry_schema_hash = Some("original".into());
            state
                .seed_reusable_decision(
                    session,
                    original.fingerprint(),
                    ApprovalDecision::Approved {
                        decided_at: time::OffsetDateTime::now_utc(),
                        decided_by: "user".to_owned(),
                        scope,
                        source: ApprovalDecisionSource::Human,
                    },
                )
                .unwrap();

            let authorized = |q: &ApprovalRequest| state.evaluate(q).unwrap().is_some();
            assert_eq!(authorized(&original), scope != ApprovalScope::Once);
            let mut next = original.clone();
            next.call_id = ToolCallId::new("different-provider-id");
            assert_eq!(authorized(&next), scope != ApprovalScope::Once);
            next.session_id = SessionId::new();
            assert_eq!(authorized(&next), scope == ApprovalScope::Always);

            let mut changed = original.clone();
            changed.registry_schema_hash = Some("other".into());
            assert!(!authorized(&changed));
            for pointer in ["/call_id", "/samples/0/call_id"] {
                let mut changed = original.clone();
                *changed.arguments.pointer_mut(pointer).unwrap() = json!("B");
                assert!(!authorized(&changed));
            }
        }
    }
}

fn decision_scope(decision: &ApprovalDecision) -> ApprovalScope {
    match decision {
        ApprovalDecision::Approved { scope, .. } | ApprovalDecision::Denied { scope, .. } => *scope,
    }
}
