use crate::{BudgetConfig, ConnectionId, Decimal, SessionId, SessionUsageSummary, TokenUsage};
use serde::{Deserialize, Serialize};

/// Amounts are decimal USD. A provider-reported zero settles a call.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModelCost {
    #[schemars(with = "String")]
    pub usd: Decimal,
    pub settled_calls: u64,
    #[schemars(with = "String")]
    pub estimated_usd: Decimal,
    pub estimated_calls: u64,
    pub pending_calls: u64,
}

impl ModelCost {
    pub fn add(&mut self, other: &Self) -> crate::Result<()> {
        let overflow =
            || crate::BelltowerError::Storage("task spend exceeds decimal precision".into());
        self.usd = self.usd.checked_add(other.usd).ok_or_else(overflow)?;
        self.estimated_usd = self
            .estimated_usd
            .checked_add(other.estimated_usd)
            .ok_or_else(overflow)?;
        self.settled_calls += other.settled_calls;
        self.estimated_calls += other.estimated_calls;
        self.pending_calls += other.pending_calls;
        Ok(())
    }
}

/// Charge evidence for the turn inspector. A separately billed retry can
/// coexist with a catalog estimate for the last attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InspectionCallCharge {
    pub reported_usd: Option<Decimal>,
    pub configured_usd: Option<Decimal>,
    pub replaces_estimate: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TaskSessionUsage {
    pub session_id: SessionId,
    pub parent_session_id: Option<SessionId>,
    pub usage: SessionUsageSummary,
    pub budget: Option<BudgetConfig>,
    /// Input size of this agent's last completed primary call. Never a sum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_tokens: Option<u64>,
    /// Limits reached at this level. Descendants inherit only spend and time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reached_limits: Vec<BudgetLimit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BudgetLimit {
    Tokens,
    Turns,
    Spend,
    Time,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TitleUsage {
    pub model: String,
    pub tokens: Option<u64>,
    pub cost: ModelCost,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TaskUsage {
    /// Directory metadata only. Never included in the task total or offline evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_usage: Option<Box<TitleUsage>>,
    pub root_session_id: SessionId,
    pub total: SessionUsageSummary,
    pub sessions: Vec<TaskSessionUsage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PendingReceipt {
    pub session_id: SessionId,
    pub branch_id: crate::BranchId,
    pub turn_id: crate::TurnId,
    pub ordinal: u32,
    pub attempt: u64,
    pub connection_id: ConnectionId,
    pub request_url: String,
    pub generation_id: String,
}

/// Agreed USD per million measured tokens for one exact connection and model.
/// Optional token classes use the corresponding ordinary input or output rate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BillingRate {
    pub connection: ConnectionId,
    pub model: String,
    pub input: Decimal,
    pub output: Decimal,
    pub cache_read: Option<Decimal>,
    pub cache_write: Option<Decimal>,
    pub reasoning: Option<Decimal>,
}

impl BillingRate {
    pub fn valid(&self) -> bool {
        !self.connection.0.trim().is_empty()
            && !self.model.trim().is_empty()
            && [
                Some(self.input),
                Some(self.output),
                self.cache_read,
                self.cache_write,
                self.reasoning,
            ]
            .into_iter()
            .flatten()
            .all(|rate| rate >= Decimal::ZERO)
    }

    pub fn charge(&self, usage: &TokenUsage) -> Option<Decimal> {
        if !self.valid() || !usage.is_reported() {
            return None;
        }
        let read = usage.cache_read_tokens.unwrap_or(0);
        let write = usage.cache_write_tokens.unwrap_or(0);
        let reasoning = usage.reasoning_tokens.unwrap_or(0);
        let mut total = Decimal::from(usage.prompt_tokens)
            .checked_mul(self.input)?
            .checked_add(Decimal::from(usage.completion_tokens).checked_mul(self.output)?)?;
        // Measured subsets replace their ordinary price; many providers include
        // reasoning in completion and cached tokens in prompt.
        for (tokens, special, ordinary, all_tokens) in [
            (
                usage.cache_read_tokens,
                self.cache_read,
                self.input,
                usage.prompt_tokens,
            ),
            (
                usage.cache_write_tokens,
                self.cache_write,
                self.input,
                usage.prompt_tokens,
            ),
            (
                usage.reasoning_tokens,
                self.reasoning,
                self.output,
                usage.completion_tokens,
            ),
        ] {
            if let Some(rate) = special
                && rate != ordinary
                && all_tokens > 0
            {
                total = total.checked_add(Decimal::from(tokens?).checked_mul(rate - ordinary)?)?;
            }
        }
        if (self.cache_read.is_some() || self.cache_write.is_some())
            && read.checked_add(write)? > usage.prompt_tokens
            || self.reasoning.is_some() && reasoning > usage.completion_tokens
            || total < Decimal::ZERO
        {
            return None;
        }
        let per_million = Decimal::from(1_000_000u32);
        let amount = total.checked_div(per_million)?;
        (amount.checked_mul(per_million)? == total).then(|| amount.normalize())
    }
}

pub const BILLING_RATE_ATTRIBUTE: &str = "belltower.billing.rate";
pub const BILLING_CONNECTION_ATTRIBUTE: &str = "belltower.billing.connection";
pub const BILLING_RATED_USD_ATTRIBUTE: &str = "belltower.billing.rated_usd";

#[cfg(test)]
mod tests {
    use super::*;

    fn rate() -> BillingRate {
        BillingRate {
            connection: ConnectionId::new("lab"),
            model: "lab-reasoner".to_owned(),
            input: Decimal::new(2, 0),
            output: Decimal::new(5, 0),
            cache_read: Some(Decimal::new(1, 1)),
            cache_write: Some(Decimal::new(25, 1)),
            reasoning: Some(Decimal::new(35, 1)),
        }
    }

    fn usage() -> TokenUsage {
        TokenUsage {
            reported: Some(true),
            prompt_tokens: 1_000,
            completion_tokens: 400,
            total_tokens: 1_400,
            cache_read_tokens: Some(250),
            cache_write_tokens: Some(100),
            reasoning_tokens: Some(50),
        }
    }

    #[test]
    fn token_subsets_replace_base_rates_and_missing_overrides_use_base_rates() {
        let mut rate = rate();
        let usage = usage();
        // 650 * 2 + 250 * 0.1 + 100 * 2.5 + 350 * 5 + 50 * 3.5 per million.
        assert_eq!(rate.charge(&usage), Some(Decimal::new(35, 4)));
        rate.cache_write = None;
        rate.reasoning = None;
        assert_eq!(rate.charge(&usage), Some(Decimal::new(3525, 6)));
    }

    #[test]
    fn a_differently_priced_unmeasured_class_leaves_the_charge_open() {
        let mut rate = rate();
        let mut usage = usage();
        usage.cache_read_tokens = None;
        assert_eq!(rate.charge(&usage), None);
        rate.cache_read = Some(rate.input);
        assert!(rate.charge(&usage).is_some());
    }

    #[test]
    fn reported_zero_is_distinct_from_unpriced_or_invalid_usage() {
        let mut rate = rate();
        assert_eq!(rate.charge(&TokenUsage::unavailable()), None);
        let mut zero = TokenUsage::unavailable();
        zero.reported = Some(true);
        assert_eq!(rate.charge(&zero), Some(Decimal::ZERO));
        zero.reported = None;
        assert_eq!(rate.charge(&zero), None);

        let mut inconsistent = usage();
        inconsistent.cache_write_tokens = Some(800);
        assert_eq!(rate.charge(&inconsistent), None);
        inconsistent = usage();
        inconsistent.reasoning_tokens = Some(401);
        assert_eq!(rate.charge(&inconsistent), None);
        rate.output = Decimal::NEGATIVE_ONE;
        assert!(!rate.valid());
        assert_eq!(rate.charge(&usage()), None);
    }

    #[test]
    fn a_charge_below_decimal_precision_is_unpriced() {
        let mut rate = rate();
        rate.input = Decimal::new(1, 28);
        let mut one_token = TokenUsage::unavailable();
        one_token.reported = Some(true);
        one_token.prompt_tokens = 1;
        one_token.total_tokens = 1;
        assert_eq!(rate.charge(&one_token), None);
    }
}
