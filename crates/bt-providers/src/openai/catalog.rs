use bt_core::{BelltowerError, ConnectionModelOption, ModelCatalogDetails, ModelEndpoint, Result};
use serde_json::Value;
use url::Url;

pub(super) fn endpoints_url(mut url: Url, model: &str) -> Result<Url> {
    let invalid =
        || BelltowerError::Config("expected an OpenRouter model ID of the form owner/model".into());
    let (owner, name) = model.split_once('/').ok_or_else(invalid)?;
    if [owner, name]
        .iter()
        .any(|s| s.is_empty() || matches!(*s, "." | "..") || s.contains('/'))
    {
        return Err(invalid());
    }
    url.path_segments_mut()
        .map_err(|_| invalid())?
        .extend([owner, name, "endpoints"]);
    Ok(url)
}

pub(super) fn parse_endpoints(model: &str, payload: Value) -> Result<Vec<ModelEndpoint>> {
    let rows = payload["data"]["endpoints"].as_array().ok_or_else(|| {
        BelltowerError::Provider("model catalog response has no endpoint list".into())
    })?;
    rows.iter()
        .map(|row| {
            let provider = row["provider_name"]
                .as_str()
                .or_else(|| row["name"].as_str())
                .ok_or_else(|| {
                    BelltowerError::Provider("model endpoint has no provider name".into())
                })?;
            Ok(ModelEndpoint {
                provider: provider.into(),
                observed_reasoning: super::reasoning_audit::provider(model, provider),
                retention_policy: None,
                tag: row["tag"].as_str().map(str::to_owned),
                input_usd_per_token: row["pricing"]["prompt"].as_str().map(str::to_owned),
                output_usd_per_token: row["pricing"]["completion"].as_str().map(str::to_owned),
                cache_read_usd_per_token: row["pricing"]["input_cache_read"]
                    .as_str()
                    .map(str::to_owned),
                quantization: row["quantization"].as_str().map(str::to_owned),
                latency_p50_ms: row["latency_last_30m"]["p50"]
                    .as_f64()
                    .filter(|ms| *ms >= 0.0),
                context_tokens: row["context_length"].as_u64(),
                max_output_tokens: row["max_completion_tokens"].as_u64(),
                supported_parameters: strings(&row["supported_parameters"]),
            })
        })
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

pub(super) fn parse_model_options(
    payload: Value,
    openrouter: bool,
) -> Result<Vec<ConnectionModelOption>> {
    let options = crate::catalog_rows(&payload)?
        .iter()
        .filter_map(|model| {
            let mut option =
                ConnectionModelOption::discovered(crate::catalog_model_id(model)?.to_owned());
            if openrouter {
                let input_modalities = strings(&model["architecture"]["input_modalities"]);
                let output_modalities = strings(&model["architecture"]["output_modalities"]);
                if [&input_modalities, &output_modalities]
                    .iter()
                    .any(|m| !m.is_empty() && !m.iter().any(|v| v == "text"))
                {
                    return None;
                }
                let reasoning = model["reasoning"].is_object()
                    || model["supported_parameters"]
                        .as_array()
                        .is_some_and(|p| p.iter().any(|v| v == "reasoning"));
                option.details = Some(ModelCatalogDetails {
                    alias_target: model["alias_target"]["slug"]
                        .as_str()
                        .filter(|target| !target.is_empty() && *target != option.model_id)
                        .map(str::to_owned),
                    reasoning,
                    reasoning_coverage: super::reasoning_audit::coverage(&option.model_id),
                    input_usd_per_token: model["pricing"]["prompt"].as_str().map(str::to_owned),
                    output_usd_per_token: model["pricing"]["completion"]
                        .as_str()
                        .map(str::to_owned),
                    input_modalities,
                    output_modalities,
                    context_tokens: model["context_length"].as_u64(),
                });
            }
            Some(option)
        })
        .collect();
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn alias_keeps_its_id_and_only_uses_an_explicit_catalog_target() {
        let models = json!({"data":[
            {"id":"~lab/latest","canonical_slug":"~lab/latest","alias_target":{"slug":"lab/release"}},
            {"id":"~lab/unresolved","canonical_slug":"lab/unrelated"},
            {"id":"lab/release"}
        ]});
        let options = parse_model_options(models.clone(), true).unwrap();
        assert_eq!(options[0].model_id, "~lab/latest");
        assert_eq!(
            options[0].details.as_ref().unwrap().alias_target.as_deref(),
            Some("lab/release")
        );
        assert!(
            options[1..]
                .iter()
                .all(|m| m.details.as_ref().unwrap().alias_target.is_none())
        );
        assert!(
            parse_model_options(models, false)
                .unwrap()
                .iter()
                .all(|m| m.details.is_none())
        );
    }

    #[test]
    fn endpoint_catalog_keeps_distinct_routes_rates_and_limits() {
        let model = "example/model:free";
        let url =
            endpoints_url(Url::parse("https://example.org/v1/models").unwrap(), model).unwrap();
        assert_eq!(url.path(), "/v1/models/example/model:free/endpoints");
        let alias = endpoints_url(
            Url::parse("https://example.org/v1/models").unwrap(),
            "~example/latest",
        )
        .unwrap();
        assert_eq!(alias.path(), "/v1/models/~example/latest/endpoints");
        let rows = parse_endpoints(model, json!({"data":{"endpoints":[
            {"provider_name":"Example","tag":"example/fast","pricing":{"prompt":"0","completion":"0.000001","input_cache_read":"0"},"quantization":"fp8",
             "latency_last_30m":{"p50":245.5,"p90":800},"context_length":2048,"max_completion_tokens":256,"supported_parameters":["temperature","tools"]},
            {"provider_name":"Example","tag":"example/large","supported_parameters":["reasoning"]}
        ]}})).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].input_usd_per_token.as_deref(), Some("0"));
        assert_eq!(rows[0].latency_p50_ms, Some(245.5));
        assert_eq!(rows[1].latency_p50_ms, None);
        assert_eq!(rows[0].quantization.as_deref(), Some("fp8"));
        assert_eq!(rows[0].cache_read_usd_per_token.as_deref(), Some("0"));
        assert_eq!(rows[1].cache_read_usd_per_token, None);
        assert_eq!(rows[0].output_usd_per_token.as_deref(), Some("0.000001"));
        assert_eq!(
            (rows[0].context_tokens, rows[0].max_output_tokens),
            (Some(2048), Some(256))
        );
        assert_eq!(rows[1].tag.as_deref(), Some("example/large"));
        assert_eq!(rows[1].input_usd_per_token, None);
        assert_eq!(rows[0].supported_parameters, ["temperature", "tools"]);
        assert_eq!(rows[1].supported_parameters, ["reasoning"]);
        assert!(
            parse_endpoints(model, json!({"data":{"endpoints":[]}}))
                .unwrap()
                .is_empty()
        );
        assert!(parse_endpoints(model, json!({"data":{}})).is_err());
    }
}
