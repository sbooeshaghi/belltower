//! Session export and OTLP push route handlers.
//!
//! These handlers translate protocol requests into runtime export bundles and
//! external OTLP collector pushes. Session storage/export semantics remain owned
//! by `bt-runtime`, `bt-session`, and `bt-otel`.

use super::{ApiError, ApiJson, AppState, error_response, require_session};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bt_core::{ErrorClass, SessionId};
use bt_otel::{
    export_otlp_json, export_otlp_protobuf_with_charges, export_session as render_session_export,
};
use bt_protocol::{
    ErrorEnvelope, ExportFormat, PushOtlpExportRequest, PushOtlpExportResponse,
    SessionExportResponse,
};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceResponse;
use prost::Message as _;
use reqwest::header::{
    AUTHORIZATION as REQWEST_AUTHORIZATION, CONTENT_TYPE as REQWEST_CONTENT_TYPE,
    HeaderMap as ReqwestHeaderMap, HeaderName as ReqwestHeaderName,
    HeaderValue as ReqwestHeaderValue,
};
use std::time::Duration;
use url::Url;

const MAX_COLLECTOR_RESPONSE_BYTES: usize = 64 * 1024;

pub(super) fn file_body(file: std::fs::File) -> axum::body::Body {
    use tokio::io::AsyncReadExt;
    axum::body::Body::from_stream(async_stream::stream! {
        let mut file = tokio::fs::File::from_std(file);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            match file.read(&mut buffer).await {
                Ok(0) => break,
                Ok(size) => yield Ok::<_, std::io::Error>(axum::body::Bytes::copy_from_slice(&buffer[..size])),
                Err(error) => { yield Err(error); break; }
            }
        }
    })
}

pub(super) async fn task_archive(
    State(state): State<AppState>,
    Path(root): Path<SessionId>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let (stage, file) = tokio::task::spawn_blocking(move || -> bt_core::Result<_> {
        let stage = tempfile::tempdir()?;
        let out = stage.path().join("archive.bttrace");
        bt_recorder::pack_native_task(root, &out, |directory| {
            state.runtime.freeze_task_evidence(root, directory)
        })
        .map_err(|e| bt_core::BelltowerError::Storage(e.to_string()))?;
        Ok((stage, std::fs::File::open(out)?))
    })
    .await
    .map_err(|e| bt_core::BelltowerError::Runtime(e.to_string()))??;
    drop(stage);
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/zip".to_string(),
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{root}.bttrace\""),
            ),
        ],
        file_body(file),
    ))
}

pub(super) async fn session_export(
    State(state): State<AppState>,
    Path((session_id, format)): Path<(SessionId, String)>,
) -> Result<Response, ApiError> {
    tokio::task::spawn_blocking(move || -> Result<Response, ApiError> {
        require_session(&state, session_id)?;
        let format = match ExportFormat::parse(&format) {
            Ok(format) => format,
            Err(error) => {
                return Ok(error_response(
                    StatusCode::BAD_REQUEST,
                    ErrorEnvelope::new(
                        ErrorClass::Protocol,
                        "unsupported_export_format",
                        error.to_string(),
                        false,
                    ),
                ));
            }
        };
        let content = match &format {
            ExportFormat::LegacyBundle => {
                let bundle = state.runtime.export_legacy_bundle(session_id)?;
                serde_json::to_string_pretty(&bundle)
                    .map_err(|error| bt_core::BelltowerError::Storage(error.to_string()))?
            }
            ExportFormat::Otlp => {
                let snapshot = state.runtime.session_telemetry(session_id)?;
                export_otlp_json(&snapshot.session, &snapshot.events, Some(&snapshot.charges))?
            }
            ExportFormat::Jsonl => {
                let (session, events) = state.runtime.export_event_snapshot(session_id)?;
                render_session_export(&session, &[], &events, ExportFormat::Jsonl)?.content
            }
            ExportFormat::Html | ExportFormat::ShareGpt => {
                let (session, messages) = state.runtime.export_transcript_snapshot(session_id)?;
                render_session_export(&session, &messages, &[], format.clone())?.content
            }
        };
        Ok(Json(SessionExportResponse {
            session_id,
            content_type: format.content_type().to_owned(),
            format,
            content,
        })
        .into_response())
    })
    .await
    .map_err(|error| bt_core::BelltowerError::Runtime(error.to_string()))?
}

