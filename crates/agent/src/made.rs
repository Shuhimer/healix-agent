//! Files that a session has made, so that it may remove them again.
//!
//! What a program does with files is not reported to anybody, so the workspace
//! is looked at before and after a command. A file is the session's if it was
//! not there before, came into being while the command ran, and nobody has
//! changed it since. In doubt it is not. ADR 73 says what that cannot tell.
use crate::policy::normalize;
use healix_platform::file::{Mark, before_it_goes, look, state};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Names in a workspace that are looked at. In a larger one nothing counts as
/// made by a command.
const MAX_NAMES: usize = 10_000;
/// More files are the result of the work, not what a test left behind.
const MAX_MADE: usize = 200;
/// Directories of many files that nobody removes one by one.
const SKIPPED: &[&str] = &[".git", "node_modules", "target", ".venv", "venv"];
/// The clock of a file system may be behind by one tick.
const TICK: Duration = Duration::from_millis(20);

/// Files by their real names, as the session left them.
#[derive(Debug, Clone, Default)]
pub struct Made(BTreeMap<PathBuf, Mark>);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Now {
    Absent,
    /// Made by the session and as it left it.
    Ours,
    Other,
}

/// Where a file itself is, also if it is a link.
pub fn place(p: &Path) -> Option<PathBuf> {
    // There a file has other names, in capitals or short ones.
    if cfg!(windows) && look(p).is_some() {
        return Some(normalize(p));
    }
    Some(normalize(p.parent()?).join(p.file_name()?))
}

/// A file as somebody has just left it.
pub fn left(place: &Path) -> Option<Mark> {
    look(place).map(|l| l.0)
}

impl Made {
    pub fn now(&self, place: &Path) -> Now {
        match place.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Now::Absent,
            Ok(_) if self.0.get(place).is_some_and(|was| before_it_goes(place).is_some_and(|m| m == *was)) => Now::Ours,
            _ => Now::Other,
        }
    }
    /// The session has just written this file, which was its own or not there.
    pub fn wrote(&mut self, place: PathBuf, mark: Mark) {
        if self.0.len() < MAX_MADE || self.0.contains_key(&place) {
            self.0.insert(place, mark);
        }
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn stored(&self) -> Value {
        json!(self.0.iter().filter_map(|(p, m)| Some((p.to_str()?, m))).collect::<BTreeMap<_, _>>())
    }
    pub fn read(v: Value) -> Self {
        // What cannot be read asks.
        Self(serde_json::from_value(v).unwrap_or_default())
    }
}

/// A workspace just before a command runs.
pub struct Before {
    workspace: PathBuf,
    /// What was the session's at that moment.
    ours: BTreeMap<PathBuf, Mark>,
    /// All names, unless there are too many.
    names: Option<HashSet<PathBuf>>,
    git: BTreeMap<PathBuf, Mark>,
    at: SystemTime,
}

/// Visit every name once and collect repository markers as we go. Do not
/// keep a second set of all paths just to find new names after the command.
fn names(workspace: &Path, mut visit: impl FnMut(PathBuf)) -> Option<Vec<PathBuf>> {
    let mut repos = Vec::new();
    let mut count = 0;
    let mut dirs = vec![workspace.to_path_buf()];
    while let Some(d) = dirs.pop() {
        // What cannot be looked at now might seem to be new later.
        for e in std::fs::read_dir(&d).ok()? {
            let e = e.ok()?;
            if count >= MAX_NAMES {
                return None;
            }
            count += 1;
            let path = e.path();
            let name = path.file_name()?;
            if name == ".git" || cfg!(windows) && name.eq_ignore_ascii_case(".git") {
                repos.push(path.clone());
            }
            if e.file_type().ok()?.is_dir() && !SKIPPED.iter().any(|s| name == *s) {
                dirs.push(path.clone());
            }
            visit(path);
        }
    }
    Some(repos)
}

