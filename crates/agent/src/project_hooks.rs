//! Hooks in the settings files of a project.
//!
//! Whoever can change the project can change them, and the agent works there.
//! So they are a proposal: a person allows all of them for one directory, and
//! the answer counts for exactly these hooks and for the content of the files
//! of the project that their commands name.
use crate::policy::{Assessment, Risk, normalize};
use crate::rules::{project_files, read_small, roots};
use crate::runtime::Runtime;
use anyhow::{Result, bail};
use healix_core::settings::{Hook, HookGroup, expand_home, project_hooks};
use healix_core::{brand, mcp_json, now, sha256_hex};
use healix_platform::sys::{Stamp, with_deadline};
use healix_storage::Db;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Limits of what is compared before each run.
const MAX_BYTES: u64 = 4 << 20;
const MAX_FILES: usize = 1000;
/// Reading ends by itself before nobody waits for it any more.
pub(crate) const READING: Duration = Duration::from_secs(8);
pub(crate) const WAITING: Duration = Duration::from_secs(10);

/// Why hooks of a project run or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Active,
    /// Nobody has decided yet.
    Unapproved,
    /// They, or a file that they name, are not what was allowed.
    Changed,
    Refused,
    /// `disableAllHooks`.
    Off,
    /// They cannot be read or compared.
    Invalid,
}
impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Unapproved => "unapproved",
            State::Changed => "changed",
            State::Refused => "refused",
            State::Off => "off",
            State::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Default)]
pub struct Project {
    /// By file and event.
    pub hooks: Vec<(PathBuf, String, Vec<HookGroup>)>,
    /// Hash of the hooks as they stand in the settings.
    settings: String,
    /// Hash of each file that the hooks name.
    pub files: BTreeMap<PathBuf, String>,
    /// Directories of which everything counts.
    dirs: Vec<PathBuf>,
    /// Of the settings and the files. Empty as long as nothing was compared.
    pub fingerprint: String,
    pub notes: Vec<String>,
    pub problem: Option<String>,
    off: bool,
}

/// When reading has to end. Whoever waits for it has given up by then.
#[derive(Clone)]
pub struct Limit {
    until: Instant,
    cancel: CancellationToken,
}
impl Limit {
    pub fn new(time: Duration, cancel: &CancellationToken) -> Self {
        Self { until: Instant::now() + time, cancel: cancel.clone() }
    }
    fn check(&self) -> Result<(), String> {
        match self.cancel.is_cancelled() || Instant::now() > self.until {
            true => Err("reading what the hooks run takes too long".into()),
            false => Ok(()),
        }
    }
}

/// Hashes of files that have not changed since they were read.
#[derive(Default)]
pub struct Hashes(Mutex<HashMap<PathBuf, (Stamp, String)>>);
impl Hashes {
    /// The hash of a file, of which `room` bytes may be read.
    fn of(&self, f: &Path, room: &mut u64, limit: &Limit) -> Result<String, String> {
        let error = |e: std::io::Error| format!("{}: {e}", f.display());
        let all = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        limit.check()?;
        let m = f.metadata().map_err(error)?;
        let too_much = || format!("the hooks name more than {} MiB of files", MAX_BYTES >> 20);
        *room = room.checked_sub(m.len()).filter(|_| m.is_file()).ok_or_else(too_much)?;
        let stamp = Stamp::of(&m);
        if let Some((_, h)) = all().get(f).filter(|(s, _)| Some(s) == stamp.as_ref()) {
            return Ok(h.clone());
        }
        let mut file = std::fs::File::open(f).map_err(error)?;
        let (mut bytes, mut part) = (vec![], vec![0; 64 << 10]);
        loop {
            limit.check()?;
            let n = file.read(&mut part).map_err(error)?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&part[..n]);
            if bytes.len() as u64 > MAX_BYTES {
                return Err(too_much());
            }
        }
        let hash = sha256_hex(bytes);
        // One that was changed just now could change again without a trace.
        let after = file.metadata().ok().and_then(|m| Stamp::of(&m));
        if let Some(s) = stamp.filter(|s| Some(s) == after.as_ref() && s.settled()) {
            let mut all = all();
            if all.len() >= 4 * MAX_FILES {
                all.clear();
            }
            all.insert(f.into(), (s, hash.clone()));
        }
        Ok(hash)
    }
}