pub(super) async fn push_otlp_export(
    State(state): State<AppState>,
    Path(session_id): Path<SessionId>,
    ApiJson(request): ApiJson<PushOtlpExportRequest>,
) -> Result<Json<PushOtlpExportResponse>, ApiError> {
    let _ = require_session(&state, session_id)?;
    let configured_endpoint = std::env::var("PHOENIX_COLLECTOR_ENDPOINT").ok();
    let (request_url, use_configured_headers) =
        resolve_otlp_endpoint(request.endpoint.as_deref(), configured_endpoint.as_deref())?;
    let (configured_headers, configured_api_key) = if use_configured_headers {
        (
            std::env::var("PHOENIX_CLIENT_HEADERS").ok(),
            std::env::var("PHOENIX_API_KEY").ok(),
        )
    } else {
        (None, None)
    };
    let mut headers = resolved_otlp_headers(
        &request,
        configured_headers.as_deref(),
        configured_api_key.as_deref(),
    )?;
    let payload = tokio::task::spawn_blocking(move || {
        let snapshot = state.runtime.session_telemetry(session_id)?;
        export_otlp_protobuf_with_charges(
            &snapshot.session,
            &snapshot.events,
            &snapshot.charges,
            request.project_name.as_deref(),
        )
    })
    .await
    .map_err(|error| bt_core::BelltowerError::Runtime(error.to_string()))??;
    headers.insert(
        REQWEST_CONTENT_TYPE,
        ReqwestHeaderValue::from_static("application/x-protobuf"),
    );
    let bytes_sent = payload.len();
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| bt_core::BelltowerError::Protocol(error.to_string()))?
        .post(request_url.clone())
        .headers(headers)
        .body(payload)
        .send()
        .await
        .map_err(|error| {
            bt_core::BelltowerError::Protocol(format!("otlp export request failed: {error}"))
        })?;
    let status = response.status();
    let response_content_type = response
        .headers()
        .get(REQWEST_CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if !status.is_success() {
        return Err(bt_core::BelltowerError::Protocol(format!(
            "otlp collector push failed with status {status}"
        ))
        .into());
    }
    let mut response_body = Vec::new();
    let outcome = loop {
        match response.chunk().await {
            Ok(Some(chunk))
                if chunk.len() <= MAX_COLLECTOR_RESPONSE_BYTES - response_body.len() =>
            {
                response_body.extend_from_slice(&chunk);
            }
            Ok(Some(_)) => {
                break OtlpPushOutcome {
                    rejected_spans: None,
                    warning: Some(
                        "collector response exceeded 64 KiB; acceptance details unavailable"
                            .to_owned(),
                    ),
                };
            }
            Ok(None) => {
                break parse_otlp_success_response(
                    response_content_type.as_deref(),
                    &response_body,
                );
            }
            Err(error) => {
                break OtlpPushOutcome {
                    rejected_spans: None,
                    warning: Some(format!("failed reading otlp collector response: {error}")),
                };
            }
        }
    };

    Ok(Json(PushOtlpExportResponse {
        session_id,
        request_url: request_url.to_string(),
        content_type: "application/x-protobuf".to_owned(),
        bytes_sent,
        status_code: status.as_u16(),
        rejected_spans: outcome.rejected_spans,
        warning: outcome.warning,
    }))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct OtlpPushOutcome {
    rejected_spans: Option<i64>,
    warning: Option<String>,
}

fn parse_otlp_success_response(content_type: Option<&str>, body: &[u8]) -> OtlpPushOutcome {
    if body.is_empty() {
        return OtlpPushOutcome::default();
    }

    let response = match decode_otlp_success_response(content_type, body) {
        Ok(response) => response,
        Err(error) => {
            return OtlpPushOutcome {
                rejected_spans: None,
                warning: Some(unreadable_otlp_success_warning(
                    content_type,
                    body,
                    error.as_str(),
                )),
            };
        }
    };

    let Some(partial_success) = response.partial_success else {
        return OtlpPushOutcome::default();
    };
    let warning = partial_success.error_message.trim();
    let rejected_spans =
        (partial_success.rejected_spans > 0).then_some(partial_success.rejected_spans);
    let warning = (!warning.is_empty()).then(|| warning.to_owned());
    if rejected_spans.is_none() && warning.is_none() {
        return OtlpPushOutcome::default();
    }
    OtlpPushOutcome {
        rejected_spans,
        warning,
    }
}

fn decode_otlp_success_response(
    content_type: Option<&str>,
    body: &[u8],
) -> std::result::Result<ExportTraceServiceResponse, String> {
    let content_type = content_type.map(str::trim).unwrap_or_default();
    let lowered = content_type.to_ascii_lowercase();
    if lowered.contains("application/x-protobuf") {
        return ExportTraceServiceResponse::decode(body)
            .map_err(|error| format!("invalid protobuf OTLP success body: {error}"));
    }
    if lowered.contains("application/json") {
        return serde_json::from_slice(body)
            .map_err(|error| format!("invalid JSON OTLP success body: {error}"));
    }

    match ExportTraceServiceResponse::decode(body) {
        Ok(response) => Ok(response),
        Err(protobuf_error) => match serde_json::from_slice(body) {
            Ok(response) => Ok(response),
            Err(json_error) => {
                if content_type.is_empty() {
                    Err(format!(
                        "unlabeled OTLP success body could not be decoded as protobuf ({protobuf_error}) or JSON ({json_error})"
                    ))
                } else {
                    Err(format!(
                        "unsupported OTLP success content-type {content_type:?}; protobuf decode failed ({protobuf_error}) and JSON decode failed ({json_error})"
                    ))
                }
            }
        },
    }
}

fn unreadable_otlp_success_warning(content_type: Option<&str>, body: &[u8], error: &str) -> String {
    let preview = std::str::from_utf8(body)
        .ok()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| {
            const LIMIT: usize = 160;
            if text.chars().count() <= LIMIT {
                text.to_owned()
            } else {
                let truncated = text
                    .chars()
                    .take(LIMIT.saturating_sub(3))
                    .collect::<String>();
                format!("{truncated}...")
            }
        });

    match (
        content_type
            .map(str::trim)
            .filter(|value| !value.is_empty()),
        preview,
    ) {
        (Some(content_type), Some(preview)) => format!(
            "collector returned unreadable success response ({content_type}): {error}; preview: {preview}"
        ),
        (Some(content_type), None) => {
            format!("collector returned unreadable success response ({content_type}): {error}")
        }
        (None, Some(preview)) => {
            format!("collector returned unreadable success response: {error}; preview: {preview}")
        }
        (None, None) => format!("collector returned unreadable success response: {error}"),
    }
}

