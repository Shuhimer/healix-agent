//! Every reason for a request that the program words itself has a text in the
//! client, so that a new one is not shown in English without anyone noticing.
use healix_core::Lang;
use regex::Regex;

const SOURCES: &[(&str, &str)] = &[
    ("command.rs", include_str!("../src/command.rs")),
    ("command/words.rs", include_str!("../src/command/words.rs")),
    ("command/cmdlets.rs", include_str!("../src/command/cmdlets.rs")),
    ("command/programs.rs", include_str!("../src/command/programs.rs")),
    ("tools/named.rs", include_str!("../src/tools/named.rs")),
    ("policy.rs", include_str!("../src/policy.rs")),
    ("tools/files.rs", include_str!("../src/tools/files.rs")),
    ("tools/net.rs", include_str!("../src/tools/net.rs")),
    ("tools/exec.rs", include_str!("../src/tools/exec.rs")),
    ("mcp.rs", include_str!("../src/mcp.rs")),
    ("a2a.rs", include_str!("../src/a2a.rs")),
    ("server/tools.rs", include_str!("../../server/src/tools.rs")),
    ("ops/tools.rs", include_str!("../../ops/src/tools.rs")),
];

/// The places where a source words a reason.
const PLACES: &[&str] = &[
    r#"\bbecause\(\s*(?:format!\(\s*)?"([^"]*)""#,
    r#"\breason(?: =|:) (?:format!\(\s*)?"([^"]*)""#,
    r#"\blet reason = "([^"]*)""#,
    // A pair of risk and reason; what `Assessment::new` takes is a summary.
    r#"[\s{]\(Risk::R\d, (?:format!\(\s*)?"([^"]*)""#,
];
/// In the classification of commands there are more forms.
const COMMAND: &[&str] = &[
    r#"\b(?:read|ask)\(\s*(?:&format!\(\s*)?"([^"]*)""#,
    r#"format!\(\s*"([^"]*)""#,
    r#""([^"]*)"\.(?:into|to_string)\(\)"#,
    r#"\{ \(Risk::R\d, "([^"]*)""#,
];
/// What reads the words of a command says why it does not follow them.
const READER: &[&str] = &[
    r#"\b(?:Err|floor|ask)\(\s*(?:format!\(\s*)?"([^"]*)""#,
    r#"=> format!\(\s*"([^"]*)""#,
    r#""([^"]*)"\.(?:into|to_string)\(\)"#,
    r#"let why = format!\("([^"]*)""#,
];

/// Matched above but no reason for a request: names, and reasons to refuse.
const OTHER: &[&str] = &[
    "",
    "{f}=",
    // The phrase is that of the caller.
    "{name}: {why}",
    "forbidden: {}",
    "{reason}; {why}",
    "{reason}; it needs approval, and the mode dontAsk is set",
    "tool {tool} is disabled by the operator",
    "{} is on the denied path list",
    "{} belongs to {} itself",
    "{} is outside the readable directories",
    "the permission rules cannot be read: {e}",
    "the rule {r} forbids it",
];

#[test]
fn every_worded_reason_is_translated() {
    let hole = Regex::new(r"\{[^}]*\}").unwrap();
    let mut seen = 0;
    for (name, source) in SOURCES {
        let source = source.split("#[cfg(test)]").next().unwrap();
        let more: &[&str] = match *name {
            "command.rs" => COMMAND,
            "command/words.rs" | "command/programs.rs" | "command/cmdlets.rs" | "tools/named.rs" => READER,
            _ => &[],
        };
        for place in PLACES.iter().chain(more) {
            for found in Regex::new(place).unwrap().captures_iter(source) {
                let text = &found[1];
                if OTHER.contains(&text) {
                    continue;
                }
                let shown = hole.replace_all(text, "R3");
                assert_ne!(Lang::Ko.reason(&shown), shown, "{name}: no text in crates/core/locales for {text:?}");
                seen += 1;
            }
        }
    }
    assert!(seen > 60, "the places are not found any more: {seen}");
}
