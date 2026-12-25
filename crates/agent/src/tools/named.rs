//! The files that a command names, seen from the directories it is in.
//!
//! This holds the list of denied paths and the rules for files against what
//! can be read in a command. It is no guarantee: a program may open any file
//! that its user may open, and only a sandbox prevents that.
use crate::command::{Script, Word, base_name, git_command, names_only, options, reads_listed, unwrapped};
use crate::policy::normalize;
use crate::tool::{ToolCtx, resolve};
use globset::GlobBuilder;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// More directories or names than anybody can overlook.
const MAX_BASES: usize = 24;
const MAX_NAMES: usize = 1000;
const MAX_SEEN: usize = 20_000;
/// Files below a directory that are compared with what is denied.
const MAX_BELOW: usize = 50_000;

#[derive(Default)]
pub struct Named {
    pub reads: BTreeSet<PathBuf>,
    pub mentions: BTreeSet<PathBuf>,
    /// Why the command cannot count as harmless.
    pub ask: Option<String>,
    /// Words that cannot become an option, though they begin with a pattern:
    /// the numbers of the command and of the word.
    pub settled: Vec<(usize, usize)>,
    /// Directories that were looked through.
    seen: BTreeSet<(PathBuf, bool)>,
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
    let listed = reads_listed(&script.commands);
    for (n, all) in script.commands.iter().chain(&raw).enumerate() {
        let certain = n < exact;
        for (at, w) in all.iter().enumerate().filter(|(_, w)| certain && w.open && w.glob && !w.vars) {
            if w.text.starts_with(['*', '?', '[']) && bases.iter().all(|b| no_options(b)) {
                out.settled.push((n, at));
            }
        }
        let words = skip_command(all);
        let Some((program, args)) = words.split_first() else { continue };
        let name = base_name(&program.text);
        if matches!(name.as_str(), "cd" | "pushd" | "chdir" | "set-location" | "sl" | "push-location") {
            let to = args.iter().find(|a| !a.text.starts_with('-'));
            let to = to.cloned().unwrap_or_else(|| Word::plain("~"));
            if args.iter().any(|a| a.text == "-") && bases.len() == 1 {
                out.ask("cd: the directory before is not known");
            }
            let found = out.places(&to, &bases, false);
            if certain && found.iter().any(|d| of_another_program(d)) {
                out.ask("a file that only the program itself can tell");
            }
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
        // The program that is run in the end, such as by `nice`.
        let run: Vec<String> = words.iter().map(|w| w.text.clone()).collect();
        let mut last = &run[..];
        while let Some(inner) = unwrapped(last) {
            last = inner;
        }
        let words = &words[words.len() - last.len()..];
        let name = base_name(&last[0]);
        let mut here = bases.clone();
        if name == "git" {
            for d in words[1..].windows(2).take_while(|w| w[0].text.starts_with('-') || w[1].text.starts_with('-')) {
                if d[0].text == "-C" {
                    here = out.places(&d[1], &here, false);
                    out.reads.extend(here.iter().cloned());
                    out.mentions.extend(here.iter().cloned());
                }
            }
            if certain && here.iter().any(|d| odd_repository(d)) {
                out.ask("git: a repository without a working tree, whose settings anybody may have written");
            }
        }
        let inputs: Vec<&Word> = script.inputs.iter().filter(|i| i.0 == n && certain).map(|i| &i.1).collect();
        let quiet = names_only(&name);
        for w in args.iter().chain(inputs.iter().copied()) {
            out.word(w, &here, quiet);
            if !certain || quiet {
                continue;
            }
            let value = w.text.split_once('=').map(|v| Word { text: v.1.into(), ..w.clone() });
            // Before and after a pattern is replaced.
            let own = [Some(w), value.as_ref()].into_iter().flatten().any(|w| {
                here.iter().any(|b| of_another_program(&resolve(b, &w.text)))
                    || out.places(w, &here, true).iter().any(|p| of_another_program(p))
            });
            if own {
                out.ask("a file that only the program itself can tell");
            }
        }
        if !certain {
            continue;
        }
        // What they read is not named, but found below a directory.
        let named: Vec<PathBuf> =
            words[1..].iter().flat_map(|a| out.places(a, &here, true)).filter(|d| d.is_dir()).collect();
        let search = search(&name, words, &named, &here);
        if !listed && search == Search::Nothing {
            continue;
        }
        let hidden = !(name == "rg" && !last.iter().any(|w| shows_hidden(w)));
        let own = if listed || search == Search::Here { &here[..] } else { &[] };
        if let Some(d) = named.iter().chain(own).find(|d| holds_secrets(c, d, hidden)) {
            let why = format!("reads everything below {}, where secrets are", d.display());
            out.ask(&why);
            continue;
        }
        // `ls` and what only takes names away say the names of one directory.
        let below = |w: &String| w.starts_with('-') && w.contains(['R', 'r']);
        let deep = search != Search::Nothing || matches!(name.as_str(), "find" | "git") || last.iter().any(below);
        let from = name == "find" && last.get(1).is_some_and(|w| !w.starts_with('-'));
        let how = Look { links: listed || follows(&name, last), names: listed, hidden, strict: name != "rg" || listed };
        for d in &named {
            out.look(c, d, deep, how);
        }
        for d in own {
            out.look(c, d, deep && !from, how);
        }
    }
    out
}

/// How to look through a directory.
#[derive(Clone, Copy)]
struct Look {
    /// Links are followed.
    links: bool,
    /// The names go to `xargs`, which takes them apart at blanks.
    names: bool,
    hidden: bool,
    /// Too many files are a reason to ask.
    strict: bool,
}

impl Named {
    fn ask(&mut self, why: &str) {
        self.ask.get_or_insert_with(|| why.into());
    }