/// Read what a project proposes, and what it would run.
pub fn load(workspace: &Path) -> Project {
    load_within(workspace, &Hashes::default(), &Limit::new(READING, &CancellationToken::new()))
}

/// The same in a time that a person would wait.
pub async fn load_soon(workspace: &Path) -> Project {
    let (ws, cancel) = (workspace.to_path_buf(), CancellationToken::new());
    let limit = Limit::new(READING, &cancel);
    let r = with_deadline(WAITING, &cancel, move || load_within(&ws, &Hashes::default(), &limit)).await;
    r.unwrap_or_else(|e| Project::unread(e.to_string()))
}

fn load_within(workspace: &Path, hashes: &Hashes, limit: &Limit) -> Project {
    let mut p = propose(workspace);
    p.compare(workspace, hashes, limit);
    p
}

/// Only what the settings say.
fn propose(workspace: &Path) -> Project {
    let mut p = Project::default();
    let mut raw = vec![];
    for f in project_files(workspace) {
        let one = match read_small(&f) {
            Ok(s) => project_hooks(&s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => Err(e.to_string()),
        };
        match one {
            Ok(h) => {
                p.off |= h.off;
                p.notes.extend(h.notes.into_iter().map(|n| format!("{}: {n}", f.display())));
                if h.off || h.raw.as_object().is_some_and(|o| !o.is_empty()) {
                    raw.push(json!([f, h.off, mcp_json::sorted(&h.raw)]));
                }
                p.hooks.extend(h.hooks.into_iter().map(|(e, g)| (f.clone(), e, g)));
            }
            Err(e) => p.problem = Some(format!("{}: {e}", f.display())),
        }
    }
    p.settings = sha256_hex(json!(raw).to_string());
    p
}

/// Files that programs write while they run, which would look like a change.
fn is_output(f: &Path) -> bool {
    let e = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(e.as_str(), "log" | "jsonl" | "pid" | "lock" | "tmp" | "pyc")
}

fn holds_hooks(dir: &Path, workspace: &Path) -> bool {
    dir != workspace && dir.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("hook"))
}

/// The ways to write the directory of the project in a command.
fn without_variables(s: &str) -> String {
    let mut s = s.to_string();
    let own = brand::env_name("PROJECT_DIR");
    for v in ["CLAUDE_PROJECT_DIR", own.as_str(), "PWD"] {
        for form in [format!("${{{v}}}"), format!("$env:{v}"), format!("${v}"), format!("%{v}%")] {
            s = s.replace(&form, ".");
        }
    }
    s
}

/// Where files of the project are, with their real paths: the workspace, the
/// repository around it and the main one of a linked worktree.
struct Places {
    workspace: PathBuf,
    roots: Vec<PathBuf>,
}
impl Places {
    fn of(workspace: &Path) -> Self {
        let mut all = roots(workspace);
        all.extend(workspace.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf));
        Self { workspace: normalize(workspace), roots: all.iter().map(|r| normalize(r)).collect() }
    }
    /// The real path, if a relative one was given or it is in the project.
    fn real(&self, base: &Path, named: &Path) -> Option<PathBuf> {
        let p = normalize(&base.join(named));
        (!named.is_absolute() || self.roots.iter().any(|r| p.starts_with(r))).then_some(p)
    }
}

