use super::{
    HostResolver, ResolvedTarget, ResolverFuture, append_limited_bytes, is_blocked_ip,
    parse_public_http_url, pinned_get, read_response_body_limited, reqwest_error,
    resolve_public_target, send_with_safe_redirects, validated_redirect_url, with_fetch_timeout,
};
use bt_core::WebFetchFormat;
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;

struct ScriptedResolver {
    answers: Mutex<VecDeque<Vec<SocketAddr>>>,
    calls: AtomicUsize,
}

impl ScriptedResolver {
    fn new(answers: impl IntoIterator<Item = Vec<SocketAddr>>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().collect()),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl HostResolver for ScriptedResolver {
    fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolverFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let answer = self
            .answers
            .lock()
            .expect("resolver answers lock")
            .pop_front()
            .unwrap_or_default();
        Box::pin(async move { Ok(answer) })
    }
}

fn public_addr(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), port)
}

#[test]
fn web_fetch_rejects_local_and_private_urls_before_network() {
    assert!(parse_public_http_url("http://localhost/").is_err());
    assert!(parse_public_http_url("http://127.0.0.1/").is_err());
    assert!(parse_public_http_url("http://10.1.2.3/").is_err());
    assert!(parse_public_http_url("http://[::ffff:127.0.0.1]/").is_err());
    assert!(parse_public_http_url("file:///tmp/data.txt").is_err());
    assert!(parse_public_http_url("https://example.com/").is_ok());
}

#[test]
fn web_fetch_allows_only_globally_routable_unicast_addresses() {
    for blocked in [
        "192.0.0.8",
        "192.0.2.1",
        "192.88.99.2",
        "198.18.0.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "2001:2::1",
        "2001:db8::1",
        "2002::1",
        "3fff::1",
        "64:ff9b::7f00:1",
        "64:ff9b::a9fe:a9fe",
        "100:0:0:1::1",
        "5f00::1",
        "fc00::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
    ] {
        let ip = blocked.parse::<IpAddr>().expect("test IP address");
        assert!(
            is_blocked_ip(ip),
            "{blocked} must not cross the public boundary"
        );
    }

    for public in [
        "93.184.216.34",
        "192.0.0.9",
        "2001:1::3",
        "64:ff9b::808:808",
        "2606:4700:4700::1111",
    ] {
        let ip = public.parse::<IpAddr>().expect("test IP address");
        assert!(!is_blocked_ip(ip), "{public} should remain fetchable");
    }
}

#[tokio::test]
async fn web_fetch_rejects_special_use_dns_answers() {
    let url = parse_public_http_url("http://special-use.test/").expect("syntactically public URL");
    for blocked in ["198.18.0.1:80", "[fec0::1]:80"] {
        let resolver = ScriptedResolver::new([vec![
            blocked.parse::<SocketAddr>().expect("special-use address"),
        ]]);
        let error = resolve_public_target(&resolver, &url)
            .await
            .err()
            .expect("special-use DNS answer must fail closed");
        assert!(error.to_string().contains("non-public resolved address"));
        assert_eq!(resolver.calls(), 1);
    }
}

#[tokio::test]
async fn web_fetch_total_timeout_bounds_stalled_headers() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("slow header listener");
    let address = listener.local_addr().expect("listener address");
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("request connection");
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("test client");

    let error = with_fetch_timeout(Duration::from_millis(50), async {
        client
            .get(format!("http://{address}/"))
            .send()
            .await
            .map_err(reqwest_error)?;
        Ok(())
    })
    .await
    .expect_err("stalled response headers must time out");

    assert!(error.to_string().contains("web_fetch timed out"));
    server.abort();
}

#[tokio::test]
async fn web_fetch_total_timeout_bounds_a_dripping_body() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("slow body listener");
    let address = listener.local_addr().expect("listener address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("request connection");
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\na")
            .await
            .expect("partial response");
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("test client");

    let error = with_fetch_timeout(Duration::from_millis(50), async {
        let mut response = client
            .get(format!("http://{address}/"))
            .send()
            .await
            .map_err(reqwest_error)?;
        read_response_body_limited(&mut response, 1024).await?;
        Ok(())
    })
    .await
    .expect_err("dripping response body must time out");

    assert!(error.to_string().contains("web_fetch timed out"));
    server.abort();
}

#[tokio::test]
async fn web_fetch_rejects_mixed_public_and_private_dns_answers() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("private listener");
    let private_addr = listener.local_addr().expect("listener address");
    let resolver = ScriptedResolver::new([vec![public_addr(private_addr.port()), private_addr]]);
    let url = parse_public_http_url(&format!(
        "http://mixed-answer.test:{}/",
        private_addr.port()
    ))
    .expect("syntactically public URL");

    let error = resolve_public_target(&resolver, &url)
        .await
        .err()
        .expect("mixed answer must fail closed");

    assert!(error.to_string().contains("non-public resolved address"));
    assert_eq!(resolver.calls(), 1);
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "validation must not contact an address from a mixed DNS answer"
    );
}

