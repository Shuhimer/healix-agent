//! Chat Completions adapter for servers that are compatible with OpenAI's API.
use crate::{billed, sse, types::*};
use async_trait::async_trait;
use healix_core::config::ProviderConfig;
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub struct OpenAi {
    http: reqwest::Client,
    base: String,
    pub(crate) cfg: ProviderConfig,
    key: Option<String>,
    pub(crate) name: String,
}

impl OpenAi {
    pub fn new(name: &str, cfg: &ProviderConfig, key: Option<String>) -> Result<Self, ProviderError> {
        Ok(Self {
            // No limit here: it would also end an answer that is still coming.
            http: crate::http_client().build().map_err(ProviderError::from_reqwest)?,
            base: cfg.address().trim_end_matches('/').to_string(),
            cfg: cfg.clone(),
            key,
            name: name.into(),
        })
    }

    pub(crate) fn request(&self, method: reqwest::Method, path: &str, owner: &str) -> reqwest::RequestBuilder {
        let mut r = self.http.request(method, format!("{}{path}", self.base));
        if let Some(k) = &self.key {
            r = r.bearer_auth(k);
        }
        for (k, v) in &self.cfg.headers {
            r = r.header(k, v.replace(SESSION, owner));
        }
        r
    }

    fn body(&self, req: &ChatRequest) -> Value {
        let mut messages = vec![];
        if !req.system.is_empty() {
            messages.push(json!({"role": "system", "content": req.system}));
        }
        for m in &req.messages {
            messages.push(match m {
                Message::User { text, images } => {
                    let (shown, text) = req.user(text, images);
                    if shown.is_empty() {
                        // Some servers know no other form than this.
                        json!({"role": "user", "content": text})
                    } else {
                        let image = |(mime, data): (&str, &str)| {
                            json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{data}")}})
                        };
                        let mut parts: Vec<Value> = shown.into_iter().map(image).collect();
                        parts.push(json!({"type": "text", "text": text}));
                        json!({"role": "user", "content": parts})
                    }
                }
                Message::Assistant { text, tool_calls, meta } => {
                    let mut o = json!({"role": "assistant", "content": text});
                    if !tool_calls.is_empty() {
                        o["tool_calls"] = tool_calls
                            .iter()
                            .map(|c| {
                                json!({"id": c.id, "type": "function",
                                    "function": {"name": c.name, "arguments": c.arguments_json()}})
                            })
                            .collect();
                        // Some reasoning models reject a tool-call turn that
                        // is replayed without its reasoning.
                        if let Some(r) = meta.get("reasoning_content") {
                            o["reasoning_content"] = r.clone();
                        }
                    }
                    o
                }
                Message::Tool { call_id, content, .. } => {
                    json!({"role": "tool", "tool_call_id": call_id, "content": content})
                }
            });
        }
        let mut b = json!({"model": req.model, "messages": messages});
        b[&self.cfg.max_tokens_field] = json!(req.max_output_tokens.unwrap_or(self.cfg.max_output_tokens));
        if let Some(t) = req.temperature.or(self.cfg.temperature) {
            b["temperature"] = json!(t);
        }
        if self.cfg.supports_tools && !req.tools.is_empty() {
            b["tools"] = req
                .tools
                .iter()
                .map(|t| {
                    json!({"type": "function",
                    "function": {"name": t.name, "description": t.description, "parameters": t.schema}})
                })
                .collect();
        }
        if let Some(schema) = &req.json_schema {
            // JSON mode is the common denominator; the schema goes in the prompt.
            b["response_format"] = json!({"type": "json_object"});
            if let Some(m) = b["messages"].as_array_mut() {
                m.push(json!({"role": "user", "content":
                    format!("Answer with one JSON object matching this JSON Schema and nothing else:\n{schema}")}));
            }
        }
        if self.cfg.supports_streaming {
            b["stream"] = json!(true);
            b["stream_options"] = json!({"include_usage": true});
        }
        for (k, v) in &self.cfg.extra_body {
            b[k] = v.clone();
        }
        b
    }
}

// Only OpenRouter Chat documents this wire type. Text, signatures and
// encrypted details are never inputs, even on an enabled connection.
#[derive(Default)]
struct Public {
    text: String,
    index: Option<u64>,
    invalid: bool,
}

