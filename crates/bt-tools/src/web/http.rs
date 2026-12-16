//! Shared HTTP transport for configured provider APIs and validated public source URLs.
use super::json_error;
use bt_core::{BelltowerError, Result, VerifiedHttpsHop, WebFetchFormat};
use reqwest::header::{ACCEPT, LOCATION};
use reqwest::{Client, Response, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;
use tokio::net::lookup_host;

pub(super) type ResolverFuture<'a> =
    Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + 'a>>;

pub(super) const WEB_FETCH_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn provider_post(base: &Url, action: &str) -> Result<reqwest::RequestBuilder> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| BelltowerError::Config("web backend needs an HTTP base URL".to_owned()))?
        .pop_if_empty()
        .push(action);
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(WEB_FETCH_CONNECT_TIMEOUT)
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(reqwest_error)?;
    Ok(client.post(url))
}

pub(super) async fn provider_json(request: reqwest::RequestBuilder) -> Result<Value> {
    provider_json_for_model(request, None).await
}

pub(super) async fn provider_json_for_model(
    request: reqwest::RequestBuilder,
    search_model: Option<&str>,
) -> Result<Value> {
    let mut response = request.send().await.map_err(reqwest_error)?;
    let status = response.status();
    if !status.is_success() {
        // Provider messages can echo a credential or prompt. Decode only known codes.
        if let Some(model) = search_model {
            let code = read_response_body_limited(&mut response, 16 * 1024)
                .await
                .ok()
                .and_then(|(bytes, _)| serde_json::from_slice::<Value>(&bytes).ok());
            let reason = match code.as_ref().and_then(|e| e["error"]["code"].as_str()) {
                Some("model_not_found") => {
                    "model_not_found. Check model access or set model in [web.backends.openai]"
                }
                Some("invalid_api_key") => "invalid_api_key. Check the web search API key",
                Some("insufficient_quota") => {
                    "insufficient_quota. Check the search provider's quota"
                }
                _ => "Check the web search provider settings",
            };
            return Err(BelltowerError::Tool(format!(
                "OpenAI web search ({model}) returned HTTP {status}. {reason}"
            )));
        }
        return Err(BelltowerError::Tool(format!(
            "web provider returned HTTP {status}"
        )));
    }
    let (bytes, exceeded) = read_response_body_limited(&mut response, 1024 * 1024).await?;
    if exceeded {
        return Err(BelltowerError::Tool(
            "web provider response exceeds 1 MiB".to_owned(),
        ));
    }
    serde_json::from_slice(&bytes).map_err(json_error)
}

pub(super) async fn read_response_body_limited(
    response: &mut Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool)> {
    let cap = max_bytes;
    let mut bytes = Vec::with_capacity(cap.min(8192));
    let mut truncated = false;
    while let Some(chunk) = response.chunk().await.map_err(reqwest_error)? {
        if append_limited_bytes(&mut bytes, &chunk, cap) {
            truncated = true;
            break;
        }
    }
    Ok((bytes, truncated))
}

fn append_limited_bytes(bytes: &mut Vec<u8>, chunk: &[u8], cap: usize) -> bool {
    let remaining = cap.saturating_sub(bytes.len());
    if chunk.len() > remaining {
        bytes.extend_from_slice(&chunk[..remaining]);
        return true;
    }
    bytes.extend_from_slice(chunk);
    false
}

pub(super) trait HostResolver: Send + Sync {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> ResolverFuture<'a>;
}

pub(super) async fn extraction_url(raw: &str) -> Result<Url> {
    let url = parse_public_http_url(raw)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(BelltowerError::Tool(
            "web_fetch cannot send URL credentials to an extraction provider".into(),
        ));
    }
    with_fetch_timeout(
        WEB_FETCH_CONNECT_TIMEOUT,
        resolve_public_target(&SystemHostResolver, &url),
    )
    .await?;
    Ok(url)
}

pub(super) struct SystemHostResolver;

impl HostResolver for SystemHostResolver {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> ResolverFuture<'a> {
        Box::pin(async move { Ok(lookup_host((host, port)).await?.collect()) })
    }
}

pub(super) async fn with_fetch_timeout<T>(
    total_timeout: Duration,
    fetch: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(total_timeout, fetch)
        .await
        .map_err(|_| {
            BelltowerError::Tool(format!(
                "web_fetch timed out after {} milliseconds",
                total_timeout.as_millis()
            ))
        })?
}

