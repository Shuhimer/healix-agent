//! Files with instructions that the person and a project have for agents:
//! `AGENTS.md`, `CLAUDE.md` and what they take in with `@path`.
//!
//! A project is data. Its files may not bring in others from outside it unless
//! the person allowed that, and nothing brings in what may not be read.
mod claude;
use crate::aside::beside;
use crate::policy::normalize;
use crate::runtime::Runtime;
use anyhow::{Result, bail};
use healix_core::i18n::Said;
use healix_core::redact::redact;
use healix_core::settings::expand_home;
use healix_core::{sha256_hex, text};
use healix_platform::sys::{may_instruct, names_host, owner_of};
use healix_providers::Message;
use regex::Regex;
use serde::Serialize;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

/// In the order in which a directory gives them.
const NAMES: [&str; 4] = ["AGENTS.md", "CLAUDE.md", ".claude/CLAUDE.md", LOCAL];
/// Notes of one person, which stay out of the repository.
const LOCAL: &str = "CLAUDE.local.md";
/// Files that take in files that take in files.
const MAX_DEPTH: usize = 4;
/// Files that are taken in, others that are named, and names of one file.
const MAX_FILES: usize = 50;
const MAX_NAMED: usize = 100;
const MAX_NAMES: usize = 200;
/// Bytes of one file, of all that a conversation begins with, of a directory
/// further down, and of all of those. The remark about what is missing counts.
const ONE: usize = 16_000;
const ALL: usize = 32_000;
const BELOW: usize = 8_000;
pub(crate) const ALL_BELOW: usize = 32_000;
const REMARK: usize = 1_500;
const MAX_SIZE: u64 = 1024 * 1024;

/// One file and what became of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct File {
    pub path: String,
    /// `person`, `project` or `below` for a directory further down.
    pub scope: &'static str,
    /// The file that names it.
    pub from: Option<String>,
    /// `read`, `cut` or `left`.
    pub state: &'static str,
    /// Why it was left: `outside`, `refused`, `protected`, `missing`, `deep`,
    /// `limit`, `same`, `points`, `host`, `owner` or `unreadable`. `more` stands
    /// for as many others as `bytes` says, `repository` for one around the
    /// workspace that belongs to somebody else.
    pub why: &'static str,
    /// What was taken in.
    pub bytes: usize,
    /// Of a file outside the project: what a person is asked about, and where
    /// it really is.
    pub fingerprint: Option<String>,
    pub target: Option<String>,
}

/// The directory that the files of a project belong to: the repository, or the
/// workspace if there is none. Never the home directory or one above it, which
/// may be a repository for other reasons, nor one of somebody else.
pub fn root(rt: &Runtime, workspace: &Path) -> PathBuf {
    around(rt, workspace).0
}

/// The same, and the repository that would have been it if its owner could
/// give instructions here.
fn around(rt: &Runtime, workspace: &Path) -> (PathBuf, Option<PathBuf>) {
    let ws = normalize(workspace);
    let mut passed = None;
    let mut foreign = false;
    for d in ws.ancestors() {
        if d != ws && holds_home(d) {
            break;
        }
        foreign |= d != ws && !ours(rt, d, &ws);
        let git = d.join(".git");
        if git.symlink_metadata().is_err() {
            continue;
        }
        if !foreign && ours(rt, &git, &ws) {
            return (d.into(), None);
        }
        if d != ws {
            passed.get_or_insert(git);
        }
        if foreign {
            break;
        }
    }
    (ws, passed)
}

/// Whether the owner of a file may give instructions in this workspace. In a
/// directory that others can write to, anybody can put one.
pub(crate) fn ours(rt: &Runtime, p: &Path, workspace: &Path) -> bool {
    let of = rt.owner.get().copied().unwrap_or(owner_of);
    may_instruct(of(p), of(workspace))
}

fn holds_home(d: &Path) -> bool {
    let home = expand_home("~/");
    home.is_absolute() && normalize(&home).starts_with(d)
}