fn resolve_otlp_endpoint(
    endpoint: Option<&str>,
    configured: Option<&str>,
) -> Result<(Url, bool), ApiError> {
    let endpoint = endpoint.map(str::trim).filter(|value| !value.is_empty());
    let configured = configured.map(str::trim).filter(|value| !value.is_empty());
    let raw = endpoint.or(configured).ok_or_else(|| {
        bt_core::BelltowerError::InvalidState(
            "missing OTLP collector endpoint; pass one explicitly or set PHOENIX_COLLECTOR_ENDPOINT"
                .to_owned(),
        )
    })?;
    let mut url = Url::parse(raw)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(bt_core::BelltowerError::InvalidState(
            "OTLP collector endpoint must be an HTTP(S) URL without user info".to_owned(),
        )
        .into());
    }
    let use_configured_headers = configured
        .and_then(|value| Url::parse(value).ok())
        .is_some_and(|configured| url.origin() == configured.origin());
    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/v1/traces") {
        let next_path = if path.is_empty() {
            "/v1/traces".to_owned()
        } else {
            format!("{path}/v1/traces")
        };
        url.set_path(&next_path);
    }
    Ok((url, use_configured_headers))
}

fn resolved_otlp_headers(
    request: &PushOtlpExportRequest,
    configured_headers: Option<&str>,
    configured_api_key: Option<&str>,
) -> Result<ReqwestHeaderMap, ApiError> {
    let mut headers = ReqwestHeaderMap::new();
    if let Some(configured_headers) = configured_headers {
        apply_configured_otlp_headers(&mut headers, configured_headers)?;
    }
    let request_api_key = request
        .api_key
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    if request_api_key.is_some() {
        headers.remove(REQWEST_AUTHORIZATION);
        headers.remove("api_key");
    }
    for (key, value) in &request.headers {
        insert_reqwest_header(&mut headers, key, value)?;
    }
    if let Some(api_key) = request_api_key
        .or(configured_api_key)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !headers.contains_key(REQWEST_AUTHORIZATION) {
            let bearer = format!("Bearer {api_key}");
            headers.insert(
                REQWEST_AUTHORIZATION,
                ReqwestHeaderValue::from_str(&bearer).map_err(|error| {
                    bt_core::BelltowerError::InvalidState(format!(
                        "invalid Phoenix API key for authorization header: {error}"
                    ))
                })?,
            );
        }
        if !headers.contains_key("api_key") {
            insert_reqwest_header(&mut headers, "api_key", api_key)?;
        }
    }
    Ok(headers)
}