pub(super) fn parse_public_http_url(value: &str) -> Result<Url> {
    let url = Url::parse(value)
        .map_err(|error| BelltowerError::Tool(format!("invalid URL `{value}`: {error}")))?;
    match url.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(BelltowerError::Tool(format!(
                "unsupported web_fetch URL scheme `{scheme}`"
            )));
        }
    }
    validate_url_host_without_dns(&url)?;
    Ok(url)
}

pub(super) async fn send_with_safe_redirects(
    resolver: &dyn HostResolver,
    initial_url: Url,
    format: WebFetchFormat,
    connect_timeout: Duration,
) -> Result<(Response, Vec<VerifiedHttpsHop>)> {
    let mut current = initial_url;
    let mut verified_https = Vec::new();
    for _ in 0..=5 {
        let resolved = resolve_public_target(resolver, &current).await?;
        let response = pinned_get(&resolved, current.clone(), format, connect_timeout)?
            .send()
            .await
            .map_err(reqwest_error)?;
        if current.scheme() == "https" {
            let peer = response
                .extensions()
                .get::<reqwest::tls::TlsInfo>()
                .and_then(|info| info.peer_certificate())
                .ok_or_else(|| {
                    BelltowerError::Tool("HTTPS peer certificate unavailable.".into())
                })?;
            verified_https.push(VerifiedHttpsHop {
                origin: current.origin().ascii_serialization(),
                status: response.status().as_u16(),
                peer_certificate_sha256: format!("{:x}", Sha256::digest(peer)),
            });
        }
        if !response.status().is_redirection() {
            return Ok((response, verified_https));
        }
        let Some(location) = response.headers().get(LOCATION) else {
            return Ok((response, verified_https));
        };
        let location = location
            .to_str()
            .map_err(|error| BelltowerError::Tool(format!("invalid redirect location: {error}")))?;
        current = validated_redirect_url(&current, location)?;
    }

    Err(BelltowerError::Tool(
        "too many redirects while fetching public URL".to_owned(),
    ))
}

struct ResolvedTarget {
    host: String,
    addrs: Vec<SocketAddr>,
    override_dns: bool,
}

async fn resolve_public_target(resolver: &dyn HostResolver, url: &Url) -> Result<ResolvedTarget> {
    validate_url_host_without_dns(url)?;
    let host = url
        .host_str()
        .ok_or_else(|| BelltowerError::Tool("URL must include a host".to_owned()))?;
    let port = url.port_or_known_default().unwrap_or(443);
    if let Some(ip) = parse_ip_literal(host) {
        return Ok(ResolvedTarget {
            host: host.to_owned(),
            addrs: vec![SocketAddr::new(ip, port)],
            override_dns: false,
        });
    }

    let mut addrs = resolver.resolve(host, port).await.map_err(|error| {
        BelltowerError::Tool(format!(
            "failed to resolve web_fetch host `{host}`: {error}"
        ))
    })?;
    if addrs.is_empty() {
        return Err(BelltowerError::Tool(format!(
            "web_fetch host `{host}` resolved to no addresses"
        )));
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(BelltowerError::Tool(format!(
                "web_fetch blocked non-public resolved address `{}` for host `{host}`",
                addr.ip()
            )));
        }
    }
    addrs.sort_unstable();
    addrs.dedup();
    Ok(ResolvedTarget {
        host: host.to_owned(),
        addrs,
        override_dns: true,
    })
}

fn pinned_get(
    target: &ResolvedTarget,
    url: Url,
    format: WebFetchFormat,
    connect_timeout: Duration,
) -> Result<reqwest::RequestBuilder> {
    let mut builder = Client::builder()
        // Proxies would move DNS resolution back outside this trust boundary.
        .no_proxy()
        .tls_info(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect_timeout);
    if target.override_dns {
        builder = builder.resolve_to_addrs(&target.host, &target.addrs);
    }
    let accept = match format {
        WebFetchFormat::Text => {
            "text/plain, text/html;q=0.9, application/xhtml+xml;q=0.9, text/markdown;q=0.8, */*;q=0.1"
        }
        WebFetchFormat::Markdown => {
            "text/markdown, text/x-markdown;q=0.9, text/html;q=0.8, application/xhtml+xml;q=0.8, text/plain;q=0.7, */*;q=0.1"
        }
        WebFetchFormat::Raw => "*/*",
    };
    Ok(builder
        .build()
        .map_err(reqwest_error)?
        .get(url)
        .header(ACCEPT, accept))
}

