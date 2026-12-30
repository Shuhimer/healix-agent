//! Responses API adapter for OpenAI. Its current models call tools only here,
//! not through Chat Completions.
use crate::replay::{self, Part};
use crate::{billed, openai::OpenAi, sse, types::*};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const FORMAT: &str = "openai";

pub struct Responses(pub(crate) OpenAi);

impl Responses {
    fn body(&self, req: &ChatRequest) -> Value {
        let cfg = &self.0.cfg;
        let mut input = vec![];
        for m in &req.messages {
            match m {
                Message::User { text, images } => {
                    let (shown, text) = req.user(text, images);
                    input.push(if shown.is_empty() {
                        json!({"role": "user", "content": text})
                    } else {
                        // The default of newer models is full size, which can
                        // cost tens of thousands of tokens or be refused.
                        let image = |(mime, data): (&str, &str)| {
                            json!({"type": "input_image", "detail": "high",
                                "image_url": format!("data:{mime};base64,{data}")})
                        };
                        let mut parts: Vec<Value> = shown.into_iter().map(image).collect();
                        parts.push(json!({"type": "input_text", "text": text}));
                        json!({"role": "user", "content": parts})
                    });
                }
                Message::Tool { call_id, content, .. } => {
                    input.push(json!({"type": "function_call_output", "call_id": call_id, "output": content}));
                }
                Message::Assistant { text, tool_calls, meta } => {
                    // Reasoning is encrypted for the model that wrote it.
                    let keep = replay::same(meta, FORMAT, &req.model, &self.0.name);
                    for p in replay::parts(text, tool_calls, meta, keep) {
                        input.push(match p {
                            Part::Keep(item) => item.clone(),
                            Part::Text(t, phase) => {
                                let mut o = json!({"role": "assistant", "content": t});
                                if keep && !phase.is_null() {
                                    o["phase"] = phase.clone();
                                }
                                o
                            }
                            Part::Call(c) => json!({"type": "function_call", "call_id": c.id, "name": c.name,
                                "arguments": c.arguments_json()}),
                        });
                    }
                }
            }
        }
        if let Some(schema) = &req.json_schema {
            input.push(json!({"role": "user", "content":
                format!("Answer with one JSON object matching this JSON Schema and nothing else:\n{schema}")}));
        }
        let mut b = json!({
            "model": req.model,
            "input": input,
            "max_output_tokens": req.max_output_tokens.unwrap_or(cfg.max_output_tokens),
            // The conversation is kept here, not by the service.
            "store": false,
            "include": ["reasoning.encrypted_content"],
        });
        if req.ongoing && !req.owner.is_empty() {
            // Leads requests of one conversation to the same cache.
            b["prompt_cache_key"] = json!(req.owner);
        }
        if !req.system.is_empty() {
            b["instructions"] = json!(req.system);
        }
        if let Some(t) = req.temperature.or(cfg.temperature) {
            b["temperature"] = json!(t);
        }
        if cfg.supports_tools && !req.tools.is_empty() {
            b["tools"] = req
                .tools
                .iter()
                .map(|t| {
                    json!({"type": "function", "name": t.name, "description": t.description,
                        "parameters": t.schema, "strict": false})
                })
                .collect();
        }
        if cfg.supports_streaming {
            b["stream"] = json!(true);
        }
        for (k, v) in &cfg.extra_body {
            b[k] = v.clone();
        }
        b
    }
}

#[derive(Default)]
struct Acc {
    observed: bool,
    /// Finished output items by their place.
    items: Vec<(u64, Value)>,
    /// Names of the tools whose calls began.
    started: Vec<String>,
    /// The closing response object.
    end: Option<Value>,
    usage: Usage,
    /// Whether a cost in the usage means US dollars.
    usd: bool,
}

fn failure(e: &Value) -> ProviderError {
    let m = e["message"].as_str().map_or_else(|| e.to_string(), String::from);
    let m = healix_core::redact::redact(&m);
    match e["code"].as_str().unwrap_or("") {
        "context_length_exceeded" => ProviderError::ContextTooLong(m),
        "rate_limit_exceeded" => ProviderError::RateLimited { message: m, retry_after: None },
        c if c.contains("image") => ProviderError::Invalid(m),
        "invalid_prompt" | "invalid_request_error" => ProviderError::Invalid(m),
        _ => ProviderError::Unavailable(m.into()),
    }
}

// See https://developers.openai.com/api/docs/guides/reasoning/#reasoning-summaries.
// An existing opt-in is required. Never request extra work on the user's behalf.
fn public_summaries(cfg: &healix_core::config::ProviderConfig) -> bool {
    cfg.address().trim_end_matches('/') == "https://api.openai.com/v1"
        && matches!(
            cfg.extra_body.get("reasoning").and_then(|v| v["summary"].as_str()),
            Some("auto" | "concise" | "detailed")
        )
}

