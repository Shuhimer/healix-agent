//! Hooks in the settings files of a project.
//!
//! Whoever can change the project can change them, and the agent works there.
//! So they are a proposal: a person allows all of them for one directory, and
//! the answer counts for each hook as it is, with the content of the files of
//! the project that it runs. What changes stops; the others go on.
use crate::aside::aside;
use crate::hook_files::{Places, runs};
use crate::policy::{Assessment, Risk, normalize};
use crate::rules::{project_files, read_small, roots};
use crate::runtime::Runtime;
use anyhow::{Context, Result, bail};
use healix_core::i18n::{Problem, Said};
use healix_core::settings::{Hook, HookGroup, project_hooks};
use healix_core::{mcp_json, now, sha256_hex};
use healix_platform::sys::Stamp;
use healix_storage::Db;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Limits of what is compared before each run.
const MAX_BYTES: u64 = 4 << 20;
const MAX_FILES: usize = 1000;
/// Reading ends by itself before nobody waits for it any more.
const READING: Duration = Duration::from_secs(8);
pub const WAITING: Duration = Duration::from_secs(10);
const FINDING: Duration = Duration::from_secs(1);

/// Why hooks of a project run or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

/// One hook that a project proposes.
#[derive(Debug)]
pub struct Proposed {
    pub file: PathBuf,
    pub event: String,
    /// With this hook alone.
    pub group: HookGroup,
    /// Stands for the hook and the content of what it runs. Empty as long as
    /// nothing was compared.
    mark: String,
    /// Whether all that it runs is compared.
    clear: bool,
    /// Whether it may run: a person has allowed exactly this.
    pub allowed: bool,
}

#[derive(Debug, Default)]
pub struct Project {
    pub hooks: Vec<Proposed>,
    /// Hash of the hooks as they stand in the settings.
    settings: String,
    /// Hash of each file that the hooks run.
    pub files: BTreeMap<PathBuf, String>,
    /// Directories of which everything counts.
    dirs: Vec<PathBuf>,
    /// Of the settings and the files. Empty as long as nothing was compared.
    pub fingerprint: String,
    pub notes: Vec<String>,
    pub problem: Option<Problem>,
    off: bool,
    /// Hooks before calls that a person has allowed and that do not run now.
    pub(crate) lost: Vec<HookGroup>,
    /// Events of allowed hooks that are not there any more.
    gone: BTreeSet<String>,
    /// When a person decided. Empty if nobody has.
    pub(crate) since: String,
}

/// What a person said about the hooks of a directory.
#[derive(Default, Serialize, Deserialize)]
struct Answer {
    allow: bool,
    fingerprint: String,
    settings: String,
    /// For asking before they are changed.
    files: BTreeSet<PathBuf>,
    dirs: Vec<PathBuf>,
    /// The hooks by what stands for them, with their events.
    marks: BTreeMap<String, String>,
    /// Those of them that calls wait for.
    guards: BTreeMap<String, HookGroup>,
    by: String,
    at: String,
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
    fn check(&self) -> Result<(), Problem> {
        match self.cancel.is_cancelled() || Instant::now() > self.until {
            true => Err(Said::new("e.hooks_too_slow").into()),
            false => Ok(()),
        }
    }
}

