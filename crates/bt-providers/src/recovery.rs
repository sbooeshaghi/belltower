//! A controller owns its route table. A turn owns its retry count and wait
//! budget. Dropping the stream releases a queue position or an active probe.
use bt_core::{BelltowerError, CompletionRequest, ConnectionId};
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

type Key = (ConnectionId, String, Option<String>);

#[derive(Clone, Default)]
pub struct ProviderRoutes(Arc<Mutex<HashMap<Key, Arc<Route>>>>);

impl ProviderRoutes {
    pub(super) fn route(&self, request: &CompletionRequest) -> Arc<Route> {
        let key = (
            request.connection_id.clone(),
            request.model.clone(),
            request.provider_endpoint.clone(),
        );
        let mut routes = self.0.lock().expect("route table");
        routes.retain(|other, route| {
            other == &key
                || Arc::strong_count(route) > 1
                || route.deadline().is_some_and(|t| t > Instant::now())
        });
        routes.entry(key).or_default().clone()
    }
}

#[derive(Default)]
pub(super) struct Route {
    until: Mutex<Option<Instant>>,
    // Only callers that encounter a cooldown join this FIFO. The first holds
    // it up to the response headers (through classification on rejection).
    pub(super) probe: tokio::sync::Mutex<()>,
}

impl Route {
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

    pub(super) fn busy(&self) -> BelltowerError {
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
        BelltowerError::ProviderBusy(format!(
            "The provider is busy. {hint} or choose another provider."
        ))
    }
}

// A response must be an explicit refusal before any successful stream.
// A timing header alone cannot turn an account or quota error into a retry.
pub(super) fn retry_delay(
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
    let overload =
        matches!(code, "engine_overloaded" | "overloaded_error") || kind == "overloaded_error";
    let limited =
        matches!(code, "RATE_LIMIT_EXCEEDED" | "rate_limit_exceeded") || kind == "rate_limit_error";
    if !(status == StatusCode::TOO_MANY_REQUESTS
        || (matches!(status.as_u16(), 503 | 529) && overload))
    {
        return None;
    }
    for field in [
        code,
        kind,
        error["code"].as_str().unwrap_or(""),
        meta["limit_source"].as_str().unwrap_or(""),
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
        ]
        .iter()
        .any(|word| lower.contains(word))
        {
            return None;
        }
    }
    if !code.is_empty() && !limited && !overload && code != "429" {
        return None;
    }
    let delay = match header {
        Some(value) => Some(match value.trim().parse::<u64>() {
            Ok(seconds) => Duration::from_secs(seconds),
            Err(_) => httpdate::parse_http_date(value)
                .ok()?
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        }),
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
        (overload || limited).then(|| {
            Duration::from_secs(2 << attempt.min(2))
                + Duration::from_millis(rand::random_range(0..500))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_explicit_temporary_refusals_can_authorize_another_send() {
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
