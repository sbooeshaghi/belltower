//! Centralized model capability checks.
//!
//! Every "does model X support Y" predicate that more than one crate needs
//! lives here, so capability tables cannot fork per crate. bt-context uses
//! these to pick request defaults; bt-providers uses them to keep wire
//! requests inside what each endpoint actually accepts.

use crate::types::{ThinkingConfig, ThinkingEffort};

/// A routing tag is an opaque catalog identifier, never a URL to contact.
pub fn validate_provider_endpoint(provider: &str, tag: &str) -> crate::Result<()> {
    if provider != "openrouter" {
        return Err(crate::BelltowerError::Unsupported(format!(
            "provider endpoint selection is unavailable for {provider}"
        )));
    }
    if tag.is_empty() || tag.len() > 256 || tag.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(crate::BelltowerError::Protocol(
            "invalid provider endpoint tag".into(),
        ));
    }
    Ok(())
}

/// Official OpenAI model families served by the stateless Responses adapter.
/// Other OpenAI-compatible providers choose their own protocol and model names.
pub fn openai_uses_responses(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    ["gpt-5", "gpt-6", "o3-pro", "codex-mini-latest"]
        .iter()
        .any(|prefix| model_family(&name, prefix))
}

fn model_family(name: &str, family: &str) -> bool {
    name.strip_prefix(family)
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['.', '-']))
}

/// Models for which Belltower can request a reasoning effort.
#[must_use]
pub fn openai_reasoning_family(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("o1")
        || model.starts_with("o3")
        || model.starts_with("o4")
        || (openai_uses_responses(&model) && !model.contains("-chat"))
}

/// Default reasoning effort to request when the operator did not set one.
///
/// Preserve the launcher's historical defaults on the o-series and GPT-5.
/// Newly supported GPT-6 models supply their own defaults.
#[must_use]
pub fn openai_default_reasoning_effort(model: &str) -> Option<ThinkingEffort> {
    if !openai_reasoning_family(model) || model_family(&model.to_ascii_lowercase(), "gpt-6") {
        return None;
    }
    if model.to_ascii_lowercase().contains("codex-max") {
        return Some(ThinkingEffort::XHigh);
    }
    Some(ThinkingEffort::High)
}

/// Validate known restrictions without substituting a different effort.
pub fn validate_openai_thinking(
    model: &str,
    thinking: Option<&crate::ThinkingConfig>,
) -> crate::Result<()> {
    let Some(thinking) = thinking else {
        return Ok(());
    };
    if !openai_reasoning_family(model) || thinking.budget_tokens.is_some() {
        return Err(crate::BelltowerError::Unsupported(format!(
            "OpenAI model `{model}` requires a supported named reasoning effort"
        )));
    }
    let effort = if thinking.enabled {
        thinking.effort
    } else {
        Some(ThinkingEffort::None)
    };
    let name = model.to_ascii_lowercase();
    if (effort == Some(ThinkingEffort::None)
        && ["gpt-6-astra", "gpt-6.1-sol", "gpt-6.2-astra", "gpt-6.2-sol"]
            .iter()
            .any(|family| model_family(&name, family)))
        || (effort == Some(ThinkingEffort::Minimal) && model_family(&name, "gpt-6.1-sol"))
        || (!openai_uses_responses(model)
            && matches!(effort, Some(ThinkingEffort::Max | ThinkingEffort::XHigh)))
    {
        return Err(crate::BelltowerError::Unsupported(format!(
            "the requested reasoning effort is unsupported for OpenAI model `{model}`; choose a supported effort"
        )));
    }
    Ok(())
}

/// Anthropic models with extended thinking support: the claude-4 and claude-5
/// generations (opus/sonnet/haiku/fable/mythos and future family names).
/// Parses the first numeric segment after the `claude-` prefix so new family
/// names do not silently lose thinking.
#[must_use]
pub fn anthropic_supports_thinking(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let Some(rest) = model.strip_prefix("claude-") else {
        return false;
    };
    rest.split('-')
        .find_map(|segment| segment.parse::<u32>().ok())
        .is_some_and(|major| major >= 4)
}

/// K3 accepts exactly these efforts; unsupported requests are errors, not silent clamps.
pub fn kimi_reasoning_effort(
    thinking: Option<&crate::ThinkingConfig>,
) -> crate::Result<ThinkingEffort> {
    let Some(thinking) = thinking else {
        return Ok(ThinkingEffort::Max);
    };
    let effort = thinking.effort.unwrap_or(ThinkingEffort::Max);
    if !thinking.enabled
        || !matches!(
            effort,
            ThinkingEffort::Low | ThinkingEffort::High | ThinkingEffort::Max
        )
        || thinking.budget_tokens.is_some()
    {
        return Err(crate::BelltowerError::Unsupported("Kimi K3 always thinks; choose low, high, or max effort without a separate thinking budget".into()));
    }
    Ok(effort)
}