/// Hashes of files that have not changed since they were read.
#[derive(Default)]
pub struct Hashes(Mutex<HashMap<PathBuf, (Stamp, String)>>);
impl Hashes {
    /// The hash of a file, of which `room` bytes may be read.
    fn of(&self, f: &Path, room: &mut u64, limit: &Limit) -> Result<String, Problem> {
        let error = |e: std::io::Error| Problem::from(format!("{}: {e}", f.display()));
        let all = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        limit.check()?;
        let m = f.metadata().map_err(error)?;
        let too_much = || Problem::from(Said::new("e.hooks_too_large").with("size", MAX_BYTES >> 20));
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

/// What a project proposes and whether it may run, for work and people that
/// wait. With an `event` as [`look`] says, otherwise everything. `None` also if
/// it was cancelled.
pub async fn soon(
    db: &Db,
    off: bool,
    hashes: &Arc<Hashes>,
    workspace: &Path,
    event: Option<&str>,
    cancel: &CancellationToken,
) -> Option<(Project, State)> {
    if off && event.is_some() {
        return None;
    }
    let limit = Limit::new(READING, cancel);
    let (d, h, ws, event) = (db.clone(), hashes.clone(), workspace.to_path_buf(), event.map(String::from));
    let read = move || match event {
        Some(e) => look(&d, off, &h, &ws, &e, &limit),
        None => Some(load_within(&ws, &h, &limit).judged(&d, off, &ws)),
    };
    tokio::select! {
        r = aside(WAITING, "hooks", workspace, read) => if let Some(r) = r { return r },
        _ = cancel.cancelled() => return None,
    }
    // Finding the answer of the person needs the disk as well.
    let silent = || Project::unread(Said::new("e.hooks_no_answer").into());
    let (d, ws, p) = (db.clone(), workspace.to_path_buf(), silent());
    let judged = aside(FINDING, "answer about hooks", workspace, move || p.judged(&d, off, &ws)).await;
    Some(judged.unwrap_or_else(|| (Project { lost: vec![any_call()], ..silent() }, State::Invalid)))
}

/// Stands for every hook that a person may have allowed.
fn any_call() -> HookGroup {
    HookGroup { hooks: vec![Hook::default()], ..Default::default() }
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
                    raw.push(json!([h.off, mcp_json::sorted(&h.raw)]));
                }
                for (event, g) in h.hooks.iter().flat_map(|(e, all)| all.iter().map(move |g| (e, g))) {
                    p.hooks.extend(g.hooks.iter().map(|h| Proposed {
                        file: f.clone(),
                        event: event.clone(),
                        group: HookGroup { matcher: g.matcher.clone(), hooks: vec![h.clone()] },
                        mark: String::new(),
                        clear: false,
                        allowed: false,
                    }));
                }
            }
            Err(e) => p.problem = Some(format!("{}: {e}", f.display()).into()),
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

fn walk(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let all = ignore::WalkBuilder::new(dir).standard_filters(false).follow_links(true).build().flatten();
    all.map(ignore::DirEntry::into_path).take(MAX_FILES + 1)
}

impl Project {
    fn unread(why: Problem) -> Self {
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

    fn hash(&mut self, workspace: &Path, hashes: &Hashes, limit: &Limit) -> Result<(), Problem> {
        let at = Places::of(workspace);
        let mut named = vec![];
        for h in &mut self.hooks {
            limit.check()?;
            let hook = &h.group.hooks[0];
            let (files, clear) = if hook.kind == "command" { runs(hook, &at) } else { (BTreeSet::new(), true) };
            h.clear = clear;
            named.push(files);
        }
        let scripts: BTreeSet<PathBuf> = named.iter().flatten().cloned().collect();
        // Where helpers of such scripts are, by convention or beside them.
        let usual: BTreeSet<PathBuf> = roots(workspace)
            .iter()
            .flat_map(|r| [".claude/hooks", ".healix/hooks"].map(|d| normalize(&r.join(d))))
            .collect();
        let near = scripts.iter().filter_map(|f| f.parent()).filter(|d| holds_hooks(d, &at.workspace));
        let dirs: BTreeSet<PathBuf> = usual.iter().cloned().chain(near.map(Path::to_path_buf)).collect();
        let mut beside: BTreeMap<&Path, BTreeSet<PathBuf>> = BTreeMap::new();
        for d in &dirs {
            let all = beside.entry(d).or_default();
            for (n, f) in walk(d).enumerate() {
                limit.check()?;
                if n >= MAX_FILES {
                    return Err(Said::new("e.hooks_too_many_files").with("max", MAX_FILES).into());
                }
                if f.is_file() && !is_output(&f) {
                    all.insert(normalize(&f));
                }
            }
        }
        let mut room = MAX_BYTES;
        for f in beside.values().chain([&scripts]).flatten() {
            if !self.files.contains_key(f) {
                self.files.insert(f.clone(), hashes.of(f, &mut room, limit)?);
            }
            if self.files.len() > MAX_FILES {
                return Err(Said::new("e.hooks_too_many_files").with("max", MAX_FILES).into());
            }
        }
        for (h, named) in self.hooks.iter_mut().zip(&named) {
            limit.check()?;
            // Also what another hook names: a script can load it all the same.
            let near = |d: &Path| usual.contains(d) || named.iter().any(|f| f.parent() == Some(d));
            let helpers = beside.iter().filter(|(d, _)| near(d)).flat_map(|(_, all)| all);
            let command = h.group.hooks[0].kind == "command";
            let helpers = helpers.filter(|_| command);
            let files: BTreeMap<_, _> = named.iter().chain(helpers).map(|f| (f, &self.files[f])).collect();
            h.mark = hash_of(&(&h.event, &h.group, files))?;
        }
        self.dirs = dirs.into_iter().collect();
        self.fingerprint = hash_of(&(&self.settings, &self.files))?;
        Ok(())
    }
}

fn hash_of(v: &impl Serialize) -> Result<String, Problem> {
    serde_json::to_string(v).map(sha256_hex).map_err(|e| e.to_string().into())
}

fn key(workspace: &Path) -> String {
    format!("hooks.project.{}", sha256_hex(normalize(workspace).to_string_lossy().as_bytes()))
}

/// What a person answered for this directory. An error is not the same as
/// no answer: a hook that they rely on may be behind it.
fn answered(db: &Db, workspace: &Path) -> Result<Option<Answer>> {
    let v = db.get(&key(workspace)).context(Said::new("e.the_answer_about_the_hooks_cannot_be"))?;
    Ok(v.map(|v| serde_json::from_str(&v)).transpose()?)
}

/// What the hooks of this directory say, if a person has allowed any.
pub(crate) fn text(db: &Db, workspace: &Path) -> Result<String> {
    let yes = answered(db, workspace)?.is_some_and(|a| a.allow);
    let hooks = if yes { load(workspace).hooks } else { vec![] };
    Ok(hooks.iter().map(|h| json!(h.group).to_string()).collect())
}

/// Whether somebody has decided again since then.
pub(crate) fn decided_since(db: &Db, workspace: &Path, since: &str) -> bool {
    // Which decision is meant is not known while nothing can be read.
    !since.is_empty() && answered(db, workspace).is_ok_and(|a| a.is_some_and(|a| a.at != since))
}

/// Whether a call may change what an allowed hook runs. The policy asks before
/// that. Commands are looked at as far as they name files.
pub(crate) fn touches(db: &Db, workspace: &Path, a: &Assessment) -> bool {
    let command = !a.commands.is_empty() || a.script.is_some();
    let named = a.mentions.iter().filter(|_| command && a.risk > Risk::R1);
    let mut changed = a.writes.iter().chain(named).flat_map(|p| crate::rules::with_streams(p)).peekable();
    if changed.peek().is_none() {
        return false;
    }
    let yes = match answered(db, workspace) {
        Ok(Some(a)) if a.allow => a,
        Ok(_) => return false,
        Err(_) => return true,
    };
    let real = |all: &mut dyn Iterator<Item = &PathBuf>| all.map(|f| normalize(f)).collect::<Vec<_>>();
    let (files, dirs) = (real(&mut yes.files.iter()), real(&mut yes.dirs.iter()));
    let ws = normalize(workspace);
    changed.any(|p| {
        // Also a directory above, which can be moved or deleted.
        let above = |f: &PathBuf| f.starts_with(&p) && (*f == p || !ws.starts_with(&p));
        dirs.iter().any(|d| p.starts_with(d) || above(d)) || files.iter().any(above)
    })
}

/// The hooks of a project right before those for an event would run. `None`:
/// there are none, and there is nothing to be told.
fn look(db: &Db, off: bool, hashes: &Hashes, workspace: &Path, event: &str, limit: &Limit) -> Option<(Project, State)> {
    if off {
        return None;
    }
    let mut p = propose(workspace);
    // Only after a yes it matters what they run.
    if let Ok(Some(a)) = answered(db, workspace)
        && a.allow
        && !p.off
    {
        if p.problem.is_none() && a.settings == p.settings && !p.hooks.iter().any(|h| h.event == event) {
            return None;
        }
        p.compare(workspace, hashes, limit);
    }
    let (p, state) = p.judged(db, off, workspace);
    (state != State::Off).then_some((p, state))
}

impl Project {
    pub fn state(&mut self, rt: &Runtime, workspace: &Path) -> State {
        self.judge(&rt.db, rt.config.shared.hooks_off, workspace)
    }

