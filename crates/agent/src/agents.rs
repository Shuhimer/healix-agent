//! Subagents that somebody has described in a file, in the format of Claude
//! Code: Markdown with front matter in `.claude/agents` or `.healix/agents` of a
//! project, or in `agents` beside the person's settings.
//!
//! A project is data. A definition says what a subagent is for and can take
//! from it what the session above may do, but give it nothing.
use crate::aside::{self, aside};
use crate::context::RECALL;
use crate::instructions::{marked, ours, read, root, tame, visible, within};
use crate::policy::normalize;
use crate::runtime::Runtime;
use crate::session::Session;
use crate::skills::{Skill, Skills, front_matter};
use anyhow::{Context, Result, bail};
use globset::Glob;
use healix_core::config::{Profile, SessionPreset};
use healix_core::i18n::Said;
use healix_core::redact::redact;
use healix_core::{brand, text};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Of the person and of a project each: definitions, and whatever else is in
/// their directories.
const MAX_FILES: usize = 200;
const MAX_ENTRIES: usize = 5_000;
const MAX_DIRS: usize = 200;
/// Entries of one list in a definition, and notes about it.
const MAX_LISTED: usize = 200;
const MAX_NOTES: usize = 20;
const MAX_BODY: usize = 32_000;
/// Bytes of the list that every conversation begins with.
const MAX_LIST: usize = 6_000;
const MAX_SKILLS: usize = 32;

/// Something in a definition that does not work here as it is written:
/// `unused`, `tool`, `narrower`, `whole`, `mode`, `model`, `skill`, `cut` or
/// `hides`.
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

/// What is not used: `invalid`, `outside`, `protected`, `replaced`, `owner`,
/// `link` or `limit`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Left {
    pub file: String,
    pub why: &'static str,
    pub detail: String,
    /// The name and values of the sentence in `detail`, for a client with
    /// another language.
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    pub say: serde_json::Value,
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
        "WebSearch" => &["web_search"],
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
    out.into_iter().map(clean).filter(|s| !s.is_empty()).take(MAX_LISTED).collect()
}

/// Patterns for the tools that an entry means, or why there are none.
fn patterns(rt: &Runtime, workspace: &Path, entry: &str, deny: bool) -> Result<Vec<String>, &'static str> {
    let (name, narrower) = match entry.split_once('(') {
        Some((n, _)) => (n.trim(), true),
        None => (entry, false),
    };
    if name == "*" {
        return Ok(vec!["*".into()]);
    }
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
    let (mut fields, body) = front_matter(src)?.context(Said::new("e.agent_no_front_matter"))?;
    let mut one = |k: &str| {
        let v = fields.remove(k).map(|v| v.join(" ").trim().to_string());
        v.filter(|v| !v.is_empty())
    };
    let name = one("name").context(Said::new("e.agent_no_name"))?;
    if name.chars().count() > 100 || !name.chars().all(|c| c.is_alphanumeric() || "-_. ".contains(c)) {
        bail!(Said::new("e.agent_name_chars"));
    }
    let description = one("description").context(Said::new("e.agent_no_description"))?;
    let description = tame(&redact(&text::fit(&visible(&description), 2000)).replace(char::is_control, " "));
    let (model, mode, turns) = (one("model"), one("permissionMode"), one("maxTurns"));
    let mut list = |k: &str| fields.remove(k).map(|v| entries(&v));
    let (tools, deny, skills) = (list("tools"), list("disallowedTools"), list("skills"));
    if body.is_empty() {
        bail!(Said::new("e.agent_no_instructions"));
    }
    let mut notes = vec![];
    let max_turns = turns.as_deref().and_then(|t| t.parse().ok()).filter(|n| *n > 0);
    if turns.is_some() && max_turns.is_none() {
        notes.push(Note { what: "maxTurns".into(), why: "unused" });
    }
    // A colour changes nothing for the work.
    let unused = fields.into_keys().filter(|k| k != "color");
    notes.extend(unused.map(|k| Note { what: redact(&text::fit(&k, 60)), why: "unused" }));
    let (body, cut) = text::truncate_middle(&redact(&visible(&body)), MAX_BODY);
    if cut {
        notes.push(Note { what: format!("{MAX_BODY} bytes"), why: "cut" });
    }
    let (deny, skills) = (deny.unwrap_or_default(), skills.unwrap_or_default());
    Ok(Definition { name, description, tools, deny, model, mode, max_turns, skills, notes, body, ..Default::default() })
}