/// Where files that a directory names may come from without a question. If the
/// home directory is the project, that is not all of it.
pub(crate) fn within(root: &Path, d: &Path) -> PathBuf {
    if holds_home(root) { normalize(d) } else { root.into() }
}

/// Where the answer about a file outside a project is kept.
fn answer_key(root: &Path, fingerprint: &str) -> String {
    format!("instructions.project.{}.{fingerprint}", sha256_hex(root.to_string_lossy().as_bytes()))
}

/// Remember whether a file outside may be taken in here. It is the place that
/// counts: a link that leads elsewhere is a new question.
/// `by` is who said so. Whoever waits for this may have given up, so it is
/// written down here and not there.
pub fn answer(rt: &Runtime, by: &str, session: &str, workspace: &Path, fingerprint: &str, yes: bool) -> Result<String> {
    let known = overview(rt, session, workspace)?;
    let Some(f) = known.iter().find(|f| f.fingerprint.as_deref() == Some(fingerprint)) else {
        bail!(Said::new("e.no_file_with_instructions_names_this_one"));
    };
    rt.db.set(&answer_key(&root(rt, workspace), fingerprint), if yes { "yes" } else { "no" })?;
    let file = f.target.clone().unwrap_or_default();
    let what = serde_json::json!({"workspace": workspace, "fingerprint": fingerprint, "allow": yes});
    rt.db.audit(by, "instruction.decide", &file, &what)?;
    Ok(file)
}

struct Reader<'a> {
    rt: &'a Runtime,
    workspace: &'a Path,
    /// Looked for when it is needed: what the person wrote does not wait for
    /// the disk of the project.
    root: OnceCell<PathBuf>,
    /// Where the workspace really is, as far as its disk says so.
    place: OnceCell<PathBuf>,
    scope: &'static str,
    left: usize,
    /// Real paths, so that each is taken in once.
    seen: Vec<PathBuf>,
    files: Vec<File>,
    out: String,
    taken: usize,
    named: usize,
    more: usize,
}

impl<'a> Reader<'a> {
    fn new(rt: &'a Runtime, workspace: &'a Path, scope: &'static str, left: usize) -> Self {
        let (root, place, left) = (OnceCell::new(), OnceCell::new(), left - REMARK);
        let (seen, files, out) = (vec![], vec![], String::new());
        Self { rt, workspace, root, place, scope, left, seen, files, out, taken: 0, named: 0, more: 0 }
    }

    fn root(&self) -> &Path {
        self.root.get_or_init(|| root(self.rt, self.workspace))
    }

    /// Whether a file belongs to the project. What the person named elsewhere
    /// is not kept waiting by a project that does not answer.
    fn in_project(&self, p: &Path) -> bool {
        if self.scope == "person" {
            let ws = self.place.get_or_init(|| {
                let ws = self.workspace.to_path_buf();
                let real = beside(Duration::from_secs(1), "workspace", self.workspace, move || normalize(&ws));
                real.unwrap_or_else(|| clean(self.workspace))
            });
            // Only a repository around both can have it too.
            let shared = ws.ancestors().find(|d| p.starts_with(d)).into_iter().flat_map(Path::ancestors);
            let mut around = shared.take_while(|d| !holds_home(d));
            if !p.starts_with(ws) && !around.any(|d| d.join(".git").symlink_metadata().is_ok()) {
                return false;
            }
        }
        p.starts_with(self.root())
    }

    fn shown(&self, p: &Path) -> String {
        let below = if self.scope == "person" { None } else { p.strip_prefix(self.root()).ok() };
        let s = match below {
            Some(r) => r.to_string_lossy().replace('\\', "/"),
            None => p.to_string_lossy().into_owned(),
        };
        redact(&s.replace(char::is_control, " "))
    }

    /// Whether nothing more that others name is looked at.
    fn full(&self) -> bool {
        self.taken >= MAX_FILES || self.named >= MAX_NAMED
    }

