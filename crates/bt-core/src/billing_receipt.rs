//! Reconstruct OpenRouter account charges from one call's ordered raw records.
//! The caller supplies only records already scoped to the OpenRouter connection and call.
use crate::sse::SseParser;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct OpenRouterReceiptReader {
    attempts: BTreeMap<u64, OpenRouterAttempt>,
}

#[derive(Default)]
pub struct OpenRouterAttempt {
    request_url: Option<String>,
    status: Option<u16>,
    generation_id: Option<String>,
    cost: Option<String>,
    conflicting_id: bool,
    next_offset: u64,
    invalid_stream: bool,
    parser: SseParser,
}

impl OpenRouterAttempt {
    pub fn request_url(&self) -> Option<&str> {
        self.request_url.as_deref()
    }
    pub fn status(&self) -> Option<u16> {
        self.status
    }
    pub fn ambiguous_generation(&self) -> bool {
        self.conflicting_id
    }
    pub fn generation_id(&self) -> Option<&str> {
        self.generation_id
            .as_deref()
            .filter(|_| !self.conflicting_id)
    }
    pub fn receipt(&self) -> Option<&str> {
        self.cost.as_deref().filter(|_| !self.conflicting_id)
    }

    fn observe_frame(&mut self, json: &str) {
        #[derive(Deserialize)]
        struct Frame<'a> {
            id: Option<String>,
            #[serde(borrow)]
            usage: Option<Usage<'a>>,
        }
        #[derive(Deserialize)]
        struct Usage<'a> {
            #[serde(borrow)]
            cost: Option<&'a RawValue>,
        }

        let Ok(frame) = serde_json::from_str::<Frame>(json) else {
            return;
        };
        if let Some(id) = frame.id {
            self.observe_generation_id(&id);
        }
        if let Some(cost) = frame.usage.and_then(|usage| usd_literal(usage.cost)) {
            self.cost = Some(cost.to_owned());
        }
    }

    fn observe_generation_id(&mut self, id: &str) {
        if !valid_generation_id(id) {
            return;
        }
        match &self.generation_id {
            Some(seen) if seen != id => self.conflicting_id = true,
            None => self.generation_id = Some(id.to_owned()),
            _ => {}
        }
    }

    fn observe_bytes(&mut self, record: &Value) {
        if self.invalid_stream
            || !self
                .status
                .is_some_and(|status| (200..300).contains(&status))
        {
            return;
        }
        let bytes = record["bytes"].as_array().and_then(|array| {
            array
                .iter()
                .map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect::<Option<Vec<_>>>()
        });
        let Some(bytes) = bytes.filter(|_| record["offset"].as_u64() == Some(self.next_offset))
        else {
            self.invalid_stream = true;
            return;
        };
        self.next_offset += bytes.len() as u64;
        // Preserve previously complete frames even if a later line in the
        // same network read is malformed (e.g. a proxy truncating the body).
        for line in bytes.split_inclusive(|b| matches!(b, b'\r' | b'\n')) {
            match self.parser.push(line) {
                Ok(frames) => {
                    for frame in frames {
                        self.observe_frame(&frame.data);
                    }
                }
                Err(_) => {
                    self.invalid_stream = true;
                    break;
                }
            }
        }
    }
}

// The OpenRouter API specifies an opaque generation ID string. The network
// adapter places this value in a query parameter on the configured endpoint.
pub fn valid_generation_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn usd_literal(raw: Option<&RawValue>) -> Option<&str> {
    // RawValue has already validated JSON syntax. A leading digit allows only
    // nonnegative JSON numbers and retains all decimal and exponent digits.
    raw.map(RawValue::get)
        .filter(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit))
}

/// Validate the generation lookup against the original response's ID. Only
/// data.total_cost represents the platform's charge. Preserve its wire decimal.
pub fn openrouter_lookup_cost<'a>(body: &'a str, generation_id: &str) -> Option<&'a str> {
    #[derive(Deserialize)]
    struct Response<'a> {
        #[serde(borrow)]
        data: Generation<'a>,
    }
    #[derive(Deserialize)]
    struct Generation<'a> {
        id: String,
        #[serde(borrow)]
        total_cost: Option<&'a RawValue>,
    }
    let generation = serde_json::from_str::<Response>(body).ok()?.data;
    if !valid_generation_id(generation_id) || generation.id != generation_id {
        return None;
    }
    usd_literal(generation.total_cost)
}

