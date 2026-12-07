use crate::CONTEXT_MAINTENANCE_LLM_CALL_ORDINAL;

/// Primary calls use ordinals 1 through this bit minus one.
pub const POST_TOOL_MAINTENANCE_ORDINAL_BIT: u32 = 1 << 31;

/// A post-tool summary uses the maintenance partition at the position of its
/// next primary call. The caller must pass a nonzero primary ordinal.
#[must_use]
pub const fn post_tool_maintenance_ordinal(next_primary_ordinal: u32) -> u32 {
    debug_assert!(!is_context_maintenance(next_primary_ordinal));
    POST_TOOL_MAINTENANCE_ORDINAL_BIT | next_primary_ordinal
}

/// Matches both pre-turn and post-tool context maintenance.
#[must_use]
pub const fn is_context_maintenance(ordinal: u32) -> bool {
    ordinal == CONTEXT_MAINTENANCE_LLM_CALL_ORDINAL
        || ordinal & POST_TOOL_MAINTENANCE_ORDINAL_BIT != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_calls_and_context_maintenance_have_disjoint_ordinals() {
        assert!(is_context_maintenance(0));
        for ordinal in [1, 2, POST_TOOL_MAINTENANCE_ORDINAL_BIT - 1] {
            assert!(!is_context_maintenance(ordinal));
            let maintenance = post_tool_maintenance_ordinal(ordinal);
            assert!(is_context_maintenance(maintenance));
            assert_eq!(maintenance & !POST_TOOL_MAINTENANCE_ORDINAL_BIT, ordinal);
        }
    }
}