    fn leave(&mut self, f: File) {
        self.named += usize::from(f.from.is_some());
        self.files.push(f);
    }

    /// Take in a file and what it names. `within`: where files may come from
    /// without a question; `None` if the person's own file names it.
    fn take(&mut self, p: &Path, from: Option<&str>, depth: usize, within: Option<&Path>) {
        self.inspect(p, from, depth, within, None);
    }

    fn inspect(
        &mut self,
        p: &Path,
        from: Option<&str>,
        depth: usize,
        within: Option<&Path>,
        rule: Option<claude::Rule<'_>>,
    ) {
        let mut f = File { scope: self.scope, from: from.map(String::from), state: "left", ..Default::default() };
        // The text decides, because asking the system may already contact it.
        let near = || p.starts_with(&self.rt.paths.config_dir) || self.in_project(p);
        if names_host(&p.to_string_lossy()) && !near() {
            (f.path, f.why) = (self.shown(p), "host");
            return self.leave(f);
        }
        let real = normalize(p);
        let project = !real.starts_with(&self.rt.paths.config_dir) && self.in_project(&real);
        // One of the project is known by its place there, not by a link to it.
        f.path = self.shown(&if project { real.clone() } else { clean(p) });
        if self.seen.contains(&real) {
            return;
        }
        if depth > MAX_DEPTH {
            f.why = "deep";
            return self.leave(f);
        }
        self.seen.push(real.clone());
        let free = match within.is_none() && !project {
            true => self.rt.policy.may_quote_own(&real),
            false => self.rt.policy.may_quote(&real, self.workspace, within.is_none()),
        };
        if !free {
            f.why = "protected";
            return self.leave(f);
        }
        if within.is_some_and(|w| !real.starts_with(w)) {
            let id = sha256_hex(real.to_string_lossy().as_bytes());
            let known = self.rt.db.get(&answer_key(self.root(), &id)).ok().flatten();
            (f.fingerprint, f.target) = (Some(id), Some(real.display().to_string()));
            if known.as_deref() != Some("yes") {
                f.why = if known.is_some() { "refused" } else { "outside" };
                return self.leave(f);
            }
        }
        // What a file of the project says and names, the project says and
        // names, also if the person's own file led there.
        let theirs = within.is_some() || project;
        if (project || rule.is_some() && self.scope == "person") && !ours(self.rt, &real, self.workspace) {
            f.why = "owner";
            return self.leave(f);
        }
        let raw = match read(&real) {
            Ok(t) => t,
            Err(why) => {
                f.why = why;
                return self.leave(f);
            }
        };
        // An explicit import of a conditional rule also respects its scope.
        let imported_rule = || real.ancestors().any(|d| d.ends_with(".claude/rules"));
        let rule = rule.or_else(|| (from.is_some() && imported_rule()).then_some(claude::Rule::Initial));
        let raw = if let Some(rule) = rule {
            let Some(t) = rule.apply(raw) else { return };
            t
        } else {
            raw
        };
        let body =
            if theirs { tame(&redact(&without_comments(&visible(&raw)))) } else { redact(&without_comments(&raw)) };
        let name = f.path.clone();
        let local = p.file_name().is_some_and(|n| n == LOCAL);
        let marked = |part: &str| match theirs {
            true => marked(&name, if local { "local notes, not verified" } else { "" }, part) + "\n\n",
            false => format!("[{name}]\n{part}\n\n"),
        };
        // Also for the remark where something was cut.
        let room = self.left.min(ONE).saturating_sub(marked("").len() + 50);
        if room < 200 && body.len() > room {
            f.why = "limit";
            return self.leave(f);
        }
        let (mut part, cut) = text::truncate_middle(body.trim(), room);
        if cut && theirs {
            // What followed something else may now begin a line.
            part = tame(&part);
        }
        (f.state, f.bytes) = (if cut { "cut" } else { "read" }, part.len());
        self.files.push(f);
        self.taken += 1;
        if !part.is_empty() {
            let part = marked(&part);
            self.left = self.left.saturating_sub(part.len());
            self.out.push_str(&part);
        }
        let within = within.map(Path::to_path_buf).or_else(|| project.then(|| self.root().into()));
        let dir = p.parent().unwrap_or(Path::new("")).to_path_buf();
        // Only what the model sees too.
        let (all, more) = imports(&part, MAX_NAMES);
        self.more += more;
        for (n, i) in all.iter().enumerate() {
            if self.full() {
                self.more += all.len() - n;
                break;
            }
            match find(&dir, i) {
                Some(q) => self.take(&q, Some(&name), depth + 1, within.as_deref()),
                // `@types/node` or `@somebody` is no file.
                None if Path::new(i).extension().is_some() => {
                    let path = redact(&i.replace(char::is_control, " "));
                    let (from, why) = (Some(name.clone()), "missing");
                    self.leave(File { path, scope: self.scope, from, state: "left", why, ..Default::default() });
                }
                None => {}
            }
        }
    }

