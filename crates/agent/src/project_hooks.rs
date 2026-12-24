//! Hooks in the settings files of a project.
//!
//! Whoever can change the project can change them, and the agent works there.
//! So they are a proposal: a person allows all of them for one directory, and
//! the answer counts for exactly these hooks and for the content of the files
//! of the project that their commands name.
use crate::policy::normalize;
use crate::rules::project_files;
use crate::runtime::Runtime;
use anyhow::{Result, bail};
use healix_core::settings::{Hook, HookGroup, project_hooks};
use healix_core::{brand, mcp_json, now, sha256_hex};
use healix_storage::Db;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Limits of what is compared before each run.
const MAX_FILE: u64 = 4 << 20;
const MAX_FILES: usize = 1000;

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
    /// Hash of each file that the hooks name.
    pub files: BTreeMap<PathBuf, String>,
    pub fingerprint: String,
    pub notes: Vec<String>,
    pub problem: Option<String>,
    pub(crate) off: bool,
}

/// Read what a project proposes, and what it would run.
pub fn load(workspace: &Path) -> Project {
    let mut p = Project::default();
    let mut raw = vec![];
    for f in project_files(workspace) {
        let one = match std::fs::read_to_string(&f) {
            Ok(s) => project_hooks(&s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => Err(e.to_string()),
        };
        match one {
            Ok(h) => {
                p.off |= h.off;
                p.notes.extend(h.notes.into_iter().map(|n| format!("{}: {n}", f.display())));
                if h.raw.as_object().is_some_and(|o| !o.is_empty()) {
                    raw.push(json!([f, mcp_json::sorted(&h.raw)]));
                }
                p.hooks.extend(h.hooks.into_iter().map(|(e, g)| (f.clone(), e, g)));
            }
            Err(e) => p.problem = Some(format!("{}: {e}", f.display())),
        }
    }
    if p.hooks.is_empty() {
        return p;
    }
    let mut named = BTreeSet::new();
    for h in p.hooks.iter().flat_map(|(_, _, g)| g).flat_map(|g| &g.hooks).filter(|h| h.kind == "command") {
        name_files(h, workspace, &mut named);
    }
    // Where helpers of such scripts are by convention.
    let mut dirs: Vec<PathBuf> = [".claude/hooks", ".healix/hooks"].map(|d| workspace.join(d)).into();
    dirs.extend(named.iter().filter_map(|f| f.parent()).filter(|d| holds_hooks(d, workspace)).map(Path::to_path_buf));
    for d in dirs {
        let all = ignore::WalkBuilder::new(d).standard_filters(false).build().flatten();
        named.extend(all.map(|e| e.into_path()).take(MAX_FILES + 1));
    }
    named.retain(|f| f.is_file() && !is_output(f));
    if named.len() > MAX_FILES {
        p.problem = Some(format!("the hooks name more than {MAX_FILES} files"));
        return p;
    }
    for f in named {
        match f.metadata() {
            Ok(m) if m.len() <= MAX_FILE => {}
            Ok(_) => p.problem = Some(format!("{} is too large to be compared", f.display())),
            Err(e) => p.problem = Some(format!("{}: {e}", f.display())),
        }
        if p.problem.is_some() {
            return p;
        }
        match std::fs::read(&f) {
            Ok(b) => drop(p.files.insert(f, sha256_hex(b))),
            Err(e) => p.problem = Some(format!("{}: {e}", f.display())),
        }
    }
    p.fingerprint = sha256_hex(json!([raw, p.files]).to_string());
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

/// Files that a command may name. Rather too many than too few.
fn name_files(h: &Hook, workspace: &Path, out: &mut BTreeSet<PathBuf>) {
    static TARGET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\d?>>?\s*("[^"]*"|'[^']*'|[^\s;|&]+)"#).expect("static pattern"));
    let mut words: Vec<String> = vec![];
    match &h.args {
        Some(args) => words.extend(std::iter::once(&h.command).chain(args).map(|a| without_variables(a))),
        None => {
            // What a command writes to is no part of it.
            let line = TARGET.replace_all(&h.command, " ").into_owned();
            let line = without_variables(&line);
            words.extend(line.split(['"', '\'']).map(String::from));
            words.push(line.replace(['"', '\''], ""));
        }
    }
    for w in words.clone() {
        words.extend(w.split(|c: char| c.is_whitespace() || ";|&()<>=,`{}".contains(c)).map(String::from));
    }
    let words: BTreeSet<&str> = words.iter().map(|w| w.trim()).filter(|w| !w.is_empty() && w.len() < 4096).collect();
    let mut bases = vec![workspace.to_path_buf()];
    let inside = |p: &Path| p.starts_with(workspace);
    // `cd sub && ./check.sh`
    bases.extend(words.iter().map(|w| workspace.join(w)).filter(|d| inside(d) && d != workspace && d.is_dir()));
    for b in &bases {
        for w in &words {
            let p = b.join(w);
            // Programs of the system are not the project's.
            if (inside(&p) || !Path::new(w).is_absolute()) && p.is_file() {
                out.insert(p);
            }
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
    }
}

fn key(workspace: &Path) -> String {
    format!("hooks.project.{}", sha256_hex(normalize(workspace).to_string_lossy().as_bytes()))
}

/// What a person answered for this directory.
fn answered(db: &Db, workspace: &Path) -> Option<Value> {
    db.get(&key(workspace)).ok().flatten().and_then(|v| serde_json::from_str(&v).ok())
}

/// Whether an allowed hook runs this file. The policy asks before it changes.
pub(crate) fn runs_file(db: &Db, workspace: &Path, file: &Path) -> bool {
    let known = answered(db, workspace).filter(|a| a["allow"] == true);
    let files = known.iter().flat_map(|a| a["files"].as_array()).flatten().filter_map(Value::as_str);
    files.into_iter().any(|f| normalize(Path::new(f)) == normalize(file))
}

impl Project {
    pub fn state(&self, rt: &Runtime, workspace: &Path) -> State {
        self.state_in(&rt.db, rt.config.shared.hooks_off, workspace)
    }

    /// `off`: the operator wants no hooks at all.
    pub fn state_in(&self, db: &Db, off: bool, workspace: &Path) -> State {
        if off || self.off {
            return State::Off;
        }
        if self.problem.is_some() {
            return State::Invalid;
        }
        match answered(db, workspace) {
            // Taking away what was allowed is a change like others.
            a if self.hooks.is_empty() && a.as_ref().is_none_or(|a| a["allow"] != true) => State::Off,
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
    let p = load(workspace);
    if let Some(e) = &p.problem {
        bail!("{e}");
    }
    if p.hooks.is_empty() && yes {
        bail!("the settings of this project have no hooks");
    }
    if p.fingerprint != fingerprint {
        bail!("the hooks, or a file that they name, have changed in the meantime; look at them again");
    }
    let v = json!({"allow": yes, "fingerprint": fingerprint, "files": p.files.keys().collect::<Vec<_>>(), "by": by, "at": now()});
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
pub fn status(rt: &Runtime, workspace: &Path) -> Value {
    let shared = &rt.config.shared;
    let mut hooks = vec![];
    let mut add = |source: &str, file: &Path, event: &str, groups: &[HookGroup], state: &str| {
        for (g, h) in groups.iter().flat_map(|g| g.hooks.iter().map(move |h| (g, h))) {
            hooks.push(json!({"source": source, "file": file, "event": event, "matcher": g.matcher, "type": h.kind,
                "runs": h.runs(), "if": h.only_if, "async": h.aside, "timeout": h.timeout, "variables": h.env_vars, "state": state}));
        }
    };
    let own = rt.paths.config_file();
    for (e, g) in &shared.hooks {
        add("user", &own, e, g, "active");
    }
    let p = load(workspace);
    let state = p.state(rt, workspace);
    for (f, e, g) in &p.hooks {
        add("project", f, e, g, state.name());
    }
    let unused = shared.notes.iter().filter(|n| n.starts_with("hooks.")).chain(&p.notes);
    let mut v = json!({"hooks": hooks, "unused": unused.collect::<Vec<_>>(), "off": shared.hooks_off, "project": null});
    if !p.hooks.is_empty() || state != State::Off {
        v["project"] = json!({"workspace": workspace, "state": state.name(), "fingerprint": p.fingerprint,
            "files": p.files.keys().collect::<Vec<_>>(), "problem": p.problem});
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_a_command_are_found() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path();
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
            name_files(&Hook { command: command.into(), args, ..Default::default() }, ws, &mut out);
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
