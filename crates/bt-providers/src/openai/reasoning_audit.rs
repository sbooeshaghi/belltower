use bt_core::{ObservedReasoning, ReasoningCoverage};
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

#[derive(Deserialize)]
struct Audit {
    observed_through: String,
    models: HashMap<String, HashMap<String, ObservedReasoning>>,
}

static AUDIT: LazyLock<Audit> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../data/openrouter-reasoning.json"))
        .expect("bundled OpenRouter reasoning observations must be valid")
});

pub(super) fn provider(model: &str, name: &str) -> Option<ObservedReasoning> {
    AUDIT.models.get(model)?.get(name).copied()
}

pub(super) fn coverage(model: &str) -> Option<ReasoningCoverage> {
    use ObservedReasoning::*;
    let providers = AUDIT.models.get(model)?;
    let mut counts = ReasoningCoverage {
        observed_through: AUDIT.observed_through.clone(),
        ..Default::default()
    };
    for &form in providers.values() {
        counts.sampled += 1;
        counts.readable += u32::from(matches!(
            form,
            Text | Summary | TextOrNone | TextWithoutAnswerOrNone | SummaryOrNone
        ));
        counts.text += u32::from(matches!(form, Text | TextOrNone | TextWithoutAnswerOrNone));
        counts.summary += u32::from(matches!(form, Summary | SummaryOrNone));
        counts.without_readable += u32::from(matches!(
            form,
            NoneReadable | TextOrNone | TextWithoutAnswerOrNone | SummaryOrNone
        ));
        counts.inconclusive += u32::from(form == Inconclusive);
    }
    Some(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_named_providers_and_preserves_mixed_and_unknown_observations() {
        assert_eq!(AUDIT.models.len(), 315);
        assert_eq!(AUDIT.models.values().map(HashMap::len).sum::<usize>(), 926);
        let ergo = coverage("amazon/ergo-1.0").unwrap();
        assert_eq!(
            (ergo.sampled, ergo.readable, ergo.text, ergo.summary),
            (7, 7, 6, 1)
        );
        assert_eq!(
            provider("amazon/ergo-1.0", "Amazon Bedrock"),
            Some(ObservedReasoning::Summary)
        );
        assert_eq!(
            provider("amazon/ergo-1.0", "Morph"),
            Some(ObservedReasoning::Text)
        );
        assert_eq!(provider("amazon/ergo-1.0", "New provider"), None);
        assert_eq!(coverage("amazon/ergo-1.0:free"), None);
        let all: Vec<_> = AUDIT.models.keys().filter_map(|id| coverage(id)).collect();
        assert_eq!(all.iter().map(|c| c.inconclusive).sum::<u32>(), 12);
        assert_eq!(all.iter().map(|c| c.text).sum::<u32>(), 671);
        assert_eq!(all.iter().map(|c| c.summary).sum::<u32>(), 88);
    }
}
