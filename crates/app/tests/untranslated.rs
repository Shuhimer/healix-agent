//! A sentence written straight into the program, in place of a key of the
//! locales, is found here.
use std::path::{Path, PathBuf};

/// Calls whose text reaches a person.
const CALLS: &[&str] = &[
    "println!(",
    "eprintln!(",
    "bail!(",
    "anyhow!(",
    "ensure!(",
    ".context(",
    ".with_context(",
    "ok_or(",
    "ok_or_else(",
    "RpcError::new(",
    "ConnectError::new(",
    "Exit(",
];

/// Where a person meets what is written: the programs, the conversation, the
/// dashboard and what the daemon refuses.
const DIRS: &[&str] = &["app/src", "tui/src", "server/src", "agent/src", "ops/src", "client/src", "platform/src"];

/// Sentences that stay in English: what a model reads, and faults that only a
/// broken program meets.
const STAYS: &[&str] = &[
    // What a model reads when its tool refuses.
    "this is the current session",
    "session {} has more permissions than this one",
    "a subagent cannot hand work off; report what remains as your result",
    "work cannot be delegated any deeper",
    "{} was changed meanwhile",
    // Only a broken client meets these.
    "sub is required",
    "not valid JSON",
    "the first request must be hello",
    "request_id was used for something else",
    // Read by the model when its tool fails.
    "the tool crashed: {e}",
    "timed out after {}s",
    "there is no shell tool",
    "subagents cannot be nested deeper than {MAX_DEPTH} levels",
    "{ours} subagents of this session are already running; wait for one to finish",
    "{all} subagents are running for all sessions together; do this part yourself",
    "cancelled before MCP server {name} was connected; nothing was asked of it",
    "cancelled while waiting for MCP server {server}; it may have carried out {tool} already",
    "cancelled while waiting for the MCP server",
    "this session has no subagent {id:?}",
    "no shell is installed",
    // A problem of a list that the daemon writes as one text.
    "the name does not fit provider rules",
    "invalid input schema: {e}",
    "subagent {:?} was not started: no tool here is one of {}",
    "subagent {:?} was not started: this session has none of its tools ({})",
    // Written into the audit and events about a hook.
    "the variable {v} is not given to hooks of a project; the event was not sent",
    "the answer is longer than {MAX_ANSWER} bytes",
    "the answer is no JSON object",
    "the header {k} has a value that cannot be sent",
    // Kept as the last result of a monitor or notification, which is data.
    "closed without sending {want:?}",
    "not a check that can be repeated",
    "{} holds more than {MAX} files; watch a smaller directory",
    "the channel is no longer configured",
    "no answer within 30s",
    // Read by the model when a tool about processes fails.
    "the limit of {max} background processes is reached; stop one first",
    "standard input of {id} is closed",
    // Faults of the system, met by whoever looks after the service.
    "control characters cannot be written to a service definition: {s:?}",
    "{} is not valid UTF-8 and cannot be written to a service definition",
    "filesystem operation did not finish within {}s",
    "starting the daemon",
    "connecting to the Service Control Manager",
    "opening the service (is it installed, and is this an elevated prompt?)",
    "installing a service requires an elevated prompt",
    "not started by the Service Control Manager",
];

/// Files whose refusals only the model reads: what a tool answers it with, and
/// what another agent answers, which is handed to it.
const FOR_THE_MODEL: &[&str] = &["agent/src/tools/", "agent/src/a2a.rs", "ops/src/tools.rs"];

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

/// The text of a call: what stands first, after a code or a condition, or in
/// the `format!` of a closure.
fn text_of(call: &str, rest: &str) -> Option<String> {
    let mut rest = rest.trim_start();
    let code_first = ["RpcError::new(", "ConnectError::new(", "Exit(", "ensure!("];
    if code_first.contains(&call) && !rest.starts_with('"') {
        rest = rest.split_once(',')?.1.trim_start();
    }
    for wrapper in ["||", "format!(", "anyhow::anyhow!(", "anyhow!(", "Exit("] {
        rest = rest.strip_prefix(wrapper).unwrap_or(rest).trim_start();
    }
    literal(rest)
}

/// A string that begins here.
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
        let name = f.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        if FOR_THE_MODEL.iter().any(|m| name.starts_with(m)) {
            continue;
        }
        let src = std::fs::read_to_string(&f).unwrap();
        // Tests of a file stand at its end.
        let src = src.split("#[cfg(test)]\nmod ").next().unwrap();
        for call in CALLS {
            for (at, _) in src.match_indices(call) {
                let Some(text) = text_of(call, &src[at + call.len()..]) else { continue };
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
