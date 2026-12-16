//! Native OpenAI Responses transport. The session owns all continuation state.
mod request;
#[cfg(test)]
mod tests;

use super::{
    OpenAiUsage, StructuredOutputAccumulator, capture_structured_output_chunk,
    token_usage_from_openai,
};
use crate::transport::{SseItem, stream_sse};
use async_stream::try_stream;
use bt_core::{
    BelltowerError, CompletionChunk, CompletionDelta, CompletionRequest, FinishReason, Result,
    traits::BoxStream,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub(super) fn replay_chars(target: &bt_core::ReplayTarget, message: &bt_core::Message) -> usize {
    if !bt_core::model_capability::openai_uses_responses(&target.model) {
        return 0;
    }
    message
        .parts
        .iter()
        .filter_map(|part| {
            request::replay_item(&target.connection, &target.model, &message.role, part)
        })
        .map(|item| item.to_string().chars().count())
        .sum()
}

pub(super) fn stream(
    route: std::sync::Arc<crate::recovery::Route>,
    http: reqwest::RequestBuilder,
    request: CompletionRequest,
) -> Result<BoxStream<Result<CompletionChunk>>> {
    let mut transport = stream_sse(route, http, request::body(&request)?);
    let mut structured = request
        .structured_output
        .map(StructuredOutputAccumulator::new);
    let mut response = ResponseStream::default();
    Ok(Box::pin(try_stream! {
        while let Some(item) = transport.next().await {
            let event = match item? {
                SseItem::Evidence(chunk) => { yield chunk; continue; }
                SseItem::Event(event) => event,
            };
            if event.data.trim() == "[DONE]" { continue; }
            let event = serde_json::from_str(&event.data)?;
            if let Some(chunk) = response.decode(&event, &request.model, &request.connection_id.0)? {
                if let Some(acc) = structured.as_mut() {
                    if let Some(chunk) = capture_structured_output_chunk(chunk, acc)? { yield chunk; }
                } else { yield chunk; }
            }
        }
        if !response.terminal {
            Err(BelltowerError::Provider("OpenAI Responses stream ended before a terminal response".into()))?;
        }
        if let Some(chunk) = structured.map(StructuredOutputAccumulator::finish).transpose()?.flatten() { yield chunk; }
    }))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Text,
    Refusal,
    Summary,
    Reasoning,
}

impl Part {
    fn delta(self, text: &str) -> CompletionDelta {
        match self {
            Self::Text => CompletionDelta::AppendText {
                text: text.to_owned(),
            },
            Self::Refusal => CompletionDelta::AppendRefusal {
                text: Some(text.to_owned()),
                provider_reason: Some("refusal".into()),
                opaque_metadata: None,
            },
            Self::Reasoning | Self::Summary => CompletionDelta::AppendReasoning {
                text: Some(text.to_owned()),
                summary: self == Self::Summary,
                redacted: false,
                opaque_replay: None,
            },
        }
    }
}

#[derive(Default)]
struct ResponseStream {
    // The final output repeats streamed text and can also contain unstreamed parts.
    sent: BTreeMap<(usize, usize, Part), String>,
    terminal: bool,
}

fn wire_error(detail: &str) -> BelltowerError {
    BelltowerError::Provider(format!("OpenAI Responses: {detail}"))
}

impl ResponseStream {
    fn decode(
        &mut self,
        event: &Value,
        model: &str,
        connection: &str,
    ) -> Result<Option<CompletionChunk>> {
        let kind = event["type"]
            .as_str()
            .ok_or_else(|| wire_error("event has no type"))?;
        let part = match kind {
            "response.output_text.delta" => Some(Part::Text),
            "response.refusal.delta" => Some(Part::Refusal),
            "response.reasoning_summary_text.delta" => Some(Part::Summary),
            "response.reasoning_text.delta" => Some(Part::Reasoning),
            _ => None,
        };
        let mut chunk = CompletionChunk {
            deltas: Vec::new(),
            usage: None,
            raw: None,
            llm_call_ordinal: None,
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
        };
        if let Some(part) = part {
            if self.terminal {
                return Err(wire_error("received content after the terminal response"));
            }
            let position = |name: &str| {
                event[name]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| wire_error("text delta has no valid position"))
            };
            let key = (
                position("output_index")?,
                position(if part == Part::Summary {
                    "summary_index"
                } else {
                    "content_index"
                })?,
                part,
            );
            let text = event["delta"]
                .as_str()
                .ok_or_else(|| wire_error("missing text delta"))?;
            self.sent.entry(key).or_default().push_str(text);
            chunk.deltas.push(part.delta(text));
        } else if matches!(kind, "response.completed" | "response.incomplete") {
            self.finish_response(kind, &event["response"], model, connection, &mut chunk)?;
        } else if matches!(kind, "error" | "response.failed") {
            let error = if kind == "error" {
                event
            } else {
                &event["response"]["error"]
            };
            return Err(wire_error(
                error["message"]
                    .as_str()
                    .unwrap_or("provider failed the response"),
            ));
        } else {
            return Ok(None);
        }
        Ok(Some(chunk))
    }

    /// Only a completed response can propose tool calls for execution.
    fn finish_response(
        &mut self,
        kind: &str,
        response: &Value,
        model: &str,
        connection: &str,
        chunk: &mut CompletionChunk,
    ) -> Result<()> {
        if self.terminal {
            return Err(wire_error("duplicate terminal response"));
        }
        self.terminal = true;
        let incomplete = kind == "response.incomplete";
        let reason = response["incomplete_details"]["reason"]
            .as_str()
            .unwrap_or("unknown");
        if incomplete && reason != "max_output_tokens" {
            return Err(wire_error(&format!("incomplete response ({reason})")));
        }
        let items = response["output"]
            .as_array()
            .ok_or_else(|| wire_error("terminal response has no output array"))?;
        let mut calls = HashSet::new();
        for (index, item) in items.iter().enumerate() {
            match item["type"].as_str() {
                Some("message") => self.finish_parts(index, &item["content"], &mut chunk.deltas)?,
                Some("reasoning") => {
                    self.finish_parts(index, &item["summary"], &mut chunk.deltas)?;
                    self.finish_parts(index, &item["content"], &mut chunk.deltas)?;
                    if item["encrypted_content"].is_string() {
                        let mut replay = json!({"type":"reasoning","summary":item["summary"].as_array().cloned().unwrap_or_default(),"encrypted_content":item["encrypted_content"]});
                        if item["id"].is_string() {
                            replay["id"] = item["id"].clone();
                        }
                        chunk.deltas.push(CompletionDelta::AppendReasoning { text: None, summary: false, redacted: true,
                            opaque_replay: Some(json!({"provider":"openai","connection":connection,"model":model,"item":replay})) });
                    }
                }
                Some("function_call") if !incomplete => {
                    let field = |key: &str| {
                        item[key]
                            .as_str()
                            .filter(|v| !v.is_empty())
                            .ok_or_else(|| wire_error(&format!("function call is missing {key}")))
                    };
                    let id = field("call_id")?;
                    if !calls.insert(id) {
                        return Err(wire_error("duplicate function call ID"));
                    }
                    let args = serde_json::from_str(field("arguments")?)
                        .map_err(|_| wire_error("invalid function arguments"))?;
                    chunk.deltas.push(CompletionDelta::OpenToolCall {
                        call_id: id.into(),
                        tool_name: field("name")?.into(),
                        arguments: Some(args),
                    });
                    chunk
                        .deltas
                        .push(CompletionDelta::CloseToolCall { call_id: id.into() });
                }
                _ => {}
            }
        }
        let finish = if incomplete {
            FinishReason::MaxTokens
        } else if calls.is_empty() {
            FinishReason::Stop
        } else {
            FinishReason::ToolUse
        };
        chunk.deltas.push(CompletionDelta::Finished {
            reason: finish,
            provider_reason: if incomplete { reason } else { kind }.into(),
        });
        if !response["usage"].is_null() {
            chunk.usage = token_usage_from_openai(&serde_json::from_value::<OpenAiUsage>(
                response["usage"].clone(),
            )?);
        }
        Ok(())
    }

    fn finish_parts(
        &mut self,
        index: usize,
        parts: &Value,
        deltas: &mut Vec<CompletionDelta>,
    ) -> Result<()> {
        for (offset, item) in parts.as_array().into_iter().flatten().enumerate() {
            let (part, key) = match item["type"].as_str() {
                Some("output_text") => (Part::Text, "text"),
                Some("refusal") => (Part::Refusal, "refusal"),
                Some("summary_text") => (Part::Summary, "text"),
                Some("reasoning_text") => (Part::Reasoning, "text"),
                _ => continue,
            };
            let text = item[key]
                .as_str()
                .ok_or_else(|| wire_error("missing final content text"))?;
            let sent = self.sent.remove(&(index, offset, part)).unwrap_or_default();
            let tail = text
                .strip_prefix(&sent)
                .ok_or_else(|| wire_error("streamed text differs from final content"))?;
            if !tail.is_empty() {
                deltas.push(part.delta(tail));
            }
        }
        Ok(())
    }
}