/// What one search for definitions has found and may still look at.
struct Search {
    files: Vec<PathBuf>,
    more: usize,
    entries: usize,
    dirs: usize,
    left: Vec<Left>,
}

impl Search {
    fn new() -> Self {
        Self { files: vec![], more: MAX_FILES, entries: MAX_ENTRIES, dirs: MAX_DIRS, left: vec![] }
    }

    fn leave(&mut self, p: &Path, why: &'static str, detail: String) {
        self.left.push(Left { file: shown(p), why, detail, say: Default::default() });
    }

    /// The Markdown files of a directory and those below it, always in one
    /// order. A linked directory could lead anywhere, also back.
    fn look(&mut self, dir: &Path, depth: usize) {
        let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut all: Vec<_> = all.take(self.entries + 1).collect();
        if all.len() > self.entries || self.dirs == 0 {
            return self.leave(dir, "limit", String::new());
        }
        (self.entries, self.dirs) = (self.entries - all.len(), self.dirs - 1);
        all.sort_by_key(|e| e.file_name());
        for e in all {
            let (p, kind) = (e.path(), e.file_type());
            if kind.as_ref().is_ok_and(|k| k.is_dir()) {
                if depth < 3 {
                    self.look(&p, depth + 1);
                }
            } else if p.extension().is_some_and(|e| e == "md") {
                if self.more == 0 {
                    return self.leave(dir, "limit", String::new());
                }
                self.more -= 1;
                self.files.push(p);
            } else if kind.is_ok_and(|k| k.is_symlink()) && p.is_dir() && self.left.len() < MAX_FILES {
                self.leave(&p, "link", String::new());
            }
        }
    }
}

fn shown(p: &Path) -> String {
    redact(&p.to_string_lossy().replace(char::is_control, " "))
}

/// [`discover`] beside the threads that serve everybody.
pub async fn known(rt: &Arc<Runtime>, workspace: &Path) -> Result<(Vec<Definition>, Vec<Left>)> {
    let (rt, ws) = (rt.clone(), workspace.to_path_buf());
    let found = aside(aside::LIMIT, "definitions", workspace, move || discover(&rt, &ws)).await;
    found.context(Said::new("e.agents_unreadable"))
}

/// The definition with this name.
pub(crate) async fn named(rt: &Arc<Runtime>, workspace: &Path, name: &str) -> Result<Definition> {
    let (all, _) = known(rt, workspace).await?;
    let names: Vec<String> = all.iter().take(50).map(|d| d.name.clone()).collect();
    all.into_iter().find(|d| d.name == name).with_context(|| {
        let names = if names.is_empty() { "none".into() } else { names.join(", ") };
        format!("there is no subagent {name:?}. Known: {names}")
    })
}

/// Every definition for a directory by its name, and the files that are not
/// used. Of the same name the one nearest to the workspace counts, then those
/// further up, then the person's.
pub fn discover(rt: &Runtime, workspace: &Path) -> (Vec<Definition>, Vec<Left>) {
    let (mut found, left) = merged([own(rt, workspace), of_project(rt, workspace)]);
    let skills = if found.iter().any(|d| !d.skills.is_empty()) { rt.skills.discover(workspace).0 } else { vec![] };
    found.iter_mut().for_each(|d| check(rt, workspace, &skills, d));
    (found, left)
}

/// The definitions of some places, of which later ones count more, and the
/// files that are not used.
pub(crate) type Found = (Vec<Vec<Definition>>, Vec<Left>);

/// Those of the person.
pub(crate) fn own(rt: &Runtime, workspace: &Path) -> Found {
    let mut s = Search::new();
    s.look(&rt.paths.config_dir.join("agents"), 0);
    let mut left = s.left;
    (vec![read_all(rt, workspace, s.files, None, &mut left)], left)
}

pub(crate) fn of_project(rt: &Runtime, workspace: &Path) -> Found {
    let (root, ws) = (root(rt, workspace), normalize(workspace));
    let mut project = Search::new();
    let mut places = vec![];
    // What is nearest is found also where there is too much.
    for d in ws.ancestors().take_while(|d| d.starts_with(&root)) {
        let inside = within(&root, d);
        for name in [format!(".{}", brand::BIN_NAME), ".claude".to_string()] {
            let dir = d.join(name).join("agents");
            let real = normalize(&dir);
            if !real.starts_with(&inside) {
                project.leave(&dir, "outside", shown(&real));
                continue;
            }
            project.look(&dir, 0);
            places.push((std::mem::take(&mut project.files), inside.clone()));
        }
    }
    let mut left = project.left;
    let all = places.into_iter().rev().map(|(all, inside)| read_all(rt, workspace, all, Some(&inside), &mut left));
    (all.collect(), left)
}