    /// What a directory itself has.
    fn directory(&mut self, d: &Path) {
        let there: Vec<(&str, PathBuf)> =
            NAMES.iter().map(|n| (*n, d.join(n))).filter(|(_, p)| p.symlink_metadata().is_ok()).collect();
        let within = within(self.root(), d);
        let texts: Vec<_> = there
            .iter()
            .map(|(_, p)| Some(p).filter(|p| self.rt.policy.may_quote(&normalize(p), self.workspace, false)))
            .map(|p| p.filter(|p| ours(self.rt, p, self.workspace)))
            .map(|p| p.filter(|p| normalize(p).starts_with(&within)).and_then(|p| read(&normalize(p)).ok()))
            .collect();
        for (i, (_, p)) in there.iter().enumerate() {
            let same = |j: usize| texts[i].as_deref().map(str::trim) == texts[j].as_deref().map(str::trim);
            let points = |j: usize| texts[i].as_ref().is_some_and(|t| only_names(t, there[j].0));
            let other = |j: &usize| *j != i && texts[*j].is_some() && texts[i].is_some();
            let why = if (0..i).filter(other).any(same) {
                "same"
            } else if (0..there.len())
                .filter(other)
                .any(|j| points(j) && !(j > i && only_names(texts[j].as_deref().unwrap_or(""), there[i].0)))
            {
                "points"
            } else {
                self.take(p, None, 0, Some(&within));
                continue;
            };
            let path = self.shown(&clean(p));
            self.files.push(File { path, scope: self.scope, state: "left", why, ..Default::default() });
        }
    }

    /// The text with a remark about what is missing in it.
    fn finish(mut self) -> (String, Vec<File>) {
        let reason = |w: &str| match w {
            "outside" => Some("outside the project; the operator can allow it"),
            "refused" => Some("outside the project; the operator refused it"),
            "protected" => Some("protected by the policy"),
            "host" => Some("on another computer"),
            "deep" => Some("named too many files deep"),
            "limit" => Some("no room left"),
            "owner" => Some("belongs to another account"),
            "repository" => Some("belongs to another account, so nothing above the workspace is read"),
            "unreadable" => Some("no text, or too large"),
            _ => None,
        };
        let all: Vec<_> = self.files.iter().filter_map(|f| Some((&f.path, reason(f.why)?))).collect();
        let mut left = String::new();
        let mut n = 0;
        for (path, why) in all.iter().take(10) {
            let one = format!("{}\"{}\" ({why})", if n > 0 { ", " } else { "" }, plain(path, 100));
            if left.len() + one.len() > REMARK - 60 {
                break;
            }
            left.push_str(&one);
            n += 1;
        }
        let more = all.len() - n + self.more;
        if more > 0 {
            left.push_str(&format!("{}{more} more", if n > 0 { " and " } else { "" }));
        }
        if !left.is_empty() {
            self.out.push_str(&format!("Not taken in: {left}.\n"));
        }
        if self.more > 0 {
            let (scope, bytes) = (self.scope, self.more);
            self.files.push(File { scope, state: "left", why: "more", bytes, ..Default::default() });
        }
        (self.out.trim_end().to_string(), self.files)
    }
}

