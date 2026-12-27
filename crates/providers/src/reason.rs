//! What stands behind an error that a service only passes on. OpenRouter says
//! "Provider returned error" and gives the answer of the other service in
//! `error.metadata.raw`.
use healix_core::redact::redact;
use healix_core::text;
use serde_json::Value;

/// Between the text of the service and the reason. Only what stands before it
/// decides what kind of error it is, see [`before`].
const MARK: &str = " (reason given: ";
/// Characters of a reason that are shown.
const MOST: usize = 300;
/// Kinds of accounts, with whose names ids and fields begin.
const ACCOUNTS: [&str; 10] =
    ["user", "org", "organization", "account", "acct", "customer", "cus", "team", "workspace", "project"];

/// The text of an error for people: `message`, with the reason if there is one.
pub(crate) fn told(message: &str, error: &Value) -> String {
    let message = without_accounts(message).replace(MARK, " (");
    match behind(&error["metadata"]["raw"]).filter(|r| !message.contains(r)) {
        Some(r) => format!("{message}{MARK}{r})"),
        None => message,
    }
}

/// The part that the service itself has said.
pub(crate) fn before(text: &str) -> &str {
    text.split_once(MARK).map_or(text, |(t, _)| t)
}

fn behind(raw: &Value) -> Option<String> {
    let said = match raw {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v) => message(&v)?,
            // A page, or a part of an answer that nobody can take apart.
            Err(_) if s.trim_start().starts_with(['{', '[', '<']) => return None,
            Err(_) => s.clone(),
        },
        v => message(v)?,
    };
    // Enough that nothing which has to be hidden is cut where it would show.
    let said: String = said.chars().take(MOST * 10).collect();
    let said = without_accounts(&redact(&text::strip_ansi(&said)));
    let seen = |c: &char| text::unseen(c.encode_utf8(&mut [0; 4])).is_none();
    let said: String = said.chars().map(|c| if c.is_control() { ' ' } else { c }).filter(seen).collect();
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    (!said.is_empty()).then(|| text::fit(&said, MOST))
}

/// The text in the answer of the other service. The rest of it may name
/// accounts and is not shown.
fn message(v: &Value) -> Option<String> {
    let v = v.get(0).unwrap_or(v);
    let e = &v["error"];
    let all = [&e["message"], e, &v["message"], &v["detail"], v];
    all.into_iter().find_map(Value::as_str).map(String::from)
}

/// Ids of accounts, such as `org-…`, and what fields such as `user_id` hold.
fn without_accounts(s: &str) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let (mut out, mut rest, mut named) = (String::with_capacity(s.len()), s, false);
    while !rest.is_empty() {
        let gap = rest.find(part).unwrap_or(rest.len());
        let (between, after) = rest.split_at(gap);
        let word = &after[..after.find(|c| !part(c)).unwrap_or(after.len())];
        out.push_str(between);
        named &= between.contains([':', '=']) && between.chars().all(|c| "\"'\\:= ".contains(c));
        out.push_str(if named && word != "null" || is_account(word) { "[id]" } else { word });
        named = is_field(word);
        rest = &after[word.len()..];
    }
    out
}

fn is_field(word: &str) -> bool {
    let w = word.to_ascii_lowercase().replace(['_', '-'], "");
    w.strip_suffix("id").is_some_and(|w| ACCOUNTS.contains(&w))
}

fn is_account(word: &str) -> bool {
    let Some((kind, id)) = word.split_once(['_', '-']) else { return false };
    let any = |f: fn(&u8) -> bool| id.bytes().any(|b| f(&b));
    // Not words, as in `user_message_too_long`.
    let random = any(u8::is_ascii_digit) || any(u8::is_ascii_uppercase) && any(u8::is_ascii_lowercase);
    let long = id.len() >= 16 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    ACCOUNTS.contains(&&*kind.to_ascii_lowercase()) && id.len() >= 6 && (random || long)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_hidden_and_words_are_not() {
        for (text, want) in [
            ("in organization org-a1B2c3D4 on tokens", "in organization [id] on tokens"),
            (r#"{"user_id":"u-77","code":1}"#, r#"{"user_id":"[id]","code":1}"#),
            (r#"{\"accountId\": 12345}"#, r#"{\"accountId\": [id]}"#),
            ("user_id is missing", "user_id is missing"),
            ("user_message_too_long, project-wide, user:", "user_message_too_long, project-wide, user:"),
            ("req_a1B2c3D4 요청 user_abcdefghijklmnop", "req_a1B2c3D4 요청 [id]"),
        ] {
            assert_eq!(without_accounts(text), want);
        }
    }
}