/// Files that a command may name. Rather too many than too few. False if it
/// may run something of the project that is not among them.
fn name_files(h: &Hook, at: &Places, out: &mut BTreeSet<PathBuf>) -> bool {
    static TARGET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\d?>>?\s*("[^"]*"|'[^']*'|[^\s;|&]+)"#).expect("static pattern"));
    let before = out.len();
    let mut words: Vec<String> = vec![];
    let mut clear = true;
    // `node .`
    let mut itself = false;
    let mut line = |line: &str, words: &mut Vec<String>| {
        // What a command writes to is no part of it.
        let line = without_variables(&TARGET.replace_all(line, " "));
        // What these stand for is known only when it runs.
        clear &= !line.contains(['$', '`']);
        words.extend(line.split(['"', '\'']).map(String::from));
        words.push(line.replace(['"', '\''], ""));
        itself |= words.last().is_some_and(|l| l.split_whitespace().any(|w| w == "." || w == "./"));
        words.extend(crate::command::split_posix(&line).into_iter().flat_map(|(c, _)| c.into_iter().flatten()));
    };
    match &h.args {
        Some(args) => {
            for a in std::iter::once(&h.command).chain(args) {
                line(a, &mut words);
                words.push(without_variables(a));
            }
        }
        None => line(&h.command, &mut words),
    }
    for w in words.clone() {
        words.extend(w.split(|c: char| c.is_whitespace() || ";|&()<>=,`{}".contains(c)).map(String::from));
    }
    let words: BTreeSet<&str> = words.iter().map(|w| w.trim()).filter(|w| !w.is_empty() && w.len() < 4096).collect();
    clear &= words.len() <= MAX_WORDS;
    let words: Vec<&str> = words.into_iter().take(MAX_WORDS).collect();
    let mut named: Vec<PathBuf> = vec![];
    for w in &words {
        named.push(expand_home(w));
        // `python -m tools.check`
        if w.contains('.') && !w.contains(['/', '\\']) && !w.starts_with('.') {
            named.push(w.replace('.', "/").into());
        }
        // `$(git rev-parse --show-toplevel)/check.sh`
        named.extend(w.strip_prefix('/').map(PathBuf::from));
    }
    // `cd sub && cd deeper && ./check.sh`
    let mut bases = vec![at.workspace.clone()];
    bases.extend(at.roots.iter().filter(|r| **r != at.workspace).cloned());
    bases.dedup();
    let mut done = 0;
    while done < bases.len() && bases.len() < 20 {
        for n in &named {
            let new = at.real(&bases[done], n).filter(|d| d.is_dir() && !bases.contains(d));
            bases.extend(new.filter(|d| at.roots.iter().any(|r| d.starts_with(r))));
        }
        done += 1;
    }
    let patterns: Vec<&&str> = words.iter().filter(|w| w.contains(['*', '?', '['])).collect();
    let mut matched = BTreeSet::new();
    for b in &bases {
        for n in &named {
            let Some(p) = at.real(b, n) else { continue };
            if p.is_file() {
                out.insert(p);
                continue;
            }
            // Endings and names that interpreters add by themselves.
            for e in ["js", "mjs", "cjs", "ts", "py", "rb", "ps1", "cmd", "bat", "exe"] {
                let mut f = p.clone().into_os_string();
                f.push(format!(".{e}"));
                let f = PathBuf::from(f);
                if f.is_file() {
                    out.insert(f);
                }
            }
            if p.is_dir() && (itself || p != *b) {
                let inner = ["index.js", "index.mjs", "index.cjs", "index.ts", "package.json", "__main__.py"];
                out.extend(inner.iter().map(|f| p.join(f)).filter(|f| f.is_file()));
            }
            // A package runs this before anything in it.
            let packages = p.ancestors().take_while(|d| *d != b && d.starts_with(b));
            out.extend(packages.map(|d| d.join("__init__.py")).filter(|f| f.is_file()));
        }
        // These run what another file says.
        for (programs, files) in [
            (&["npm", "npx", "pnpm", "yarn", "bun"][..], &["package.json"][..]),
            (&["make"], &["Makefile", "makefile", "GNUmakefile"]),
            (&["just"], &["justfile", "Justfile", ".justfile"]),
        ] {
            if programs.iter().any(|p| words.contains(p)) {
                out.extend(files.iter().map(|f| b.join(f)).filter(|f| f.is_file()));
            }
        }
        // `sh checks/*.sh`
        for w in &patterns {
            let dir = w.split(['*', '?', '[']).next().unwrap_or("");
            let dir = dir.rfind(['/', '\\']).map_or("", |i| &dir[..i]);
            let Some(dir) = at.real(b, Path::new(dir)).filter(|d| !dir.is_empty() && d.is_dir()) else {
                continue;
            };
            matched.insert(w);
            out.extend(walk(&dir).filter(|f| f.is_file()));
        }
    }
    clear && matched.len() == patterns.len() && out.len() > before
}
const MAX_WORDS: usize = 200;

fn walk(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let all = ignore::WalkBuilder::new(dir).standard_filters(false).follow_links(true).build().flatten();
    all.map(ignore::DirEntry::into_path).take(MAX_FILES + 1)
}

