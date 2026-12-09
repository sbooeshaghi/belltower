//! Immutable execution policy recorded on the canonical session-start event.
use crate::{ConnectionDescriptor, Result, ThinkingConfig, ThinkingEffort, model_capability};
use serde::{Deserialize, Serialize};

pub const REASONING_EFFORT_ATTRIBUTE: &str = "belltower.reasoning_effort";
pub const SESSION_EXECUTION_ATTRIBUTE: &str = "belltower.execution";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionExecutionConfig {
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ThinkingEffort>,
    #[serde(default = "tools_default")]
    pub tools_enabled: bool,
    #[serde(default = "tools_default")]
    pub load_instructions: bool,
}
const fn tools_default() -> bool {
    true
}
impl Default for SessionExecutionConfig {
    fn default() -> Self {
        Self {
            seed: None,
            reasoning_effort: None,
            tools_enabled: true,
            load_instructions: true,
        }
    }
}

impl SessionExecutionConfig {
    pub fn thinking(&self) -> Option<ThinkingConfig> {
        self.reasoning_effort.map(|effort| ThinkingConfig {
            enabled: effort != ThinkingEffort::None,
            effort: Some(effort),
            include_summaries: effort != ThinkingEffort::None,
            budget_tokens: None,
        })
    }

    pub fn validate_model(&self, connection: &ConnectionDescriptor, model: &str) -> Result<()> {
        let profile = connection.provider_profile();
        if self.seed.is_some() && !model_capability::supports_seed(profile, model) {
            return Err(crate::BelltowerError::Unsupported(
                "seed is not supported by this provider profile".into(),
            ));
        }
        let Some(thinking) = self.thinking() else {
            return Ok(());
        };
        match profile {
            "openai" => model_capability::validate_openai_thinking(model, Some(&thinking)),
            "kimi" => model_capability::kimi_reasoning_effort(Some(&thinking)).map(|_| ()),
            "openrouter" => Ok(()),
            _ => Err(crate::BelltowerError::Unsupported(format!(
                "provider `{profile}` does not support a pinned reasoning effort"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_execution_metadata_round_trips_without_a_reasoning_pin() {
        let original = serde_json::json!({"seed":7,"tools_enabled":true,"load_instructions":false});
        let policy: SessionExecutionConfig = serde_json::from_value(original.clone()).unwrap();
        assert!(policy.thinking().is_none());
        assert_eq!(serde_json::to_value(policy).unwrap(), original);
    }
}