/// What the person has written for all projects.
pub fn person(rt: &Runtime, workspace: &Path) -> (String, Vec<File>) {
    let mut r = Reader::new(rt, workspace, "person", ALL);
    let p = rt.paths.config_dir.join(NAMES[0]);
    if p.exists() {
        r.take(&p, None, 0, None);
    }
    if let Some(own) = claude::own() {
        r.rules(&own, None);
    }
    r.finish()
}

/// From the root of the repository down to the workspace. If there is not room
/// for all, what is nearer to the workspace goes first.
pub fn project(rt: &Runtime, workspace: &Path) -> (String, Vec<File>) {
    let mut r = Reader::new(rt, workspace, "project", ALL);
    let ws = normalize(workspace);
    let (root, passed) = around(rt, workspace);
    let _ = r.root.set(root.clone());
    let mut parts = vec![];
    for d in ws.ancestors().take_while(|d| d.starts_with(&root)) {
        r.directory(d);
        r.rules(&d.join(".claude"), Some(&within(&root, d)));
        parts.push((std::mem::take(&mut r.out), std::mem::take(&mut r.files)));
    }
    for (out, files) in parts.into_iter().rev() {
        r.out.push_str(&out);
        r.files.extend(files);
    }
    if let Some(p) = passed {
        let path = r.shown(&p);
        r.files.push(File { path, scope: "project", state: "left", why: "repository", ..Default::default() });
    }
    r.finish()
}

/// Of one directory of the project, named as [`below`] does.
pub fn directory(rt: &Runtime, workspace: &Path, name: &str) -> (String, Vec<File>) {
    if let Some(key) = name.strip_prefix(claude::PREFIX) {
        return claude::known(rt, workspace, key).unwrap_or_default();
    }
    let mut r = Reader::new(rt, workspace, "below", BELOW);
    let d = r.root().join(name);
    // It may have become a link since.
    if normalize(&d).starts_with(r.root()) {
        r.directory(&d);
        let limit = within(r.root(), &d);
        r.rules(&d.join(".claude"), Some(&limit));
    }
    r.finish()
}

/// Everything for a workspace, with the directories further down that the
/// conversation of `session` knows, if there is one.
pub fn overview(rt: &Runtime, session: &str, workspace: &Path) -> Result<Vec<File>> {
    let mut out = person(rt, workspace).1;
    out.extend(project(rt, workspace).1);
    let below = rt.sessions.stored_frame(session)?.map(|f| f.below()).unwrap_or_default();
    out.extend(crate::prompt::nested(rt, workspace, &below, 0).into_iter().flat_map(|(_, _, f)| f));
    Ok(out)
}

/// Files that the latest calls have read or changed, as the model named them.
/// Goes by the stored conversation, so nothing is lost if the program ends.
pub(crate) fn used(active: &[(i64, Message)]) -> Vec<String> {
    let Some(at) = active.iter().rposition(|(_, m)| matches!(m, Message::Assistant { .. })) else { return vec![] };
    let Message::Assistant { tool_calls, .. } = &active[at].1 else { return vec![] };
    let went_well = |id: &str| {
        let mut later = active[at..].iter().map(|(_, m)| m);
        later.any(|m| matches!(m, Message::Tool { call_id, is_error: false, .. } if call_id == id))
    };
    let files = tool_calls.iter().filter(|c| matches!(c.name.as_str(), "read" | "write" | "edit") && went_well(&c.id));
    files.filter_map(|c| c.arguments["path"].as_str().map(String::from)).collect()
}

