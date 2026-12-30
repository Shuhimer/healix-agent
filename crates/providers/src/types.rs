use crate::reason;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
        /// Shown to the model before the text.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<Image>,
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

/// A picture in a conversation. Its bytes are kept apart, by their hash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Image {
    /// How the person or the model named the file.
    pub name: String,
    /// Media type, such as `image/png`.
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    /// SHA-256 of the file.
    pub hash: String,
    /// The service did not accept it, so it is no longer sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

impl Image {
    /// Whether this is the same picture under the same name.
    pub fn same(&self, other: &Self) -> bool {
        self.hash == other.hash && self.name == other.name
    }
    /// Claude counts squares of 28 pixels after making a large picture
    /// smaller, up to 4784. OpenAI counts squares of 32 pixels, up to 2500 for
    /// most models at the detail asked for, times up to about 1.2. So this is
    /// close for the one and rather too much for the other.
    pub fn estimate_tokens(&self) -> usize {
        (self.width.div_ceil(28) as usize).saturating_mul(self.height.div_ceil(28) as usize).min(4784)
    }
}

impl Message {
    /// Text the program adds to the conversation by itself.
    pub const NOTICE: &str = "[System notice: ";
    pub fn notice(text: &str) -> Self {
        Self::user(format!("{}{text}]", Self::NOTICE))
    }
    /// Whether this was written by a person.
    pub fn is_request(&self) -> bool {
        matches!(self, Self::User { text, .. } if !text.starts_with(Self::NOTICE))
    }

