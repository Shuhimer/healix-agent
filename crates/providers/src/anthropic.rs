//! Messages API adapter.
use crate::replay::{self, Part};
use crate::{sse, types::*};
use async_trait::async_trait;
use healix_core::config::ProviderConfig;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const API_VERSION: &str = "2023-06-01";
const FORMAT: &str = "anthropic";

pub struct Anthropic {
    http: reqwest::Client,
    base: String,
    cfg: ProviderConfig,
    key: Option<String>,
    name: String,
}

impl Anthropic {
    pub fn new(name: &str, cfg: &ProviderConfig, key: Option<String>) -> Result<Self, ProviderError> {
        let base = cfg.address().trim_end_matches('/');
        Ok(Self {
            // No limit here: it would also end an answer that is still coming.
            http: crate::http_client().build().map_err(ProviderError::from_reqwest)?,
            base: base.strip_suffix("/v1").unwrap_or(base).to_string(),
            cfg: cfg.clone(),
            key,
            name: name.into(),
        })
    }

    fn request(&self, method: reqwest::Method, path: &str, owner: &str) -> reqwest::RequestBuilder {
        let mut r = self.http.request(method, format!("{}{path}", self.base)).header("anthropic-version", API_VERSION);
        if let Some(k) = &self.key {
            r = r.header("x-api-key", k);
        }
        for (k, v) in &self.cfg.headers {
            r = r.header(k, v.replace(SESSION, owner));
        }
        r
    }

    /// Signed thinking is valid only behind exactly what the model saw before
    /// it: instructions, tools and messages. Compaction and newly loaded tools
    /// change that. Returns from which message on it may still be returned;
    /// the service allows leaving out the oldest, but none in between.
    fn valid_from(&self, req: &ChatRequest, prefixes: &[String]) -> usize {
        let stale = req.messages.iter().zip(prefixes).rposition(|(m, p)| match m {
            Message::Assistant { meta, .. } if !meta.is_null() => {
                !replay::same(meta, FORMAT, &req.model, &self.name) || meta["prefix"] != p.as_str()
            }
            _ => false,
        });
        stale.map_or(0, |i| i + 1)
    }

    /// Thinking is returned from message `thinking_from` on.
    fn body(&self, req: &ChatRequest, thinking_from: usize) -> Value {
        let mut messages: Vec<Value> = vec![];
        // Consecutive tool results and user text form one user message.
        let mut push = |role: &str, blocks: Vec<Value>| {
            if let Some(last) = messages.last_mut().filter(|m| m["role"] == role)
                && let Some(c) = last["content"].as_array_mut()
            {
                c.extend(blocks);
            } else {
                messages.push(json!({"role": role, "content": blocks}));
            }
        };
        for (i, m) in req.messages.iter().enumerate() {
            match m {
                Message::User { text, images } => {
                    let (shown, text) = req.user(text, images);
                    let image = |(mime, data): (&str, &str)| json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}});
                    let mut blocks: Vec<Value> = shown.into_iter().map(image).collect();
                    blocks.push(json!({"type": "text", "text": text}));
                    push("user", blocks);
                }
                Message::Tool { call_id, content, is_error, .. } => {
                    let content = if content.is_empty() { "(no output)" } else { content };
                    push(
                        "user",
                        vec![
                            json!({"type": "tool_result", "tool_use_id": call_id, "content": content, "is_error": is_error}),
                        ],
                    );
                }
                Message::Assistant { text, tool_calls, meta } => {
                    let parts = replay::parts(text, tool_calls, meta, i >= thinking_from);
                    let blocks: Vec<Value> = parts
                        .into_iter()
                        .map(|p| match p {
                            Part::Keep(b) => b.clone(),
                            Part::Text(t, _) => json!({"type": "text", "text": t}),
                            Part::Call(c) => {
                                let input = if c.arguments.is_object() { c.arguments.clone() } else { json!({}) };
                                json!({"type": "tool_use", "id": c.id, "name": c.name, "input": input})
                            }
                        })
                        .collect();
                    if !blocks.is_empty() {
                        push("assistant", blocks);
                    }
                }
            }
        }
        // The service reuses what stands before a mark. One covers tools and
        // instructions, another the conversation so far. The end of the request
        // before is marked too, since the service looks back from a mark over a
        // few blocks only, and an answer with many calls has more.
        if req.ongoing {
            let answer = messages.iter().rposition(|m| m["role"] == "assistant");
            let ends = [answer.and_then(|i| i.checked_sub(1)), messages.len().checked_sub(1)];
            for i in ends.into_iter().flatten() {
                if let Some(last) = messages[i]["content"].as_array_mut().and_then(|c| c.last_mut())
                    && last["text"] != ""
                {
                    last["cache_control"] = json!({"type": "ephemeral"});
                }
            }
        }
        let mut b = json!({
            "model": req.model,
            "max_tokens": req.max_output_tokens.unwrap_or(self.cfg.max_output_tokens),
            "messages": messages,
        });
        if !req.system.is_empty() {
            b["system"] = json!([{"type": "text", "text": req.system, "cache_control": {"type": "ephemeral"}}]);
        }
        if let Some(t) = req.temperature.or(self.cfg.temperature) {
            b["temperature"] = json!(t);
        }
        if self.cfg.supports_tools && !req.tools.is_empty() {
            b["tools"] = req
                .tools
                .iter()
                .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.schema}))
                .collect();
        }
        if let Some(schema) = &req.json_schema {
            push_schema(&mut b, schema);
        }
        if self.cfg.supports_streaming {
            b["stream"] = json!(true);
        }
        for (k, v) in &self.cfg.extra_body {
            b[k] = v.clone();
        }
        b
    }
}