/// Directories of the project that these files are in, from the top, without
/// those that every conversation knows.
pub(crate) fn below(rt: &Runtime, workspace: &Path, used: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let (root, ws) = (root(rt, workspace), normalize(workspace));
    for p in used {
        let p = normalize(&crate::tool::resolve(workspace, p));
        let Some(dir) = p.parent().filter(|d| d.starts_with(&root)) else { continue };
        let mut found = vec![];
        for d in dir.ancestors().take_while(|d| !ws.starts_with(d)) {
            // A file with instructions tells about itself.
            if !NAMES.iter().any(|n| d.join(n) == p)
                && let Ok(rel) = d.strip_prefix(&root)
                && let Some(name) = usable(rel)
            {
                found.push(name);
            }
        }
        found.into_iter().rev().filter(|n| !out.contains(n)).collect::<Vec<_>>().into_iter().for_each(|n| out.push(n));
    }
    if !used.is_empty() {
        let scoped = claude::matching(rt, workspace, &root, &ws, used, &out);
        out.extend(scoped);
    }
    out
}

/// The name of a directory whose instructions count here. What was installed
/// there and other working copies are not part of the project.
fn usable(rel: &Path) -> Option<String> {
    let parts: Vec<&str> = rel.components().map(|c| c.as_os_str().to_str()).collect::<Option<_>>()?;
    let foreign = parts.iter().any(|p| [".git", "node_modules"].contains(p))
        || parts.windows(2).any(|w| w == [".claude", "worktrees"]);
    let name = parts.join("/");
    (!foreign && !name.is_empty() && !name.contains(|c: char| c.is_control() || c == '"')).then_some(name)
}

/// Without `.` and `..`, but with links as they are.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn read(p: &Path) -> Result<String, &'static str> {
    let m = p.metadata().map_err(|_| "missing")?;
    // Nothing that may never end or never answer.
    if !m.is_file() || m.len() > MAX_SIZE {
        return Err("unreadable");
    }
    let mut b = vec![];
    std::fs::File::open(p).and_then(|f| f.take(MAX_SIZE).read_to_end(&mut b)).map_err(|_| "unreadable")?;
    let t = crate::tools::body::decode(&b, p).map_err(|_| "unreadable")?;
    Ok(t.replace("\r\n", "\n"))
}

/// The file that `@name` stands for in a file of `dir`. What ends a sentence
/// may belong to the name or not.
fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    let short = name.trim_end_matches([',', '.', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\'', '*', '_']);
    let there = |n: &&str| {
        let p = if n.starts_with("~/") { expand_home(n) } else { dir.join(n) };
        // One on another computer is not looked for, only told.
        names_host(n).then(|| p.clone()).or_else(|| (!p.is_dir() && p.exists()).then_some(p))
    };
    [name, short].iter().filter(|n| !n.is_empty()).find_map(there)
}

/// Lines and whether they belong to a block of code.
fn lines(text: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut fence: Option<(char, usize)> = None;
    text.split_inclusive('\n').map(move |l| {
        let t = l.trim();
        let c = t.chars().next().filter(|c| "`~".contains(*c));
        let n = c.map_or(0, |c| t.chars().take_while(|x| *x == c).count());
        match fence {
            Some((f, len)) => {
                if c == Some(f) && n >= len && t.len() == n {
                    fence = None;
                }
                (l, true)
            }
            None if n >= 3 && !(c == Some('`') && t[n..].contains('`')) => {
                fence = c.map(|c| (c, n));
                (l, true)
            }
            None => (l, false),
        }
    })
}