#[tokio::test]
async fn web_fetch_rejects_ipv4_mapped_private_dns_answers() {
    let mapped_private = "[::ffff:127.0.0.1]:80"
        .parse::<SocketAddr>()
        .expect("mapped IPv4 address");
    let resolver = ScriptedResolver::new([vec![mapped_private]]);
    let url =
        parse_public_http_url("http://mapped-answer.test/").expect("syntactically public URL");

    let error = resolve_public_target(&resolver, &url)
        .await
        .err()
        .expect("mapped private answer must fail closed");

    assert!(error.to_string().contains("non-public resolved address"));
    assert_eq!(resolver.calls(), 1);
}

#[tokio::test]
async fn web_fetch_rejects_nat64_embedded_private_dns_answers() {
    for blocked in ["[64:ff9b::7f00:1]:80", "[64:ff9b::a9fe:a9fe]:80"] {
        let resolver =
            ScriptedResolver::new([vec![blocked.parse::<SocketAddr>().expect("NAT64 address")]]);
        let url =
            parse_public_http_url("http://nat64-answer.test/").expect("syntactically public URL");

        let error = resolve_public_target(&resolver, &url)
            .await
            .err()
            .expect("NAT64 address embedding a non-public IPv4 target must fail closed");

        assert!(error.to_string().contains("non-public resolved address"));
        assert_eq!(resolver.calls(), 1);
    }
}

#[tokio::test]
async fn web_fetch_pins_the_first_dns_answer_instead_of_rebinding() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("private listener");
    let private_addr = listener.local_addr().expect("listener address");
    let resolver = Arc::new(ScriptedResolver::new([
        vec![public_addr(private_addr.port())],
        vec![private_addr],
    ]));
    let url = parse_public_http_url(&format!("http://rebind.test:{}/", private_addr.port()))
        .expect("syntactically public URL");

    let result = send_with_safe_redirects(
        resolver.as_ref(),
        url,
        WebFetchFormat::Text,
        Duration::from_millis(100),
    )
    .await;

    assert!(
        result.is_err(),
        "the pinned public address is not a test server"
    );
    assert_eq!(
        resolver.calls(),
        1,
        "the HTTP connector must not perform a second DNS resolution"
    );
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "a rebinding answer must never reach the private listener"
    );
}

#[tokio::test]
async fn pinned_connection_preserves_the_original_http_host() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("test listener");
    let local_addr = listener.local_addr().expect("listener address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("request connection");
        let mut request = vec![0_u8; 4096];
        let read = stream.read(&mut request).await.expect("HTTP request");
        let request = String::from_utf8_lossy(&request[..read]).into_owned();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("HTTP response");
        request
    });
    let target = ResolvedTarget {
        host: "original-host.test".to_owned(),
        addrs: vec![local_addr],
        override_dns: true,
    };
    let url = parse_public_http_url(&format!(
        "http://original-host.test:{}/resource",
        local_addr.port()
    ))
    .unwrap();
    for (format, preferred) in [
        (WebFetchFormat::Text, "text/plain"),
        (WebFetchFormat::Raw, "*/*"),
    ] {
        let request = pinned_get(&target, url.clone(), format, Duration::from_secs(1))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            request.headers()["accept"]
                .to_str()
                .unwrap()
                .split(',')
                .next(),
            Some(preferred)
        );
    }
    let response = pinned_get(
        &target,
        url,
        WebFetchFormat::Markdown,
        Duration::from_secs(1),
    )
    .unwrap()
    .send()
    .await
    .expect("pinned request");
    assert_eq!(response.status(), 200);
    let request = server.await.expect("server task");
    assert!(
        request
            .to_ascii_lowercase()
            .contains("accept: text/markdown,")
    );
    assert!(
        request.lines().any(|line| line
            .eq_ignore_ascii_case(&format!("host: original-host.test:{}", local_addr.port()))),
        "request must retain the URL hostname instead of substituting the pinned IP"
    );
}

#[tokio::test]
async fn web_fetch_rejects_private_redirect_before_a_followup_request() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("private listener");
    let private_addr = listener.local_addr().expect("listener address");
    let current = parse_public_http_url("https://example.com/start").expect("public URL");

    let result = validated_redirect_url(
        &current,
        &format!("http://127.0.0.1:{}/secret", private_addr.port()),
    );

    assert!(result.is_err());
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "a private redirect target must be rejected before any request"
    );
}

#[tokio::test]
async fn saved_downloads_require_https_on_every_hop() {
    let origin = parse_public_http_url("https://example.org/first").unwrap();
    assert!(validated_redirect_url(&origin, "/file").is_ok());
    assert!(validated_redirect_url(&origin, "https://files.example.org/file").is_ok());
    assert!(validated_redirect_url(&origin, "http://files.example.org/file").is_err());
    assert!(
        crate::download_https("http://example.org/file", 1024)
            .await
            .is_err()
    );
}

#[test]
fn fetch_body_limit_preserves_prefix_without_reading_past_cap() {
    let mut bytes = Vec::new();
    assert!(!append_limited_bytes(&mut bytes, b"abc", 5));
    assert!(append_limited_bytes(&mut bytes, b"def", 5));
    assert_eq!(bytes, b"abcde");
}
