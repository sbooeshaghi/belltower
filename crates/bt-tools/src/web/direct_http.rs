//! Public origin excerpts and complete, certificate-verified HTTPS downloads.
use super::http::{
    HostResolver, SystemHostResolver, WEB_FETCH_CONNECT_TIMEOUT, parse_public_http_url,
    read_response_body_limited, send_with_safe_redirects, with_fetch_timeout,
};
use super::{
    BackendFuture, FetchOptions, FetchResult, WebFetchBackend, html, stable_content_digest,
};
use bt_core::{
    BelltowerError, Result, SessionId, VerifiedHttpsHop, WebFetchFormat, WebFetchResponse,
};
use reqwest::Response;
use reqwest::header::CONTENT_TYPE;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

const WEB_FETCH_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct DirectHttpFetchBackend {
    resolver: Arc<dyn HostResolver>,
    connect_timeout: Duration,
    total_timeout: Duration,
}

pub struct DownloadedFile {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub verified_https: Vec<VerifiedHttpsHop>,
}

/// Fetch a complete origin file. File placement belongs to the caller's workspace.
pub async fn download_https(url: &str, limit: usize) -> Result<DownloadedFile> {
    let url = parse_public_http_url(url)?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(BelltowerError::Tool(
            "Saving a file requires a public HTTPS URL without embedded credentials.".into(),
        ));
    }
    with_fetch_timeout(WEB_FETCH_TOTAL_TIMEOUT, async {
        let (response, verified_https) = send_with_safe_redirects(
            &SystemHostResolver,
            url,
            WebFetchFormat::Raw,
            WEB_FETCH_CONNECT_TIMEOUT,
        )
        .await?;
        let bytes = complete_file_body(response, limit).await?;
        Ok(DownloadedFile {
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            bytes,
            verified_https,
        })
    })
    .await
}

async fn complete_file_body(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    if response.status() != reqwest::StatusCode::OK
        || response
            .headers()
            .contains_key(reqwest::header::CONTENT_RANGE)
    {
        return Err(BelltowerError::Tool(format!(
            "Expected a complete file (HTTP 200), received HTTP {}.",
            response.status()
        )));
    }
    let too_large = || {
        BelltowerError::Tool(format!(
            "Download exceeds the workspace transfer limit of {limit} bytes."
        ))
    };
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(too_large());
    }
    let (bytes, truncated) = read_response_body_limited(&mut response, limit).await?;
    if truncated {
        return Err(too_large());
    }
    Ok(bytes)
}

impl DirectHttpFetchBackend {
    pub(super) fn new() -> Self {
        Self {
            resolver: Arc::new(SystemHostResolver),
            connect_timeout: WEB_FETCH_CONNECT_TIMEOUT,
            total_timeout: WEB_FETCH_TOTAL_TIMEOUT,
        }
    }
}

impl WebFetchBackend for DirectHttpFetchBackend {
    fn name(&self) -> &str {
        "direct_http"
    }

    fn fetch<'a>(
        &'a self,
        url: &'a str,
        options: FetchOptions,
        _session: Option<SessionId>,
    ) -> BackendFuture<'a, FetchResult> {
        Box::pin(async move {
            let FetchOptions {
                format,
                max_bytes,
                line,
            } = options;
            if line.is_some() {
                return Err(BelltowerError::Tool(
                    "direct_http does not supply numbered passages".into(),
                ));
            }
            let requested = parse_public_http_url(url)?;
            let (final_url, status, content_type, bytes, truncated_by_bytes, verified_https) =
                with_fetch_timeout(self.total_timeout, async {
                    let (mut response, verified_https) = send_with_safe_redirects(
                        self.resolver.as_ref(),
                        requested.clone(),
                        format,
                        self.connect_timeout,
                    )
                    .await?;
                    let final_url = response.url().to_string();
                    let status = response.status().as_u16();
                    let content_type = response
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .map(ToOwned::to_owned);
                    let source_limit =
                        html::source_limit(content_type.as_deref(), format, max_bytes);
                    let (bytes, truncated_by_bytes) =
                        read_response_body_limited(&mut response, source_limit).await?;
                    Ok((
                        final_url,
                        status,
                        content_type,
                        bytes,
                        truncated_by_bytes,
                        verified_https,
                    ))
                })
                .await?;
            let receipt = WebFetchResponse {
                backend: self.name().to_owned(),
                requested_url: requested.to_string(),
                final_url: Some(final_url),
                status: Some(status),
                source_url: None,
                content_type,
                title: None,
                format,
                body: String::new(),
                lines: None,
                bytes: bytes.len() as u64,
                truncated: truncated_by_bytes,
                content_digest: stable_content_digest(&bytes),
                verified_https,
            };
            Ok(FetchResult::from_http(receipt, &bytes, max_bytes))
        })
    }
}

#[cfg(test)]
mod tests;
