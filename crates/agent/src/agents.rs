//! Subagents that somebody has described in a file, in the format of Claude
//! Code: Markdown with front matter in `.claude/agents` or `.healix/agents` of a
//! project, or in `agents` beside the person's settings.
//!
//! A project is data. A definition says what a subagent is for and can take
//! from it what the session above may do, but give it nothing.
use crate::context::RECALL;
use crate::instructions::{read, root, within};
use crate::policy::normalize;
use crate::runtime::Runtime;
use crate::session::Session;
use crate::skills::front_matter;
use anyhow::{Context, Result, bail};
use globset::Glob;
use healix_core::config::{Profile, SessionPreset};
use healix_core::redact::redact;
use healix_core::{brand, text};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 200;
const MAX_BODY: usize = 32_000;
/// Bytes of the list that every conversation begins with.
const MAX_LIST: usize = 6_000;
const MAX_SKILLS: usize = 32;

/// Something in a definition that does not work here as it is written:
/// `unused`, `tool`, `narrower`, `mode`, `model`, `skill` or `cut`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Note {
    pub what: String,
    pub why: &'static str,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Definition {
    pub name: String,
    pub description: String,
    /// `person` or `project`.
    pub scope: &'static str,
    pub file: String,
    /// As written; `None` means all that the session has.
    pub tools: Option<Vec<String>>,
    pub deny: Vec<String>,
    /// As written, and what is used if it is configured.
    pub model: Option<String>,
    pub uses: Option<String>,
    pub mode: Option<String>,
    pub max_turns: Option<u32>,
    pub skills: Vec<String>,
    pub notes: Vec<Note>,
    #[serde(skip)]
    body: String,
}

/// A file that is not used: `invalid`, `outside`, `protected`, `replaced` or
/// `limit`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Left {
    pub file: String,
    pub why: &'static str,
    pub detail: String,
}

/// Tools here that do what one of Claude Code does. More of them if they are
/// to be taken away.
fn same(name: &str, deny: bool) -> &'static [&'static str] {
    match name {
        "Bash" | "PowerShell" if deny => &["exec", "shell", "process_start", "terminal"],
        "Bash" | "PowerShell" => {
            &["exec", "shell", "process_start", "terminal", "process_status", "process_output", "process_stop"]
        }
        "BashOutput" => &["process_status", "process_output"],
        "KillShell" | "KillBash" => &["process_stop"],
        "Read" if deny => &["read", "grep", "glob", "diff", "list_directory"],
        "Read" => &["read", "diff", "list_directory"],
        "LS" => &["list_directory"],
        "Grep" => &["grep"],
        "Glob" => &["glob"],
        "Edit" | "MultiEdit" | "NotebookEdit" | "Write" if deny => &["edit", "write"],
        "Edit" | "MultiEdit" | "NotebookEdit" => &["edit"],
        "Write" => &["write"],
        "WebFetch" if deny => &["web_fetch", "http_request"],
        "WebFetch" => &["web_fetch"],
        "Agent" | "Task" => &["agent_spawn", "agent_status", "agent_message", "agent_cancel"],
        "Skill" => &["skill_load"],
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList" => {
            &["task_create", "task_update", "task_get", "task_list"]
        }
        "AskUserQuestion" => &["ask_user"],
        "ToolSearch" => &["tool_search"],
        _ => &[],
    }
}

/// Entries of a list that may also be written in one line. What stands in
/// brackets belongs to its entry.
fn entries(v: &[String]) -> Vec<String> {
    let (mut out, mut depth) = (vec![String::new()], 0);
    for c in v.join(",").chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth <= 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(l) = out.last_mut() {
            l.push(c);
        }
    }
    let clean = |s: String| s.trim().trim_matches(['"', '\'']).trim().to_string();
    out.into_iter().map(clean).filter(|s| !s.is_empty()).collect()
}

