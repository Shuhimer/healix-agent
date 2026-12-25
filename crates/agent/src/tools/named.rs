//! The files that a command names, seen from the directories it is in.
//!
//! This holds the list of denied paths and the rules for files against what
//! can be read in a command. It is no guarantee: a program may open any file
//! that its user may open, and only a sandbox prevents that.
use crate::command::{Script, Word, base_name, names_only, reads_listed, unwrapped};
use crate::policy::normalize;
use crate::tool::{ToolCtx, resolve};
use globset::GlobBuilder;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// More directories or names than anybody can overlook.
const MAX_BASES: usize = 24;
const MAX_NAMES: usize = 1000;
const MAX_SEEN: usize = 20_000;

#[derive(Default)]
pub struct Named {
    pub reads: BTreeSet<PathBuf>,
    pub mentions: BTreeSet<PathBuf>,
    /// Why the command cannot count as harmless.
    pub ask: Option<String>,
}

/// `script`: the commands as a shell sees them. `raw`: words of a text that
/// cannot be read so well, only to find what is denied.
pub fn named(c: &ToolCtx, cwd: Option<&str>, script: &Script, raw: &[Vec<String>]) -> Named {
    let mut out = Named::default();
    let ws = &c.session.workspace;
    let start = cwd.map_or_else(|| ws.clone(), |d| resolve(ws, d));
    if cwd.is_some() {
        out.mentions.insert(start.clone());
        out.reads.insert(start.clone());
    }
    let mut bases = vec![start];
    let raw: Vec<Vec<Word>> = raw.iter().map(|c| c.iter().map(Word::plain).collect()).collect();
    let exact = script.commands.len();
    for (n, words) in script.commands.iter().chain(&raw).enumerate() {
        let words = skip_command(words);
        let Some((program, args)) = words.split_first() else { continue };
        let name = base_name(&program.text);
        if matches!(name.as_str(), "cd" | "pushd" | "chdir" | "set-location" | "sl" | "push-location") {
            let to = args.iter().find(|a| !a.text.starts_with('-'));
            let to = to.cloned().unwrap_or_else(|| Word::plain("~"));
            if args.iter().any(|a| a.text == "-") && bases.len() == 1 {
                out.ask("cd: the directory before is not known");
            }
            let found = out.places(&to, &bases, false);
            // Shells go back over a link the way they came.
            let back = found.iter().map(|d| lexical(d)).collect::<Vec<_>>();
            for d in found.into_iter().chain(back) {
                out.mentions.insert(d.clone());
                out.reads.insert(d.clone());
                if !bases.contains(&d) {
                    bases.push(d);
                }
            }
            if bases.len() > MAX_BASES {
                out.ask("cd: more directories than are looked at");
                bases.truncate(MAX_BASES);
            }
            continue;
        }
        let mut here = bases.clone();
        if name == "git" {
            for d in args.windows(2).take_while(|w| w[0].text.starts_with('-') || w[1].text.starts_with('-')) {
                if d[0].text == "-C" {
                    here = out.places(&d[1], &here, false);
                    out.reads.extend(here.iter().cloned());
                    out.mentions.extend(here.iter().cloned());
                }
            }
            if n < exact && here.iter().any(|d| odd_repository(d)) {
                out.ask("git: a repository without a working tree, whose settings anybody may have written");
            }
        }
        let inputs = script.inputs.iter().filter(|i| i.0 == n && n < exact).map(|i| &i.1);
        let quiet = names_only(&name);
        for w in args.iter().chain(inputs) {
            out.word(w, &here, quiet);
        }
        // What they read is not named, but found below a directory.
        let run: Vec<String> = words.iter().map(|w| w.text.clone()).collect();
        if n < exact && (reads_listed(&script.commands) || recursive(&run)) {
            let dirs = args.iter().flat_map(|a| out.places(a, &here, true)).chain(here.iter().cloned());
            let hidden = !(name == "rg" && !run.iter().any(|w| shows_hidden(w)));
            if let Some(d) = dirs.collect::<Vec<_>>().iter().find(|d| holds_secrets(c, d, hidden)) {
                let why = format!("reads everything below {}, where secrets are", d.display());
                out.ask(&why);
            }
        }
    }
    out
}

impl Named {
    fn ask(&mut self, why: &str) {
        self.ask.get_or_insert_with(|| why.into());
    }

    /// Where a word leads from each of these directories.
    fn places(&mut self, w: &Word, bases: &[PathBuf], quiet: bool) -> Vec<PathBuf> {
        let mut out = vec![];
        for b in bases {
            let home = resolve(b, "~/");
            let text = w.text.replace("$HOME", &home.to_string_lossy()).replace("$PWD", &b.to_string_lossy());
            let text = if text == "~" { home.to_string_lossy().into_owned() } else { text };
            match w.glob {
                false => out.push(resolve(b, &text)),
                true => match matching(b, &text) {
                    Some(found) => out.extend(found),
                    None if quiet => {}
                    None => self.ask("more names than are looked at"),
                },
            }
        }
        out
    }

