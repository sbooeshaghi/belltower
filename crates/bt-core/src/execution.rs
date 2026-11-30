//! Immutable execution policy recorded on the canonical session-start event.
use serde::{Deserialize, Serialize};

pub const SESSION_EXECUTION_ATTRIBUTE: &str = "belltower.execution";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionExecutionConfig {
    #[serde(default)]
    pub seed: Option<i64>,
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
            tools_enabled: true,
            load_instructions: true,
        }
    }
}