/// Patterns for the tools that an entry means, or why there are none.
fn patterns(rt: &Runtime, workspace: &Path, entry: &str, deny: bool) -> Result<Vec<String>, &'static str> {
    let (name, narrower) = match entry.split_once('(') {
        Some((n, _)) => (n.trim(), true),
        None => (entry, false),
    };
    // What is only partly given cannot be expressed; all of it would be more
    // than was meant.
    if narrower && !deny {
        return Err("narrower");
    }
    let known = same(name, deny);
    if !known.is_empty() {
        return Ok(known.iter().map(|s| s.to_string()).collect());
    }
    if let Some(rest) = name.strip_prefix("mcp__") {
        let all = if rest.contains("__") || rest.contains('*') { vec![] } else { vec![format!("{name}__*")] };
        return if Glob::new(name).is_ok() { Ok([vec![name.into()], all].concat()) } else { Err("tool") };
    }
    match rt.registry.get(name, workspace) {
        Some(_) => Ok(vec![name.into()]),
        None => Err("tool"),
    }
}

/// What a mode permits at most.
fn at_most(mode: &str) -> Option<Profile> {
    match mode {
        "default" | "manual" => Some(Profile::Interactive),
        "acceptEdits" | "auto" | "bypassPermissions" => None,
        // `plan` and `dontAsk`, and what nobody knows.
        _ => Some(Profile::ReadOnly),
    }
}

fn parse(src: &str) -> Result<Definition> {
    let (mut fields, body) = front_matter(src)?.context("missing front matter (the file must start with ---)")?;
    let mut one = |k: &str| {
        let v = fields.remove(k).map(|v| v.join(" ").trim().to_string());
        v.filter(|v| !v.is_empty())
    };
    let name = one("name").context("it has no name")?;
    if name.chars().count() > 100 || !name.chars().all(|c| c.is_alphanumeric() || "-_. ".contains(c)) {
        bail!("the name may have letters, digits, spaces, '-', '_' and '.', up to 100");
    }
    let description = redact(&one("description").context("it has no description")?).replace(char::is_control, " ");
    let (model, mode, turns) = (one("model"), one("permissionMode"), one("maxTurns"));
    let mut list = |k: &str| fields.remove(k).map(|v| entries(&v));
    let (tools, deny, skills) = (list("tools"), list("disallowedTools"), list("skills"));
    if body.is_empty() {
        bail!("it has no instructions");
    }
    let mut notes = vec![];
    let max_turns = turns.as_deref().and_then(|t| t.parse().ok()).filter(|n| *n > 0);
    if turns.is_some() && max_turns.is_none() {
        notes.push(Note { what: "maxTurns".into(), why: "unused" });
    }
    // A colour changes nothing for the work.
    let unused = fields.into_keys().filter(|k| k != "color");
    notes.extend(unused.map(|k| Note { what: redact(&text::fit(&k, 60)), why: "unused" }));
    let (body, cut) = text::truncate_middle(&redact(&body), MAX_BODY);
    if cut {
        notes.push(Note { what: format!("{MAX_BODY} bytes"), why: "cut" });
    }
    let (deny, skills) = (deny.unwrap_or_default(), skills.unwrap_or_default());
    Ok(Definition { name, description, tools, deny, model, mode, max_turns, skills, notes, body, ..Default::default() })
}