impl Public {
    fn enabled(cfg: &ProviderConfig) -> bool {
        cfg.openrouter_summaries && cfg.address().trim_end_matches('/') == "https://openrouter.ai/api/v1"
    }
    fn accept(&mut self, detail: &Value) {
        if self.invalid || detail["type"] != "reasoning.summary" {
            return;
        }
        let Some(part) = detail["summary"].as_str() else {
            self.invalid = true;
            return;
        };
        if !detail["index"].is_null() && !detail["index"].is_u64() {
            self.invalid = true;
            return;
        }
        let index = detail["index"].as_u64().unwrap_or_default();
        if self.index.is_some_and(|seen| index < seen) || self.text.len() + part.len() > 16 * 1024 {
            self.invalid = true;
            return;
        }
        self.index = Some(index);
        self.text.push_str(part);
    }
    fn publish(self, finish: Option<&str>, sink: Sink<'_>) {
        if !self.invalid && matches!(finish, Some("stop" | "tool_calls")) && !self.text.trim().is_empty() {
            // Redact after assembling every fragment, including across indexes.
            let text = healix_core::text::strip_ansi(&self.text);
            sink(StreamEvent::PublicSummary(healix_core::redact::redact(&text)));
        }
    }
}

/// Accumulates a response from streamed deltas or one complete message.
#[derive(Default)]
struct Acc {
    text: String,
    reasoning: String,
    /// Thinking was announced.
    thinks: bool,
    public: Option<Public>,
    calls: Vec<(String, String, String)>,
    /// Stream index of each entry in `calls`.
    index: Vec<u64>,
    usage: Usage,
    /// Whether a cost in the usage means US dollars.
    usd: bool,
    finish: Option<String>,
}