fn validated_redirect_url(current: &Url, location: &str) -> Result<Url> {
    let redirected = current.join(location).map_err(|error| {
        BelltowerError::Tool(format!("invalid redirect location `{location}`: {error}"))
    })?;
    if current.scheme() == "https" && redirected.scheme() != "https" {
        return Err(BelltowerError::Tool(
            "Refused HTTPS redirect to an insecure transport.".into(),
        ));
    }
    if !redirected.username().is_empty() || redirected.password().is_some() {
        return Err(BelltowerError::Tool(
            "Refused redirect with embedded URL credentials.".into(),
        ));
    }
    validate_url_host_without_dns(&redirected)?;
    Ok(redirected)
}

fn validate_url_host_without_dns(url: &Url) -> Result<()> {
    let host = url
        .host_str()
        .ok_or_else(|| BelltowerError::Tool("URL must include a host".to_owned()))?;
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err(BelltowerError::Tool(
            "web_fetch does not allow localhost URLs".to_owned(),
        ));
    }
    if let Some(ip) = parse_ip_literal(host)
        && is_blocked_ip(ip)
    {
        return Err(BelltowerError::Tool(format!(
            "web_fetch blocked non-public address `{ip}`"
        )));
    }
    Ok(())
}

fn parse_ip_literal(host: &str) -> Option<IpAddr> {
    host.parse::<IpAddr>().ok().or_else(|| {
        host.strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .and_then(|host| host.parse::<IpAddr>().ok())
    })
}

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !is_globally_routable_ipv4(ip),
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            !is_globally_routable_ipv6(ip)
        }
    }
}

fn is_globally_routable_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    !(a == 0
        || ip.is_private()
        || (a == 100 && (b & 0b1100_0000) == 0b0100_0000)
        || ip.is_loopback()
        || ip.is_link_local()
        || (a == 192 && b == 0 && c == 0 && d != 9 && d != 10)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || (a == 198 && (b == 18 || b == 19))
        || (224..=239).contains(&a)
        || a >= 240)
}

fn is_globally_routable_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let value = u128::from_be_bytes(ip.octets());
    let octets = ip.octets();
    let ietf_protocol_assignment = segments[0] == 0x2001 && segments[1] < 0x0200;
    let globally_routable_ietf_exception = value == 0x2001_0001_0000_0000_0000_0000_0000_0001
        || value == 0x2001_0001_0000_0000_0000_0000_0000_0002
        || value == 0x2001_0001_0000_0000_0000_0000_0000_0003
        || (segments[0] == 0x2001 && segments[1] == 0x0003)
        || (segments[0] == 0x2001 && segments[1] == 0x0004 && segments[2] == 0x0112)
        || (segments[0] == 0x2001 && (0x0020..=0x003f).contains(&segments[1]));
    let documentation =
        (segments[0] == 0x2001 && segments[1] == 0x0db8) || (segments[0] & 0xfff0) == 0x3ff0;
    let deprecated_site_local = (segments[0] & 0xffc0) == 0xfec0;
    let nat64_embeds_non_public_ipv4 = segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0]
        && !is_globally_routable_ipv4(Ipv4Addr::new(
            octets[12], octets[13], octets[14], octets[15],
        ));
    let ipv6_dummy_prefix = segments[..4] == [0x0100, 0, 0, 1];

    !(ip.is_unspecified()
        || ip.is_loopback()
        || (segments[..6] == [0, 0, 0, 0, 0, 0xffff])
        || (segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 1)
        || (segments[..4] == [0x0100, 0, 0, 0])
        || ipv6_dummy_prefix
        || nat64_embeds_non_public_ipv4
        || (ietf_protocol_assignment && !globally_routable_ietf_exception)
        || segments[0] == 0x2002
        || documentation
        || segments[0] == 0x5f00
        || ip.is_unique_local()
        || ip.is_unicast_link_local()
        || deprecated_site_local
        || ip.is_multicast())
}

fn reqwest_error(error: reqwest::Error) -> BelltowerError {
    use std::error::Error;
    let error = error.without_url();
    let mut detail = error.source();
    while let Some(cause) = detail {
        if cause.source().is_none() {
            return BelltowerError::Tool(format!("{error}: {cause}"));
        }
        detail = cause.source();
    }
    BelltowerError::Tool(error.to_string())
}

#[cfg(test)]
mod tests;