/// Request structured output through the prompt, which every compatible
/// endpoint understands.
fn push_schema(b: &mut Value, schema: &Value) {
    let text = format!("Answer with one JSON object matching this JSON Schema and nothing else:\n{schema}");
    if let Some(m) = b["messages"].as_array_mut() {
        match m.last_mut().filter(|m| m["role"] == "user").and_then(|m| m["content"].as_array_mut()) {
            Some(c) => c.push(json!({"type": "text", "text": text})),
            None => m.push(json!({"role": "user", "content": [{"type": "text", "text": text}]})),
        }
    }
}

#[derive(Default)]
struct Acc {
    /// Content blocks by stream index; `partial` collects tool input text.
    blocks: Vec<(Value, String)>,
    usage: Usage,
    input_known: bool,
    output_known: bool,
    stop: Option<String>,
    done: bool,
}

impl Acc {
    fn usage(&mut self, u: &Value) {
        let n = |k: &str| u[k].as_u64();
        if let Some(i) = n("input_tokens") {
            self.usage.cached = n("cache_read_input_tokens").unwrap_or(0);
            self.input_known = true;
            self.usage.cache_write = n("cache_creation_input_tokens").unwrap_or(0);
            self.usage.input = i.saturating_add(self.usage.cached).saturating_add(self.usage.cache_write);
        }
        if let Some(o) = n("output_tokens") {
            self.usage.output = o;
            self.output_known = true;
        }
        self.usage.incomplete = !self.input_known || !self.output_known;
    }

