//! Deterministic scripted provider for offline tests and demonstrations.
//!
//! The answer depends only on the request, so a resumed conversation continues
//! exactly where it stopped. A script is a JSON array of rules:
//!
//! ```json
//! [{"when": "disk", "step": 0, "tool_calls": [{"name": "exec", "arguments": {"program": "df"}}]},
//!  {"when": "disk", "step": 1, "text": "Result: {{last}}"}]
//! ```
//!
//! `when` lists substrings of the latest user text separated by `|`, `system` those of the
//! system prompt, and `step` the number of assistant messages since that user
//! text. In arguments, `{{id 2}}` is the `id` in the JSON of the second result
//! that has one. `{{images}}` is the number of pictures that were sent. `error` simulates a failure, `delay_ms` a slow model,
//! `cut` the output limit and `refuse` a refusal. `linger_ms` passes between the
//! text and the end of the answer, `late` lets the error come only then, and
//! `usage` and `retry_after_secs` replace what is made up otherwise.
//! With `until` the model answers when a file of that name is beside the script, so that a
//! test decides how long it takes.
use crate::types::*;
use async_trait::async_trait;
use healix_core::config::ProviderConfig;
use serde::Deserialize;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    #[serde(default)]
    when: String,
    #[serde(default)]
    system: String,
    step: Option<usize>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    tool_calls: Vec<Call>,
    /// `timeout`, `unavailable`, `rate_limit`, `malformed`, `auth` or `context`.
    error: Option<String>,
    /// Fail only this many times, then behave normally.
    error_times: Option<u32>,
    #[serde(default)]
    delay_ms: u64,
    thinking_seen: Option<bool>,
    /// The answer ends at the output limit.
    #[serde(default)]
    cut: bool,
    #[serde(default)]
    refuse: bool,
    until: Option<String>,
    #[serde(default)]
    linger_ms: u64,
    /// A second fragment the provider has not sent yet during the pause.
    #[serde(default)]
    after_linger: String,
    #[serde(default)]
    late: bool,
    usage: Option<Usage>,
    retry_after_secs: Option<u64>,
    #[serde(skip)]
    failures: AtomicU32,
}

impl Rule {
    fn fail(&self, model: &str, sink: Sink<'_>) -> Result<(), ProviderError> {
        let Some(e) = &self.error else { return Ok(()) };
        if self.failures.fetch_add(1, Ordering::Relaxed) >= self.error_times.unwrap_or(u32::MAX) {
            return Ok(());
        }
        if let Some(usage) = self.usage.filter(|u| u.cost_picousd.is_some()) {
            sink(StreamEvent::Billed { model: format!("mock/{model}"), usage });
        }
        let m = "simulated".to_string();
        let asked = self.retry_after_secs.map(Duration::from_secs);
        Err(match e.as_str() {
            "timeout" => ProviderError::Timeout(m),
            "rate_limit" => {
                ProviderError::RateLimited { message: m, retry_after: asked.or(Some(Duration::from_millis(10))) }
            }
            "malformed" => ProviderError::Malformed(m),
            "auth" => ProviderError::Auth(m),
            "context" => ProviderError::ContextTooLong(m),
            _ => ProviderError::Unavailable(Outage { message: m, retry_after: asked }),
        })
    }
}

#[derive(Debug, Deserialize)]
struct Call {
    name: String,
    arguments: serde_json::Value,
}

pub struct Mock {
    rules: Vec<Rule>,
    cfg: ProviderConfig,
}

impl Mock {
    pub fn new(cfg: &ProviderConfig) -> Result<Self, ProviderError> {
        let rules = match &cfg.script {
            None => vec![],
            Some(p) => {
                let s = std::fs::read_to_string(p)
                    .map_err(|e| ProviderError::NotConfigured(format!("mock script {}: {e}", p.display())))?;
                serde_json::from_str(&s).map_err(|e| ProviderError::NotConfigured(format!("mock script: {e}")))?
            }
        };
        Ok(Self { rules, cfg: cfg.clone() })
    }
}