    fn judged(mut self, db: &Db, off: bool, workspace: &Path) -> (Self, State) {
        let state = self.judge(db, off, workspace);
        (self, state)
    }

    /// Which hooks may run after what a person has said. `off`: the operator
    /// wants no hooks at all.
    pub fn judge(&mut self, db: &Db, off: bool, workspace: &Path) -> State {
        if off {
            return State::Off;
        }
        let answer = match answered(db, workspace) {
            Ok(a) => a.unwrap_or_default(),
            Err(e) => {
                // Nobody knows what was allowed, so it concerns every call.
                self.problem = Some(Problem::of(format!("{e:#}"), &e));
                self.lost = vec![any_call()];
                return State::Invalid;
            }
        };
        let same = answer.settings == self.settings;
        // Switched off since the yes is a change like taking them away.
        if answer.allow && !(self.off && same) {
            for h in self.hooks.iter_mut().filter(|_| !self.off && self.problem.is_none()) {
                h.allowed = answer.marks.contains_key(&h.mark);
            }
            let there: BTreeSet<&String> = self.hooks.iter().filter(|h| h.allowed).map(|h| &h.mark).collect();
            let missing = |m: &&String| !there.contains(m);
            self.gone = answer.marks.iter().filter(|(m, _)| missing(m)).map(|(_, e)| e.clone()).collect();
            self.lost = answer.guards.iter().filter(|(m, _)| missing(m)).map(|(_, g)| g.clone()).collect();
        }
        self.since = answer.at;
        if self.problem.is_some() {
            State::Invalid
        } else if answer.allow && !(self.off && same) {
            let all = self.gone.is_empty() && self.hooks.iter().all(|h| h.allowed);
            if all { State::Active } else { State::Changed }
        } else if self.off || self.hooks.is_empty() {
            State::Off
        } else if self.since.is_empty() {
            State::Unapproved
        } else if !same || !self.fingerprint.is_empty() && answer.fingerprint != self.fingerprint {
            State::Changed
        } else {
            State::Refused
        }
    }