impl Project {
    pub(crate) fn unread(why: String) -> Self {
        Self { problem: Some(why), ..Default::default() }
    }

    /// Hash what the hooks run.
    fn compare(&mut self, workspace: &Path, hashes: &Hashes, limit: &Limit) {
        if self.hooks.is_empty() || self.problem.is_some() {
            return;
        }
        if let Err(e) = self.hash(workspace, hashes, limit) {
            self.problem = Some(e);
            self.fingerprint = String::new();
        }
    }

    fn hash(&mut self, workspace: &Path, hashes: &Hashes, limit: &Limit) -> Result<(), String> {
        let at = Places::of(workspace);
        let mut named = BTreeSet::new();
        for h in self.hooks.iter().flat_map(|(_, _, g)| g).flat_map(|g| &g.hooks).filter(|h| h.kind == "command") {
            limit.check()?;
            name_files(h, &at, &mut named);
        }
        // Where helpers of such scripts are by convention.
        let known = roots(workspace);
        let mut dirs: BTreeSet<PathBuf> =
            known.iter().flat_map(|r| [".claude/hooks", ".healix/hooks"].map(|d| normalize(&r.join(d)))).collect();
        let near = named.iter().filter_map(|f| f.parent());
        dirs.extend(near.filter(|d| holds_hooks(d, &at.workspace)).map(Path::to_path_buf));
        for d in &dirs {
            for (n, f) in walk(d).enumerate() {
                limit.check()?;
                if n >= MAX_FILES || named.len() > MAX_FILES {
                    return Err(format!("the hooks name more than {MAX_FILES} files"));
                }
                if f.is_file() && !is_output(&f) {
                    named.insert(normalize(&f));
                }
            }
        }
        if named.len() > MAX_FILES {
            return Err(format!("the hooks name more than {MAX_FILES} files"));
        }
        let mut room = MAX_BYTES;
        for f in named {
            let hash = hashes.of(&f, &mut room, limit)?;
            self.files.insert(f, hash);
        }
        self.dirs = dirs.into_iter().collect();
        self.fingerprint = sha256_hex(json!([self.settings, self.files]).to_string());
        Ok(())
    }
}

fn key(workspace: &Path) -> String {
    format!("hooks.project.{}", sha256_hex(normalize(workspace).to_string_lossy().as_bytes()))
}

/// What a person answered for this directory.
fn answered(db: &Db, workspace: &Path) -> Option<Value> {
    db.get(&key(workspace)).ok().flatten().and_then(|v| serde_json::from_str(&v).ok())
}

/// Whether a call may change what an allowed hook runs. The policy asks before
/// that. Commands are looked at as far as they name files.
pub(crate) fn touches(db: &Db, workspace: &Path, a: &Assessment) -> bool {
    let command = !a.commands.is_empty() || a.script.is_some();
    let named = a.mentions.iter().filter(|_| command && a.risk > Risk::R1);
    let mut changed = a.writes.iter().chain(named).map(|p| normalize(p)).peekable();
    if changed.peek().is_none() {
        return false;
    }
    let Some(yes) = answered(db, workspace).filter(|a| a["allow"] == true) else { return false };
    let list = |k: &str| {
        let all = yes[k].as_array().into_iter().flatten().filter_map(Value::as_str);
        all.map(|f| normalize(Path::new(f))).collect::<Vec<_>>()
    };
    let (files, dirs) = (list("files"), list("dirs"));
    let ws = normalize(workspace);
    changed.any(|p| {
        // Also a directory above, which can be moved or deleted.
        let above = |f: &PathBuf| f.starts_with(&p) && (*f == p || !ws.starts_with(&p));
        dirs.iter().any(|d| p.starts_with(d) || above(d)) || files.iter().any(above)
    })
}

/// Hooks before calls that a person has allowed, as they were then.
pub(crate) fn allowed_guards(db: &Db, workspace: &Path) -> Vec<HookGroup> {
    let known = answered(db, workspace).filter(|a| a["allow"] == true);
    known.and_then(|a| serde_json::from_value(a["guards"].clone()).ok()).unwrap_or_default()
}

/// The hooks of a project for one event, right before they would run. `None`:
/// there are none, and there is nothing to be told.
pub(crate) fn look(rt: &Runtime, workspace: &Path, event: &str, limit: &Limit) -> Option<(Project, State)> {
    look_in(&rt.db, rt.config.shared.hooks_off, &rt.hashes, workspace, event, limit)
}

