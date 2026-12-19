//! A controller owns its route table. A turn owns its retry count and wait
//! budget. Dropping the stream releases a queue position or an active probe.
use bt_core::{BelltowerError, CompletionRequest, ConnectionId, ProviderLimit, Result};
use reqwest::StatusCode;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::time::Instant;

pub(super) const MAX_RETRIES: usize = 3;
pub(super) const MAX_WAIT: Duration = Duration::from_secs(180);

// The account's available credit is shared even across different models.
type Key = (ConnectionId, Option<(String, Option<String>)>);

#[derive(Clone, Default)]
pub struct ProviderRoutes(Arc<Mutex<HashMap<Key, Arc<Gate>>>>);

impl ProviderRoutes {
    pub(super) fn route(&self, request: &CompletionRequest, provider: &str) -> Arc<Route> {
        let mut routes = self.0.lock().expect("route table");
        routes.retain(|_, gate| {
            Arc::strong_count(gate) > 1 || gate.deadline().is_some_and(|t| t > Instant::now())
        });
        let mut gate = |model| {
            routes
                .entry((request.connection_id.clone(), model))
                .or_default()
                .clone()
        };
        Arc::new(Route {
            rate: gate(Some((
                request.model.clone(),
                request.provider_endpoint.clone(),
            ))),
            credits: gate(None),
            openrouter: provider == "openrouter",
        })
    }
}

#[derive(Default)]
pub(super) struct Route {
    pub(super) rate: Arc<Gate>,
    pub(super) credits: Arc<Gate>,
    pub(super) openrouter: bool,
}

impl Route {
    pub(super) fn gate(&self, limit: ProviderLimit) -> &Gate {
        match limit {
            ProviderLimit::Busy => &self.rate,
            ProviderLimit::CreditWait => &self.credits,
            ProviderLimit::Billing | ProviderLimit::Authentication => {
                unreachable!("permanent refusals never schedule retries")
            }
        }
    }

    pub(super) fn wait(&self) -> Option<(ProviderLimit, Instant)> {
        [ProviderLimit::Busy, ProviderLimit::CreditWait]
            .into_iter()
            .filter_map(|limit| self.gate(limit).deadline().map(|time| (limit, time)))
            .max_by_key(|(_, time)| *time)
    }

    pub(super) fn accepted(&self, dispatched: Instant) {
        self.rate.accepted(dispatched);
        self.credits.accepted(dispatched);
    }
}

#[derive(Default)]
pub(super) struct Gate {
    until: Mutex<Option<Instant>>,
    // Only callers that encounter a cooldown join this FIFO. The first holds
    // it up to the response headers (through classification on rejection).
    pub(super) probe: tokio::sync::Mutex<()>,
}

impl Gate {
    pub(super) fn deadline(&self) -> Option<Instant> {
        *self.until.lock().expect("route deadline")
    }

    pub(super) fn postpone(&self, delay: Duration) {
        let now = Instant::now();
        let mut until = self.until.lock().expect("route deadline");
        *until = (*until).max(now.checked_add(delay));
    }

    pub(super) fn accepted(&self, dispatched: Instant) {
        let mut until = self.until.lock().expect("route deadline");
        // A late success from a different in-flight request cannot cancel a
        // newer refusal.
        if until.is_some_and(|t| t <= dispatched) {
            *until = None;
        }
    }