    /// Whether a denied file is below a directory, or a name that leads to one.
    fn look(&mut self, c: &ToolCtx, dir: &Path, deep: bool, how: Look) {
        let dir = normalize(dir);
        if self.ask.is_some() || !self.seen.insert((dir.clone(), deep)) {
            return;
        }
        let rules = c.rt.policy.rules(&c.session.workspace);
        let Ok(rules) = rules.as_ref() else { return };
        let (mut dirs, mut seen) = (vec![dir], 0);
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                seen += 1;
                if seen > MAX_BELOW {
                    if how.strict {
                        self.ask("more names than are looked at");
                    }
                    return;
                }
                let name = e.file_name();
                let name = name.to_string_lossy();
                if !how.hidden && name.starts_with('.') {
                    continue;
                }
                let (path, kind) = (e.path(), e.file_type().ok());
                let link = kind.is_some_and(|k| k.is_symlink());
                let leads = || {
                    let to = normalize(&path);
                    c.rt.policy.read_denied(&to, &c.session.workspace)
                        || of_another_program(&path)
                        || holds_secrets(c, &to, true)
                };
                if c.rt.policy.found_denied(&path, rules) || link && how.links && leads() {
                    let why = format!("reads everything below {}, where secrets are", dir.display());
                    return self.ask(&why);
                }
                if !kind.is_some_and(|k| k.is_dir()) {
                    continue;
                }
                let end = name.rsplit(char::is_whitespace).next().unwrap_or("");
                if how.names
                    && name.contains(char::is_whitespace)
                    && (end.is_empty() || end == ".." || name.contains(['"', '\'', '\\']))
                {
                    return self.ask("xargs: which files it is given is not known");
                }
                // What is in there is changed only with approval.
                if deep && name != ".git" {
                    dirs.push(path);
                }
            }
        }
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

/// Which directories a program reads that are not named file by file.
#[derive(Clone, Copy, PartialEq)]
enum Search {
    Nothing,
    /// Those that it is given.
    Named,
    /// Perhaps also the one where it runs.
    Here,
}

/// `named`: the directories among the words of `c`.
fn search(name: &str, c: &[Word], named: &[PathBuf], here: &[PathBuf]) -> Search {
    let args = &c[1..];
    let short = |letters: &str| {
        args.iter()
            .any(|w| w.text.starts_with('-') && !w.text.starts_with("--") && w.text.contains(|x| letters.contains(x)))
    };
    let long = |names: &[&str]| {
        let given = |t: &str| t.strip_prefix("--").map(|t| t.split('=').next().unwrap_or("").to_string());
        args.iter().filter_map(|w| given(&w.text)).any(|w| !w.is_empty() && names.iter().any(|n| n.starts_with(&w)))
    };
    // Whether something to search stands after what to search for.
    let where_ = || {
        options(name).and_then(|o| o.read(args, false).ok()).is_some_and(|g| {
            let what = ["e", "f", "regexp", "file", "files"].iter().any(|o| g.has(o));
            g.operands.len() > usize::from(!what)
        })
    };
    let searches = || if where_() { Search::Named } else { Search::Here };
    match name {
        "rg" if !args.iter().any(|w| w.text == "--files") => searches(),
        "grep" | "egrep" | "fgrep" if short("rRd") || long(&["recursive", "dereference-recursive", "directories"]) => {
            searches()
        }
        // It compares the files in two directories also without `-r`.
        "diff" if !named.is_empty() => Search::Named,
        "findstr" if args.iter().any(|w| w.text.to_lowercase().contains("/s")) => Search::Here,
        "git" => match git_command(args).map(|at| args[at].text.as_str()) {
            Some("grep") if long(&["no-index", "untracked"]) => Search::Here,
            Some("diff") if long(&["no-index"]) => Search::Named,
            // Outside the repository it compares any files.
            Some("diff" | "grep") => {
                let own: Vec<PathBuf> = here.iter().map(|h| normalize(h)).collect();
                let inside = |d: &PathBuf| own.iter().any(|h| normalize(d).starts_with(h));
                if named.iter().all(inside) { Search::Nothing } else { Search::Named }
            }
            _ => Search::Nothing,
        },
        _ => Search::Nothing,
    }
}

/// Whether a program goes over links that it finds.
fn follows(name: &str, c: &[String]) -> bool {
    let short = |x: char| c.iter().any(|w| w.starts_with('-') && !w.starts_with("--") && w.contains(x));
    match name {
        "grep" | "egrep" | "fgrep" => short('R') || c.iter().any(|w| w.starts_with("--d")),
        "rg" => short('L') || c.iter().any(|w| w == "--follow"),
        "diff" | "git" => !c.iter().any(|w| w == "--no-dereference"),
        "findstr" => true,
        _ => false,
    }
}

/// Whether no name in a directory begins like an option.
fn no_options(dir: &Path) -> bool {
    let Ok(names) = std::fs::read_dir(dir) else { return false };
    let mut seen = 0;
    for e in names {
        seen += 1;
        if seen > MAX_SEEN || e.map_or(true, |e| e.file_name().to_string_lossy().starts_with('-')) {
            return false;
        }
    }
    true
}

/// Whether a path goes through what `/proc` shows of a program, such as its
/// directory or its open files. For `self` that is another program here than
/// for the command, so nobody can say which file it is.
fn of_another_program(p: &Path) -> bool {
    // These tell about the program and contain nothing else.
    const PLAIN: &str = "status stat statm limits mounts mountinfo mountstats cgroup cmdline comm io sched maps smaps \
        smaps_rollup oom_score oom_score_adj loginuid sessionid wchan schedstat uid_map gid_map";
    let mut rest: Vec<std::ffi::OsString> = p.components().rev().map(|c| c.as_os_str().to_owned()).collect();
    let mut at = PathBuf::new();
    let mut links = 0;
    while let Some(part) = rest.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        at.push(&part);
        // The input and the output of the command itself.
        let own = ["/dev/stdin", "/dev/stdout", "/dev/stderr", "/dev/fd/0", "/dev/fd/1", "/dev/fd/2"];
        if own.iter().any(|o| at == Path::new(o)) && rest.is_empty() {
            return false;
        }
        let mut names = at.strip_prefix("/proc").into_iter().flat_map(Path::components).map(Component::as_os_str);
        if let Some(who) = names.next().map(|n| n.to_string_lossy().into_owned()) {
            let number = who.chars().all(|c| c.is_ascii_digit()) || who.contains(['*', '?', '[']);
            if number || who == "self" || who == "thread-self" {
                let next = rest.last().map(|n| n.to_string_lossy().into_owned());
                return match (next, rest.len()) {
                    (None, _) => !number,
                    // Only tables of connections.
                    (Some(n), _) if n == "net" => false,
                    (Some(n), 1) => !PLAIN.split_whitespace().any(|p| p == n),
                    _ => true,
                };
            }
        }
        if let Ok(to) = std::fs::read_link(&at) {
            links += 1;
            if links > 40 {
                return true;
            }
            at.pop();
            rest.extend(to.components().rev().map(|c| c.as_os_str().to_owned()));
        }
    }
    false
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
/// though it is no `.git`. Files there are written like any others, and its
/// settings can name programs that run.
fn odd_repository(dir: &Path) -> bool {
    let is = |d: &Path| d.symlink_metadata().is_ok();
    // As `git` recognizes one. What else belongs to it can be elsewhere.
    let repository =
        |d: &Path| is(&d.join("HEAD")) && (is(&d.join("commondir")) || is(&d.join("objects")) && is(&d.join("refs")));
    for d in normalize(dir).ancestors() {
        let own = d.join(".git");
        if own.is_file() || repository(&own) {
            return false;
        }
        if repository(d) {
            return true;
        }
    }
    false
}