impl OpenRouterReceiptReader {
    pub fn attempts(&self) -> impl Iterator<Item = (u64, &OpenRouterAttempt)> {
        self.attempts
            .iter()
            .map(|(&number, attempt)| (number, attempt))
    }

    /// Consume one record, in persistence order. Native captures contain exact
    /// HTTP bytes; older captures contain decoded chat completion frames.
    pub fn observe(&mut self, record: &Value) {
        let kind = record["kind"].as_str();
        if kind == Some("openrouter_generation_receipt") {
            self.observe_lookup(record);
            return;
        }
        if kind.is_none() && record["choices"].is_array() {
            self.attempts
                .entry(1)
                .or_default()
                .observe_frame(&record.to_string());
            return;
        }
        let Some(number) = record["attempt"].as_u64().filter(|n| *n > 0) else {
            return;
        };
        if record["version"].as_u64() != Some(1) {
            return;
        }
        match kind {
            Some("http_request") if record["method"] == "POST" => {
                let attempt = self.attempts.entry(number).or_default();
                if attempt.request_url.is_some() {
                    attempt.conflicting_id = true;
                }
                attempt.request_url = record["url"].as_str().map(str::to_owned);
            }
            Some("http_response") => {
                let attempt = self.attempts.entry(number).or_default();
                if let Some(id) = record["generation_id"].as_str() {
                    attempt.observe_generation_id(id);
                }
                attempt.status = record["status"]
                    .as_u64()
                    .and_then(|s| u16::try_from(s).ok());
            }
            Some("http_response_bytes") => {
                if let Some(attempt) = self.attempts.get_mut(&number) {
                    attempt.observe_bytes(record);
                }
            }
            _ => {}
        }
    }

