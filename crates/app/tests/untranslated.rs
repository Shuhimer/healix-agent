//! A sentence written straight into the program, in place of a key of the
//! locales, is found here.
use std::path::{Path, PathBuf};

/// Calls whose text reaches a person.
const CALLS: &[&str] = &["println!(", "eprintln!(", "bail!(", "anyhow!(", ".context(", ".with_context(|| format!("];

/// Where a person meets what is written: the programs, the conversation, the
/// dashboard and what the daemon refuses.
const DIRS: &[&str] = &["app/src", "tui/src", "server/src"];

/// Sentences that stay in English: what a model reads, and faults that only a
/// broken program meets.
const STAYS: &[&str] = &[
    // What a model reads when its tool refuses.
    "this is the current session",
    "session {} has more permissions than this one",
    "a subagent cannot hand work off; report what remains as your result",
    "work cannot be delegated any deeper",
    // Only a broken client sends a request without it.
    "sub is required",
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for f in std::fs::read_dir(dir).unwrap() {
        let p = f.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The text of a call, if it begins with one written in place.
fn literal(rest: &str) -> Option<String> {
    let rest = rest.trim_start().strip_prefix('"')?;
    let (mut s, mut escaped) = (String::new(), false);
    for c in rest.chars() {
        match c {
            '"' if !escaped => return Some(s),
            _ => {}
        }
        escaped = c == '\\' && !escaped;
        s.push(c);
    }
    None
}

/// Three English words in a row, apart from what is put in and code.
fn sentence(s: &str) -> bool {
    let (mut plain, mut inside) = (String::new(), 0);
    for c in s.replace("\\n", " ").chars() {
        match c {
            '{' => inside += 1,
            '}' => {
                inside -= 1;
                plain.push_str(" . ");
            }
            _ if inside == 0 => plain.push(c),
            _ => {}
        }
    }
    let plain: Vec<&str> = plain.split('`').step_by(2).collect();
    let mut row = 0;
    plain.join(" . ").split_whitespace().any(|w| {
        let w = w.trim_end_matches([':', ';', ',']);
        row = if w.len() > 1 && w.chars().all(|c| c.is_ascii_alphabetic() || c == '\'') { row + 1 } else { 0 };
        row >= 3
    })
}

#[test]
fn sentences_for_people_have_keys() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut all = vec![];
    for d in DIRS {
        files(&crates.join(d), &mut all);
    }
    let mut found = vec![];
    for f in all {
        let src = std::fs::read_to_string(&f).unwrap();
        // Tests of a file stand at its end.
        let src = src.split("#[cfg(test)]\nmod ").next().unwrap();
        for call in CALLS {
            for (at, _) in src.match_indices(call) {
                let Some(text) = literal(&src[at + call.len()..]) else { continue };
                if sentence(&text) && !STAYS.contains(&text.as_str()) {
                    let line = src[..at].matches('\n').count() + 1;
                    found.push(format!("{}:{line}: {text}", f.strip_prefix(crates).unwrap().display()));
                }
            }
        }
    }
    assert!(found.is_empty(), "text for people without a key in the locales:\n{}", found.join("\n"));
}

#[test]
fn every_sentence_that_the_daemon_names_has_its_words() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut all = vec![];
    files(crates, &mut all);
    for f in all.iter().filter(|f| f.components().any(|c| c.as_os_str() == "src")) {
        let src = std::fs::read_to_string(f).unwrap();
        for (at, call) in src.match_indices("Said::new(") {
            let Some(key) = literal(&src[at + call.len()..]) else { continue };
            assert_ne!(healix_core::Lang::Ko.t(&key), key, "{}: {key}", f.display());
        }
    }
}

#[test]
fn the_search_knows_a_sentence_from_a_name() {
    assert!(sentence("the daemon is not running"));
    assert!(sentence("no task {id:?} was found here"));
    for s in ["{name}: {}", "git {}", "`session undo` {x}", "text/plain; charset=utf-8", "\\n  {}"] {
        assert!(!sentence(s), "{s}");
    }
}