impl Acc {
    fn apply(&mut self, v: &Value, sink: Sink<'_>) -> Result<(), ProviderError> {
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            self.usage = Usage {
                input: n("prompt_tokens"),
                cache_write: u["prompt_tokens_details"]["cache_write_tokens"].as_u64().unwrap_or(0),
                incomplete: !u["prompt_tokens"].is_u64() || !u["completion_tokens"].is_u64(),
                output: n("completion_tokens"),
                cached: u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(n("prompt_cache_hit_tokens")),
                cost_picousd: billed::take(u, self.usd, self.usage.cost_picousd),
            };
            let hidden = u["completion_tokens_details"]["reasoning_tokens"].as_u64().is_some_and(|n| n > 0);
            if hidden && !std::mem::replace(&mut self.thinks, true) {
                sink(StreamEvent::Thinking { seen: false });
            }
        }
        // After the usage, which may say what the failure cost.
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            let msg = e["message"].as_str().map_or_else(|| e.to_string(), String::from);
            let msg = healix_core::redact::redact(&msg);
            return Err(ProviderError::Unavailable(crate::reason::told(&msg, e).into()));
        }
        let Some(choice) = v["choices"].get(0) else { return Ok(()) };
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(f.into());
        }
        let d = choice.get("delta").or(choice.get("message")).unwrap_or(&Value::Null);
        // Services name it differently.
        let thought = |k: &str| d[k].as_str().is_some_and(|t| !t.is_empty());
        let mut detail_seen = false;
        for detail in d["reasoning_details"].as_array().into_iter().flatten() {
            detail_seen |=
                matches!(detail["type"].as_str(), Some("reasoning.summary" | "reasoning.text" | "reasoning.encrypted"));
            if let Some(public) = self.public.as_mut() {
                public.accept(detail);
            }
        }
        if (detail_seen || ["reasoning_content", "reasoning"].iter().any(|k| thought(k)))
            && !std::mem::replace(&mut self.thinks, true)
        {
            sink(StreamEvent::Thinking { seen: choice.get("delta").is_some() });
        }
        if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            sink(StreamEvent::Text(t.into()));
        }
        if let Some(r) = d["reasoning_content"].as_str() {
            self.reasoning.push_str(r);
        }
        for (pos, c) in d["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let id = c["id"].as_str().filter(|s| !s.is_empty());
            // Some servers omit the index. A new id then means a new call.
            let idx = c["index"].as_u64().unwrap_or_else(|| match id {
                Some(id) => match self.calls.iter().position(|x| x.0 == id) {
                    Some(p) => self.index[p],
                    None => self.index.iter().max().map_or(0, |m| m + 1),
                },
                None => self.index.last().copied().unwrap_or(pos as u64),
            });
            let at = self.index.iter().position(|i| *i == idx).unwrap_or_else(|| {
                self.index.push(idx);
                self.calls.push(Default::default());
                self.calls.len() - 1
            });
            let slot = &mut self.calls[at];
            if let Some(id) = id {
                slot.0 = id.into();
            }
            let f = &c["function"];
            if let Some(n) = f["name"].as_str().filter(|n| !n.is_empty())
                && slot.1.is_empty()
            {
                slot.1 = n.into();
                sink(StreamEvent::ToolCall(n.into()));
            }
            match &f["arguments"] {
                Value::String(s) => slot.2.push_str(s),
                o @ Value::Object(_) => slot.2 = o.to_string(),
                _ => {}
            }
        }
        Ok(())
    }

    fn finish(self, model: String) -> Result<ChatResponse, ProviderError> {
        if self.finish.is_none() && self.text.is_empty() && self.calls.is_empty() {
            return Err(ProviderError::Malformed("the response ended without any content".into()));
        }
        let mut tool_calls: Vec<ToolCall> = self
            .calls
            .into_iter()
            .filter(|c| !c.1.is_empty())
            .map(|(id, name, args)| {
                let id = if id.is_empty() { healix_core::new_id("call") } else { id };
                ToolCall::parse(id, name, &args)
            })
            .collect();
        let stop = match self.finish.as_deref() {
            // Some compatible servers end tool calls with "stop".
            Some("tool_calls" | "stop") if !tool_calls.is_empty() => StopReason::ToolUse,
            Some("stop") => StopReason::End,
            Some("length") => StopReason::Length,
            Some("content_filter") => StopReason::Refusal,
            // The connection closed early: treat a partial answer as failure.
            None => return Err(ProviderError::Network("the stream ended before the answer was complete".into())),
            _ => StopReason::Other,
        };
        let dropped = left_out(stop, &mut tool_calls);
        let mut meta = Map::new();
        if !self.reasoning.is_empty() && !tool_calls.is_empty() {
            meta.insert("reasoning_content".into(), json!(healix_core::redact::redact(&self.reasoning)));
        }
        let meta = if meta.is_empty() { Value::Null } else { Value::Object(meta) };
        Ok(ChatResponse { text: self.text, tool_calls, dropped, meta, usage: self.usage, stop, model })
    }
}