    pub(super) fn stopped(&self, reason: ProviderLimit) -> BelltowerError {
        let wait = self.deadline().map_or(0, |t| {
            t.saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil() as u64
        });
        let hint = if wait == 0 {
            "Try again later".to_owned()
        } else {
            format!("Try again in {wait}s")
        };
        let why = if reason == ProviderLimit::CreditWait {
            "Other requests are still holding provider credits."
        } else {
            "The provider is busy."
        };
        reason.error(format!("{why} {hint} or choose another provider."))
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    match value.trim().parse::<u64>() {
        Ok(seconds) => Some(Duration::from_secs(seconds)),
        Err(_) => Some(
            httpdate::parse_http_date(value)
                .ok()?
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        ),
    }
}

// Use the same safe diagnosis before and during a stream. Never quote the
// response, which may contain a credential or other private account data.
pub(super) fn authentication_error(error: &Value) -> BelltowerError {
    let expired = error["code"] == "api_key_expired"
        || error["message"].as_str().is_some_and(|message| {
            message
                .trim()
                .trim_end_matches('.')
                .eq_ignore_ascii_case("API key expired")
        });
    ProviderLimit::Authentication.error(if expired {
        "The model provider’s API key expired (401). The host owner needs to replace it before the agent can reply."
    } else {
        "The model provider rejected authentication (401). The host owner needs to check the provider credentials."
    })
}

// Only a pre-stream refusal can authorize another send. Never turn an
// arbitrary provider message into user-facing instructions.
pub(super) fn classify(
    openrouter: bool,
    status: StatusCode,
    header: Option<&str>,
    details: &Value,
    attempt: usize,
    retry_allowed: bool,
) -> Result<Option<(ProviderLimit, Duration)>> {
    let error = &details["error"];
    if status == StatusCode::UNAUTHORIZED {
        return Err(authentication_error(error));
    }
    let meta = &error["metadata"];
    let source = meta["limit_source"].as_str().unwrap_or("");
    let message = error["message"].as_str().unwrap_or("");
    let codes = [
        &error["code"],
        &error["type"],
        &error["details"]["error_code"],
        &meta["provider_error_code"],
        &meta["reason"],
    ];
    let billing = ProviderLimit::Billing;
    if matches!(status.as_u16(), 400 | 402 | 403 | 429) {
        if openrouter && source == "openrouter_key_limit" {
            return Err(billing.error(
                "OpenRouter API key spending limit reached. Check the limit for this key or choose another provider, then continue.",
            ));
        }
        for code in codes.iter().filter_map(|v| v.as_str()) {
            match code {
                "credit_balance_exhausted" | "insufficient_credits" => return Err(billing.error(
                    "Provider credits are exhausted. Add credits or choose another provider, then continue.")),
                "organization_spend_limit_exceeded" | "project_spend_limit_exceeded"
                | "api_key_spend_limit_exceeded" | "organization_usage_limit_exceeded"
                | "enforced_spend_limit_reached" | "billing_hard_limit_reached" => return Err(billing.error(
                    "Provider spending limit reached. Check the limit or choose another provider, then continue.")),
                "insufficient_quota" | "quota_exceeded" | "billing_error" => return Err(billing.error(
                    "Provider billing needs attention. Check your credits and spending limits, then continue.")),
                _ => {}
            }
        }
        if matches!(
            source,
            "openrouter_key_limit" | "openrouter_guardrail_budget" | "openrouter_workspace_budget"
        ) || message.starts_with("You have reached your specified API usage limits")
            || message.starts_with("You have reached your specified workspace API usage limits")
        {
            return Err(billing.error("Provider usage limit reached. Check the limit or choose another provider, then continue."));
        }
        if source == "openrouter_credits" && meta["reason"] == "weight_exceeds_budget" {
            return Err(billing.error("This request exceeds the available provider budget. Reduce the request size or add credits, then continue."));
        }
        if message.starts_with("Your credit balance is too low") || source == "openrouter_credits" {
            return Err(billing.error("Insufficient provider credits for this request. Add credits or choose another provider, then continue."));
        }
    }
    if status == StatusCode::PAYMENT_REQUIRED {
        if openrouter
            && source == "openrouter_in_flight_budget"
            && meta["reason"] == "in_flight_budget_exhausted"
        {
            if let Some(delay) = header
                .and_then(retry_after)
                .filter(|delay| retry_allowed && !delay.is_zero())
            {
                return Ok(Some((ProviderLimit::CreditWait, delay)));
            }
            return Err(ProviderLimit::CreditWait.error(
                "Other requests are holding provider credits. Continue once their charges settle.",
            ));
        }
        return Err(billing.error(
            "Payment required. Check your provider credits and spending limits, then continue.",
        ));
    }
    if !retry_allowed {
        return Ok(None);
    }
    Ok(retry_delay(openrouter, status, header, details, attempt)
        .map(|delay| (ProviderLimit::Busy, delay)))
}

fn retry_delay(
    openrouter: bool,
    status: StatusCode,
    header: Option<&str>,
    details: &Value,
    attempt: usize,
) -> Option<Duration> {
    let error = &details["error"];
    let meta = &error["metadata"];
    let code = meta["provider_error_code"]
        .as_str()
        .or_else(|| error["code"].as_str())
        .unwrap_or("");
    let kind = error["type"].as_str().unwrap_or("");
    let overload = matches!(
        code,
        "engine_overloaded" | "overloaded_error" | "server_is_overloaded" | "model_at_capacity"
    ) || kind == "overloaded_error";
    let limited = matches!(
        code,
        "RATE_LIMIT_EXCEEDED" | "rate_limit_exceeded" | "slow_down"
    ) || kind == "rate_limit_error";
    // Gateways can echo the HTTP status as a number or string. A generic
    // 503 needs a Retry-After header and no conflicting provider code.
    let echoes_status = |v: &Value| *v == status.as_u16() || *v == status.as_str();
    let shared_pool = openrouter
        && status == StatusCode::TOO_MANY_REQUESTS
        && meta["limit_source"] == "upstream_provider_shared_pool"
        && echoes_status(&error["code"])
        && (meta["provider_error_code"].is_null() || echoes_status(&meta["provider_error_code"]))
        && matches!(kind, "" | "rate_limit_error");
    let unavailable = status == StatusCode::SERVICE_UNAVAILABLE
        && header.is_some()
        && echoes_status(&error["code"])
        && (meta["provider_error_code"].is_null() || echoes_status(&meta["provider_error_code"]))
        && matches!(
            kind,
            "" | "api_error" | "server_error" | "service_unavailable"
        );
    if !(status == StatusCode::TOO_MANY_REQUESTS
        || (matches!(status.as_u16(), 503 | 529) && overload)
        || unavailable)
    {
        return None;
    }
    for field in [
        code,
        kind,
        error["code"].as_str().unwrap_or(""),
        meta["limit_source"].as_str().unwrap_or(""),
        meta["reason"].as_str().unwrap_or(""),
        error["details"]["error_code"].as_str().unwrap_or(""),
        error["message"].as_str().unwrap_or(""),
    ] {
        let lower = field.to_ascii_lowercase();
        if [
            "quota",
            "credit",
            "billing",
            "payment",
            "insufficient",
            "spend",
            "balance",
            "budget",
            "no endpoints",
            "no eligible",
            "no providers",
            "no available providers",
            "policy",
            "policies",
        ]
        .iter()
        .any(|word| lower.contains(word))
        {
            return None;
        }
    }
    if !code.is_empty() && !limited && !overload && code != status.as_str() {
        return None;
    }
    let delay = match header {
        Some(value) => Some(retry_after(value)?),
        None => None,
    };
    let delay = if meta["retry_after_seconds"].is_null() {
        delay
    } else {
        delay.max(Some(Duration::from_secs(
            meta["retry_after_seconds"].as_u64()?,
        )))
    };
    delay.or_else(|| {
        (overload || limited || shared_pool).then(|| {
            Duration::from_secs(2 << attempt.min(2))
                + Duration::from_millis(rand::random_range(0..500))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn holds_cover_a_connection_while_overload_is_route_specific() {
        let routes = ProviderRoutes::default();
        let mut request = CompletionRequest {
            connection_id: ConnectionId::new("a"),
            model: "one".into(),
            provider_endpoint: None,
            system_prompt: None,
            messages: vec![],
            tools: vec![],
            structured_output: None,
            max_tokens: None,
            seed: None,
            temperature: None,
            thinking: None,
        };
        let first = routes.route(&request, "openrouter");
        request.model = "two".into();
        let sibling = routes.route(&request, "openrouter");
        request.connection_id = ConnectionId::new("b");
        let other = routes.route(&request, "openrouter");
        let start = Instant::now();
        first.rate.postpone(Duration::from_secs(30));
        assert_eq!(sibling.wait(), None);
        first.credits.postpone(Duration::from_secs(120));
        assert_eq!(other.wait(), None);
        assert_eq!(
            sibling.wait(),
            Some((ProviderLimit::CreditWait, start + Duration::from_secs(120)))
        );
        first.accepted(start);
        assert_eq!(sibling.wait(), first.wait());
        tokio::time::advance(Duration::from_secs(120)).await;
        sibling.accepted(Instant::now());
        assert_eq!(sibling.wait(), None);
    }

    #[test]
    fn only_openrouter_in_flight_credit_holds_with_a_valid_wait_can_retry() {
        let hold = json!({"error":{"code":402, "metadata":{
            "reason":"in_flight_budget_exhausted", "limit_source":"openrouter_in_flight_budget"}}});
        let check = |router, error: &Value, header: Option<&str>, allow| {
            classify(
                router,
                StatusCode::PAYMENT_REQUIRED,
                header,
                error,
                0,
                allow,
            )
        };
        assert_eq!(
            check(true, &hold, Some("120"), true).unwrap(),
            Some((ProviderLimit::CreditWait, Duration::from_secs(120)))
        );
        for header in [None, Some("0"), Some("invalid")] {
            assert_eq!(
                check(true, &hold, header, true).unwrap_err().code(),
                "provider_credit_wait"
            );
        }
        assert!(check(true, &hold, Some("120"), false).is_err());
        assert_eq!(
            check(false, &hold, Some("120"), true).unwrap_err().code(),
            "provider_billing"
        );
        for reason in ["weight_exceeds_budget", "other"] {
            let mut error = hold.clone();
            error["error"]["metadata"]["reason"] = json!(reason);
            assert!(
                !check(true, &error, Some("120"), true)
                    .unwrap_err()
                    .retryable()
            );
        }
    }

    #[test]
    fn distinguish_billing_from_transient_limits_across_providers() {
        for (status, error) in [
            (429, json!({"code":"credit_balance_exhausted"})),
            (429, json!({"code":"project_spend_limit_exceeded"})),
            (
                429,
                json!({"code":"insufficient_quota","type":"rate_limit_error"}),
            ),
            (
                429,
                json!({"type":"rate_limit_error","details":{"error_code":"enforced_spend_limit_reached"}}),
            ),
            (402, json!({"type":"billing_error"})),
            (
                402,
                json!({"metadata":{"limit_source":"openrouter_credits"}}),
            ),
            (
                403,
                json!({"metadata":{"limit_source":"openrouter_key_limit"}}),
            ),
            (
                400,
                json!({"type":"invalid_request_error","message":"Your credit balance is too low. PRIVATE"}),
            ),
        ] {
            let error = classify(
                true,
                StatusCode::from_u16(status).unwrap(),
                Some("1"),
                &json!({"error":error}),
                0,
                true,
            )
            .unwrap_err();
            assert_eq!(error.code(), "provider_billing");
            assert!(!error.retryable());
            assert!(!error.to_string().contains("PRIVATE"));
        }
        for (status, error) in [
            (429, json!({"code":"rate_limit_exceeded"})),
            (429, json!({"type":"rate_limit_error"})),
            (503, json!({"code":"server_is_overloaded"})),
            (529, json!({"type":"overloaded_error"})),
        ] {
            let body = json!({"error":error});
            let check = |allow| {
                classify(
                    false,
                    StatusCode::from_u16(status).unwrap(),
                    None,
                    &body,
                    0,
                    allow,
                )
                .unwrap()
            };
            assert!(matches!(check(true), Some((ProviderLimit::Busy, _))));
            assert_eq!(check(false), None);
        }
    }

    #[test]
    fn service_unavailable_needs_a_temporary_signal_and_no_veto() {
        let check = |header, error: Value, allow| {
            classify(
                true,
                StatusCode::SERVICE_UNAVAILABLE,
                header,
                &json!({"error":error}),
                0,
                allow,
            )
            .unwrap()
        };
        let generic = json!({"code":503,"message":"Provider returned error"});
        assert_eq!(
            check(Some("5"), generic.clone(), true),
            Some((ProviderLimit::Busy, Duration::from_secs(5)))
        );
        assert_eq!(check(Some("5"), generic.clone(), false), None);
        for header in [None, Some("invalid")] {
            assert_eq!(check(header, generic.clone(), true), None);
        }
        for error in [
            Value::Null,
            json!({}),
            json!({"code":401}),
            json!({"code":"missing_model"}),
            json!({"code":503,"type":"invalid_request_error"}),
            json!({"code":503,"message":"No endpoints match your data policy"}),
            json!({"code":503,"message":"Insufficient credits"}),
            json!({"code":503,"metadata":{"provider_error_code":"insufficient_quota"}}),
            json!({"code":503,"metadata":{"provider_error_code":"missing_model"}}),
        ] {
            assert_eq!(check(Some("5"), error, true), None);
        }
    }

    #[test]
    fn an_openrouter_key_cap_stops_without_publishing_account_details() {
        let body = json!({"error":{"code":403,"message":"PRIVATE","metadata":{
            "limit_source":"openrouter_key_limit","limit_usd":50,"spend_usd":52.77,
            "manage_url":"https://example.invalid/PRIVATE"}}});
        let err = classify(true, StatusCode::FORBIDDEN, Some("2"), &body, 0, true).unwrap_err();
        assert_eq!(err.code(), "provider_billing");
        assert!(!err.retryable());
        let message = err.to_string();
        assert!(message.contains("OpenRouter API key"));
        assert!(!message.contains("PRIVATE") && !message.contains("52.77"));
    }

    #[test]
    fn openrouter_shared_pool_refusals_can_back_off_without_a_retry_header() {
        let status = StatusCode::TOO_MANY_REQUESTS;
        let mut body = json!({"error":{"code":429, "metadata":{
            "limit_source":"upstream_provider_shared_pool", "provider_name":"Relace"
        }}});
        let result = classify(true, status, None, &body, 0, true).unwrap();
        assert!(
            matches!(result, Some((ProviderLimit::Busy, wait)) if (2000..2500).contains(&wait.as_millis()))
        );
        assert_eq!(classify(false, status, None, &body, 0, true).unwrap(), None);
        assert_eq!(classify(true, status, None, &body, 0, false).unwrap(), None);
        assert_eq!(
            classify(true, status, Some("invalid"), &body, 0, true).unwrap(),
            None
        );
        body["error"]["metadata"]["provider_error_code"] = json!("unknown");
        assert_eq!(classify(true, status, None, &body, 0, true).unwrap(), None);
        body["error"]["metadata"]["provider_error_code"] = json!("insufficient_quota");
        assert_eq!(
            classify(true, status, None, &body, 0, true)
                .unwrap_err()
                .code(),
            "provider_billing"
        );
    }

    #[test]
    fn only_explicit_temporary_refusals_can_authorize_another_send() {
        let retry_delay = |status, header, details: &Value, attempt| {
            super::retry_delay(false, status, header, details, attempt)
        };
        let limited = StatusCode::TOO_MANY_REQUESTS;
        let busy = json!({"error":{"metadata":{"provider_error_code":"engine_overloaded"}}});
        for (attempt, seconds) in [2, 4, 8].into_iter().enumerate() {
            let delay = retry_delay(limited, None, &busy, attempt).unwrap();
            assert!(
                (Duration::from_secs(seconds)..Duration::from_secs(seconds + 1)).contains(&delay)
            );
        }
        assert_eq!(retry_delay(limited, Some("invalid"), &busy, 0), None);
        for status in [
            StatusCode::OK,
            StatusCode::FORBIDDEN,
            StatusCode::UNAUTHORIZED,
            StatusCode::BAD_REQUEST,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            assert_eq!(retry_delay(status, Some("1"), &busy, 0), None);
        }
        for error in [
            json!({"code":"insufficient_quota"}),
            json!({"metadata":{"provider_error_code":"quota_exceeded"}}),
            json!({"type":"billing_error"}),
            json!({"message":"Out of credits"}),
        ] {
            assert_eq!(
                retry_delay(limited, Some("1"), &json!({"error":error}), 0),
                None
            );
        }
        assert_eq!(retry_delay(limited, None, &Value::Null, 0), None);
        let date = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(60));
        let delay = retry_delay(limited, Some(&date), &busy, 0).unwrap();
        assert!((58..=60).contains(&delay.as_secs()));
        assert_eq!(
            retry_delay(
                limited,
                Some("4"),
                &json!({"error":{"metadata":{"retry_after_seconds":32}}}),
                0
            ),
            Some(Duration::from_secs(32))
        );
    }
}
