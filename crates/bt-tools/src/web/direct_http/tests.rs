use super::{DirectHttpFetchBackend, HostResolver, WebFetchBackend};
use crate::web::http::ResolverFuture;
use std::sync::Arc;
use std::time::Duration;

struct HeldResolver;

impl HostResolver for HeldResolver {
    fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolverFuture<'a> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn web_fetch_total_timeout_bounds_stalled_dns() {
    let backend = DirectHttpFetchBackend {
        resolver: Arc::new(HeldResolver),
        connect_timeout: Duration::from_secs(1),
        total_timeout: Duration::from_millis(50),
    };

    let error = backend
        .fetch(
            "http://held-dns.test/",
            super::FetchOptions {
                format: bt_core::WebFetchFormat::Text,
                max_bytes: 1024,
                line: None,
            },
            None,
        )
        .await
        .expect_err("stalled DNS must time out");

    assert!(error.to_string().contains("web_fetch timed out"));
}

#[tokio::test]
async fn complete_file_preserves_exact_bytes_and_rejects_partial_responses() {
    use axum::http::Response;
    let bytes = vec![0, 255, 2, 0];
    let reply = |status, range| {
        let mut builder = Response::builder().status(status);
        if range {
            builder = builder.header("Content-Range", "bytes 0-3/16");
        }
        reqwest::Response::from(builder.body(bytes.clone()).unwrap())
    };
    assert_eq!(
        super::complete_file_body(reply(200, false), 4)
            .await
            .unwrap(),
        bytes
    );
    assert!(
        super::complete_file_body(reply(206, true), 4)
            .await
            .is_err()
    );
    assert!(
        super::complete_file_body(reply(200, true), 4)
            .await
            .is_err()
    );
    assert!(
        super::complete_file_body(reply(404, false), 4)
            .await
            .is_err()
    );
    assert!(
        super::complete_file_body(reply(200, false), 3)
            .await
            .is_err()
    );
}

#[test]
fn direct_http_backend_is_named_for_traceability() {
    let backend = DirectHttpFetchBackend::new();
    assert_eq!(backend.name(), "direct_http");
}
