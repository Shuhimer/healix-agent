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
const ACCOUNTS: [&str; 11] =
    ["user", "org", "organization", "account", "acct", "customer", "cus", "team", "workspace", "project", "proj"];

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
    let seen = |c: &char| text::unseen(c.encode_utf8(&mut [0; 4])).is_none();
    let said = text::strip_ansi(&said);
    // First, because a sign that nobody sees would keep a key from being found.
    let said: String = said.chars().map(|c| if c.is_control() { ' ' } else { c }).filter(seen).collect();
    let said = without_accounts(&redact(&said));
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

/// Without ids of accounts, such as `org-…`, and what fields such as `user_id`
/// hold. Only forms that are known: anything can be the name of an account.
fn without_accounts(s: &str) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let (mut out, mut rest, mut last) = (String::with_capacity(s.len()), s, "");
    while !rest.is_empty() {
        let gap = rest.find(part).unwrap_or(rest.len());
        let (between, after) = rest.split_at(gap);
        let word = &after[..after.find(|c| !part(c)).unwrap_or(after.len())];
        out.push_str(between);
        out.push_str(if holds(last, between, word) || is_account(word) { "[id]" } else { word });
        last = word;
        rest = &after[word.len()..];
    }
    out
}

/// Whether `word` is an account because of the word before it.
fn holds(last: &str, between: &str, word: &str) -> bool {
    let name = last.to_ascii_lowercase().replace(['_', '-'], "");
    let kind = |n: &str| ACCOUNTS.contains(&n);
    let digits = word.bytes().all(|b| b.is_ascii_digit());
    if digits && !word.is_empty() {
        let name = name.strip_suffix("number").or_else(|| name.strip_suffix('s')).unwrap_or(&name);
        // Accounts of large clouds are 12 digits wherever they stand.
        if word.len() == 12 || word.len() >= 8 && kind(name) && between.chars().count() < 5 {
            return true;
        }
    }
    let gives = between.contains([':', '=']) && between.chars().all(|c| "\"'\\:= ".contains(c));
    // `user_id: field required` names no account.
    let quoted = between.ends_with(['"', '\'']);
    gives
        && word != "null"
        && (name.strip_suffix("id").is_some_and(kind) && (quoted || word.contains(|c: char| c.is_ascii_digit()))
            || kind(&name) && quoted)
}

fn is_account(word: &str) -> bool {
    let Some((kind, id)) = word.split_once(['_', '-']) else { return false };
    let count = |f: fn(&u8) -> bool| id.bytes().filter(f).count();
    let (digits, upper) = (count(u8::is_ascii_digit), count(u8::is_ascii_uppercase));
    // Not words, as in `user_message_too_long` and `team-model-v2`.
    let random = if id.contains(['_', '-']) {
        id.len() >= 16 && (upper > 0 && count(u8::is_ascii_lowercase) > 0 || digits >= 6)
    } else {
        id.len() >= 16 || digits > 0 || upper > 0 && count(u8::is_ascii_lowercase) > 0
    };
    ACCOUNTS.contains(&&*kind.to_ascii_lowercase()) && id.len() >= 6 && random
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
            ("Project `proj_AbC123xyz789QrSt` has no access", "Project `[id]` has no access"),
            ("proj_Ab-C123_xyz789QrSt", "[id]"),
            ("org-123e4567-e89b-12d3-a456-426614174000", "[id]"),
            ("project_number:123456789012", "project_number:[id]"),
            ("projects/1234567890/locations/x", "projects/[id]/locations/x"),
            ("arn:aws:bedrock:us-east-1:123456789012:model/x", "arn:aws:bedrock:us-east-1:[id]:model/x"),
            ("account 99887766 has no credit", "account [id] has no credit"),
            (r#"{"user":"user-77","org": "acme"}"#, r#"{"user":"[id]","org": "[id]"}"#),
            // What a person needs to repair a setting.
            ("user_id: field required", "user_id: field required"),
            ("tool user_input_2 is not defined", "tool user_input_2 is not defined"),
            ("unknown model team-model-v2", "unknown model team-model-v2"),
            ("limit 10000000 tokens, account 429", "limit 10000000 tokens, account 429"),
        ] {
            assert_eq!(without_accounts(text), want);
        }
    }

    #[test]
    fn what_nobody_sees_does_not_keep_a_key_from_being_hidden() {
        for sign in ['\u{200b}', '\u{202e}', '\u{2060}'] {
            let raw = format!("bad key sk-or{sign}-v1-abcdefghijklmnopqrstuvwxyz of org{sign}-a1B2c3D4");
            let told = told("Provider returned error", &serde_json::json!({"metadata": {"raw": raw}}));
            assert!(told.contains("bad key") && !told.contains("abcdefgh") && !told.contains("a1B2"), "{told}");
        }
    }
}
