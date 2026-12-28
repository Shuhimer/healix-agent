//! Files that a session has made, so that it may remove them again.
//!
//! What a program does with files is not reported to anybody, so the workspace
//! is looked at before and after a command. A file is the session's if it was
//! not there before, came into being while the command ran, and nobody has
//! changed it since. In doubt it is not. ADR 73 says what that cannot tell.
use crate::policy::normalize;
use healix_platform::file::{Mark, mark};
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
    Some(normalize(p.parent()?).join(p.file_name()?))
}

fn look(p: &Path) -> Option<(Mark, std::fs::Metadata)> {
    let m = p.symlink_metadata().ok().filter(|m| m.is_file())?;
    Some((mark(&m)?, m))
}

impl Made {
    pub fn now(&self, place: &Path) -> Now {
        match place.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Now::Absent,
            Ok(_) if self.0.get(place).is_some_and(|was| look(place).is_some_and(|l| l.0 == *was)) => Now::Ours,
            _ => Now::Other,
        }
    }
    /// The session has just written this file, which was its own or not there.
    pub fn wrote(&mut self, p: &Path) {
        if let Some(p) = place(p)
            && let Some((mark, _)) = look(&p)
            && (self.0.len() < MAX_MADE || self.0.contains_key(&p))
        {
            self.0.insert(p, mark);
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
    at: SystemTime,
}

fn names(workspace: &Path) -> Option<HashSet<PathBuf>> {
    let mut out = HashSet::new();
    let mut dirs = vec![workspace.to_path_buf()];
    while let Some(d) = dirs.pop() {
        // What cannot be looked at now might seem to be new later.
        for e in std::fs::read_dir(&d).ok()? {
            let e = e.ok()?;
            if out.len() >= MAX_NAMES {
                return None;
            }
            if e.file_type().ok()?.is_dir() && !SKIPPED.iter().any(|s| e.file_name() == *s) {
                dirs.push(e.path());
            }
            out.insert(e.path());
        }
    }
    Some(out)
}

impl Before {
    pub fn new(workspace: &Path, made: &Made) -> Self {
        let workspace = normalize(workspace);
        let ours = made.0.iter().filter(|(p, _)| made.now(p) == Now::Ours).map(|(p, m)| (p.clone(), m.clone()));
        Self { ours: ours.collect(), names: names(&workspace), workspace, at: SystemTime::now() }
    }

    /// What is the session's after the command.
    pub fn after(self) -> Made {
        let since = self.at - TICK;
        // A file that was moved here is older than its name.
        let new = |m: &std::fs::Metadata| m.created().is_ok_and(|t| t >= since);
        let mut out = BTreeMap::new();
        for (p, was) in &self.ours {
            if let Some((now, m)) = look(p)
                && (now.file == was.file || new(&m))
            {
                out.insert(p.clone(), now);
            }
        }
        if let Some(before) = self.names
            && let Some(all) = names(&self.workspace)
        {
            let fresh = all.into_iter().filter(|p| !before.contains(p));
            let fresh = fresh.filter_map(|p| look(&p).filter(|l| new(&l.1)).map(|l| (p, l.0)));
            let fresh: Vec<_> = fresh.take(MAX_MADE + 1).collect();
            if out.len() + fresh.len() <= MAX_MADE {
                out.extend(fresh);
            }
        }
        Made(out)
    }
}
