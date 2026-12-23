use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
    },
    Assistant {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
        /// Provider fields that must be echoed back, such as reasoning
        /// content or signed thinking blocks. Never displayed or logged.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        meta: Value,
    },
    Tool {
        call_id: String,
        name: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
}

impl Message {
    /// Text the program adds to the conversation by itself.
    pub const NOTICE: &str = "[System notice: ";
    pub fn notice(text: &str) -> Self {
        Self::user(format!("{}{text}]", Self::NOTICE))
    }
    /// Whether this was written by a person.
    pub fn is_request(&self) -> bool {
        matches!(self, Self::User { text } if !text.starts_with(Self::NOTICE))
    }

    pub fn is_notice(&self) -> bool {
        matches!(self, Self::User { text } if text.starts_with(Self::NOTICE))
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::User { text: text.into() }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::Assistant { text: text.into(), tool_calls: vec![], meta: Value::Null }
    }
    pub fn text(&self) -> &str {
        match self {
            Self::User { text } | Self::Assistant { text, .. } => text,
            Self::Tool { content, .. } => content,
        }
    }
    pub fn estimate_tokens(&self) -> usize {
        let calls = match self {
            Self::Assistant { tool_calls, meta, .. } => {
                tool_calls.iter().map(|c| 12 + healix_core::text::estimate_tokens(&c.arguments_json())).sum::<usize>()
                    + if meta.is_null() { 0 } else { healix_core::text::estimate_tokens(&meta.to_string()) }
            }
            _ => 0,
        };
        4 + calls + healix_core::text::estimate_tokens(self.text())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Original text when the model produced invalid JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<String>,
}

impl ToolCall {
    pub fn parse(id: String, name: String, raw: &str) -> Self {
        let raw = if raw.trim().is_empty() { "{}" } else { raw };
        match serde_json::from_str::<Value>(raw) {
            Ok(v) if v.is_object() => Self { id, name, arguments: v, invalid: None },
            _ => Self { id, name, arguments: Value::Null, invalid: Some(raw.into()) },
        }
    }
    pub fn arguments_json(&self) -> String {
        if self.arguments.is_object() { self.arguments.to_string() } else { "{}".into() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    /// Ask for output matching this JSON Schema.
    pub json_schema: Option<Value>,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
    /// `provider/model` that replaces the configured choice.
    pub model_override: Option<String>,
    /// Order in the queue when providers are busy.
    pub priority: healix_core::config::Priority,
    /// Whose request this is; the queue alternates between owners.
    pub owner: String,
    /// Part of a conversation whose next request begins with this one, so it
    /// is worth keeping in the service's cache.
    pub ongoing: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    End,
    ToolUse,
    /// Output limit reached; the answer is incomplete.
    Length,
    Refusal,
    Other,
}

#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub meta: Value,
    pub usage: Usage,
    pub stop: StopReason,
    /// `provider/model` that produced the answer.
    pub model: String,
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    Text(String),
    /// The model started writing a call to this tool.
    ToolCall(String),
    /// An attempt failed; text streamed so far is void. `attempt` of `max`
    /// follows after `delay`.
    Retry {
        reason: String,
        delay: Duration,
        attempt: u32,
        max: u32,
    },
    Fallback {
        from: String,
        to: String,
    },
}

/// Receives stream events. Must not block.
pub type Sink<'a> = &'a (dyn Fn(StreamEvent) + Send + Sync);

#[derive(Debug, Clone, Serialize)]
pub struct Capabilities {
    pub streaming: bool,
    pub tools: bool,
    pub structured_output: bool,
    pub context_window: usize,
    pub max_output_tokens: u32,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ProviderError {
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("rate limited: {message}")]
    RateLimited { message: String, retry_after: Option<Duration> },
    #[error("provider unavailable: {0}")]
    Unavailable(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("request rejected: {0}")]
    Invalid(String),
    #[error("the conversation does not fit the model's context window: {0}")]
    ContextTooLong(String),
    #[error("malformed response: {0}")]
    Malformed(String),
    #[error("not configured: {0}")]
    NotConfigured(String),
    #[error("cancelled")]
    Cancelled,
}

impl ProviderError {
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Unavailable(_) | Self::Timeout(_) | Self::Network(_) | Self::Malformed(_)
        )
    }

    /// Whether another model might succeed where this one failed.
    pub fn try_fallback(&self) -> bool {
        self.retryable() || matches!(self, Self::Auth(_) | Self::NotConfigured(_))
    }

    pub(crate) fn from_reqwest(e: reqwest::Error) -> Self {
        let mut msg = e.to_string();
        let mut src = std::error::Error::source(&e);
        while let Some(s) = src {
            msg = format!("{msg}: {s}");
            src = s.source();
        }
        let msg = healix_core::redact::redact(&msg);
        if e.is_timeout() { Self::Timeout(msg) } else { Self::Network(msg) }
    }

    /// Classify an HTTP error response.
    pub(crate) async fn from_response(r: reqwest::Response) -> Self {
        let status = r.status().as_u16();
        let retry_after = r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(|s| Duration::from_secs_f64(s.min(3600.0)));
        let body = r.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                let e = v.get("error").cloned().unwrap_or(v);
                e.get("message").or(Some(&e)).map(|m| m.as_str().map_or_else(|| m.to_string(), String::from))
            })
            .unwrap_or(body);
        let detail = healix_core::redact::redact(&healix_core::text::truncate_middle(&detail, 600).0);
        let message = format!("HTTP {status}: {detail}");
        let lower = detail.to_lowercase();
        match status {
            401 | 403 => Self::Auth(message),
            402 => Self::Auth(message),
            429 => Self::RateLimited { message, retry_after },
            408 | 504 => Self::Timeout(message),
            500.. => Self::Unavailable(message),
            413 => Self::ContextTooLong(message),
            400 | 422
                if lower.contains("context length")
                    || lower.contains("context window")
                    || lower.contains("maximum context")
                    || lower.contains("prompt is too long") =>
            {
                Self::ContextTooLong(message)
            }
            _ => Self::Invalid(message),
        }
    }
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    /// One attempt; retries and fallback are the router's job.
    async fn chat(
        &self,
        req: &ChatRequest,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError>;
    /// Models offered by the endpoint, if it can list them.
    async fn models(&self) -> Result<Vec<String>, ProviderError>;
}