/// The state of the repositories in and around a workspace. When `git` puts
/// files of a person back, from a stash or a commit, this changes too.
fn git(workspace: &Path, repos: &[PathBuf]) -> BTreeMap<PathBuf, Mark> {
    let above = workspace.ancestors().map(|a| a.join(".git")).find(|g| g.exists());
    let mut out = BTreeMap::new();
    let mut visited = HashSet::new();
    for g in above.iter().chain(repos.iter().filter(|p| Some(*p) != above.as_ref())) {
        let mut dirs = g.parent().map(crate::rules::git_dirs).unwrap_or_default();
        dirs.push(g.clone());
        for d in dirs {
            // The root .git is also an ancestor. Worktrees can refer to
            // the same common directory in this observation.
            if !visited.insert(d.clone()) {
                continue;
            }
            #[cfg(test)]
            REPO_VISITS.with(|v| v.borrow_mut().push(d.clone()));
            let files = std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path());
            for f in files.chain([d.join("refs/stash"), d.join("logs/refs/stash")]) {
                if let Some(mark) = state(&f) {
                    out.insert(f, mark);
                }
            }
        }
    }
    out
}

impl Before {
    pub fn new(workspace: &Path, made: &Made) -> Self {
        let workspace = normalize(workspace);
        let ours = made.0.iter().filter(|(p, _)| made.now(p) == Now::Ours).map(|(p, m)| (p.clone(), m.clone()));
        let mut before = HashSet::new();
        let repos = names(&workspace, |p| {
            before.insert(p);
        });
        let git = git(&workspace, repos.as_deref().unwrap_or_default());
        let names = repos.map(|_| before);
        Self { ours: ours.collect(), names, git, workspace, at: SystemTime::now() }
    }

    /// What is the session's after the command.
    pub fn after(self) -> Made {
        let since = self.at - TICK;
        let mut fresh = Vec::new();
        let repos = self.names.as_ref().and_then(|before| {
            names(&self.workspace, |p| {
                if !before.contains(&p) {
                    fresh.push(p);
                }
            })
        });
        let after = git(&self.workspace, repos.as_deref().unwrap_or_default());
        let same_git = repos.is_some() && after == self.git;
        // A file that was moved here is older than its name. One from another
        // disk is new, but keeps the time of its content.
        let late = |t: std::io::Result<SystemTime>| t.is_ok_and(|t| t >= since);
        let new = |m: &std::fs::Metadata| same_git && late(m.created()) && late(m.modified());
        let mut out = BTreeMap::new();
        for (p, was) in &self.ours {
            if let Some((now, m)) = look(p)
                && (now.file == was.file || new(&m))
            {
                out.insert(p.clone(), now);
            }
        }
        if repos.is_some() {
            let fresh = fresh.into_iter().filter_map(|p| look(&p).filter(|l| new(&l.1)).map(|l| (p, l.0)));
            let fresh: Vec<_> = fresh.take(MAX_MADE + 1).collect();
            if out.len() + fresh.len() <= MAX_MADE {
                out.extend(fresh);
            }
        }
        Made(out)
    }
}

#[cfg(test)]
thread_local! {
    static REPO_VISITS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[test]
fn efficiency_observe_each_repository_once_per_snapshot() {
    let t = tempfile::tempdir().unwrap();
    let root = normalize(t.path());
    let git = root.join(".git");
    std::fs::create_dir(&git).unwrap();
    // A linked worktree can also point back at the root's common directory.
    std::fs::create_dir_all(git.join("worktrees/linked")).unwrap();
    std::fs::write(git.join("worktrees/linked/commondir"), "../..").unwrap();
    std::fs::create_dir(root.join("linked")).unwrap();
    std::fs::write(root.join("linked/.git"), "gitdir: ../.git/worktrees/linked").unwrap();
    let count = || REPO_VISITS.with(|v| v.borrow().iter().filter(|p| **p == git).count());
    let before = Before::new(&root, &Made::default());
    assert_eq!(count(), 1);
    std::fs::write(git.join("HEAD"), b"new").unwrap();
    let new = root.join("restored");
    std::fs::write(&new, b"from a checkout").unwrap();
    assert_eq!(before.after().now(&new), Now::Other);
    assert_eq!(count(), 2);
}

#[test]
fn efficiency_an_incomplete_scan_cannot_claim_a_replacement() {
    let t = tempfile::tempdir().unwrap();
    let root = normalize(t.path());
    let path = root.join("previous");
    let mut snapshot = Before::new(&root, &Made::default());
    snapshot.names = None;
    snapshot.ours.insert(path.clone(), Mark { file: "not the same file".into(), state: String::new() });
    std::fs::write(&path, b"other").unwrap();
    assert_eq!(snapshot.after().now(&path), Now::Other);
}