#[async_trait]
impl Provider for OpenAi {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: self.cfg.supports_streaming,
            tools: self.cfg.supports_tools,
            structured_output: true,
            images: self.cfg.images(),
            context_window: self.cfg.context_window,
            max_output_tokens: self.cfg.max_output_tokens,
        }
    }

    async fn chat(
        &self,
        req: &ChatRequest,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError> {
        let limit = Duration::from_secs(self.cfg.request_timeout_secs);
        let until = tokio::time::Instant::now() + limit;
        let mut effort = crate::effort::Effort::new(&self.cfg, req);
        let send = || self.request(reqwest::Method::POST, "/chat/completions", &req.owner);
        let resp = effort.open(send, self.body(req), until, cancel, sink).await?;
        let mut acc = Acc {
            usd: self.cfg.costs_in_usd(),
            public: Public::enabled(&self.cfg).then(Public::default),
            ..Default::default()
        };
        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let bad = |e: serde_json::Error| ProviderError::Malformed(e.to_string());
        let read = if is_sse {
            sse::read(resp, Duration::from_secs(self.cfg.idle_timeout_secs), limit, cancel, |data| {
                if data.trim() == "[DONE]" {
                    return Ok(sse::Step::Done);
                }
                let v = billed::json(data).map_err(bad)?;
                acc.apply(&v, sink)?;
                Ok(sse::step(&v))
            })
            .await
        } else {
            let body = sse::whole(resp, until, cancel).await;
            body.and_then(|b| acc.apply(&billed::json(&b).map_err(bad)?, sink))
        };
        let (model, usage) = (format!("{}/{}", self.name, req.model), acc.usage);
        let public = acc.public.take().zip(acc.finish.clone());
        let r = read.and_then(|()| acc.finish(model.clone()));
        if r.is_ok()
            && !cancel.is_cancelled()
            && let Some((summary, finish)) = public
        {
            summary.publish(Some(&finish), sink);
        }
        if r.is_err() && usage.cost_picousd.is_some() {
            sink(StreamEvent::Billed { model, usage });
        }
        r
    }

    async fn models(&self) -> Result<Vec<String>, ProviderError> {
        let until = tokio::time::Instant::now() + Duration::from_secs(self.cfg.request_timeout_secs);
        let v = sse::json(self.request(reqwest::Method::GET, "/models", ""), until).await?;
        Ok(v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect())
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    #[test]
    fn only_opted_in_openrouter_summaries_after_success() {
        let mut cfg = ProviderConfig { base_url: "https://openrouter.ai/api/v1/".into(), ..Default::default() };
        assert!(!Public::enabled(&cfg));
        cfg.openrouter_summaries = true;
        assert!(Public::enabled(&cfg));
        cfg.base_url = "https://openrouter.ai.example/api/v1".into();
        assert!(!Public::enabled(&cfg));
        for (indices, finish, want) in [
            ([0, 0], Some("stop"), true),
            ([1, 0], Some("stop"), false),
            ([0, 1], None, false),
            ([0, 0], Some("length"), false),
        ] {
            let got = std::sync::Mutex::new(vec![]);
            let mut public = Public::default();
            public.accept(&json!({"type":"reasoning.text","summary":"private","signature":"signed"}));
            public.accept(&json!({"type":"reasoning.encrypted","data":"opaque"}));
            for (index, summary) in indices.into_iter().zip(["safe sk-", "fakecredential1234567890123456"]) {
                public.accept(&json!({"type":"reasoning.summary","summary":summary,"index":index,"text":"private"}));
            }
            public.publish(finish, &|e| got.lock().unwrap().push(e));
            let got = got.into_inner().unwrap();
            if want {
                assert!(
                    matches!(got.as_slice(), [StreamEvent::PublicSummary(s)] if s.starts_with("safe ") && !s.contains("fakecredential") && !s.contains("private") && !s.contains("opaque") && !s.contains("signed"))
                );
            } else {
                assert!(got.is_empty());
            }
        }
    }

    #[test]
    fn typed_details_signal_thinking_without_emitting_private_content() {
        let mut acc = Acc::default();
        let events = std::sync::Mutex::new(vec![]);
        let sink = |e| events.lock().unwrap().push(e);
        let response = json!({"choices":[{"delta":{"reasoning_details":[
            {"type":"reasoning.summary","summary":"public"},
            {"type":"reasoning.text","text":"private"},
            {"type":"reasoning.encrypted","data":"opaque"}
        ]}}]});
        acc.apply(&response, &sink).unwrap();
        assert!(matches!(events.lock().unwrap().as_slice(), [StreamEvent::Thinking { seen: true }]));
    }
    #[test]
    fn summary_and_raw_details_do_not_enter_agent_replay() {
        let mut acc = Acc { public: Some(Public::default()), ..Default::default() };
        acc.apply(
            &json!({"choices":[{"finish_reason":"tool_calls","message":{"content":"answer",
            "tool_calls":[{"id":"a","function":{"name":"x","arguments":"{}"}}],
            "reasoning_details":[{"type":"reasoning.text","text":"hidden","signature":"private"},
            {"type":"reasoning.summary","summary":"public"}]}}]}),
            &|_| {},
        )
        .unwrap();
        let got = std::sync::Mutex::new(vec![]);
        acc.public.take().unwrap().publish(acc.finish.as_deref(), &|e| got.lock().unwrap().push(e));
        assert!(matches!(got.lock().unwrap().as_slice(),[StreamEvent::PublicSummary(s)] if s=="public"));
        let answer = acc.finish("m".into()).unwrap();
        assert_eq!(answer.text, "answer");
        assert!(answer.meta.is_null());
        assert_eq!(answer.tool_calls.len(), 1);
    }
}
