//! Returning an earlier answer to the service that wrote it.
//!
//! Services attach reasoning that only they can read and want it back in its
//! original place. Keep those blocks in live memory only. Text and calls
//! come from the message, which has been redacted.
use crate::types::*;
use serde_json::{Value, json};

impl Message {
    /// Keep only editable reasoning required by compatible tool-call turns
    /// and the order and phase of Responses text. Never rewrite a signature
    /// or an encrypted item. After restart, send the visible conversation alone.
    pub fn durable_meta(&self) -> Value {
        let Message::Assistant { meta, tool_calls, .. } = self else { return Value::Null };
        if !tool_calls.is_empty()
            && let Some(text) = meta["reasoning_content"].as_str()
        {
            return json!({"reasoning_content": healix_core::redact::redact(text)});
        }
        if meta["format"] == "openai"
            && let Some(model) = meta["model"].as_str()
        {
            let mut parts = vec![];
            for p in meta["parts"].as_array().into_iter().flatten() {
                if let Some(bytes) = p["text"].as_u64() {
                    let phase = p["phase"].as_str().filter(|s| matches!(*s, "commentary" | "final_answer"));
                    parts.push(json!({"text":bytes,"phase":phase}));
                } else if let Some(c) = tool_calls.iter().find(|c| p["call"] == c.id) {
                    parts.push(json!({"call":c.id}));
                }
            }
            return record("openai", &healix_core::redact::redact(model), None, parts);
        }
        Value::Null
    }
}

#[derive(Debug, PartialEq)]
pub enum Part<'a> {
    /// Reasoning, returned exactly as it came.
    Keep(&'a Value),
    /// Text with the service's own label for it, if any.
    Text(&'a str, &'a Value),
    Call(&'a ToolCall),
}

/// What to store: `parts` are `{"keep": item}`, `{"text": bytes, "phase": label}`
/// and `{"call": id}`.
pub fn record(format: &str, model: &str, prefix: Option<&str>, parts: Vec<Value>) -> Value {
    if parts.iter().any(|p| p.get("keep").is_some() || !p["phase"].is_null()) {
        json!({"format": format, "model": model, "prefix": prefix, "parts": parts})
    } else {
        Value::Null
    }
}

/// Whether `meta` was written by this kind of service and this model.
pub fn same(meta: &Value, format: &str, model: &str, provider: &str) -> bool {
    meta["format"] == format
        && meta["model"] == model
        && meta["provider"].as_str().is_none_or(|source| source == provider)
}

/// A fallback may serve a model with the same name under another account.
pub fn from_provider(mut meta: Value, name: &str) -> Value {
    if !meta.is_null() {
        meta["provider"] = json!(name);
    }
    meta
}

/// The parts of an answer in their order, with the reasoning if `keep`.
pub fn parts<'a>(text: &'a str, calls: &'a [ToolCall], meta: &'a Value, keep: bool) -> Vec<Part<'a>> {
    let mut out = vec![];
    let mut at = 0;
    for p in meta["parts"].as_array().into_iter().flatten() {
        if let Some(item) = p.get("keep") {
            out.push(Part::Keep(item));
        } else if let Some(n) = p["text"].as_u64() {
            // Redaction changed the text, so the places are no longer known.
            let Some(t) = text.get(at..at + n as usize) else { return plain(text, calls) };
            at += n as usize;
            out.push(Part::Text(t, &p["phase"]));
        } else if let Some(c) = calls.iter().find(|c| p["call"] == c.id.as_str()) {
            out.push(Part::Call(c));
        }
    }
    if out.is_empty() || at != text.len() || out.iter().filter(|p| matches!(p, Part::Call(_))).count() != calls.len() {
        return plain(text, calls);
    }
    out.retain(|p| match p {
        Part::Keep(_) => keep,
        Part::Text(t, _) => !t.is_empty(),
        Part::Call(_) => true,
    });
    // Reasoning whose continuation was not kept has nothing to belong to.
    while matches!(out.last(), Some(Part::Keep(_))) {
        out.pop();
    }
    out
}

fn plain<'a>(text: &'a str, calls: &'a [ToolCall]) -> Vec<Part<'a>> {
    let text = (!text.is_empty()).then_some(Part::Text(text, &Value::Null));
    text.into_iter().chain(calls.iter().map(Part::Call)).collect()
}

/// Fingerprints of what precedes each message; the last one covers them all.
pub fn prefixes(req: &ChatRequest) -> Vec<String> {
    let mut tools: Vec<String> =
        req.tools.iter().map(|t| json!([t.name, t.description, t.schema]).to_string()).collect();
    tools.sort();
    let first = healix_core::sha256_hex(json!([req.model, req.system, tools, req.json_schema]).to_string());
    let mut out = vec![first];
    for m in &req.messages {
        let own = match m {
            Message::User { text, images } if images.is_empty() => json!(["user", text]),
            Message::User { text, images } => {
                let images: Vec<Value> = images.iter().map(|i| json!([i.hash, req.shows(i)])).collect();
                json!(["user", text, images])
            }
            Message::Assistant { text, tool_calls, .. } => json!(["assistant", text, tool_calls]),
            Message::Tool { call_id, content, is_error, .. } => json!(["tool", call_id, content, is_error]),
        };
        out.push(healix_core::sha256_hex(format!("{}{own}", out[out.len() - 1])));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_survives_and_changes_fall_back() {
        let calls = [ToolCall::parse("a".into(), "x".into(), "{}"), ToolCall::parse("b".into(), "y".into(), "{}")];
        let meta = record(
            "f",
            "m",
            None,
            vec![
                json!({"keep": 1}),
                json!({"text": 6}),
                json!({"call": "a"}),
                json!({"keep": 2}),
                json!({"call": "b"}),
            ],
        );
        let (one, two) = (json!(1), json!(2));
        assert_eq!(
            parts("점검", &calls, &meta, true),
            [
                Part::Keep(&one),
                Part::Text("점검", &Value::Null),
                Part::Call(&calls[0]),
                Part::Keep(&two),
                Part::Call(&calls[1])
            ]
        );
        assert_eq!(parts("점검", &calls, &meta, false).len(), 3);
        for text in ["[redacted]", "점"] {
            assert!(parts(text, &calls, &meta, true).iter().all(|p| !matches!(p, Part::Keep(_))), "{text}");
        }
        assert!(record("f", "m", None, vec![json!({"text": 6})]).is_null());
    }
}