/// Select low effort for a short context summary on a recognized profile.
/// OpenRouter callers supply the reasoning control advertised for their route.
/// An absent configuration leaves the provider's defaults in effect.
#[must_use]
pub fn summary_thinking(
    profile: &str,
    model: &str,
    advertised_reasoning: bool,
) -> Option<ThinkingConfig> {
    let supports_low = match profile {
        "kimi" => model == "kimi-k3",
        "openai" | "openai-chatgpt" => {
            let model = model.to_ascii_lowercase();
            openai_reasoning_family(&model)
                && !["o1-mini", "o1-preview"]
                    .iter()
                    .any(|family| model_family(&model, family))
        }
        "openrouter" => advertised_reasoning,
        _ => false,
    };
    supports_low.then_some(ThinkingConfig {
        enabled: true,
        effort: Some(ThinkingEffort::Low),
        budget_tokens: None,
        include_summaries: false,
    })
}

/// Explicit native Ollama profile supports the OpenAI-compatible seed field.
/// Generic compatible endpoints and providers without a verified contract do not.
#[must_use]
pub fn supports_seed(provider: &str, _model: &str) -> bool {
    provider == "ollama"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_summary_effort_uses_known_or_advertised_reasoning_controls() {
        for (profile, model, advertised) in [
            ("kimi", "kimi-k3", false),
            ("openai", "gpt-6.2-sol", false),
            ("openai-chatgpt", "gpt-5.4", false),
            ("openrouter", "moonshotai/kimi-k3.1-pro", true),
        ] {
            assert_eq!(
                summary_thinking(profile, model, advertised),
                Some(ThinkingConfig {
                    enabled: true,
                    effort: Some(ThinkingEffort::Low),
                    budget_tokens: None,
                    include_summaries: false,
                })
            );
        }
        for (profile, model, advertised) in [
            ("openrouter", "moonshotai/kimi-k3.1-pro", false),
            ("openai-compatible", "gpt-6.2-sol", true),
            ("openai", "gpt-4o", false),
            ("openai", "o1-preview", false),
            ("anthropic", "claude-sonnet-4-6", true),
            ("kimi", "unknown", false),
        ] {
            assert_eq!(summary_thinking(profile, model, advertised), None);
        }
    }

    #[test]
    fn openai_family_covers_o_series_and_gpt5() {
        assert!(openai_reasoning_family("o3-mini"));
        assert!(openai_reasoning_family("gpt-5"));
        assert!(openai_reasoning_family("gpt-5.4-mini"));
        assert!(openai_reasoning_family("GPT-5.1-codex-max"));
        assert!(!openai_reasoning_family("gpt-4o"));
        assert!(!openai_reasoning_family("qwen3:latest"));
    }

    #[test]
    fn established_defaults_are_preserved_and_new_models_choose_their_default() {
        assert_eq!(
            openai_default_reasoning_effort("gpt-5.4-mini"),
            Some(ThinkingEffort::High)
        );
        assert_eq!(
            openai_default_reasoning_effort("gpt-5.4"),
            Some(ThinkingEffort::High)
        );
        assert_eq!(
            openai_default_reasoning_effort("gpt-5.1"),
            Some(ThinkingEffort::High)
        );
        assert_eq!(
            openai_default_reasoning_effort("gpt-5.1-codex-max"),
            Some(ThinkingEffort::XHigh)
        );
        assert_eq!(
            openai_default_reasoning_effort("o3"),
            Some(ThinkingEffort::High)
        );
        assert_eq!(openai_default_reasoning_effort("gpt-4o"), None);
        assert_eq!(openai_default_reasoning_effort("gpt-6-astra"), None);
    }

    #[test]
    fn an_explicit_effort_is_preserved_or_rejected() {
        let options = crate::SessionExecutionConfig {
            reasoning_effort: Some(ThinkingEffort::Medium),
            ..Default::default()
        };
        let medium = options.thinking();
        assert!(validate_openai_thinking("gpt-6-astra", medium.as_ref()).is_ok());
        assert!(validate_openai_thinking("gpt-4o", medium.as_ref()).is_err());
        let none = crate::SessionExecutionConfig {
            reasoning_effort: Some(ThinkingEffort::None),
            ..options
        }
        .thinking();
        assert!(validate_openai_thinking("gpt-6-astra", none.as_ref()).is_err());
        assert!(validate_openai_thinking("gpt-6-astra", None).is_ok());
    }

    #[test]
    fn responses_models_and_legacy_models_choose_their_own_wire_protocol() {
        for model in [
            "gpt-6-astra",
            "GPT-6.2-Sol",
            "gpt-5.4",
            "gpt-5.2-codex",
            "o3-pro",
        ] {
            assert!(openai_uses_responses(model), "{model}");
        }
        for model in ["gpt-4o", "o3-mini", "gpt-50", "openai/gpt-6-astra"] {
            assert!(!openai_uses_responses(model), "{model}");
        }
    }

    #[test]
    fn anthropic_thinking_covers_claude_4_and_5_generations() {
        assert!(anthropic_supports_thinking("claude-opus-4-8"));
        assert!(anthropic_supports_thinking("claude-sonnet-4-6"));
        assert!(anthropic_supports_thinking("claude-haiku-4-5-20251001"));
        assert!(anthropic_supports_thinking("claude-sonnet-5"));
        assert!(anthropic_supports_thinking("claude-fable-5"));
        assert!(!anthropic_supports_thinking("claude-3-5-sonnet-latest"));
        assert!(!anthropic_supports_thinking("gpt-5.4"));
    }
}