    pub fn is_notice(&self) -> bool {
        matches!(self, Self::User { text, .. } if text.starts_with(Self::NOTICE))
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::User { text: text.into(), images: vec![] }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::Assistant { text: text.into(), tool_calls: vec![], meta: Value::Null }
    }
    pub fn text(&self) -> &str {
        match self {
            Self::User { text, .. } | Self::Assistant { text, .. } => text,
            Self::Tool { content, .. } => content,
        }
    }
    pub fn images(&self) -> &[Image] {
        if let Self::User { images, .. } = self { images } else { &[] }
    }
    /// Its pictures are not sent any more.
    pub fn refuse_images(&mut self) {
        if let Self::User { images, .. } = self {
            images.iter_mut().for_each(|i| i.refused = true);
        }
    }
    pub fn estimate_tokens(&self) -> usize {
        let calls = match self {
            Self::Assistant { tool_calls, meta, .. } => {
                tool_calls.iter().map(|c| 12 + healix_core::text::estimate_tokens(&c.arguments_json())).sum::<usize>()
                    + if meta.is_null() { 0 } else { healix_core::text::estimate_tokens(&meta.to_string()) }
            }
            Self::User { images, .. } => images.iter().filter(|i| !i.refused).map(Image::estimate_tokens).sum(),
            Self::Tool { .. } => 0,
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
    /// A session choice. Model-specific support is checked at dispatch.
    pub effort: Option<String>,
    /// Order in the queue when providers are busy.
    pub priority: healix_core::config::Priority,
    /// Whose request this is; the queue alternates between owners.
    pub owner: String,
    /// Part of a conversation whose next request begins with this one, so it
    /// is worth keeping in the service's cache.
    pub ongoing: bool,
    /// Pictures of the messages in Base64, by hash.
    pub images: Images,
}

/// Stands for the id of the session in a header of a provider.
pub(crate) const SESSION: &str = "{session}";

pub type Images = Arc<BTreeMap<String, String>>;

impl ChatRequest {
    /// Whether the model gets to see this picture.
    pub(crate) fn shows(&self, i: &Image) -> bool {
        !i.refused && self.images.contains_key(&i.hash)
    }
    /// Media type and data of the pictures that are sent, and the text. The
    /// text says what is not sent, in the same words every time.
    pub(crate) fn user<'a>(&'a self, text: &'a str, images: &'a [Image]) -> (Vec<(&'a str, &'a str)>, Cow<'a, str>) {
        let (shown, left): (Vec<&Image>, Vec<&Image>) = images.iter().partition(|i| self.shows(i));
        let shown = shown.into_iter().map(|i| (i.mime.as_str(), self.images[&i.hash].as_str())).collect();
        if left.is_empty() {
            return (shown, text.into());
        }
        let n = left.len();
        (shown, format!("[{n} image(s) left out here: this model or its service does not take them]\n{text}").into())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    /// Included in input, separate from cached reads.
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub incomplete: bool,
    /// What the service itself said that the request cost, in millionths of a
    /// millionth of a US dollar. Zero is an amount. Never an estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_picousd: Option<u64>,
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
    /// Names of the tools whose calls were left out, because the answer ended
    /// before it was complete.
    pub dropped: Vec<String>,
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
    /// The model started to think, which counts as output. What it thinks is
    /// not passed on. Not `seen`: it only turned out at the end that it did.
    Thinking {
        seen: bool,
    },
    /// Provider-designated public text for a transient display only.
    PublicSummary(String),
    /// An attempt failed; text streamed so far is void. `attempt` of `max`
    /// follows after `delay`.
    Retry {
        reason: String,
        delay: Duration,
        attempt: u32,
        max: u32,
    },
    /// A provider rejected an effort value before output began.
    EffortLowered {
        from: String,
        to: String,
    },
    Fallback {
        from: String,
        to: String,
    },
    /// An attempt that brought no answer was charged for all the same, as the
    /// service said. The usage of an answer comes with the answer instead.
    Billed {
        /// `provider/model`
        model: String,
        usage: Usage,
    },
}

/// Receives stream events. Must not block.
pub type Sink<'a> = &'a (dyn Fn(StreamEvent) + Send + Sync);

#[derive(Debug, Clone, Serialize)]
pub struct Capabilities {
    pub streaming: bool,
    pub tools: bool,
    pub structured_output: bool,
    /// Whether pictures may be sent.
    pub images: bool,
    pub context_window: usize,
    pub max_output_tokens: u32,
}

/// Take away the calls of an answer that ended for another reason than to make
/// them, since they may be incomplete, and return their names.
pub(crate) fn left_out(stop: StopReason, calls: &mut Vec<ToolCall>) -> Vec<String> {
    if stop == StopReason::ToolUse { vec![] } else { calls.drain(..).map(|c| c.name).collect() }
}

/// Why a service cannot answer now, and how long it asks to wait.
#[derive(Debug, Clone, Default)]
pub struct Outage {
    pub message: String,
    pub retry_after: Option<Duration>,
}
impl<T: Into<String>> From<T> for Outage {
    fn from(message: T) -> Self {
        Self { message: message.into(), retry_after: None }
    }
}
impl std::fmt::Display for Outage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The value of a `Retry-After` header: seconds, or a date.
fn wait_asked(s: &str) -> Option<Duration> {
    const MOST: f64 = 30.0 * 24.0 * 3600.0;
    let s = s.trim();
    let secs = s.parse::<f64>().ok().or_else(|| {
        let at = chrono::DateTime::parse_from_rfc2822(s).ok()?;
        Some((at.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_seconds().max(0) as f64)
    })?;
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(MOST)))
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ProviderError {
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("rate limited: {message}")]
    RateLimited { message: String, retry_after: Option<Duration> },
    #[error("provider unavailable: {0}")]
    Unavailable(Outage),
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

    /// How long the service asks to wait.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after, .. } => *retry_after,
            Self::Unavailable(o) => o.retry_after,
            _ => None,
        }
    }
    /// The same for a person, if the pause is longer than anybody waits here.
    pub(crate) fn asks_too_long(mut self, wait: Duration) -> Self {
        let m = wait.as_secs().div_ceil(60);
        let long = if m < 120 { format!("{m} min") } else { format!("{} h", m.div_ceil(60)) };
        let more = format!(" (the service asks to wait {long}; try again then, or choose another model)");
        match &mut self {
            Self::RateLimited { message, .. } => message.push_str(&more),
            Self::Unavailable(o) => o.message.push_str(&more),
            _ => {}
        }
        self
    }

    /// Whether another model might succeed where this one failed.
    pub fn try_fallback(&self) -> bool {
        self.retryable() || matches!(self, Self::Auth(_) | Self::NotConfigured(_))
    }

    /// Whether the pictures of the request can be the reason. Not every service
    /// says so.
    pub fn may_be_images(&self) -> bool {
        match self {
            Self::ContextTooLong(_) => true,
            Self::Invalid(m) => match m.strip_prefix("HTTP ").and_then(|m| m.get(..3)) {
                Some("400" | "413" | "415" | "422") => true,
                // Others, such as 404 and 409, are about something else.
                Some(status) => status.starts_with('5') && self.speaks_of_images(),
                None => self.speaks_of_images(),
            },
            _ => false,
        }
    }
    pub fn speaks_of_images(&self) -> bool {
        reason::before(&self.to_string()).to_lowercase().contains("image")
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

    /// The size of the window, if a service that refused a request names it.
    pub fn window(&self) -> Option<usize> {
        let Self::ContextTooLong(m) = self else { return None };
        let m = reason::before(m).to_lowercase();
        let after = |what: &str| {
            let rest = m[m.find(what)? + what.len()..].trim_start_matches([' ', '(', ':']);
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != ',').unwrap_or(rest.len());
            rest[..end].replace(',', "").parse::<usize>().ok().filter(|n| *n >= 1024)
        };
        const SAID: [&str; 9] = [
            "maximum model length of",
            "context length is", // vLLM, OpenAI
            "context length of", // SGLang
            "context length",
            "context size", // llama.cpp
            "context window of",
            "context window is",
            "context window",
            "tokens >", // Claude
        ];
        SAID.into_iter().find_map(after)
    }

    /// Classify an HTTP error response.
    pub(crate) async fn from_response(r: reqwest::Response, inspect: impl FnOnce(&Value)) -> Self {
        let status = r.status().as_u16();
        let retry_after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(wait_asked);
        let body = r.text().await.unwrap_or_default();
        let error = serde_json::from_str::<Value>(&body).ok().map(|v| v.get("error").cloned().unwrap_or(v));
        if matches!(status, 400 | 422)
            && let Some(e) = &error
        {
            inspect(e);
        }
        let said = error.as_ref().map(|e| e.get("message").unwrap_or(e));
        let detail = said.map(|m| m.as_str().map_or_else(|| m.to_string(), String::from)).unwrap_or(body);
        let detail = healix_core::redact::redact(&healix_core::text::truncate_middle(&detail, 600).0);
        let message = format!("HTTP {status}: {}", reason::told(&detail, error.as_ref().unwrap_or(&Value::Null)));
        // The reason that was added is only for people. Without a `message` the
        // whole error decides, as it always did.
        let lower = detail.to_lowercase();
        match status {
            401 | 403 => Self::Auth(message),
            402 => Self::Auth(message),
            429 => Self::RateLimited { message, retry_after },
            408 | 504 => Self::Timeout(message),
            // Some local servers answer so when their model takes no images.
            // Asking again does not help.
            500.. if lower.contains("image") && lower.contains("not support") => Self::Invalid(message),
            500.. => Self::Unavailable(Outage { message, retry_after }),
            413 => Self::ContextTooLong(message),
            400 | 422
                if lower.contains("context length")
                    || lower.contains("context size")
                    || lower.contains("context window")
                    || lower.contains("maximum context")
                    || lower.contains("context limit")
                    || lower.contains("maximum model length")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_may_name_its_window() {
        let w = |m: &str| ProviderError::ContextTooLong(m.into()).window();
        for (m, n) in [
            ("This model's maximum context length is 32768 tokens. However, you requested 40000 tokens", Some(32768)),
            ("request (40000 tokens) exceeds the available context size (8192 tokens), try increasing it", Some(8192)),
            ("Input length (40000) exceeds model's maximum context length (32,768).", Some(32768)),
            ("the model's context length of 4096 tokens", Some(4096)),
            ("prompt is too long: 210000 tokens > 200000 maximum", Some(200_000)),
            ("HTTP 413: request entity too large", None),
            ("This model's maximum context length is exceeded by 4000 tokens", None),
        ] {
            assert_eq!(w(m), n, "{m}");
        }
        assert_eq!(ProviderError::Invalid("context length is 4096".into()).window(), None);
    }
}
