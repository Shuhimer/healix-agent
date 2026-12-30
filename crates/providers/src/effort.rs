//! Negotiate a lower reasoning effort only on an explicit value refusal.
//! This runs before the first successful HTTP response and never parses SSE.
use crate::{ChatRequest, ProviderError, Sink, StreamEvent, sse};
use healix_core::config::{ProviderConfig, ProviderKind};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub(crate) struct Effort<'a> {
    field: &'static str,
    level: Option<&'a str>,
    omit: bool,
}

impl<'a> Effort<'a> {
    pub(crate) fn new(cfg: &'a ProviderConfig, req: &'a ChatRequest) -> Self {
        let model = cfg.extra_body.get("model").and_then(Value::as_str).unwrap_or(&req.model);
        let field = match cfg.kind {
            ProviderKind::OpenaiCompatible => "reasoning_effort",
            ProviderKind::Openai => "reasoning.effort",
            ProviderKind::Anthropic => "output_config.effort",
            ProviderKind::Mock => unreachable!(),
        };
        let omit = !cfg.supports_effort(model);
        let level = if omit {
            None
        } else {
            req.effort
                .as_deref()
                .filter(|v| matches!(*v, "low" | "medium" | "high" | "xhigh"))
                .or_else(|| cfg.effort(model))
        };
        Self { field, level, omit }
    }

    fn apply(&self, body: &mut Value) {
        if let Some((group, key)) = self.field.split_once('.') {
            if self.omit {
                if let Some(obj) = body[group].as_object_mut()
                    && obj.remove(key).is_some()
                    && obj.is_empty()
                {
                    body.as_object_mut().unwrap().remove(group);
                }
            } else if let Some(level) = self.level
                && (body[group].is_object() || body.get(group).is_none())
            {
                body[group][key] = json!(level);
            }
        } else if self.omit {
            body.as_object_mut().unwrap().remove(self.field);
        } else if let Some(level) = self.level {
            body[self.field] = json!(level);
        }
    }

    pub(crate) async fn open(
        &mut self,
        request: impl Fn() -> reqwest::RequestBuilder,
        mut body: Value,
        until: Instant,
        cancel: &CancellationToken,
        sink: Sink<'_>,
    ) -> Result<reqwest::Response, ProviderError> {
        loop {
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            self.apply(&mut body);
            let mut lower = None;
            let result = sse::open(request().json(&body), until, cancel, |error| {
                let Some(level) = self.level else { return };
                if rejects(error, self.field, level) {
                    lower = match level {
                        "max" => Some("xhigh"),
                        "xhigh" => Some("high"),
                        "high" => Some("medium"),
                        "medium" => Some("low"),
                        _ => None,
                    };
                }
            })
            .await;
            let (Some(from), Some(to), Err(ProviderError::Invalid(_))) = (self.level, lower, &result) else {
                return result;
            };
            self.level = Some(to);
            sink(StreamEvent::EffortLowered { from: from.into(), to: to.into() });
        }
    }
}

fn rejects(error: &Value, field: &str, level: &str) -> bool {
    if let Some(kind) = error["type"].as_str()
        && !matches!(kind, "invalid_request_error" | "validation_error" | "invalid_value" | "unsupported_value")
    {
        return false;
    }
    if let Some(code) = error["code"].as_str()
        && !matches!(code, "invalid_value" | "unsupported_value" | "invalid_request_error")
    {
        return false;
    }
    if let Some(param) = error["param"].as_str() {
        if param != field {
            return false;
        }
        if matches!(error["code"].as_str(), Some("unsupported_value" | "invalid_value")) {
            return true;
        }
    }
    // Messages API errors need not have a code or parameter.
    let Some(message) = error["message"].as_str() else { return false };
    let msg = message.to_ascii_lowercase();
    let mut words =
        msg.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '_')).filter(|word| !word.is_empty());
    let first = words.next();
    let after_value = if first == Some(field) {
        words.next()
    } else if matches!(first, Some("unsupported" | "invalid"))
        && words.next() == Some("value")
        && words.next() == Some(field)
    {
        // For example "Unsupported value: 'reasoning.effort' does not support 'xhigh'".
        return words.next() == Some("does")
            && words.next() == Some("not")
            && words.next() == Some("support")
            && words.next() == Some(level);
    } else {
        return false;
    };
    if after_value == Some(level) {
        return matches!(
            (words.next(), words.next(), words.next()),
            (Some("is"), Some("not"), Some("supported" | "supported.")) | (Some("is"), Some("invalid" | "invalid."), _)
        );
    }
    if after_value == Some("input") && words.next() == Some("should") && words.next() == Some("be") {
        let allowed = words.filter(|s| *s != "or").collect::<Vec<_>>();
        return !allowed.is_empty()
            && !allowed.contains(&level)
            && allowed.iter().all(|k| matches!(*k, "low" | "medium" | "high" | "xhigh" | "max"));
    }
    false
}