fn look_in(
    db: &Db,
    off: bool,
    hashes: &Hashes,
    workspace: &Path,
    event: &str,
    limit: &Limit,
) -> Option<(Project, State)> {
    if off {
        return None;
    }
    let mut p = propose(workspace);
    let answer = answered(db, workspace);
    let yes = answer.as_ref().is_some_and(|a| a["allow"] == true);
    let state = match &answer {
        _ if p.hooks.is_empty() && p.problem.is_none() && !yes => return None,
        _ if p.problem.is_some() => State::Invalid,
        Some(a) if yes && a["settings"] != p.settings.as_str() => State::Changed,
        _ if p.off => State::Off,
        None => State::Unapproved,
        Some(a) if a["settings"] != p.settings.as_str() => State::Changed,
        Some(_) if !yes => State::Refused,
        // Only now it matters what they run.
        _ if !p.hooks.iter().any(|(_, e, _)| e == event) => return None,
        Some(a) => {
            p.compare(workspace, hashes, limit);
            match p.problem {
                Some(_) => State::Invalid,
                None if a["fingerprint"] == p.fingerprint.as_str() => State::Active,
                None => State::Changed,
            }
        }
    };
    if p.fingerprint.is_empty() {
        p.fingerprint = p.settings.clone();
    }
    Some((p, state))
}

impl Project {
    pub fn state(&self, rt: &Runtime, workspace: &Path) -> State {
        self.state_in(&rt.db, rt.config.shared.hooks_off, workspace)
    }

    /// `off`: the operator wants no hooks at all.
    pub fn state_in(&self, db: &Db, off: bool, workspace: &Path) -> State {
        if off {
            return State::Off;
        }
        if self.problem.is_some() {
            return State::Invalid;
        }
        match answered(db, workspace) {
            // Taking away what was allowed is a change like others, and so is
            // switching it off.
            Some(a) if a["allow"] == true && a["settings"] != self.settings.as_str() => State::Changed,
            _ if self.off || self.hooks.is_empty() => State::Off,
            None => State::Unapproved,
            Some(a) if a["fingerprint"] != self.fingerprint.as_str() => State::Changed,
            Some(a) if a["allow"] == true => State::Active,
            Some(_) => State::Refused,
        }
    }

    pub fn events(&self) -> String {
        let all: BTreeSet<&str> = self.hooks.iter().map(|(_, e, _)| e.as_str()).collect();
        all.into_iter().collect::<Vec<_>>().join(", ")
    }
}

/// Remember what a person said about the hooks that they were shown.
pub fn answer(rt: &Runtime, workspace: &Path, fingerprint: &str, yes: bool, by: &str) -> Result<()> {
    let p = load_within(workspace, &rt.hashes, &Limit::new(READING, &CancellationToken::new()));
    if let Some(e) = &p.problem {
        bail!("{e}");
    }
    if p.hooks.is_empty() && yes {
        bail!("the settings of this project have no hooks");
    }
    if p.fingerprint != fingerprint {
        bail!("the hooks, or a file that they name, have changed in the meantime; look at them again");
    }
    let mut guards: Vec<HookGroup> = p.hooks.iter().filter(|h| h.1 == "PreToolUse").flat_map(|h| h.2.clone()).collect();
    guards.iter_mut().for_each(|g| g.hooks.retain(|h| !h.aside));
    guards.retain(|g| !g.hooks.is_empty());
    // The settings files are part of it, too.
    let files: BTreeSet<_> = p.files.keys().chain(p.hooks.iter().map(|h| &h.0)).collect();
    let v = json!({"allow": yes, "fingerprint": fingerprint, "settings": p.settings, "files": files, "dirs": p.dirs,
        "guards": guards, "by": by, "at": now()});
    rt.db.set(&key(workspace), &v.to_string())?;
    let events = p.events();
    rt.db.audit(
        &format!("user:{by}"),
        "hooks.decide",
        &workspace.display().to_string(),
        &json!({"allow": yes, "fingerprint": fingerprint, "events": events}),
    )
}

