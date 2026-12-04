use crate::{EventEnvelope, EventPayload, SessionUsageSummary, TraceTurnInspection, oi_attrs};

/// USD for one model call. An absent charge is different from a reported zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompletionCharge {
    Reported(f64),
    Estimated(f64),
}

impl CompletionCharge {
    pub fn usd(self) -> f64 {
        match self {
            Self::Reported(usd) | Self::Estimated(usd) => usd,
        }
    }
}

impl EventEnvelope {
    pub fn completion_charge(&self) -> Option<CompletionCharge> {
        let EventPayload::CompletionFinished { cost, .. } = &self.payload else {
            return None;
        };
        self.attributes
            .get(oi_attrs::LLM_COST_TOTAL)
            .and_then(|v| v.as_f64())
            .filter(|usd| usd.is_finite() && *usd >= 0.0)
            .map(CompletionCharge::Reported)
            .or_else(|| {
                cost.as_ref()
                    .map(|c| CompletionCharge::Estimated(c.total_usd))
            })
    }
}

impl SessionUsageSummary {
    pub fn observe(&mut self, event: &EventEnvelope) {
        match &event.payload {
            EventPayload::CompletionFinished {
                model,
                usage,
                latency_ms,
                ..
            } => {
                self.calls += 1;
                if usage.reported.unwrap_or(usage.total_tokens > 0) {
                    self.tokens += usage.total_tokens;
                } else {
                    self.calls_without_usage += 1;
                }
                if let Some(charge) = event.completion_charge() {
                    self.cost_usd += charge.usd();
                    self.reported_cost_calls +=
                        u64::from(matches!(charge, CompletionCharge::Reported(_)));
                } else {
                    self.unpriced_calls += 1;
                }
                self.call_duration_ms += latency_ms;
                self.models.insert(model.clone());
            }
            EventPayload::TurnFinished { latency_ms, .. } => self.turn_duration_ms += latency_ms,
            _ => {}
        }
    }
}

impl TraceTurnInspection {
    pub fn known_cost_usd(&self) -> Option<f64> {
        let estimate = self.cost.as_ref().map(|cost| cost.total_usd);
        match (self.reported_cost_usd, estimate) {
            (Some(reported), Some(estimated)) => Some(reported + estimated),
            (reported, estimated) => reported.or(estimated),
        }
    }
}