fn matches(pattern: &str, text: &str) -> bool {
    // A tiny matcher keeps the regex crate out of this crate: alternatives
    // separated by `|`, each a plain substring.
    pattern.is_empty() || pattern.split('|').any(|p| text.contains(p))
}

#[async_trait]
impl Provider for Mock {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: true,
            tools: true,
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
        let user_at = req.messages.iter().rposition(Message::is_request).unwrap_or(0);
        let user = req.messages.get(user_at).map_or("", |m| m.text());
        let step = req.messages.iter().skip(user_at + 1).filter(|m| matches!(m, Message::Assistant { .. })).count();
        let last = req.messages.last().map_or("", |m| m.text());
        let rule = self
            .rules
            .iter()
            .find(|r| matches(&r.when, user) && matches(&r.system, &req.system) && r.step.is_none_or(|s| s == step));
        if let Some(r) = rule {
            if let Some(seen) = r.thinking_seen {
                sink(StreamEvent::Thinking { seen });
            }
            let gate = r.until.as_ref().zip(self.cfg.script.as_ref()).map(|(name, s)| s.with_file_name(name));
            let answer = async {
                tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
                while gate.as_ref().is_some_and(|g| !g.exists()) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::select! {
                () = answer => {}
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            }
            if !r.late {
                r.fail(&req.model, sink)?;
            }
        }
        let mut text = match rule {
            Some(r) => {
                let shown = req.messages.iter().map(|m| match m {
                    Message::User { images, .. } => images.iter().filter(|i| req.shows(i)).count(),
                    _ => 0,
                });
                let shown = shown.sum::<usize>().to_string();
                r.text.replace("{{images}}", &shown).replace("{{last}}", last).replace("{{user}}", user)
            }
            None => format!("mock: {last}"),
        };
        for word in text.split_inclusive(' ') {
            sink(StreamEvent::Text(word.into()));
        }
        if let Some(r) = rule {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(r.linger_ms)) => {}
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            }
            if r.late {
                r.fail(&req.model, sink)?;
            }
            if !r.after_linger.is_empty() {
                sink(StreamEvent::Text(r.after_linger.clone()));
                text.push_str(&r.after_linger);
            }
        }
        let ids: Vec<String> = req
            .messages
            .iter()
            .filter(|m| matches!(m, Message::Tool { .. }))
            .filter_map(|m| Some(serde_json::from_str::<serde_json::Value>(m.text()).ok()?["id"].as_str()?.to_string()))
            .collect();
        let fill = |v: &serde_json::Value| -> serde_json::Value {
            let named = |n: usize| format!("{{{{id {n}}}}}");
            let text = ids.iter().enumerate().fold(v.to_string(), |t, (i, id)| t.replace(&named(i + 1), id));
            serde_json::from_str(&text).unwrap_or_default()
        };
        let mut tool_calls: Vec<ToolCall> = rule
            .map(|r| r.tool_calls.as_slice())
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(i, c)| {
                sink(StreamEvent::ToolCall(c.name.clone()));
                let id = format!("call_{}_{i}", req.messages.len());
                match &c.arguments {
                    // A string stands for literally that (possibly invalid) JSON.
                    serde_json::Value::String(raw) => ToolCall::parse(id, c.name.clone(), raw),
                    v => ToolCall { id, name: c.name.clone(), arguments: fill(v), invalid: None },
                }
            })
            .collect();
        let input: usize = req.messages.iter().map(Message::estimate_tokens).sum();
        let stop = match rule {
            Some(r) if r.cut => StopReason::Length,
            Some(r) if r.refuse => StopReason::Refusal,
            _ if tool_calls.is_empty() => StopReason::End,
            _ => StopReason::ToolUse,
        };
        let output = healix_core::text::estimate_tokens(&text) as u64 + 10;
        Ok(ChatResponse {
            stop,
            usage: rule.and_then(|r| r.usage).unwrap_or(Usage { input: input as u64, output, ..Default::default() }),
            text,
            dropped: left_out(stop, &mut tool_calls),
            tool_calls,
            meta: serde_json::Value::Null,
            model: format!("mock/{}", req.model),
        })
    }

    async fn models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(if self.cfg.models.is_empty() { vec!["mock".into()] } else { self.cfg.models.clone() })
    }
}