/// Without `<!-- -->` at the beginning of a line, which a person who looks at
/// the text does not see either.
fn without_comments(text: &str) -> String {
    let mut out = String::new();
    let mut hidden: Option<String> = None;
    for (l, code) in lines(text) {
        let l = match &mut hidden {
            Some(h) => {
                h.push_str(l);
                l
            }
            None if !code && l.trim_start().starts_with("<!--") => {
                hidden = Some(l.into());
                l
            }
            None => {
                out.push_str(l);
                continue;
            }
        };
        if let Some((_, rest)) = l.split_once("-->") {
            hidden = None;
            if !rest.trim().is_empty() {
                out.push_str(rest);
            }
        }
    }
    // One that never ends hides nothing.
    out + &hidden.unwrap_or_default()
}

/// A name for a line of the program's own.
fn plain(name: &str, most: usize) -> String {
    text::fit(&visible(name), most).replace(['"', '<', '>'], "_")
}

/// Without characters that nobody sees: with them a line looks like a heading
/// or a mark to the model, but not to who compares it. They stay where writing
/// and pictures need them, which is after something outside of ASCII.
pub(crate) fn visible(t: &str) -> String {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Cf}\p{Default_Ignorable_Code_Point}\p{Cc}--\n\r\t\x0b\x0c\x{85}]").expect("static pattern")
    });
    let joins = |c: char| matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}');
    let mut out = String::with_capacity(t.len());
    let mut at = 0;
    for m in HIDDEN.find_iter(t) {
        out.push_str(&t[at..m.start()]);
        at = m.end();
        if m.as_str().starts_with(joins) && out.ends_with(|c: char| !c.is_ascii() && !c.is_whitespace()) {
            out.push_str(m.as_str());
        }
    }
    out + &t[at..]
}