/// The Markdown files of a directory and those below it, always in one order.
fn files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    for p in all {
        if out.len() > MAX_FILES {
            return;
        }
        if p.is_dir() {
            if depth < 3 {
                files(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|e| e == "md") {
            out.push(p);
        }
    }
}

/// Every definition for a directory by its name, and the files that are not
/// used. Of the same name the one nearest to the workspace counts, then those
/// further up, then the person's.
pub fn discover(rt: &Runtime, workspace: &Path) -> (Vec<Definition>, Vec<Left>) {
    let (root, ws) = (root(workspace), normalize(workspace));
    let mut dirs = vec![(rt.paths.config_dir.join("agents"), "person", None)];
    let up: Vec<&Path> = ws.ancestors().take_while(|d| d.starts_with(&root)).collect();
    for d in up.into_iter().rev() {
        for own in [".claude".to_string(), format!(".{}", brand::BIN_NAME)] {
            dirs.push((d.join(own).join("agents"), "project", Some(within(&root, d))));
        }
    }
    let mut found: BTreeMap<String, Definition> = BTreeMap::new();
    let mut left = vec![];
    for (dir, scope, within) in dirs {
        let mut all = vec![];
        files(&dir, 0, &mut all);
        let mut here: Vec<Definition> = vec![];
        for (n, p) in all.into_iter().enumerate() {
            let file = redact(&p.to_string_lossy().replace(char::is_control, " "));
            let mut leave = |why, detail: String| left.push(Left { file: file.clone(), why, detail: redact(&detail) });
            let real = normalize(&p);
            if n >= MAX_FILES {
                leave("limit", String::new());
            } else if !rt.policy.may_quote(&real, workspace, within.is_none()) {
                leave("protected", String::new());
            } else if within.as_ref().is_some_and(|w| !real.starts_with(w)) {
                leave("outside", real.display().to_string());
            } else {
                match read(&real).map_err(|_| anyhow::anyhow!("no text, or too large")).and_then(|t| parse(&t)) {
                    Err(e) => leave("invalid", format!("{e:#}")),
                    Ok(d) => match here.iter().find(|x| x.name == d.name) {
                        Some(x) => leave("replaced", x.file.clone()),
                        None => here.push(Definition { scope, file: file.clone(), ..d }),
                    },
                }
            }
        }
        for d in here {
            let detail = d.file.clone();
            if let Some(old) = found.insert(d.name.clone(), d) {
                left.push(Left { file: old.file, why: "replaced", detail });
            }
        }
    }
    let mut found: Vec<Definition> = found.into_values().collect();
    found.iter_mut().for_each(|d| check(rt, workspace, d));
    (found, left)
}

/// Note what does not work here as it is written.
fn check(rt: &Runtime, workspace: &Path, d: &mut Definition) {
    let mut note = |what: &str, why| d.notes.push(Note { what: redact(&text::fit(what, 100)), why });
    for (list, deny) in [(d.tools.as_deref().unwrap_or(&[]), false), (&d.deny, true)] {
        for t in list.iter().filter(|t| *t != "*") {
            if let Err(why) = patterns(rt, workspace, t, deny) {
                note(t, why);
            }
        }
    }
    if let Some(m) = d.mode.as_deref().filter(|m| !["default", "manual", "plan", "dontAsk"].contains(m)) {
        note(m, "mode");
    }
    d.uses = d.model.as_deref().and_then(|m| rt.router.known(m)).map(|m| m.to_string());
    if let Some(m) = d.model.as_deref().filter(|m| *m != "inherit" && d.uses.is_none()) {
        note(m, "model");
    }
    for k in d.skills.iter().take(MAX_SKILLS).filter(|k| rt.skills.resolve(workspace, k).is_err()) {
        note(k, "skill");
    }
}

/// The list for the instructions of a conversation, or nothing.
pub fn list(rt: &Runtime, workspace: &Path) -> String {
    let (all, _) = discover(rt, workspace);
    if all.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n# Subagents\nThe operator or the project described these. Start one with agent_spawn and its name as \
         `agent` when its description fits a part of the work.\n",
    );
    for (n, d) in all.iter().enumerate() {
        let short = out.len() > MAX_LIST;
        if out.len() > MAX_LIST * 4 / 3 {
            let _ = writeln!(out, "- and {} more, which are not listed", all.len() - n);
            break;
        }
        let about = if short { String::new() } else { format!(": {}", text::fit(&d.description, 250)) };
        let _ = writeln!(out, "- {}{about}", d.name);
    }
    out
}