fn apply_configured_otlp_headers(
    headers: &mut ReqwestHeaderMap,
    raw: &str,
) -> Result<(), ApiError> {
    for pair in raw
        .split(',')
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
    {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(bt_core::BelltowerError::InvalidState(
                "Invalid PHOENIX_CLIENT_HEADERS entry. Expected key=value".to_owned(),
            )
            .into());
        };
        insert_reqwest_header(headers, key.trim(), value.trim())?;
    }
    Ok(())
}

fn insert_reqwest_header(
    headers: &mut ReqwestHeaderMap,
    key: &str,
    value: &str,
) -> Result<(), ApiError> {
    let name = ReqwestHeaderName::from_bytes(key.trim().as_bytes()).map_err(|error| {
        bt_core::BelltowerError::InvalidState(format!("invalid OTLP header name `{key}`: {error}"))
    })?;
    if name == reqwest::header::HOST {
        return Err(bt_core::BelltowerError::InvalidState(
            "OTLP Host header is determined by the collector URL".to_owned(),
        )
        .into());
    }
    let value = ReqwestHeaderValue::from_str(value.trim()).map_err(|error| {
        bt_core::BelltowerError::InvalidState(format!(
            "invalid OTLP header value for `{key}`: {error}"
        ))
    })?;
    headers.insert(name, value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_collector_headers_require_the_configured_origin() {
        let configured = "https://collector.example/phoenix";
        for (endpoint, trusted) in [
            (None, true),
            (Some("https://collector.example:443/project"), true),
            (Some("http://collector.example/project"), false),
            (Some("https://collector.example:4318/project"), false),
            (Some("https://other.example/project"), false),
        ] {
            let (url, use_config) = resolve_otlp_endpoint(endpoint, Some(configured)).unwrap();
            assert_eq!(use_config, trusted, "{url}");
            assert!(url.path().ends_with("/v1/traces"));
            let request = PushOtlpExportRequest {
                endpoint: endpoint.map(str::to_owned),
                project_name: None,
                api_key: None,
                headers: Default::default(),
            };
            let headers = resolved_otlp_headers(
                &request,
                use_config.then_some("x-collector-token=header"),
                use_config.then_some("configured"),
            )
            .unwrap();
            assert_eq!(
                headers.get("authorization").map(|v| v.to_str().unwrap()),
                trusted.then_some("Bearer configured")
            );
            assert_eq!(headers.contains_key("api_key"), trusted);
            assert_eq!(headers.contains_key("x-collector-token"), trusted);
        }
        assert!(!resolve_otlp_endpoint(Some(configured), None).unwrap().1);
        assert!(
            resolve_otlp_endpoint(
                Some("https://user:pass@collector.example"),
                Some(configured)
            )
            .is_err()
        );
    }

    #[test]
    fn explicit_key_replaces_configured_auth_headers() {
        let mut request = PushOtlpExportRequest {
            endpoint: None,
            project_name: None,
            api_key: Some("caller".into()),
            headers: Default::default(),
        };
        let headers = resolved_otlp_headers(
            &request,
            Some("authorization=Bearer configured,api_key=configured,x-project=default"),
            Some("configured"),
        )
        .unwrap();
        assert_eq!(headers["authorization"], "Bearer caller");
        assert_eq!(headers["api_key"], "caller");
        assert_eq!(headers["x-project"], "default");
        request
            .headers
            .insert("Host".into(), "other.example".into());
        assert!(resolved_otlp_headers(&request, None, None).is_err());
    }
}