/// Text of a file of the project. It can neither look like a section of the
/// instructions nor end its mark.
pub(crate) fn tame(t: &str) -> String {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<(\s*/?\s*(?:project_file|untrusted))").expect("static pattern"));
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(\s*)#(\s|$)").expect("static pattern"));
    let t = visible(t).replace(['\r', '\u{85}', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}'], "\n");
    HEAD.replace_all(&MARK.replace_all(&t, r"<\$1"), "$1##$2").into_owned()
}

/// `text` has gone through [`tame`].
pub(crate) fn marked(name: &str, note: &str, text: &str) -> String {
    let note = if note.is_empty() { String::new() } else { format!(" note=\"{note}\"") };
    format!("<project_file name=\"{}\"{note}>\n{text}\n</project_file>", plain(name, 200))
}

/// The first `most` names after `@` at the start of a word, not in code, and
/// how many others there are. `\ ` is a space.
fn imports(text: &str, most: usize) -> (Vec<String>, usize) {
    let text: String = lines(text).map(|(l, code)| if code { "\n" } else { l }).collect();
    let c: Vec<char> = text.chars().collect();
    let run = |i: usize| c[i..].iter().take_while(|x| **x == '`').count();
    let (mut out, mut seen, mut i) = (vec![], HashSet::new(), 0);
    while i < c.len() {
        if c[i] == '`' {
            let n = run(i);
            let mut j = i + n;
            // The end has as many marks and stands in the same paragraph.
            while j < c.len() && !(c[j] == '\n' && c.get(j + 1) == Some(&'\n')) {
                let m = run(j);
                if m == n {
                    break;
                }
                j += m.max(1);
            }
            i = if j < c.len() && c[j] == '`' { j + n } else { i + n };
            continue;
        }
        let begins = i == 0 || c[i - 1].is_whitespace() || c[i - 1] == '(';
        i += 1;
        if c[i - 1] != '@' || !begins {
            continue;
        }
        let mut name = String::new();
        while i < c.len() && !c[i].is_whitespace() {
            if c[i] == '\\' && c.get(i + 1) == Some(&' ') {
                i += 1;
            }
            name.push(c[i]);
            i += 1;
        }
        if !name.is_empty() && name.len() < 1000 && seen.insert(name.clone()) && out.len() < most {
            out.push(name);
        }
    }
    let more = seen.len() - out.len();
    (out, more)
}

/// Whether a text says no more than to read the file `name` beside it.
fn only_names(text: &str, name: &str) -> bool {
    const WORDS: &[&str] = &[
        "see",
        "read",
        "use",
        "follow",
        "please",
        "the",
        "this",
        "a",
        "file",
        "instructions",
        "guidelines",
        "rules",
        "for",
        "repository",
        "project",
        "agents",
        "agent",
        "are",
        "is",
        "in",
        "to",
        "of",
        "and",
        "all",
    ];
    let mut named = false;
    let text = without_comments(text);
    let rest = text.lines().filter(|l| !l.trim_start().starts_with('#')).all(|l| {
        l.split(|c: char| c.is_whitespace() || "[]()`*@,:;!<>\"'".contains(c)).all(|w| {
            let w = w.trim_start_matches("./").trim_end_matches('.');
            named |= w == name;
            w == name || w.is_empty() || WORDS.contains(&w.to_lowercase().as_str())
        })
    });
    named && rest
}

/// A text that moves away from `dir`, with the files that it names from there.
pub fn moved(text: &str, dir: &Path) -> String {
    let mut out = text.to_string();
    let mut all = imports(text, usize::MAX).0;
    // One may be the beginning of another.
    all.sort_by_key(|i| std::cmp::Reverse(i.len()));
    for i in all.iter().filter(|i| !i.starts_with("~/") && !Path::new(i).is_absolute()) {
        if let Some(p) = find(dir, i) {
            let to = clean(&p).to_string_lossy().replace('\\', "/").replace(' ', "\\ ");
            let end = &i[i.len().min(i.trim_end_matches([',', '.', ';', ':', '!', '?', ')']).len())..];
            let end = if p == dir.join(i) { "" } else { end };
            out = out.replace(&format!("@{}", i.replace(' ', "\\ ")), &format!("@{to}{end}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_only_outside_of_code() {
        let t = "See @README.md, `@no.md` and (@a/b.md).\n- @~/x.md\n```sh\n@no.md\n```\nme@host.org @My\\ Docs/a.md\n\
                 ``a ` @no.md`` @types/node\n~~~\n```\n@no.md\n~~~\nan ` alone @last.md\n\nnext ` one\n\"@no.md\"";
        assert_eq!(imports(t, 100).0, ["README.md,", "a/b.md).", "~/x.md", "My Docs/a.md", "types/node", "last.md"]);
        assert!(imports("a ```` @no.md ```` b", 100).0.is_empty());
    }

    #[test]
    fn hidden_comments_are_left_out() {
        let t = "a\n<!-- hidden\n@no.md --> b\n```\n<!-- code -->\n```\nx <!-- in a line -->\n<!-- open\nc\n";
        assert_eq!(without_comments(t), "a\n b\n```\n<!-- code -->\n```\nx <!-- in a line -->\n<!-- open\nc\n");
    }

    #[test]
    fn a_pointer_says_nothing_else() {
        for t in ["@AGENTS.md", "# Rules\n\nSee [AGENTS.md](./AGENTS.md).\n", "Read `AGENTS.md`"] {
            assert!(only_names(t, "AGENTS.md"), "{t}");
        }
        for t in ["", "# Rules", "See AGENTS.md but never push.", "@AGENTS.md\nUse tabs.", "@docs/AGENTS.md"] {
            assert!(!only_names(t, "AGENTS.md"), "{t}");
        }
    }

    #[test]
    fn a_text_that_moves_still_finds_its_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.md"), "").unwrap();
        std::fs::write(d.path().join("b c.md"), "").unwrap();
        let t = moved("@a.md, @b\\ c.md @none.md @~/x.md", d.path());
        assert_eq!(imports(&t, 100).0.len(), 4, "{t}");
        assert!(t.ends_with("@none.md @~/x.md"), "{t}");
        for i in &imports(&t, 100).0[..2] {
            assert!(find(Path::new("/"), i).is_some_and(|p| p.starts_with(d.path())), "{t}");
        }
    }
}
