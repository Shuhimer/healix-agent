//! Server-sent events decoding shared by the HTTP adapters.
use crate::ProviderError;
use futures::StreamExt;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Largest accepted single event, a guard against endless lines.
const MAX_EVENT: usize = 16 * 1024 * 1024;

/// The adapter knows which event ends its protocol. An end still needs
/// validation by the adapter before it can yield an answer.
pub enum Step {
    Idle,
    Progress,
    Done,
}

pub fn step(v: &Value) -> Step {
    if delivers(v) { Step::Progress } else { Step::Idle }
}

/// Incremental parser. Works on bytes because a multi-byte character may be
/// split between network chunks.
#[derive(Default)]
pub struct Parser {
    line: Vec<u8>,
    data: String,
}

impl Parser {
    /// Feed bytes and call `f` for the data of every completed event.
    pub fn push<E>(&mut self, bytes: &[u8], mut f: impl FnMut(&str) -> Result<Step, E>) -> Result<Step, E> {
        let mut step = Step::Idle;
        for &b in bytes {
            if b != b'\n' {
                self.line.push(b);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let line = line.strip_suffix(b"\r").unwrap_or(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let d = std::mem::take(&mut self.data);
                    match f(&d)? {
                        Step::Done => return Ok(Step::Done),
                        Step::Progress => step = Step::Progress,
                        Step::Idle => {}
                    }
                }
            } else if let Some(d) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(&String::from_utf8_lossy(d.strip_prefix(b" ").unwrap_or(d)));
            }
        }
        Ok(step)
    }

    /// Deliver a final event that was not followed by a blank line.
    pub fn finish<E>(&mut self, mut f: impl FnMut(&str) -> Result<Step, E>) -> Result<Step, E> {
        self.push(b"\n\n", &mut f)
    }

    fn size(&self) -> usize {
        self.line.len() + self.data.len()
    }
}

/// Send a request and wait until its answer begins.
pub async fn open(
    request: reqwest::RequestBuilder,
    until: Instant,
    cancel: &CancellationToken,
    inspect: impl FnOnce(&Value),
) -> Result<reqwest::Response, ProviderError> {
    let send = async {
        // Count transport attempts separately from logical model requests.
        tracing::debug!("model HTTP attempt");
        request.send().await
    };
    let resp = within(until, cancel, send).await?.map_err(ProviderError::from_reqwest)?;
    if resp.status().is_success() {
        return Ok(resp);
    }
    Err(within(until, cancel, ProviderError::from_response(resp, inspect)).await?)
}

/// The whole of an answer that is not streamed.
pub async fn whole(
    resp: reqwest::Response,
    until: Instant,
    cancel: &CancellationToken,
) -> Result<String, ProviderError> {
    within(until, cancel, resp.text()).await?.map_err(ProviderError::from_reqwest)
}

/// What a question without a body is answered with.
pub async fn json(request: reqwest::RequestBuilder, until: Instant) -> Result<serde_json::Value, ProviderError> {
    let cancel = CancellationToken::new();
    let body = whole(open(request, until, &cancel, |_| {}).await?, until, &cancel).await?;
    serde_json::from_str(&body).map_err(|e| ProviderError::Malformed(e.to_string()))
}

async fn within<T>(until: Instant, cancel: &CancellationToken, f: impl Future<Output = T>) -> Result<T, ProviderError> {
    tokio::select! {
        r = tokio::time::timeout_at(until, f) => r.map_err(|_| ProviderError::Timeout("no complete answer in time".into())),
        _ = cancel.cancelled() => Err(ProviderError::Cancelled),
    }
}

/// Read an event stream to its end. It may take any time as long as it
/// delivers: `idle` limits the silence, and `limit` the time in which only
/// signs of life come. The last event can arrive well before HTTP EOF.
pub async fn read(
    resp: reqwest::Response,
    idle: Duration,
    limit: Duration,
    cancel: &CancellationToken,
    mut f: impl FnMut(&str) -> Result<Step, ProviderError>,
) -> Result<(), ProviderError> {
    let mut body = resp.bytes_stream();
    let mut p = Parser::default();
    let mut told = Instant::now();
    loop {
        let next = tokio::select! {
            n = tokio::time::timeout(idle, body.next()) => n,
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
        };
        match next {
            Err(_) => return Err(ProviderError::Timeout(format!("no data for {}s", idle.as_secs()))),
            Ok(None) => return p.finish(f).map(drop),
            Ok(Some(Err(e))) => return Err(ProviderError::from_reqwest(e)),
            Ok(Some(Ok(b))) => match p.push(&b, &mut f)? {
                Step::Done => return Ok(()),
                Step::Progress => told = Instant::now(),
                Step::Idle => {}
            },
        }
        if told.elapsed() > limit {
            return Err(ProviderError::Timeout(format!("only signs of life for {}s", limit.as_secs())));
        }
        if p.size() > MAX_EVENT {
            return Err(ProviderError::Malformed("stream event too large".into()));
        }
    }
}

/// Whether an event has a part of an answer. Services repeat others, also some
/// that look like an answer without anything in it.
pub fn delivers(v: &Value) -> bool {
    const PARTS: &[&str] = &[
        "text",
        "thinking",
        "partial_json",
        "arguments",
        "content",
        "reasoning",
        "reasoning_content",
        "refusal",
        "signature",
        "data",
        "delta",
        "name",
        "finish_reason",
        "stop_reason",
        "encrypted_content",
    ];
    let waits = |t: &str| ["ping", "keepalive", "queued", "response.in_progress"].iter().any(|w| t.ends_with(w));
    match v {
        Value::Object(o) if o.get("type").and_then(Value::as_str).is_some_and(waits) => false,
        Value::Object(o) if o.get("type").is_some_and(|t| t == "reasoning.summary") => {
            o.get("summary").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        }
        Value::Object(o) => o.iter().any(|(k, v)| match v {
            Value::String(s) => !s.is_empty() && PARTS.contains(&k.as_str()),
            v => delivers(v),
        }),
        Value::Array(a) => a.iter().any(delivers),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn signs_of_life_are_no_answer() {
        for v in [
            json!({"type": "ping"}),
            json!({"type": "keepalive", "sequence_number": 3}),
            json!({"choices": []}),
            json!({"id": "x", "model": "m", "choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}}]}),
            json!({"type": "response.in_progress", "response": {"tools": [{"name": "exec"}]}}),
        ] {
            assert!(!delivers(&v), "{v}");
        }
        for v in [
            json!({"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.summary","summary":"a"}]}}]}),
            json!({"choices": [{"delta": {"content": "a"}, "finish_reason": null}]}),
            json!({"choices": [{"delta": {"reasoning_content": "a"}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{"}}]}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
            json!({"type": "response.output_text.delta", "delta": "a"}),
            json!({"type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": "{"}}),
        ] {
            assert!(delivers(&v), "{v}");
        }
    }

    #[test]
    fn events_survive_any_chunking() {
        let src = "event: x\r\ndata: {\"t\":\"안녕\"}\r\n\r\n: comment\ndata: a\ndata: b\n\ndata: [DONE]".as_bytes();
        for size in [1, 2, 3, 7, 100] {
            let mut got = vec![];
            let mut p = Parser::default();
            let mut f = |s: &str| -> Result<Step, ()> {
                got.push(s.to_string());
                Ok(Step::Progress)
            };
            for c in src.chunks(size) {
                p.push(c, &mut f).unwrap();
            }
            p.finish(&mut f).unwrap();
            assert_eq!(got, ["{\"t\":\"안녕\"}", "a\nb", "[DONE]"], "chunk size {size}");
        }
    }
}