/// Those in the files of one place. `within`: what a project may not leave.
fn read_all(
    rt: &Runtime,
    workspace: &Path,
    all: Vec<PathBuf>,
    within: Option<&Path>,
    left: &mut Vec<Left>,
) -> Vec<Definition> {
    let scope = if within.is_some() { "project" } else { "person" };
    let mut here: Vec<Definition> = vec![];
    for p in all {
        let file = shown(&p);
        let mut leave = |why, detail: &str| {
            let detail = redact(&text::fit(detail, 300));
            left.push(Left { file: file.clone(), why, detail, say: Default::default() });
        };
        let real = normalize(&p);
        let free = match within {
            Some(_) => rt.policy.may_quote(&real, workspace, false),
            None => rt.policy.may_quote_own(&real),
        };
        if !free {
            leave("protected", "");
        } else if within.is_some_and(|w| !real.starts_with(w)) {
            leave("outside", &real.to_string_lossy());
        } else if within.is_some() && !ours(rt, &real, workspace) {
            leave("owner", "");
        } else {
            match read(&real).map_err(|_| anyhow::Error::new(Said::new("e.agent_unreadable"))).and_then(|t| parse(&t)) {
                Err(e) => {
                    let why = format!("{e:#}");
                    leave("invalid", &why);
                    // Its values are neither masked nor cut, so none go out if the text had to be.
                    let whole = redact(&why) == why && text::fit(&why, 300) == why;
                    let said = e.downcast_ref::<Said>().filter(|_| whole);
                    if let (Some(l), Some(s)) = (left.last_mut(), said) {
                        l.say = s.data();
                    }
                }
                Ok(d) => match here.iter().find(|x| x.name == d.name) {
                    Some(x) => leave("replaced", &x.file),
                    None => here.push(Definition { scope, file, ..d }),
                },
            }
        }
    }
    here
}

/// Of each name the last one.
fn merged(all: impl IntoIterator<Item = Found>) -> (Vec<Definition>, Vec<Left>) {
    let (places, left): (Vec<_>, Vec<_>) = all.into_iter().unzip();
    let mut left = left.concat();
    let mut found: BTreeMap<String, Definition> = BTreeMap::new();
    for here in places.into_iter().flatten() {
        for mut d in here {
            let detail = d.file.clone();
            if let Some(old) = found.get(&d.name) {
                if old.scope == "person" {
                    d.notes.insert(0, Note { what: old.file.clone(), why: "hides" });
                } else {
                    // Of two in the project only the nearest matters.
                    d.notes.extend(old.notes.iter().find(|n| n.why == "hides").cloned());
                }
            }
            if let Some(old) = found.insert(d.name.clone(), d) {
                left.push(Left { file: old.file, why: "replaced", detail, say: Default::default() });
            }
        }
    }
    (found.into_values().collect(), left)
}