    fn observe_lookup(&mut self, record: &Value) {
        let (Some(id), Some(url), Some(body)) = (
            record["generation_id"].as_str(),
            record["request_url"].as_str(),
            record["body"].as_str(),
        ) else {
            return;
        };
        let Some(cost) = openrouter_lookup_cost(body, id) else {
            return;
        };
        if record["version"].as_u64() != Some(1) || record["total_cost"].as_str() != Some(cost) {
            return;
        }
        let number = match record.get("attempt") {
            Some(n) => match n.as_u64().filter(|n| *n > 0) {
                Some(n) => Some(n),
                None => return,
            },
            None => None,
        };
        let mut matches = self.attempts.iter_mut().filter(|(n, attempt)| {
            number.is_none_or(|target| target == **n)
                && attempt.generation_id() == Some(id)
                && attempt.request_url() == Some(url)
        });
        if let Some((_, attempt)) = matches.next()
            && matches.next().is_none()
        {
            attempt.cost = Some(cost.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URL: &str = "https://openrouter.ai/api/v1/chat/completions";

    fn start(reader: &mut OpenRouterReceiptReader, n: u64, status: u16) {
        reader.observe(
            &json!({"kind":"http_request","version":1,"attempt":n,"method":"POST","url":URL}),
        );
        reader.observe(&json!({"kind":"http_response","version":1,"attempt":n,"status":status}));
    }
    fn bytes(reader: &mut OpenRouterReceiptReader, n: u64, offset: usize, data: &[u8]) {
        reader.observe(&json!({"kind":"http_response_bytes","version":1,"attempt":n,"offset":offset,"bytes":data}));
    }
    fn lookup(n: u64, id: &str, cost: &str) -> Value {
        json!({
            "kind":"openrouter_generation_receipt","version":1,"attempt":n,"request_url":URL,
            "generation_id":id,"total_cost":cost,"body":format!(r#"{{"data":{{"id":"{id}","total_cost":{cost},"upstream_inference_cost":15}}}}"#)
        })
    }

    #[test]
    fn reads_exact_wire_amount_at_every_split_and_keeps_http_attempts_separate() {
        let frames = b"data: {\"id\":\"gen-me\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\r\n\r\ndata: {\"id\":\"gen-me\",\"choices\":[],\"usage\":{\"cost\":0.12345678901234567890123456,\"cost_details\":{\"upstream_inference_cost\":19}}}\r\n\r\n";
        for split in 0..=frames.len() {
            let mut r = OpenRouterReceiptReader::default();
            start(&mut r, 1, 429);
            bytes(&mut r, 1, 0, frames);
            start(&mut r, 2, 200);
            bytes(&mut r, 2, 0, &frames[..split]);
            bytes(&mut r, 2, split, &frames[split..]);
            let observations: Vec<_> = r
                .attempts()
                .map(|(n, a)| (n, a.status(), a.generation_id(), a.receipt()))
                .collect();
            assert_eq!(
                observations,
                [
                    (1, Some(429), None, None),
                    (
                        2,
                        Some(200),
                        Some("gen-me"),
                        Some("0.12345678901234567890123456")
                    )
                ]
            );
        }
    }

    #[test]
    fn lookup_needs_same_request_attempt_endpoint_generation_and_untampered_amount() {
        let mut r = OpenRouterReceiptReader::default();
        start(&mut r, 1, 200);
        bytes(
            &mut r,
            1,
            0,
            b"data: {\"id\":\"gen-me\",\"choices\":[]}\n\n",
        );
        let mut wrong_url = lookup(1, "gen-me", "2");
        wrong_url["request_url"] = json!("https://other.test/chat/completions");
        let mut wrong_cost = lookup(1, "gen-me", "2");
        wrong_cost["total_cost"] = json!("1");
        let mut wrong_body = lookup(1, "gen-me", "2");
        wrong_body["body"] = json!(r#"{"data":{"id":"gen-other","total_cost":2}}"#);
        for record in [
            lookup(2, "gen-me", "2"),
            lookup(1, "gen-other", "2"),
            wrong_url,
            wrong_cost,
            wrong_body,
        ] {
            r.observe(&record);
            assert!(r.attempts[&1].receipt().is_none());
        }
        r.observe(&lookup(1, "gen-me", "1.00e-9"));
        assert_eq!(r.attempts[&1].receipt(), Some("1.00e-9"));
    }

    #[test]
    fn disconnected_and_ambiguous_wire_evidence_never_joins_unrelated_costs() {
        let start_frame = b"data: {\"id\":\"gen-me\",\"choices\":[]}\n\n";
        let mut r = OpenRouterReceiptReader::default();
        start(&mut r, 1, 200);
        bytes(&mut r, 1, 0, start_frame);
        bytes(
            &mut r,
            1,
            start_frame.len() + 5,
            b"data: {\"usage\":{\"cost\":17}}\n\n",
        );
        assert_eq!(r.attempts[&1].generation_id(), Some("gen-me"));
        assert!(r.attempts[&1].receipt().is_none());
        r.observe(&lookup(1, "gen-me", "0"));
        assert_eq!(r.attempts[&1].receipt(), Some("0"));

        let mut legacy = OpenRouterReceiptReader::default();
        legacy.observe(&json!({"choices":[],"id":"gen-1","usage":{"cost":0}}));
        assert_eq!(legacy.attempts[&1].receipt(), Some("0"));
        legacy.observe(&json!({"choices":[],"id":"gen-2","usage":{"cost":1}}));
        assert!(legacy.attempts[&1].receipt().is_none());
        assert!(legacy.attempts[&1].generation_id().is_none());
    }

    #[test]
    fn rejects_non_numeric_missing_and_negative_lookup_costs() {
        for raw in [r#""0""#, "null", "true", "{}", "-1"] {
            let body = format!(r#"{{"data":{{"id":"gen-1","total_cost":{raw},"usage":0.2}}}}"#);
            assert!(openrouter_lookup_cost(&body, "gen-1").is_none());
        }
        assert!(
            openrouter_lookup_cost(
                r#"{"data":{"id":"gen-1","upstream_inference_cost":1}}"#,
                "gen-1"
            )
            .is_none()
        );
    }
}