/// All hooks for a directory, each with its state, for people.
pub async fn status(rt: &Arc<Runtime>, workspace: &Path) -> Value {
    let (me, ws, cancel) = (rt.clone(), workspace.to_path_buf(), CancellationToken::new());
    let limit = Limit::new(READING, &cancel);
    let read = move || (load_within(&ws, &me.hashes, &limit), Places::of(&ws));
    let (p, at) = with_deadline(WAITING, &cancel, read)
        .await
        .unwrap_or_else(|e| (Project::unread(e.to_string()), Places { workspace: workspace.into(), roots: vec![] }));
    let state = p.state(rt, workspace);
    let shared = &rt.config.shared;
    let (mut hooks, own) = (vec![], rt.paths.config_file());
    let theirs = p.hooks.iter().map(|(f, e, g)| (true, f, e, g));
    for (project, file, event, groups) in shared.hooks.iter().map(|(e, g)| (false, &own, e, g)).chain(theirs) {
        for (g, h) in groups.iter().flat_map(|g| g.hooks.iter().map(move |h| (g, h))) {
            // Whoever decides has to see all of it.
            let (runs, masked) = if project { h.in_full() } else { (h.runs(), false) };
            let mut warnings = vec![];
            if masked {
                warnings.push("masked");
            }
            if h.sends_in_the_clear() {
                warnings.push("clear");
            }
            if project && h.kind == "command" && !name_files(h, &at, &mut BTreeSet::new()) {
                warnings.push("unseen");
            }
            let kept: Vec<&String> = h.env_vars.iter().filter(|v| project && rt.keeps_back(v)).collect();
            if !kept.is_empty() {
                warnings.push("kept_back");
            }
            hooks.push(json!({"source": if project { "project" } else { "user" }, "file": file, "event": event,
                "matcher": g.matcher, "type": h.kind, "runs": runs, "if": h.only_if, "async": h.aside,
                "timeout": h.timeout, "variables": h.env_vars, "headers": h.headers.keys().collect::<Vec<_>>(),
                "kept_back": kept, "warnings": warnings, "state": if project { state.name() } else { "active" }}));
        }
    }
    let unused = shared.notes.iter().filter(|n| n.starts_with("hooks.")).chain(&p.notes);
    let mut v = json!({"hooks": hooks, "unused": unused.collect::<Vec<_>>(), "off": shared.hooks_off, "project": null});
    if !p.hooks.is_empty() || state != State::Off {
        let lost = matches!(state, State::Changed | State::Invalid) && !allowed_guards(&rt.db, workspace).is_empty();
        v["project"] = json!({"workspace": workspace, "state": state.name(), "fingerprint": p.fingerprint,
            "files": p.files.keys().collect::<Vec<_>>(), "problem": p.problem, "guard": lost});
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(f: &Path, text: &str) {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }
    fn hooks(ws: &Path, event: &str, command: &str) {
        let s = json!({"hooks": {event: [{"hooks": [{"type": "command", "command": command}]}]}});
        put(&ws.join(".claude/settings.json"), &s.to_string());
    }
    fn soon() -> Limit {
        Limit::new(READING, &CancellationToken::new())
    }

    /// Each of these forms runs a file whose change has to be noticed.
    #[test]
    fn a_change_of_what_a_hook_runs_is_noticed() {
        let d = tempfile::tempdir().unwrap();
        let ws = &normalize(d.path());
        for (command, f) in [
            ("sh ./guard.tmp", "guard.tmp"),
            ("sh guard.log", "guard.log"),
            ("sh a/guard.lock", "a/guard.lock"),
            ("python3 x/__pycache__/guard.pyc", "x/__pycache__/guard.pyc"),
            ("python3 -m tools.check", "tools/check.py"),
            ("python3 -m tools.check", "tools/__init__.py"),
            ("python3 -m tools.pack", "tools/pack/__main__.py"),
            ("node tools/check", "tools/check.js"),
            ("node ./tools/web", "tools/web/index.js"),
            ("cd a && cd b && ./c.sh", "a/b/c.sh"),
            (r"sh my\ dir/x.sh", "my dir/x.sh"),
            ("sh all/*.sh", "all/one.sh"),
            ("node .", "index.js"),
            ("sh \"$(git rev-parse --show-toplevel)/top.sh\"", "top.sh"),
            ("true", ".claude/hooks/lib.sh"),
        ] {
            put(&ws.join(f), "1");
            hooks(ws, "Stop", command);
            let before = load(ws);
            assert!(before.problem.is_none(), "{command}: {:?}", before.problem);
            put(&ws.join(f), "2");
            assert_ne!(load(ws).fingerprint, before.fingerprint, "{command}: {f}");
        }
        // What is only found beside a script may be its output.
        put(&ws.join(".claude/hooks/run.log"), "1");
        let before = load(ws).fingerprint;
        put(&ws.join(".claude/hooks/run.log"), "2");
        assert_eq!(load(ws).fingerprint, before);
    }

    #[cfg(unix)]
    #[test]
    fn a_project_is_the_same_under_another_path() {
        let d = tempfile::tempdir().unwrap();
        let real = normalize(d.path()).join("real");
        let (main, tree, link) = (real.join("main"), real.join("tree"), d.path().join("link"));
        put(&main.join("guard.sh"), "1");
        put(&main.join(".git/worktrees/tree/HEAD"), "x");
        put(&tree.join(".git"), &format!("gitdir: {}", main.join(".git/worktrees/tree").display()));
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for (ws, command) in [
            (main.clone(), format!("sh {}", link.join("main/guard.sh").display())),
            (link.join("main"), format!("sh {}", main.join("guard.sh").display())),
            (tree.clone(), format!("sh {}", main.join("guard.sh").display())),
            (tree.clone(), format!("sh {}", link.join("main/guard.sh").display())),
        ] {
            hooks(&ws, "Stop", &command);
            assert_eq!(load(&ws).files.keys().collect::<Vec<_>>(), [&main.join("guard.sh")], "{command}");
        }
        // The hooks of the main repository, seen from the tree.
        std::fs::remove_dir_all(tree.join(".claude")).unwrap();
        hooks(&main, "Stop", "sh ./guard.sh");
        assert_eq!(load(&tree).files.keys().collect::<Vec<_>>(), [&main.join("guard.sh")]);
    }

    #[test]
    fn what_cannot_be_compared_is_known() {
        let d = tempfile::tempdir().unwrap();
        let ws = &normalize(d.path());
        put(&ws.join("a.sh"), "x");
        let at = Places::of(ws);
        let all = |command: &str| {
            name_files(&Hook { command: command.into(), ..Default::default() }, &at, &mut BTreeSet::new())
        };
        assert!(all("sh ./a.sh") && all("sh \"$CLAUDE_PROJECT_DIR\"/a.sh"));
        for c in ["echo hi", "sh a.sh && sh $X", "sh a.sh; `cat b`", "/opt/x/check.sh"] {
            assert!(!all(c), "{c}");
        }
    }

    #[test]
    fn files_are_read_only_when_that_decides_something() {
        let d = tempfile::tempdir().unwrap();
        let ws = &normalize(d.path()).join("ws");
        put(&ws.join("a.sh"), "x");
        hooks(ws, "Stop", "sh a.sh");
        let db = Db::open(&d.path().join("db")).unwrap();
        let hashes = Hashes::default();
        let look = |off, event: &str| look_in(&db, off, &hashes, ws, event, &soon());
        let answer = |yes: bool| {
            let p = load(ws);
            let v = json!({"allow": yes, "fingerprint": p.fingerprint, "settings": p.settings});
            db.set(&key(ws), &v.to_string()).unwrap();
        };
        let (p, state) = look(false, "Stop").unwrap();
        assert!(state == State::Unapproved && p.files.is_empty());
        assert!(look(true, "Stop").is_none(), "the person wants no hooks");
        answer(false);
        let (p, state) = look(false, "Stop").unwrap();
        assert!(state == State::Refused && p.files.is_empty());
        answer(true);
        assert!(look(false, "PreToolUse").is_none(), "no hook for this event");
        let (p, state) = look(false, "Stop").unwrap();
        assert!(state == State::Active && p.files.len() == 1);
        hooks(ws, "Stop", "sh a.sh #");
        let (p, state) = look(false, "Stop").unwrap();
        assert!(state == State::Changed && p.files.is_empty());
    }

    #[test]
    fn reading_has_limits() {
        let d = tempfile::tempdir().unwrap();
        let ws = &normalize(d.path());
        hooks(ws, "Stop", "sh .claude/hooks/a");
        for n in ["a", "b"] {
            put(&ws.join(".claude/hooks").join(n), &"x".repeat(MAX_BYTES as usize / 2 + 1));
        }
        assert!(load(ws).problem.unwrap().contains("more than 4 MiB"));
        put(&ws.join(".claude/hooks/b"), "x");
        assert!(load(ws).problem.is_none());
        // The thread that reads ends when nobody waits any more.
        let cancel = CancellationToken::new();
        cancel.cancel();
        for limit in [Limit::new(READING, &cancel), Limit::new(Duration::ZERO, &CancellationToken::new())] {
            assert!(load_within(ws, &Hashes::default(), &limit).problem.unwrap().contains("too long"));
        }
        for n in 0..=MAX_FILES {
            put(&ws.join(format!(".claude/hooks/f{n}")), "");
        }
        assert!(load(ws).problem.unwrap().contains("1000 files"));
    }

    /// Only files that were left alone for a while are not read again.
    #[cfg(unix)]
    #[test]
    fn a_quick_change_is_seen_despite_the_cache() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.sh");
        let hashes = Hashes::default();
        let hash = || hashes.of(&f, &mut { MAX_BYTES }, &soon()).unwrap();
        put(&f, "one");
        let time = f.metadata().unwrap().modified().unwrap();
        let first = hash();
        assert!(hashes.0.lock().unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(3200));
        assert_eq!(hash(), first);
        assert_eq!(hashes.0.lock().unwrap().len(), 1);
        assert_eq!(hash(), first);
        // As long as before and with the time from before.
        put(&f, "two");
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(time).unwrap();
        assert_ne!(hash(), first);
    }

    #[test]
    fn the_files_of_a_command_are_found() {
        let d = tempfile::tempdir().unwrap();
        let ws = &normalize(d.path());
        for f in [
            "a.sh",
            "my dir/b.sh",
            "sub/c.sh",
            "package.json",
            "scripts/hooks/x.sh",
            "scripts/hooks/lib.sh",
            "out.json",
        ] {
            std::fs::create_dir_all(ws.join(f).parent().unwrap()).unwrap();
            std::fs::write(ws.join(f), "x").unwrap();
        }
        let abs = ws.join("a.sh").display().to_string();
        let found = |command: &str, args: Option<&[&str]>| {
            let args = args.map(|a| a.iter().map(|s| s.to_string()).collect());
            let mut out = BTreeSet::new();
            name_files(&Hook { command: command.into(), args, ..Default::default() }, &Places::of(ws), &mut out);
            out.iter()
                .map(|f| {
                    f.strip_prefix(ws)
                        .unwrap()
                        .components()
                        .fold(String::new(), |a, c| format!("{a}/{}", c.as_os_str().to_string_lossy()))
                        .replace("/./", "/")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(found("sh ./a.sh --x", None), ["/a.sh"]);
        assert_eq!(found(&abs, None), ["/a.sh"]);
        assert_eq!(found("\"$CLAUDE_PROJECT_DIR\"/a.sh; x", None), ["/a.sh"]);
        assert_eq!(found("bash \"${CLAUDE_PROJECT_DIR}/my dir/b.sh\"", None), ["/my dir/b.sh"]);
        assert_eq!(found("cd sub && ./c.sh", None), ["/sub/c.sh"]);
        assert_eq!(found("npm run lint", None), ["/package.json"]);
        assert_eq!(found("node", Some(&["${CLAUDE_PROJECT_DIR}/my dir/b.sh"])), ["/my dir/b.sh"]);
        assert_eq!(found("sh a.sh > out.json", None), ["/a.sh"], "what it writes is no part of it");
        assert!(found("echo a", None).is_empty());

        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        let s = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "scripts/hooks/x.sh"}]}]}});
        std::fs::write(ws.join(".claude/settings.json"), s.to_string()).unwrap();
        let p = load(ws);
        assert_eq!(p.files.len(), 2, "with its helper: {:?}", p.files);
        std::fs::write(ws.join("scripts/hooks/run.log"), "x").unwrap();
        assert_eq!(load(ws).fingerprint, p.fingerprint);
        std::fs::write(ws.join("scripts/hooks/lib.sh"), "y").unwrap();
        assert_ne!(load(ws).fingerprint, p.fingerprint);
    }
}