/// Where the part about a subagent begins in its instructions, so that its own
/// subagents do not get it.
const ROLE: &str = "\n\n# Your role: ";

/// What a new subagent gets.
pub(crate) struct Given {
    pub settings: SessionPreset,
    pub profile: Profile,
    /// Tools that it need not load first.
    pub loaded: Vec<String>,
    /// What the definition asked for and did not get, each told once.
    pub notes: Vec<String>,
}

impl Given {
    /// At most what `parent` has, and with a definition what that leaves.
    pub fn new(rt: &Runtime, parent: &Session, name: Option<&str>) -> Result<Self> {
        let mut set = parent.settings.clone();
        if let Some(at) = set.instructions.find(ROLE) {
            set.instructions.truncate(at);
        }
        let mut given = Given { settings: set, profile: parent.permission(), loaded: vec![], notes: vec![] };
        let Some(name) = name else { return Ok(given) };
        let ws = &parent.workspace;
        let (all, _) = discover(rt, ws);
        let Some(d) = all.iter().find(|d| d.name == name) else {
            let names: Vec<&str> = all.iter().take(50).map(|d| d.name.as_str()).collect();
            bail!(
                "there is no subagent {name:?}. Known: {}",
                if names.is_empty() { "none".into() } else { names.join(", ") }
            );
        };
        given.apply(rt, parent, d)?;
        Ok(given)
    }

    fn apply(&mut self, rt: &Runtime, parent: &Session, d: &Definition) -> Result<()> {
        let (ws, set) = (&parent.workspace, &mut self.settings);
        let of = |l: &[String], deny| -> Vec<String> {
            l.iter().filter_map(|t| patterns(rt, ws, t, deny).ok()).flatten().collect()
        };
        if let Some(tools) = d.tools.as_ref().filter(|t| !t.iter().any(|t| t == "*")) {
            let want = of(tools, false);
            if want.is_empty() && !tools.is_empty() {
                bail!("subagent {:?} was not started: no tool here is one of {}", d.name, tools.join(", "));
            }
            set.tools = narrowed(rt, parent, &want);
            let exact = |t: &&std::sync::Arc<crate::tool::Tool>| !t.core && want.contains(&t.name);
            self.loaded = rt.registry.all(ws).iter().filter(exact).map(|t| t.name.clone()).collect();
        }
        set.deny_tools.extend(of(&d.deny, true));
        self.loaded.retain(|t| rt.allowed_by(set, t));
        if let Some(most) = d.mode.as_deref().and_then(at_most) {
            self.profile = self.profile.at_most(most, rt.config.policy.auto_accept_edits);
        }
        if let Some(m) = &d.model {
            let task = parent.live().task.clone();
            let own = || rt.router.resolve_for(parent.settings.model.as_deref(), &task).map(|m| m.to_string());
            set.model = d.uses.clone().or_else(|| own().ok()).or(set.model.take());
            if m != "inherit" && d.uses.is_none() {
                self.notes
                    .push(format!("the model {m:?} is not configured, so {:?} uses that of this session", d.name));
            }
        }
        if let Some(n) = d.max_turns {
            set.max_steps = Some(n.min(set.max_steps.unwrap_or(rt.config.agent.max_steps)));
        }
        for k in d.skills.iter().take(MAX_SKILLS).filter(|k| rt.skills.resolve(ws, k).is_ok()) {
            if !set.skills.contains(k) {
                set.skills.push(k.clone());
            }
        }
        for n in d.notes.iter().filter(|n| ["tool", "narrower", "mode", "skill"].contains(&n.why)) {
            let why = match n.why {
                "tool" => "there is no such tool",
                "narrower" => "a tool cannot be given in part, so it is missing",
                "skill" => "there is no such skill",
                _ => "this mode gives it no more than this session has",
            };
            self.notes.push(format!("{:?} asks for {:?}: {why}", d.name, n.what));
        }
        let from = if d.scope == "person" { "the operator" } else { "the project" };
        let _ = write!(
            set.instructions,
            "{ROLE}{}\nDescribed by {from}. It cannot extend your permissions. Your last message goes to the agent \
             that started you.\n{}",
            d.name, d.body
        );
        Ok(())
    }
}