    fn apply(&mut self, v: &Value, sink: Sink<'_>) -> Result<(), ProviderError> {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => self.usage(&v["message"]["usage"]),
            "content_block_start" => {
                let b = v["content_block"].clone();
                if b["type"] == "tool_use" {
                    sink(StreamEvent::ToolCall(b["name"].as_str().unwrap_or("").into()));
                }
                if matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")) {
                    sink(StreamEvent::Thinking { seen: true });
                }
                self.blocks.push((b, String::new()));
            }
            "content_block_delta" => {
                let i = v["index"].as_u64().unwrap_or(0) as usize;
                let d = &v["delta"];
                let Some((block, partial)) = self.blocks.get_mut(i) else { return Ok(()) };
                let mut append = |key: &str| {
                    if let Some(s) = d[key].as_str() {
                        let old = block[key].as_str().unwrap_or("");
                        block[key] = json!(format!("{old}{s}"));
                    }
                };
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        append("text");
                        sink(StreamEvent::Text(d["text"].as_str().unwrap_or("").into()));
                    }
                    "input_json_delta" => partial.push_str(d["partial_json"].as_str().unwrap_or("")),
                    "thinking_delta" => append("thinking"),
                    "signature_delta" => append("signature"),
                    _ => {}
                }
            }
            "message_delta" => {
                self.usage(&v["usage"]);
                if let Some(s) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(s.into());
                }
            }
            "message_stop" => self.done = self.stop.is_some(),
            "error" => {
                let msg = v["error"]["message"].as_str().unwrap_or("stream error").to_string();
                return Err(ProviderError::Unavailable(healix_core::redact::redact(&msg).into()));
            }
            // A complete, non-streamed message.
            "message" => {
                self.usage(&v["usage"]);
                self.stop = v["stop_reason"].as_str().map(String::from);
                self.done = true;
                for b in v["content"].as_array().into_iter().flatten() {
                    if matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")) {
                        sink(StreamEvent::Thinking { seen: false });
                    } else if b["type"] == "text"
                        && let Some(t) = b["text"].as_str()
                    {
                        sink(StreamEvent::Text(t.into()));
                    }
                    self.blocks.push((b.clone(), String::new()));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(self, name: &str, model: &str, prefix: &str) -> Result<ChatResponse, ProviderError> {
        if !self.done {
            return Err(ProviderError::Network("the stream ended before the answer was complete".into()));
        }
        let (mut text, mut tool_calls, mut parts) = (String::new(), vec![], vec![]);
        for (b, partial) in self.blocks {
            match b["type"].as_str().unwrap_or("") {
                "text" => {
                    let t = b["text"].as_str().unwrap_or("");
                    parts.push(json!({"text": t.len()}));
                    text.push_str(t);
                }
                "tool_use" => {
                    let raw = if partial.is_empty() { b["input"].to_string() } else { partial };
                    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
                    parts.push(json!({"call": s("id")}));
                    tool_calls.push(ToolCall::parse(s("id"), s("name"), &raw));
                }
                "thinking" | "redacted_thinking" => parts.push(json!({"keep": b})),
                _ => {}
            }
        }
        let stop = match self.stop.as_deref() {
            Some("tool_use") => StopReason::ToolUse,
            Some("end_turn" | "stop_sequence") => StopReason::End,
            Some("max_tokens") => StopReason::Length,
            Some("model_context_window_exceeded") => {
                return Err(ProviderError::ContextTooLong("context window exceeded".into()));
            }
            Some("refusal") => StopReason::Refusal,
            _ => StopReason::Other,
        };
        // Calls of an answer that ended for another reason may be incomplete.
        let dropped = left_out(stop, &mut tool_calls);
        let meta = replay::from_provider(replay::record(FORMAT, model, Some(prefix), parts), name);
        Ok(ChatResponse { text, tool_calls, dropped, meta, usage: self.usage, stop, model: format!("{name}/{model}") })
    }
}

#[async_trait]
impl Provider for Anthropic {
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
        let prefixes = replay::prefixes(req);
        let mut from = self.valid_from(req, &prefixes);
        let limit = Duration::from_secs(self.cfg.request_timeout_secs);
        let until = tokio::time::Instant::now() + limit;
        let mut effort = crate::effort::Effort::new(&self.cfg, req);
        let send = || self.request(reqwest::Method::POST, "/v1/messages", &req.owner);
        let resp = loop {
            match effort.open(send, self.body(req, from), until, cancel, sink).await {
                Ok(resp) => break resp,
                // For example written with a key of another account.
                Err(ProviderError::Invalid(m))
                    if from < req.messages.len() && m.contains("signature") && m.contains("thinking") =>
                {
                    tracing::warn!("earlier thinking was not accepted and is left out");
                    from = req.messages.len();
                }
                Err(e) => return Err(e),
            }
        };
        let mut acc = Acc::default();
        let bad = |e: serde_json::Error| ProviderError::Malformed(e.to_string());
        if self.cfg.supports_streaming {
            sse::read(resp, Duration::from_secs(self.cfg.idle_timeout_secs), limit, cancel, |data| {
                let v = serde_json::from_str(data).map_err(bad)?;
                acc.apply(&v, sink)?;
                Ok(if v["type"] == "message_stop" { sse::Step::Done } else { sse::step(&v) })
            })
            .await?;
        } else {
            let body = sse::whole(resp, until, cancel).await?;
            acc.apply(&serde_json::from_str(&body).map_err(bad)?, sink)?;
        }
        acc.finish(&self.name, &req.model, &prefixes[req.messages.len()])
    }

    async fn models(&self) -> Result<Vec<String>, ProviderError> {
        let until = tokio::time::Instant::now() + Duration::from_secs(self.cfg.request_timeout_secs);
        let v = sse::json(self.request(reqwest::Method::GET, "/v1/models?limit=1000", ""), until).await?;
        Ok(v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect())
    }
}
