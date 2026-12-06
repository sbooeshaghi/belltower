use crate::{
    BILLING_RATED_USD_ATTRIBUTE, Decimal, EventEnvelope, EventPayload, SessionUsageSummary,
    TraceTurnInspection, oi_attrs,
};

/// USD for one model call. An absent charge is different from a reported zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompletionCharge {
    Reported(f64),
    Configured(Decimal),
    Estimated(f64),
}

impl CompletionCharge {
    pub fn usd(self) -> f64 {
        match self {
            Self::Reported(usd) | Self::Estimated(usd) => usd,
            Self::Configured(usd) => f64::try_from(usd).expect("a decimal charge fits in f64"),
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
                self.attributes
                    .get(BILLING_RATED_USD_ATTRIBUTE)
                    .and_then(|v| v.as_str())
                    .and_then(|usd| Decimal::from_str_exact(usd).ok())
                    .filter(|usd| *usd >= Decimal::ZERO)
                    .map(CompletionCharge::Configured)
            })
            .or_else(|| {
                cost.as_ref()
                    .map(|c| CompletionCharge::Estimated(c.total_usd))
            })
    }
}

impl SessionUsageSummary {
    pub fn add_session(&mut self, other: &Self) -> crate::Result<()> {
        self.cost.add(&other.cost)?;
        self.calls += other.calls;
        self.tokens += other.tokens;
        self.tool_calls += other.tool_calls;
        self.calls_without_usage += other.calls_without_usage;
        self.cost_usd += other.cost_usd;
        self.reported_cost_calls += other.reported_cost_calls;
        self.unpriced_calls += other.unpriced_calls;
        self.call_duration_ms += other.call_duration_ms;
        self.turn_duration_ms += other.turn_duration_ms;
        self.models.extend(other.models.iter().cloned());
        Ok(())
    }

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
        [
            self.reported_cost_usd,
            self.configured_cost_usd,
            self.cost.as_ref().map(|cost| cost.total_usd),
        ]
        .into_iter()
        .flatten()
        .reduce(|left, right| left + right)
    }
}
