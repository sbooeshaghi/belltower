//! OpenRouter's public retention feed is shared across models, scoped by region.
use bt_core::{EndpointRetentionKind, EndpointRetentionPolicy, ModelEndpoint};
use reqwest::{Client, Url};
use serde::Deserialize;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::Mutex;

const FEEDS: [&str; 3] = [
    "https://openrouter.ai/api/v1/endpoints/zdr",
    "https://us.openrouter.ai/api/v1/endpoints/zdr",
    "https://eu.openrouter.ai/api/v1/endpoints/zdr",
];
type Slot = Mutex<Option<CachedFeed>>;
static CACHES: [Slot; FEEDS.len()] = [const { Mutex::const_new(None) }; FEEDS.len()];

struct CachedFeed {
    expires: Instant,
    observation: Option<Observation>,
}

struct Observation {
    routes: HashMap<String, HashMap<String, EndpointRetentionKind>>,
    checked_at: String,
}

#[derive(Deserialize)]
struct Feed {
    data: Vec<FeedRow>,
}

#[derive(Deserialize)]
struct FeedRow {
    model_id: Option<String>,
    tag: Option<String>,
    safety_retention: Option<bool>,
}

impl Observation {
    fn new(feed: Feed, checked_at: String) -> Self {
        let mut routes: HashMap<String, HashMap<String, EndpointRetentionKind>> = HashMap::new();
        for row in feed.data {
            let (Some(model), Some(tag)) = (row.model_id, row.tag) else {
                continue;
            };
            let kind = match row.safety_retention {
                Some(false) => EndpointRetentionKind::ZeroRetention,
                Some(true) => EndpointRetentionKind::SafetyRetention,
                None => EndpointRetentionKind::Unknown,
            };
            routes
                .entry(model)
                .or_default()
                .entry(tag)
                .and_modify(|listed| {
                    if *listed != kind {
                        *listed = EndpointRetentionKind::Unknown;
                    }
                })
                .or_insert(kind);
        }
        Self { routes, checked_at }
    }

    fn policy(&self, model: &str, tag: &str, source: &Url) -> EndpointRetentionPolicy {
        let kind = self
            .routes
            .get(model)
            .and_then(|routes| routes.get(tag))
            .copied()
            .unwrap_or(EndpointRetentionKind::Unknown);
        EndpointRetentionPolicy {
            kind,
            source_url: source.to_string(),
            checked_at: self.checked_at.clone(),
        }
    }
}

async fn load(http: &Client, source: &Url) -> Option<Observation> {
    // This is public metadata. A user's inference credential is never attached.
    let response = http
        .get(source.clone())
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    if response.url() != source {
        return None;
    }
    let feed = response.json::<Feed>().await.ok()?;
    let checked_at = OffsetDateTime::now_utc().format(&Rfc3339).ok()?;
    Some(Observation::new(feed, checked_at))
}

async fn apply(
    slot: &Slot,
    http: &Client,
    source: &Url,
    model: &str,
    endpoints: &mut [ModelEndpoint],
) {
    let mut guard = slot.lock().await;
    if guard
        .as_ref()
        .is_none_or(|cached| cached.expires <= Instant::now())
    {
        let observation = load(http, source).await;
        let ttl = if observation.is_some() { 300 } else { 30 };
        *guard = Some(CachedFeed {
            observation,
            expires: Instant::now() + Duration::from_secs(ttl),
        });
    }
    let observation = guard
        .as_ref()
        .and_then(|cached| cached.observation.as_ref());
    for endpoint in endpoints {
        endpoint.retention_policy = observation
            .zip(endpoint.tag.as_deref())
            .map(|(feed, tag)| feed.policy(model, tag, source));
    }
}

pub(super) async fn annotate(
    http: &Client,
    source: &Url,
    model: &str,
    endpoints: &mut [ModelEndpoint],
) {
    if endpoints.is_empty() {
        return;
    }
    // A self-hosted proxy can reuse a model ID and tag while serving different routes.
    if let Some(index) = FEEDS.iter().position(|feed| *feed == source.as_str()) {
        apply(&CACHES[index], http, source, model, endpoints).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::get};
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn joins_exact_model_and_tag_and_requires_an_unambiguous_flag() {
        let feed = serde_json::from_value(json!({"data":[
            {"model_id":"lab/a","tag":"serve","safety_retention":false},
            {"model_id":"lab/a","tag":"serve/priority","safety_retention":true},
            {"model_id":"lab/b","tag":"serve","safety_retention":true},
            {"model_id":"lab/a","tag":"missing-flag"},
            {"model_id":"lab/a","tag":"conflict","safety_retention":false},
            {"model_id":"lab/a","tag":"conflict","safety_retention":true},
            {"tag":"no-model","safety_retention":false}
        ]}))
        .unwrap();
        let checked_at = "2026-12-06T21:00:00Z";
        let observed = Observation::new(feed, checked_at.into());
        let source = Url::parse(FEEDS[0]).unwrap();
        use EndpointRetentionKind::*;
        for (model, tag, expected) in [
            ("lab/a", "serve", ZeroRetention),
            ("lab/a", "serve/priority", SafetyRetention),
            ("lab/b", "serve", SafetyRetention),
            ("lab/a", "missing-flag", Unknown),
            ("lab/a", "conflict", Unknown),
            ("lab/b", "serve/priority", Unknown),
            ("lab/a", "no-model", Unknown),
            ("~lab/latest", "serve", Unknown),
        ] {
            let policy = observed.policy(model, tag, &source);
            assert_eq!(policy.kind, expected);
            assert_eq!(policy.checked_at, checked_at);
            assert_eq!(policy.source_url, FEEDS[0]);
        }
    }

    #[tokio::test]
    async fn coalesces_lookups_preserves_rows_on_failure_and_skips_unofficial_origins() {
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let app = Router::new().route("/endpoints/zdr", get(move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    Ok(Json(json!({"data":[{"model_id":"lab/a","tag":"serve","safety_retention":true}]})))
                } else {
                    Err(StatusCode::SERVICE_UNAVAILABLE)
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source = Url::parse(&format!(
            "http://{}/endpoints/zdr",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let rows = json!({"data":{"endpoints":[{"provider_name":"Example","tag":"serve"}]}});
        let mut first = super::super::catalog::parse_endpoints("lab/a", rows).unwrap();
        let mut second = first.clone();
        let http = crate::shared_http_client();
        annotate(&http, &source, "lab/a", &mut first).await;
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        let slot = Slot::default();
        tokio::join!(
            apply(&slot, &http, &source, "lab/a", &mut first),
            apply(&slot, &http, &source, "lab/b", &mut second)
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            first[0].retention_policy.as_ref().unwrap().kind,
            EndpointRetentionKind::SafetyRetention
        );
        assert_eq!(
            second[0].retention_policy.as_ref().unwrap().kind,
            EndpointRetentionKind::Unknown
        );
        slot.lock().await.as_mut().unwrap().expires = Instant::now();
        apply(&slot, &http, &source, "lab/a", &mut first).await;
        apply(&slot, &http, &source, "lab/b", &mut second).await;
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert_eq!(first[0].provider, "Example");
        assert!(first[0].retention_policy.is_none() && second[0].retention_policy.is_none());
        server.abort();
    }
}