impl Acc {
    fn signals(&self, enabled: bool, sink: Sink<'_>) {
        let Some(end) = &self.end else { return };
        let output = end["output"].as_array().into_iter().flatten();
        let items = self.items.iter().map(|(_, item)| item).chain(output.filter(|_| self.items.is_empty()));
        let reasoning = items.filter(|item| item["type"] == "reasoning");
        if !self.observed
            && (reasoning.clone().next().is_some()
                || end["usage"]["output_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or(0) > 0)
        {
            sink(StreamEvent::Thinking { seen: false });
        }
        if !enabled || end["status"] != "completed" {
            return;
        }
        let parts = reasoning
            .flat_map(|item| item["summary"].as_array().into_iter().flatten())
            .filter(|part| part["type"] == "summary_text")
            .filter_map(|part| part["text"].as_str());
        let text = parts.collect::<Vec<_>>().join("\n");
        if !text.trim().is_empty() {
            let safe = healix_core::redact::redact(&text);
            sink(StreamEvent::PublicSummary(healix_core::text::truncate_middle(&safe, 16 * 1024).0));
        }
    }

    /// Of the closing response object, also of one that failed.
    fn count(&mut self, u: &Value) {
        let n = |v: &Value| v.as_u64().unwrap_or(0);
        self.usage = Usage {
            input: n(&u["input_tokens"]),
            cache_write: n(&u["input_tokens_details"]["cache_write_tokens"]),
            incomplete: !u["input_tokens"].is_u64() || !u["output_tokens"].is_u64(),
            output: n(&u["output_tokens"]),
            cached: n(&u["input_tokens_details"]["cached_tokens"]),
            cost_picousd: billed::take(u, self.usd, None),
        };
    }

    fn apply(&mut self, v: &Value, sink: Sink<'_>) -> Result<(), ProviderError> {
        match v["type"].as_str().unwrap_or("") {
            "response.output_text.delta" | "response.refusal.delta" => {
                sink(StreamEvent::Text(v["delta"].as_str().unwrap_or("").into()));
            }
            "response.output_item.added" if v["item"]["type"] == "function_call" => {
                let name = v["item"]["name"].as_str().unwrap_or("").to_string();
                self.started.push(name.clone());
                sink(StreamEvent::ToolCall(name));
            }
            "response.output_item.added" if v["item"]["type"] == "reasoning" => {
                self.observed = true;
                sink(StreamEvent::Thinking { seen: true });
            }
            "response.output_item.done" => {
                self.items.push((v["output_index"].as_u64().unwrap_or(self.items.len() as u64), v["item"].clone()));
            }
            "response.completed" | "response.incomplete" => {
                let end = &v["response"];
                // It is charged for whether or not it is whole.
                self.count(&end["usage"]);
                // Without a reason an incomplete item could be mistaken for
                // a request to execute a tool.
                let valid = if v["type"] == "response.completed" {
                    end["status"] == "completed"
                } else {
                    end["incomplete_details"]["reason"].is_string()
                        && (end.get("status").is_none() || end["status"] == "incomplete")
                };
                if !valid {
                    return Err(ProviderError::Malformed("the stream ended before the answer was complete".into()));
                }
                self.end = Some(end.clone());
            }
            "response.failed" => {
                self.count(&v["response"]["usage"]);
                return Err(failure(&v["response"]["error"]));
            }
            "error" => return Err(failure(v.get("error").filter(|e| e.is_object()).unwrap_or(v))),
            _ => {}
        }
        Ok(())
    }

    /// A complete response that was not streamed.
    fn whole(&mut self, v: Value, sink: Sink<'_>) -> Result<(), ProviderError> {
        self.count(&v["usage"]);
        if v["status"] == "failed" {
            return Err(failure(&v["error"]));
        }
        for item in v["output"].as_array().into_iter().flatten() {
            if item["type"] == "message" {
                sink(StreamEvent::Text(text_of(item).0));
            }
        }
        self.end = Some(v);
        Ok(())
    }

    fn finish(self, name: &str, model: &str) -> Result<ChatResponse, ProviderError> {
        let Some(end) = self.end else {
            return Err(ProviderError::Network("the stream ended before the answer was complete".into()));
        };
        let mut items = self.items;
        items.sort_by_key(|i| i.0);
        let mut items: Vec<Value> = items.into_iter().map(|i| i.1).collect();
        if items.is_empty() {
            items = end["output"].as_array().cloned().unwrap_or_default();
        }
        let (mut text, mut tool_calls, mut parts, mut refused) = (String::new(), vec![], vec![], false);
        for item in items {
            match item["type"].as_str().unwrap_or("") {
                "message" => {
                    let (t, r) = text_of(&item);
                    refused |= r;
                    parts.push(json!({"text": t.len(), "phase": item["phase"]}));
                    text.push_str(&t);
                }
                "function_call" => {
                    let s = |k: &str| item[k].as_str().unwrap_or("").to_string();
                    parts.push(json!({"call": s("call_id")}));
                    tool_calls.push(ToolCall::parse(s("call_id"), s("name"), &s("arguments")));
                }
                "reasoning" => parts.push(json!({"keep": item})),
                _ => {}
            }
        }
        let stop = match end["incomplete_details"]["reason"].as_str() {
            Some("max_output_tokens") => StopReason::Length,
            Some("content_filter") => StopReason::Refusal,
            Some(_) => StopReason::Other,
            None if !tool_calls.is_empty() => StopReason::ToolUse,
            None if refused => StopReason::Refusal,
            None => StopReason::End,
        };
        // Calls of an answer that was cut short may be incomplete.
        let dropped = match left_out(stop, &mut tool_calls) {
            // An item that was cut off may never be reported as done.
            _ if stop != StopReason::ToolUse && !self.started.is_empty() => self.started,
            names => names,
        };
        Ok(ChatResponse {
            text,
            tool_calls,
            dropped,
            meta: replay::from_provider(replay::record(FORMAT, model, None, parts), name),
            usage: self.usage,
            stop,
            model: format!("{name}/{model}"),
        })
    }
}

/// Text of a message item, and whether it is a refusal.
fn text_of(item: &Value) -> (String, bool) {
    let parts = item["content"].as_array().into_iter().flatten();
    let refused = parts.clone().any(|c| c["type"] == "refusal");
    (parts.filter_map(|c| c["text"].as_str().or(c["refusal"].as_str())).collect(), refused)
}

#[async_trait]
impl Provider for Responses {
    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }

    async fn chat(
        &self,
        req: &ChatRequest,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError> {
        let limit = Duration::from_secs(self.0.cfg.request_timeout_secs);
        let until = tokio::time::Instant::now() + limit;
        let mut effort = crate::effort::Effort::new(&self.0.cfg, req);
        let send = || self.0.request(reqwest::Method::POST, "/responses", &req.owner);
        let resp = effort.open(send, self.body(req), until, cancel, sink).await?;
        let mut acc = Acc { usd: self.0.cfg.costs_in_usd(), ..Default::default() };
        let bad = |e: serde_json::Error| ProviderError::Malformed(e.to_string());
        let read = if self.0.cfg.supports_streaming {
            sse::read(resp, Duration::from_secs(self.0.cfg.idle_timeout_secs), limit, cancel, |data| {
                if data.trim() == "[DONE]" {
                    return Ok(sse::Step::Done);
                }
                let v = billed::json(data).map_err(bad)?;
                acc.apply(&v, sink)?;
                Ok(if acc.end.is_some() { sse::Step::Done } else { sse::step(&v) })
            })
            .await
        } else {
            let body = sse::whole(resp, until, cancel).await;
            body.and_then(|b| acc.whole(billed::json(&b).map_err(bad)?, sink))
        };
        let usage = acc.usage;
        let r = read.and_then(|()| {
            acc.signals(public_summaries(&self.0.cfg), sink);
            acc.finish(&self.0.name, &req.model)
        });
        if r.is_err() && usage.cost_picousd.is_some() {
            sink(StreamEvent::Billed { model: format!("{}/{}", self.0.name, req.model), usage });
        }
        r
    }

    async fn models(&self) -> Result<Vec<String>, ProviderError> {
        self.0.models().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn only_the_opted_in_public_summary_is_displayed() {
        let output = json!({"type":"reasoning","summary":[{"type":"summary_text","text":"public"},
            {"type":"reasoning_text","text":"private"}],"encrypted_content":"sealed"});
        let mut cfg = healix_core::config::ProviderConfig {
            kind: healix_core::config::ProviderKind::Openai,
            ..Default::default()
        };
        assert!(!public_summaries(&cfg));
        cfg.extra_body.insert("reasoning".into(), json!({"summary":"auto"}));
        assert!(public_summaries(&cfg));
        cfg.base_url = "https://example.test".into();
        assert!(!public_summaries(&cfg));
        for enabled in [false, true] {
            let mut acc = Acc::default();
            acc.whole(json!({"status":"completed", "output":[output]}), &|_| {}).unwrap();
            let got = Mutex::new(vec![]);
            acc.signals(enabled, &|e| got.lock().unwrap().push(e));
            let signals = got.into_inner().unwrap();
            assert!(matches!(signals[0], StreamEvent::Thinking { seen: false }));
            assert_eq!(signals.len(), if enabled { 2 } else { 1 });
            if enabled {
                assert!(matches!(&signals[1],StreamEvent::PublicSummary(t) if t=="public"));
            }
        }
    }
}
