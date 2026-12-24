//! Removal of credentials from text before it is logged, stored or sent to a
//! model. Known secret values are matched exactly; common credential shapes are
//! matched by pattern as a second layer.
use regex::Regex;
use std::sync::{LazyLock, RwLock};

static KNOWN: RwLock<Vec<String>> = RwLock::new(Vec::new());
const MASK: &str = "[REDACTED]";

static PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----", MASK),
        (r"\b(sk|pk|rk)-[A-Za-z0-9_\-]{16,}", MASK),
        (r"\bgh[pousr]_[A-Za-z0-9]{20,}", MASK),
        (r"\bxox[abprs]-[A-Za-z0-9\-]{10,}", MASK),
        (r"\bAKIA[0-9A-Z]{16}\b", MASK),
        (r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{5,}", MASK),
        (r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/\-]{12,}=*", "$1 [REDACTED]"),
        (r"(?i)://([^/\s:@]+):([^/\s@]+)@", "://$1:[REDACTED]@"),
        (
            r#"(?i)\b([a-z0-9_\-]*(?:password|passwd|secret|api[_\-]?key|access[_\-]?key|auth[_\-]?token|access[_\-]?token|private[_\-]?key))(["']?\s*[=:]\s*["']?)([^\s"',;&]{4,})"#,
            "$1$2[REDACTED]",
        ),
    ]
    .into_iter()
    .map(|(p, r)| (Regex::new(p).expect("static pattern"), r))
    .collect()
});

/// Register an exact value. Very short values are ignored because masking them
/// would destroy unrelated text.
pub fn register(secret: &str) {
    if secret.len() < 6 {
        return;
    }
    let mut known = KNOWN.write().unwrap_or_else(|e| e.into_inner());
    if !known.iter().any(|k| k == secret) {
        known.push(secret.to_string());
        known.sort_by_key(|k| std::cmp::Reverse(k.len()));
    }
}

pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for secret in KNOWN.read().unwrap_or_else(|e| e.into_inner()).iter() {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), MASK);
        }
    }
    for (re, rep) in PATTERNS.iter() {
        if let std::borrow::Cow::Owned(s) = re.replace_all(&out, *rep) {
            out = s;
        }
    }
    out
}

/// Mask only values that are known to be secret, and only where that hides
/// nothing that a shell would act on. Also whether anything was masked.
pub fn known(text: &str) -> (String, bool) {
    let harmless = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "_-.+=~".contains(c));
    let mut out = text.to_string();
    for secret in KNOWN.read().unwrap_or_else(|e| e.into_inner()).iter().filter(|s| harmless(s)) {
        out = out.replace(secret.as_str(), MASK);
    }
    let masked = out != text;
    (out, masked)
}

/// Redact every string inside a JSON value.
pub fn redact_json(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(s) => Value::String(redact(s)),
        Value::Array(a) => Value::Array(a.iter().map(redact_json).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let kl = k.to_ascii_lowercase();
                    let sensitive = ["password", "secret", "api_key", "apikey", "authorization", "access_token"]
                        .iter()
                        .any(|s| kl.contains(s));
                    let v = if sensitive && v.is_string() { Value::String(MASK.into()) } else { redact_json(v) };
                    (k.clone(), v)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_known_and_patterned_secrets() {
        register("hunter2-very-secret");
        for (input, leaked) in [
            ("value hunter2-very-secret end", "hunter2"),
            ("Authorization: Bearer abcdefghijklmnop1234", "abcdefghijkl"),
            ("DB_PASSWORD=s3cr3tpw next", "s3cr3tpw"),
            (r#"{"api_key": "zzzzyyyyxxxx"}"#, "zzzzyyyy"),
            ("postgres://bob:pa55word@db/x", "pa55word"),
            ("key sk-abcdefghijklmnopqrstuv", "abcdefghijk"),
        ] {
            let out = redact(input);
            assert!(!out.contains(leaked), "{input} -> {out}");
            assert!(out.contains(MASK));
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for s in ["서버 상태가 정상입니다", "tokens used: 1234", "GET /api/health 200", "secret santa party"]
        {
            assert_eq!(redact(s), s);
        }
    }
}
