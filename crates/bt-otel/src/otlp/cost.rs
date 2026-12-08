//! OpenInference cost attributes for an LLM span in a frozen session export.
use super::{OtlpLlmSpan, double_attr};
use bt_core::{CompletionCharge, InspectionCallCharge, TurnId, oi_attrs};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn push_attributes(
    attributes: &mut Vec<Value>,
    llm: &OtlpLlmSpan,
    turn_id: TurnId,
    charges: Option<&BTreeMap<(TurnId, u32), InspectionCallCharge>>,
) {
    let evidence = charges.and_then(|charges| charges.get(&(turn_id, llm.ordinal)));
    let breakdown = llm
        .cost
        .as_ref()
        .filter(|_| !evidence.is_some_and(|charge| charge.replaces_estimate));
    if let Some(cost) = breakdown {
        attributes.push(double_attr(oi_attrs::LLM_COST_PROMPT, cost.prompt_usd));
        attributes.push(double_attr(
            oi_attrs::LLM_COST_COMPLETION,
            cost.completion_usd,
        ));
        attributes.push(double_attr("belltower.cost.prompt_usd", cost.prompt_usd));
        attributes.push(double_attr(
            "belltower.cost.completion_usd",
            cost.completion_usd,
        ));
    }
    let total = if charges.is_some() {
        let (reported, configured) = match evidence {
            Some(charge) => (
                charge.reported_usd.and_then(|usd| f64::try_from(usd).ok()),
                charge
                    .configured_usd
                    .and_then(|usd| f64::try_from(usd).ok()),
            ),
            None => match llm.event_charge {
                Some(CompletionCharge::Reported(usd)) => (Some(usd), None),
                Some(charge @ CompletionCharge::Configured(_)) => (None, Some(charge.usd())),
                _ => (None, None),
            },
        };
        let amounts = [
            ("belltower.cost.reported_usd", reported),
            ("belltower.cost.configured_usd", configured),
            (
                "belltower.cost.estimated_usd",
                breakdown.map(|cost| cost.total_usd),
            ),
        ];
        let mut total = None;
        for (key, usd) in amounts {
            if let Some(usd) = usd {
                attributes.push(double_attr(key, usd));
                *total.get_or_insert(0.0) += usd;
            }
        }
        total
    } else {
        llm.event_charge.map(CompletionCharge::usd)
    };
    if let Some(usd) = total {
        attributes.push(double_attr(oi_attrs::LLM_COST_TOTAL, usd));
        attributes.push(double_attr("belltower.cost.total_usd", usd));
    }
}