    /// The events of which hooks do not run.
    pub fn events(&self) -> String {
        let not = self.hooks.iter().filter(|h| !h.allowed).map(|h| &h.event);
        let all: BTreeSet<&str> = not.chain(&self.gone).map(String::as_str).collect();
        all.into_iter().collect::<Vec<_>>().join(", ")
    }
}

/// Remember what a person said about the hooks that they were shown. A no is
/// about all of them, whatever is there now and whether it can be read.
pub fn answer(rt: &Runtime, workspace: &Path, fingerprint: &str, yes: bool, by: &str) -> Result<()> {
    let p = load_within(workspace, &rt.hashes, &Limit::new(READING, &CancellationToken::new()));
    if yes {
        if let Some(e) = &p.problem {
            match &e.said {
                Some(said) => bail!(said.clone()),
                None => bail!("{e}"),
            }
        }
        if p.hooks.is_empty() {
            bail!(Said::new("e.the_settings_of_this_project_have_no"));
        }
        if p.fingerprint != fingerprint {
            bail!(Said::new("e.the_hooks_or_a_file_that_they"));
        }
    }
    let events = p.events();
    let guards = p.hooks.iter().filter(|h| h.event == "PreToolUse" && !h.group.hooks[0].aside);
    let a = Answer {
        allow: yes,
        guards: guards.map(|h| (h.mark.clone(), h.group.clone())).collect(),
        marks: p.hooks.iter().map(|h| (h.mark.clone(), h.event.clone())).collect(),
        // The settings files are part of it, too.
        files: p.files.into_keys().chain(p.hooks.into_iter().map(|h| h.file)).collect(),
        fingerprint: p.fingerprint,
        settings: p.settings,
        dirs: p.dirs,
        by: by.into(),
        at: now(),
    };
    rt.db.set(&key(workspace), &serde_json::to_string(&a)?)?;
    rt.db.audit(
        &format!("user:{by}"),
        "hooks.decide",
        &workspace.display().to_string(),
        &json!({"allow": yes, "fingerprint": a.fingerprint, "events": events}),
    )
}

/// All hooks for a directory, each with its state, for people.
pub async fn status(rt: &Arc<Runtime>, workspace: &Path) -> Value {
    let (off, cancel) = (rt.config.shared.hooks_off, CancellationToken::new());
    let read = soon(&rt.db, off, &rt.hashes, workspace, None, &cancel).await;
    let (p, state) = read.unwrap_or_else(|| (Project::default(), State::Off));
    let shared = &rt.config.shared;
    let (mut hooks, own) = (vec![], rt.paths.config_file());
    let mine = shared.hooks.iter().flat_map(|(e, all)| all.iter().map(move |g| (e, g)));
    let mine = mine.map(|(e, g)| (None, &own, e, g));
    let theirs = p.hooks.iter().map(|h| (Some(h), &h.file, &h.event, &h.group));
    for (proposed, file, event, g) in mine.chain(theirs) {
        let project = proposed.is_some();
        for h in &g.hooks {
            // Whoever decides has to see all of it.
            let (runs, masked) = if project { h.in_full() } else { (h.runs(), false) };
            let mut warnings = vec![];
            if masked {
                warnings.push("masked");
            }
            if h.sends_in_the_clear() {
                warnings.push("clear");
            }
            if proposed.is_some_and(|p| h.kind == "command" && !p.clear) {
                warnings.push("unseen");
            }
            let kept: Vec<&String> = h.env_vars.iter().filter(|v| project && rt.keeps_back(v)).collect();
            if !kept.is_empty() {
                warnings.push("kept_back");
            }
            hooks.push(json!({"source": if project { "project" } else { "user" }, "file": file, "event": event,
                "matcher": g.matcher, "type": h.kind, "runs": runs, "if": h.only_if, "async": h.aside,
                "timeout": h.timeout, "variables": h.env_vars, "headers": h.headers.keys().collect::<Vec<_>>(),
                "kept_back": kept, "warnings": warnings,
                "state": proposed.filter(|p| !p.allowed).map_or("active", |_| state.name())}));
        }
    }
    let unused = shared.notes.iter().filter(|n| n.starts_with("hooks.")).chain(&p.notes);
    let mut v = json!({"hooks": hooks, "unused": unused.collect::<Vec<_>>(), "off": shared.hooks_off, "project": null});
    if !p.hooks.is_empty() || state != State::Off {
        v["project"] = json!({"workspace": workspace, "state": state.name(), "fingerprint": p.fingerprint,
            "files": p.files.keys().collect::<Vec<_>>(), "problem": p.problem.as_deref(),
            "problem_say": p.problem.as_ref().map(Problem::say), "guard": !p.lost.is_empty()});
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
            // There it separates directories.
            (if cfg!(windows) { "sh 'my dir/x.sh'" } else { r"sh my\ dir/x.sh" }, "my dir/x.sh"),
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
        let all = |command: &str| runs(&Hook { command: command.into(), ..Default::default() }, &at).1;
        // The shells of Windows have rules that are not read, so all are in doubt.
        for c in ["sh ./a.sh", "sh \"$CLAUDE_PROJECT_DIR\"/a.sh"] {
            assert_eq!(all(c), !cfg!(windows), "{c}");
        }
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
        let look = |off, event: &str| look(&db, off, &hashes, ws, event, &soon());
        let answer = |yes: bool| {
            let p = load(ws);
            let marks = p.hooks.iter().map(|h| (h.mark.clone(), h.event.clone())).collect();
            let (fingerprint, settings, at) = (p.fingerprint, p.settings, now());
            let a = Answer { allow: yes, fingerprint, settings, marks, at, ..Default::default() };
            db.set(&key(ws), &serde_json::to_string(&a).unwrap()).unwrap();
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
        // What else is there has to be compared to know what stops.
        let (p, state) = look(false, "Stop").unwrap();
        assert!(state == State::Changed && !p.hooks[0].allowed);
        answer(false);
        hooks(ws, "Stop", "sh a.sh");
        let (p, state) = look(false, "Stop").unwrap();
        assert!(state == State::Changed && p.files.is_empty());
    }

    /// By hook, with what it runs.
    #[test]
    fn a_change_concerns_only_the_hooks_that_it_is_in() {
        let d = tempfile::tempdir().unwrap();
        let ws = &normalize(d.path());
        let set = |hooks: &[(&str, &str)]| {
            let mut v = json!({"hooks": {}});
            for (event, command) in hooks {
                v["hooks"][event] = json!([{"hooks": [{"type": "command", "command": command}]}]);
            }
            put(&ws.join(".claude/settings.json"), &v.to_string());
        };
        let marks = || load(ws).hooks.into_iter().map(|h| (h.event, h.mark)).collect::<BTreeMap<_, _>>();
        put(&ws.join(".claude/hooks/guard.sh"), "1");
        put(&ws.join(".claude/hooks/lib.sh"), "1");
        let guard = ("PreToolUse", "sh .claude/hooks/guard.sh");
        set(&[guard]);
        let first = marks();
        // Others come, with their scripts somewhere else.
        put(&ws.join("tools/stop.sh"), "1");
        put(&ws.join("tools/hooks/lib.sh"), "1");
        put(&ws.join("tools/hooks/start.sh"), "1");
        set(&[guard, ("Stop", "sh tools/stop.sh"), ("SessionStart", "sh tools/hooks/start.sh")]);
        let more = marks();
        assert_eq!(more["PreToolUse"], first["PreToolUse"]);
        put(&ws.join("tools/stop.sh"), "2");
        put(&ws.join("tools/hooks/lib.sh"), "2");
        let now = marks();
        assert_eq!(now["PreToolUse"], first["PreToolUse"]);
        assert!(now["Stop"] != more["Stop"] && now["SessionStart"] != more["SessionStart"]);
        // A helper that is changed is one also if another hook names it.
        put(&ws.join(".claude/hooks/lib.sh"), "2");
        assert_ne!(marks()["PreToolUse"], first["PreToolUse"]);
        set(&[guard, ("Stop", "sh .claude/hooks/lib.sh")]);
        assert_ne!(marks()["PreToolUse"], first["PreToolUse"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_same_directory_has_the_same_fingerprint() {
        let d = tempfile::tempdir().unwrap();
        let (real, link) = (d.path().join("real"), d.path().join("link"));
        put(&real.join("a.sh"), "x");
        hooks(&real, "Stop", "sh ./a.sh");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (a, b) = (load(&real), load(&link));
        assert_eq!((&a.fingerprint, &a.settings, &a.hooks[0].mark), (&b.fingerprint, &b.settings, &b.hooks[0].mark));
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
            let (out, _) = runs(&Hook { command: command.into(), args, ..Default::default() }, &Places::of(ws));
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

    #[test]
    fn a_decision_is_new_only_beside_one_that_is_known() {
        let (db, ws) = (Db::memory().unwrap(), Path::new("/ws"));
        assert!(!decided_since(&db, ws, ""));
        let yes = json!({"allow": true, "fingerprint": "", "settings": "", "files": [], "dirs": [],
            "marks": {}, "guards": {}, "by": "me", "at": "2026-01-02"});
        db.set(&key(ws), &yes.to_string()).unwrap();
        // Otherwise a question would be taken back and asked again for ever.
        assert!(!decided_since(&db, ws, ""));
        assert!(!decided_since(&db, ws, "2026-01-02"));
        assert!(decided_since(&db, ws, "2026-01-01"));
    }
}