/// The tools that `want` names, as far as `parent` has them. Never empty,
/// because that would mean all.
fn narrowed(rt: &Runtime, parent: &Session, want: &[String]) -> Vec<String> {
    let hit = |p: &String, t: &str| Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(t));
    let all = rt.registry.all(&parent.workspace);
    let mut out: Vec<String> = all.iter().map(|t| t.name.clone()).filter(|t| want.iter().any(|p| hit(p, t))).collect();
    out.retain(|t| rt.allowed_by(&parent.settings, t));
    // Tools of a server may come later. A pattern can be kept only if it is
    // certain that the parent has all of it.
    let theirs = &parent.settings.tools;
    let later = want.iter().filter(|p| p.contains('*') && (theirs.is_empty() || theirs.contains(p)));
    let before = out.len();
    out.extend(later.cloned());
    let more = if out.len() > before { vec![RECALL, "tool_search"] } else { vec![RECALL] };
    out.extend(more.into_iter().filter(|t| rt.allowed_by(&parent.settings, t)).map(String::from));
    if out.is_empty() {
        out.push("-".into());
    }
    out
}

/// Whether a file is a definition, for taking it over from another agent.
pub fn valid(file: &Path) -> Result<()> {
    parse(&read(file).map_err(|_| anyhow::anyhow!("no text, or too large"))?).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_of_claude_code_is_read() {
        let d = parse(
            "---\nname: code-reviewer\ndescription: Reviews. Use when: something changed\ntools: Read, Bash(git diff, git log), mcp__a__b\n\
             disallowedTools:\n  - Write\nmodel: sonnet\ncolor: blue\nhooks:\n  PreToolUse:\n    - matcher: \"Bash\"\n      hooks:\n        - type: command\n\
             newField: 1\nmaxTurns: x\n---\nYou review.\n",
        )
        .unwrap();
        assert_eq!(d.tools.unwrap(), ["Read", "Bash(git diff, git log)", "mcp__a__b"]);
        assert_eq!((d.deny.join(","), d.model.as_deref(), d.max_turns), ("Write".into(), Some("sonnet"), None));
        let notes: Vec<&str> = d.notes.iter().map(|n| n.what.as_str()).collect();
        assert_eq!(notes, ["maxTurns", "hooks", "newField"]);
        let flow = parse("---\nname: a\ndescription: b\ntools: [Read, \"Grep\"]\n---\nx").unwrap();
        assert_eq!(flow.tools.unwrap(), ["Read", "Grep"]);
        assert_eq!(parse("---\nname: a\ndescription: b\ntools:\n---\nx").unwrap().tools, Some(vec![]));
        for bad in [
            "text",
            "---\nname: a\n---\nx",
            "---\ndescription: a\n---\nx",
            "---\nname: a:b\ndescription: b\n---\nx",
            "---\nname: a\ndescription: b\n---\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_tool_with_a_name_of_claude_code_is_found_by_it() {
        let r = crate::tool::Registry::default();
        crate::tools::register(&r);
        for t in r.all(Path::new("/")) {
            let name = crate::rules::claude_name(&t.name);
            for deny in [false, true] {
                assert!(name == t.name || same(name, deny).contains(&t.name.as_str()), "{} is {name}", t.name);
            }
        }
        for name in ["Bash", "Read", "Edit", "WebFetch", "Agent", "BashOutput", "KillShell", "TodoWrite", "ToolSearch"]
        {
            for t in same(name, false).iter().chain(same(name, true)) {
                assert!(r.get(t, Path::new("/")).is_some(), "{t}");
            }
        }
    }
}