/// Note what does not work here as it is written.
fn check(rt: &Runtime, workspace: &Path, skills: &[Skill], d: &mut Definition) {
    let mut note = |what: &str, why| d.notes.push(Note { what: redact(&text::fit(what, 100)), why });
    for (list, deny) in [(d.tools.as_deref().unwrap_or(&[]), false), (&d.deny, true)] {
        for t in list {
            match patterns(rt, workspace, t, deny) {
                Err(why) => note(t, why),
                Ok(_) if deny && t.contains('(') => note(t, "whole"),
                Ok(_) => {}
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
    for k in d.skills.iter().take(MAX_SKILLS).filter(|k| Skills::among(skills, k).is_err()) {
        note(k, "skill");
    }
    d.notes.truncate(MAX_NOTES);
}

/// The list for the instructions of a conversation, or nothing.
pub fn list(rt: &Runtime, workspace: &Path) -> String {
    listed([own(rt, workspace), of_project(rt, workspace)])
}

pub(crate) fn listed(all: impl IntoIterator<Item = Found>) -> String {
    let (all, _) = merged(all);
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
    /// `read_only`: it was asked for one that never changes anything.
    pub fn new(rt: &Runtime, parent: &Session, d: Option<&Definition>, read_only: bool) -> Result<Self> {
        let mut set = parent.settings.clone();
        if let Some(at) = set.instructions.find(ROLE) {
            set.instructions.truncate(at);
        }
        // What the session above was created with is no promise about this one.
        let read_only = read_only || parent.live().only_reads;
        set.permission = read_only.then_some(Profile::ReadOnly);
        let profile = set.permission.unwrap_or(parent.permission());
        let mut given = Given { settings: set, profile, loaded: vec![], notes: vec![] };
        let Some(d) = d else { return Ok(given) };
        given.apply(rt, parent, d)?;
        Ok(given)
    }

    fn apply(&mut self, rt: &Runtime, parent: &Session, d: &Definition) -> Result<()> {
        let (ws, set) = (&parent.workspace, &mut self.settings);
        let of = |l: &[String], deny| -> Vec<String> {
            l.iter().filter_map(|t| patterns(rt, ws, t, deny).ok()).flatten().collect()
        };
        let named = d.tools.as_ref().filter(|t| !t.iter().any(|t| t == "*"));
        if let Some(tools) = named {
            let want = of(tools, false);
            if want.is_empty() && !tools.is_empty() {
                bail!("subagent {:?} was not started: no tool here is one of {}", d.name, tools.join(", "));
            }
            set.tools = narrowed(rt, parent, &want);
            for t in tools {
                let some = |p: Vec<String>| p.iter().any(|p| p.contains('*') || rt.allowed_by(&parent.settings, p));
                if patterns(rt, ws, t, false).is_ok_and(|p| !some(p)) {
                    self.notes
                        .push(format!("{:?} asks for {t:?}: the session that starts it does not have it", d.name));
                }
            }
            let exact = |t: &&Arc<crate::tool::Tool>| !t.core && want.contains(&t.name);
            self.loaded = rt.registry.all(ws).iter().filter(exact).map(|t| t.name.clone()).collect();
        }
        set.deny_tools.extend(of(&d.deny, true));
        self.loaded.retain(|t| rt.allowed_by(set, t));
        if let Some(tools) = named.filter(|t| !t.is_empty()) {
            // Those that serve the others are not what it was meant for.
            let helps = |t: &str| [RECALL, "tool_search", "-"].contains(&t) && !tools.iter().any(|n| n == t);
            if !set.tools.iter().any(|t| !helps(t) && (t.contains('*') || rt.allowed_by(set, t)))
                || set.deny_tools.iter().any(|t| t == "*")
            {
                bail!(
                    "subagent {:?} was not started: this session has none of its tools ({})",
                    d.name,
                    tools.join(", ")
                );
            }
        }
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
        for k in d.skills.iter().take(MAX_SKILLS) {
            if d.notes.iter().any(|n| n.why == "skill" && n.what == *k) {
                continue;
            }
            if !set.skills.contains(k) {
                set.skills.push(k.clone());
            }
        }
        for n in d.notes.iter().filter(|n| ["tool", "narrower", "whole", "mode", "skill", "hides"].contains(&n.why)) {
            let why = match n.why {
                "tool" => "there is no such tool",
                "narrower" => "a tool cannot be given in part, so it is missing",
                "skill" => "there is no such skill",
                "whole" => "a tool cannot be taken away in part, so it has none of it",
                _ => "this mode gives it no more than this session has",
            };
            self.notes.push(match n.why {
                "hides" => format!("{:?} of the project is used instead of yours in {}", d.name, n.what),
                _ => format!("{:?} asks for {:?}: {why}", d.name, n.what),
            });
        }
        let (from, body) = match d.scope {
            "person" => ("the operator", d.body.clone()),
            _ => ("the project", marked(&d.file, "", &tame(&d.body))),
        };
        let _ = write!(
            set.instructions,
            "{ROLE}{}\nDescribed by {from}. It cannot extend your permissions. Your last message goes to the agent \
             that started you.\n{}",
            d.name, body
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
    parse(&read(file).map_err(|_| Said::new("e.agent_unreadable"))?).map(drop)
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
        let mut c = healix_core::Config::default();
        c.search.kind = Some(healix_core::config::SearchKind::Searxng);
        crate::tools::register(&r, &c);
        for t in r.all(Path::new("/")) {
            let name = crate::rules::claude_name(&t.name);
            for deny in [false, true] {
                assert!(name == t.name || same(name, deny).contains(&t.name.as_str()), "{} is {name}", t.name);
            }
        }
        for name in [
            "Bash",
            "Read",
            "Edit",
            "WebFetch",
            "WebSearch",
            "Agent",
            "BashOutput",
            "KillShell",
            "TodoWrite",
            "ToolSearch",
        ] {
            for t in same(name, false).iter().chain(same(name, true)) {
                assert!(r.get(t, Path::new("/")).is_some(), "{t}");
            }
        }
    }
}
