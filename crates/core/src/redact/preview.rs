//! Only publish a prefix that can still match the final, redacted answer.
//! After a credential introducer the complete message is authoritative.
//! We cannot publish a mask early: a later character may change the match.
use super::{
    KNOWN,
    assigned::{EXTRA, SENSITIVE},
};
use regex::Regex;
use std::sync::LazyLock;

// Detect introducers before a value has reached the minimum length for
// ordinary redaction. Key names and URL user names may span many batches.
static START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"\b(?:[spr]k-|gh[pousr]_|xox[abprs]-|AKIA|eyJ)|-----BEGIN |(?i:\b(?:Bearer|Basic)\s)|://[^/\s:@]+:|(?i:{SENSITIVE}|{EXTRA})(?:\\*["'])?\s*[:=]"#
    )).expect("static pattern")
});
static PENDING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?:\b(?:[spr]k?|gh?[pousr]?|xo?x?[abprs]?|AK?I?|ey?)|-{{1,5}}(?:B(?:E(?:G(?:I(?:N)?)?)?)?)?|://[^/\s:@]*|(?i:{SENSITIVE}|{EXTRA})\\*["']?\s*)\z"#
    )).expect("static pattern")
});

/// State for one attempted answer. An overlong ambiguous prefix makes the
/// remainder final-only, rather than skipping past a possible credential.
#[derive(Default)]
pub struct Preview {
    text: String,
    sent: usize,
    stopped: bool,
}

impl Preview {
    pub fn push(&mut self, batch: &str) -> String {
        if self.stopped || self.text.len() + batch.len() > 32 * 1024 {
            self.stopped = true;
            self.text.clear();
            return String::new();
        }
        self.text.push_str(batch);
        let text = self.text.as_str();
        let mut end = text.len();
        if let Some(m) = START.find(text) {
            end = m.start();
            self.stopped = true;
        }
        if let Some(m) = PENDING.find(text) {
            end = end.min(m.start());
        }
        for secret in KNOWN.read().unwrap_or_else(|e| e.into_inner()).iter() {
            if let Some(at) = text.find(secret) {
                end = end.min(at);
                self.stopped = true;
            }
            // Even an exact registered value with spaces or non-ASCII
            // characters can be split at any character boundary.
            let start = text.ceil_char_boundary(text.len().saturating_sub(secret.len()));
            if let Some((i, _)) = text[start..].char_indices().find(|(i, _)| secret.starts_with(&text[start + i..])) {
                end = end.min(start + i);
            }
        }
        let end = end.max(self.sent);
        let out = text[self.sent..end].to_owned();
        if self.stopped {
            self.text.clear();
        } else {
            // Keep public context for a split header name, including its
            // preceding word boundary. Ambiguous text stays after this.
            let keep = text.floor_char_boundary(end.saturating_sub(32));
            self.text.drain(..keep);
            self.sent = end - keep;
        }
        out
    }
}