    fn word(&mut self, w: &Word, bases: &[PathBuf], quiet: bool) {
        let t = w.text.as_str();
        let part = |s: &str| Word { text: s.into(), ..w.clone() };
        if let Some((scheme, rest)) = t.split_once("://") {
            if scheme.eq_ignore_ascii_case("file") {
                let path = &rest[rest.find('/').unwrap_or(rest.len())..];
                let found = self.places(&part(path), &bases[..1], quiet);
                self.reads.extend(found);
            }
            return;
        }
        let option = t.starts_with('-');
        if !option && !t.is_empty() {
            for p in self.places(w, bases, quiet) {
                // A word may be anything, but a path or an existing file is one.
                if t.contains(['/', '\\']) || w.glob || t.starts_with('~') || p.symlink_metadata().is_ok() {
                    self.reads.insert(p.clone());
                }
                self.mentions.insert(p);
            }
        }
        // `--file=x`, `-fx`, `if=x` and `@x`
        let value = t.split_once('=').map(|v| v.1);
        let short = t.strip_prefix('-').and_then(|s| s.char_indices().nth(1).map(|(i, _)| &s[i..]));
        for v in [value, short, t.strip_prefix('@')].into_iter().flatten().filter(|v| !v.is_empty()) {
            let v = v.trim_start_matches('@');
            for p in self.places(&part(v), bases, quiet) {
                if option && value == Some(v) && v.contains(['/', '\\']) || p.symlink_metadata().is_ok() {
                    self.reads.insert(p.clone());
                }
                self.mentions.insert(p);
            }
        }
    }
}

/// A path without `..`, as if there were no links.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
    }
    out
}

/// `command cd x` changes the directory as well.
fn skip_command(words: &[Word]) -> &[Word] {
    let at = words.iter().position(|w| !matches!(w.text.as_str(), "command" | "builtin" | "-p" | "--"));
    &words[at.unwrap_or(words.len())..]
}

/// The files that a pattern finds, or `None` if they are too many. As in
/// shells, a name with a dot in front needs one in the pattern.
fn matching(base: &Path, pattern: &str) -> Option<Vec<PathBuf>> {
    let full = resolve(base, pattern);
    let (mut found, mut seen) = (vec![PathBuf::new()], 0);
    for part in full.components() {
        let name = part.as_os_str().to_string_lossy();
        if !name.contains(['*', '?', '[']) {
            found.iter_mut().for_each(|f| f.push(part));
            continue;
        }
        // Classes with names are not known to this library.
        let class = name.contains("[[") || name.contains("[^[") || name.contains("[![");
        let glob = GlobBuilder::new(if class { "*" } else { &name }).case_insensitive(cfg!(windows)).build();
        let glob = glob.ok().map(|g| g.compile_matcher());
        let mut next = vec![];
        for dir in &found {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                seen += 1;
                let n = e.file_name();
                let dot = n.to_string_lossy().starts_with('.') && !name.starts_with(['.', '[']);
                if !dot && glob.as_ref().is_none_or(|g| g.is_match(&n)) {
                    next.push(dir.join(n));
                }
                if seen > MAX_SEEN || next.len() > MAX_NAMES {
                    return None;
                }
            }
        }
        found = next;
    }
    // Without a match most shells pass the pattern on.
    found.push(full);
    Some(found)
}

/// Whether a program reads the files below a directory that it is given.
fn recursive(command: &[String]) -> bool {
    let (mut c, mut name) = (command, base_name(&command[0]));
    while let Some(inner) = unwrapped(c) {
        (c, name) = (inner, base_name(&inner[0]));
    }
    let short = |letters: &str| {
        c.iter().any(|w| w.starts_with('-') && !w.starts_with("--") && w.contains(|x| letters.contains(x)))
    };
    let long = |names: &[&str]| c.iter().any(|w| w.starts_with("--") && names.iter().any(|n| n.starts_with(&w[2..])));
    match name.as_str() {
        "rg" => !c.iter().any(|w| w == "--files"),
        "grep" | "egrep" | "fgrep" => {
            short("rRd")
                || long(&["recursive", "dereference-recursive", "directories"])
                || c.iter().any(|w| w.starts_with("--directories"))
        }
        "diff" => short("r") || long(&["recursive"]),
        "findstr" => c.iter().any(|w| w.to_lowercase().contains("/s")),
        _ => false,
    }
}

/// Options of `rg` that make it look into hidden directories.
fn shows_hidden(w: &str) -> bool {
    w == "--hidden" || w == "--unrestricted" || w.starts_with('-') && !w.starts_with("--") && w.contains(['.', 'u'])
}

/// Whether there are secrets somewhere below. `hidden`: also below
/// directories with a dot in front.
fn holds_secrets(c: &ToolCtx, dir: &Path, hidden: bool) -> bool {
    let dir = normalize(dir);
    if !dir.is_dir() {
        return false;
    }
    let home = resolve(Path::new("/"), "~/");
    let mut places = vec![normalize(&c.rt.paths.config_dir), normalize(&c.rt.paths.data_dir)];
    places.extend([".ssh", ".aws", ".gnupg"].map(|d| normalize(&home.join(d))).into_iter().filter(|d| d.is_dir()));
    if cfg!(target_os = "linux") {
        // The environment of programs.
        places.push(PathBuf::from("/proc"));
    }
    dir.starts_with("/proc")
        || places.iter().any(|p| {
            let below = p.strip_prefix(&dir).ok();
            below.is_some_and(|b| hidden || !b.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')))
        })
}

/// Whether `git` would take a directory above this one for a repository
/// though it has no `.git`. Files there are written like any others, and its
/// settings can name programs that run.
fn odd_repository(dir: &Path) -> bool {
    for d in normalize(dir).ancestors() {
        if d.join(".git").symlink_metadata().is_ok() {
            return false;
        }
        if d.join("HEAD").symlink_metadata().is_ok() && d.join("objects").is_dir() && d.join("refs").is_dir() {
            return true;
        }
    }
    false
}
