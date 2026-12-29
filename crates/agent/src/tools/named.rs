//! The files that a command names, seen from the directories it is in.
//!
//! This holds the list of denied paths and the rules for files against what
//! can be read in a command. It is no guarantee: a program may open any file
//! that its user may open, and only a sandbox prevents that.
use crate::command::windows::{self, Caller, Does};
use crate::command::{MAX_DEPTH, goes_back, makes, options};
use crate::command::{Script, Word, base_name, cmdlets, git_command, names_only, reads_listed, unwrapped};
use crate::policy::{is_device, normalize};
use crate::tool::{ToolCtx, resolve};
use globset::GlobBuilder;
use healix_platform::paths::is_remote;
use healix_platform::shell::ShellKind;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// More directories or names than anybody can overlook.
const MAX_BASES: usize = 24;
const MAX_NAMES: usize = 1000;
/// Names of files that are looked at for one call, whatever it is. More than
/// this asks, so that no line keeps the program busy.
const BUDGET: usize = 30_000;
/// What a path costs in names, as every part of it is looked up several times.
const PATH: usize = 12;
/// No system that shells run on opens a longer path at once, but Windows.
const MAX_PATH: usize = 4096;
/// Four times as long as names of files can be elsewhere.
const MAX_NAME: usize = 1024;

pub struct Named {
    pub reads: BTreeSet<PathBuf>,
    pub mentions: BTreeSet<PathBuf>,
    /// Directories that a command makes, with its number.
    pub makes: Vec<(usize, PathBuf)>,
    /// Files that `rm` removes or `cp` writes, with the number of the command,
    /// and what is copied there. Only if every word is certain.
    pub alters: Vec<(usize, PathBuf, Option<PathBuf>)>,
    /// What commands make or remove on Windows, by command.
    pub acts: BTreeMap<usize, Acted>,
    /// Why the command cannot count as harmless.
    pub ask: Option<String>,
    /// Words that cannot become an option, though they begin with a pattern:
    /// the numbers of the command and of the word.
    pub settled: Vec<(usize, usize)>,
    /// Words with a pattern that finds nothing, so that the shell passes the
    /// pattern itself.
    pub literal: Vec<(usize, usize)>,
    /// Words with `$HOME` or `$PWD` that the shell will not take apart.
    pub whole: Vec<(usize, usize)>,
    /// Directories that were looked through.
    seen: BTreeSet<(PathBuf, bool, bool)>,
    /// Whether a name in a directory begins like an option.
    plain: BTreeMap<PathBuf, bool>,
    /// What is left of the budget.
    left: usize,
}

/// What a command does on Windows, if its words are certain.
pub struct Acted {
    pub does: Does,
    /// For each path that it names, the files that this may be.
    pub files: Vec<Vec<PathBuf>>,
    /// After a `cd`, the file for each path in the directory where the line is
    /// if all went as written. `None` if that is not one.
    pub at: Vec<Option<PathBuf>>,
    /// The directories where it may run, also if a `cd` fails.
    pub from: Vec<PathBuf>,
}

impl Default for Named {
    fn default() -> Self {
        Self {
            reads: BTreeSet::new(),
            mentions: BTreeSet::new(),
            makes: vec![],
            alters: vec![],
            acts: BTreeMap::new(),
            ask: None,
            settled: vec![],
            literal: vec![],
            whole: vec![],
            seen: BTreeSet::new(),
            plain: BTreeMap::new(),
            left: BUDGET,
        }
    }
}

/// `script`: the commands as a shell sees them. `raw`: words of a text that
/// cannot be read so well, only to find what is denied.
pub fn named(c: &ToolCtx, cwd: Option<&str>, script: &Script, raw: &[Vec<String>]) -> Named {
    let mut out = Named::default();
    let ws = &c.session.workspace;
    let texts = script.commands.iter().flatten().chain(script.inputs.iter().map(|i| &i.1)).map(|w| w.text.as_str());
    // Only to look for such a file sends the name of the user there.
    if texts.chain(raw.iter().flatten().map(String::as_str)).chain(cwd).any(is_remote) {
        out.ask("a file on another computer");
        return out;
    }
    let start = cwd.map_or_else(|| ws.clone(), |d| resolve(ws, d));
    if cwd.is_some() {
        out.mentions.insert(start.clone());
        out.reads.insert(start.clone());
    }
    let clean = |p: &Path| {
        p.to_str()
            .is_some_and(|t| t.starts_with('/') && !t.contains(|c: char| "*?[]\\".contains(c) || c.is_whitespace()))
    };
    let home = std::env::var_os("HOME").is_some_and(|h| clean(Path::new(&h)));
    let here_is_clean = clean(&start) && clean(&normalize(&start));
    let mut moved = false;
    let mut end = Some(start.clone());
    let mut bases = vec![start];
    let mut looked = BTreeSet::new();
    let searched = script.kind.is_none()
        && (std::env::var_os("CDPATH").is_some_and(|v| !v.is_empty()) || c.rt.config.shared.env.contains_key("CDPATH"));
    fn first(t: &str) -> &str {
        t.split('/').next().unwrap_or(t)
    }
    let raw: Vec<Vec<Word>> = raw.iter().map(|c| c.iter().map(Word::plain).collect()).collect();
    let exact = script.commands.len();
    let cmdlets = script.kind == Some(ShellKind::PowerShell);
    // Names are looked for as they were written.
    let own: Vec<Vec<Word>>;
    let commands = match script.kind {
        Some(ShellKind::Cmd) => {
            let word = |(i, w): (usize, &Word)| if i == 0 { w.clone() } else { w.as_written() };
            own = script.commands.iter().map(|c| c.iter().enumerate().map(word).collect()).collect();
            &own
        }
        _ => &script.commands,
    };
    let listed =
        reads_listed(&script.commands) || reads_listed(commands) || cmdlets && cmdlets::reads_found(&script.commands);
    let below = |w: &str| w.starts_with('-') && w.contains(['R', 'r']);
    let listed_deep = listed && (cmdlets || commands.iter().flatten().any(|w| below(&w.text)));
    for (n, all) in commands.iter().chain(&raw).enumerate() {
        if out.left == 0 {
            break;
        }
        let certain = n < exact;
        for (at, w) in all.iter().enumerate().filter(|(_, w)| certain && !w.vars) {
            if w.open && w.glob && w.text.starts_with(['*', '?', '[']) && bases.iter().all(|b| out.no_options(b)) {
                out.settled.push((n, at));
            }
            if w.glob && !w.place && bases.iter().all(|b| out.finds_nothing(b, &w.text)) {
                out.literal.push((n, at));
            }
            if w.place && if w.text.starts_with("$HOME") { home } else { here_is_clean && !moved } {
                out.whole.push((n, at));
            }
        }
        let written = all.len();
        // In these shells a sign joins or parts what others take for one word.
        let parted: Vec<Word>;
        let all = match script.kind {
            Some(_) => {
                let more = all.iter().skip(1).flat_map(|w| {
                    let value = w.text.strip_prefix('-').and_then(|t| t.split_once(':')).map_or(&*w.text, |v| v.1);
                    let part = move |t: &str| Word { text: t.trim_matches(['"', '\'']).into(), ..w.clone() };
                    let odd = value.len() < w.text.len() || w.text.contains([',', ';', '=']);
                    value.split([',', ';', '=']).filter(move |t| odd && !t.is_empty()).map(part).collect::<Vec<_>>()
                });
                parted = all.iter().cloned().chain(more).collect();
                &parted
            }
            None => all,
        };
        let words = skip_command(all);
        let Some((program, args)) = words.split_first() else { continue };
        // Otherwise it asks there, but what is refused at this place stays so.
        let read = certain
            && cfg!(windows)
            && out.acts(n, script.kind, &script.commands[n], &bases, moved.then_some(end.as_deref()));
        if certain
            && !read
            && makes(&base_name(&program.text))
            && let Some(Ok(g)) = options(&base_name(&program.text)).map(|o| o.read(args, false))
        {
            for w in g.operands.iter().map(|i| &args[*i]) {
                // It makes the first parts of a path of any length.
                if w.text.len() > MAX_PATH {
                    out.ask("a path that is too long to look at");
                }
                let made = out.places(w, &bases, false);
                out.makes.extend(made.into_iter().map(|p| (n, p)));
            }
        }
        if certain && script.kind.is_none() && !cfg!(windows) {
            out.altered(n, &base_name(&program.text), args, &bases);
        }
        let own_name = |t: &str| if cmdlets { cmdlets::cmdlet(&base_name(t), cfg!(windows)) } else { base_name(t) };
        let name = own_name(&program.text);
        if matches!(name.as_str(), "cd" | "pushd" | "chdir" | "set-location" | "sl" | "push-location") {
            moved = true;
            // Without the parts that were added above.
            let own = &args[..args.len().saturating_sub(all.len() - written)];
            let flag = |a: &&Word| match script.kind {
                Some(ShellKind::Cmd) => a.text.eq_ignore_ascii_case("/d"),
                _ => a.text.starts_with('-') && a.text != "-",
            };
            // Shells differ in what they make of more words.
            let plain = match script.kind {
                Some(ShellKind::PowerShell) => {
                    let named = own.first().is_some_and(|a| {
                        matches!(a.text.to_lowercase().as_str(), "-path" | "-literalpath") && own.len() == 2
                    });
                    let one = own.first().is_some_and(|a| {
                        let t = a.text.to_lowercase();
                        !flag(&a) || t.starts_with("-path:") || t.starts_with("-literalpath:")
                    });
                    n == 0 && own.is_empty() || own.len() == 1 && one || named
                }
                Some(ShellKind::Cmd) => own.iter().filter(|a| !flag(a)).count() < 2,
                _ => {
                    own.iter().filter(|a| !flag(a)).count() < 2
                        && own.iter().filter(flag).all(|a| matches!(a.text.as_str(), "-P" | "-L" | "--"))
                }
            };
            if certain && !plain {
                out.ask("cd: which directory is meant is not known");
            }
            let to = own.iter().chain(&args[own.len()..]).find(|a| !flag(a) && a.text != "-");
            let to = to.cloned().unwrap_or_else(|| Word::plain("~"));
            if args.iter().any(|a| a.text == "-") && bases.len() == 1 {
                out.ask("cd: the directory before is not known");
            }
            // The shell looks in other places first, and may find it there.
            if certain
                && searched
                && !to.text.starts_with(['/', '~', '$'])
                && !["", ".", ".."].contains(&first(&to.text))
            {
                out.ask("cd: CDPATH may lead somewhere else");
            }
            let one = end.map(|e| out.places(&to, &[e], false)).filter(|d| d.len() == 1);
            end = one.and_then(|mut d| d.pop());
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
        for _ in 0..=MAX_DEPTH {
            let Some(inner) = unwrapped(last) else { break };
            last = inner;
        }
        let words = &words[words.len() - last.len()..];
        let name = own_name(&last[0]);
        let mut here = bases.clone();
        if name == "git" {
            for d in words[1..].windows(2).take_while(|w| w[0].text.starts_with('-') || w[1].text.starts_with('-')) {
                if d[0].text == "-C" {
                    here = out.places(&d[1], &here, false);
                    out.reads.extend(here.iter().cloned());
                    out.mentions.extend(here.iter().cloned());
                }
            }
            if certain && here.iter().any(|d| out.spend(PATH) && odd_repository(d)) {
                out.ask("git: a repository without a working tree, whose settings anybody may have written");
            }
        }
        let inputs: Vec<&Word> = script.inputs.iter().filter(|i| i.0 == n && certain).map(|i| &i.1).collect();
        let quiet = names_only(&name) || cmdlets && cmdlets::names_only(&name);
        for w in args.iter().chain(inputs.iter().copied()) {
            // Code that is given as an argument says the same words over and
            // over. From the same directories they lead to the same files.
            if !certain && name != "git" && !looked.insert((w.text.clone(), bases.len(), quiet)) {
                continue;
            }
            out.word(w, &here, quiet, certain && (!quiet || inputs.iter().any(|i| std::ptr::eq(*i, w))));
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
        let wide = name != "rg" || last.iter().any(|w| widens(w));
        // Of cmdlets only this one finds files, and shows which.
        let finds = !cmdlets || name == "get-childitem" && args.first().is_none_or(|w| w.text.starts_with('-'));
        let own = if listed && finds || search == Search::Here { &here[..] } else { &[] };
        if let Some(d) = named.iter().chain(own).find(|d| out.spend(PATH) && holds_secrets(c, d, wide)) {
            let why = format!("reads everything below {}, where secrets are", d.display());
            out.ask(&why);
            continue;
        }
        // `ls` and what only takes names away say the names of one directory.
        let deep = search != Search::Nothing
            || matches!(name.as_str(), "find" | "git")
            || listed_deep
            || last.iter().any(|w| below(w));
        let from = || last[1..].iter().find(|w| !matches!(w.as_str(), "-L" | "-H" | "-P"));
        let from = name == "find" && from().is_some_and(|w| !w.starts_with('-'));
        let how = Look { links: listed || follows(&name, last), names: listed, hidden: wide, strict: wide || listed };
        for d in &named {
            out.look(c, d, deep, how);
        }
        for d in own {
            out.look(c, d, deep && !from, how);
        }
    }
    // Whoever has used it up, something was not looked at.
    if out.left == 0 {
        out.ask("more names than are looked at");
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

    /// Take from the budget. When it is spent nothing more is looked at.
    fn spend(&mut self, names: usize) -> bool {
        if self.left <= names {
            self.left = 0;
            self.ask("more names than are looked at");
            return false;
        }
        self.left -= names;
        true
    }

    /// Whether no name in a directory begins like an option.
    fn no_options(&mut self, dir: &Path) -> bool {
        if let Some(known) = self.plain.get(dir) {
            return *known;
        }
        let mut plain = false;
        if let Ok(names) = std::fs::read_dir(dir) {
            plain = true;
            for e in names {
                if !self.spend(1) || e.map_or(true, |e| e.file_name().to_string_lossy().starts_with('-')) {
                    plain = false;
                    break;
                }
            }
        }
        self.plain.insert(dir.into(), plain);
        plain
    }

    /// Whether a pattern finds no file, so that it stays as it is. Only for
    /// patterns that mean the same here as in every shell, also if a part of
    /// them stood in quotes.
    fn finds_nothing(&mut self, dir: &Path, pattern: &str) -> bool {
        let plain = |c: char| c.is_ascii_alphanumeric() || "*?_./=:,@%+-".contains(c);
        pattern.chars().all(plain)
            && std::fs::read_dir(dir).is_ok()
            && self.spend(PATH)
            && matching(dir, pattern, &mut self.left).is_some_and(|found| found.len() == 1)
            && self.left > 0
    }

    /// Whether a denied file is below a directory, or a name that leads to one.
    fn look(&mut self, c: &ToolCtx, dir: &Path, deep: bool, how: Look) {
        let dir = normalize(dir);
        if self.ask.is_some() || !self.seen.insert((dir.clone(), deep, how.links)) {
            return;
        }
        let rules = c.rt.policy.rules(&c.session.workspace);
        let Ok(rules) = rules.as_ref() else { return };
        // Where nobody is asked about it, something is left for other words.
        let keep = if how.strict { 0 } else { self.left / 2 };
        let mut been = BTreeSet::from([dir.clone()]);
        // As it is called on the way, and where it is.
        let mut dirs = vec![(dir.clone(), dir)];
        while let Some((shown, real)) = dirs.pop() {
            for e in std::fs::read_dir(&real).into_iter().flatten().flatten() {
                if self.left <= keep && !how.strict || !self.spend(1) {
                    return;
                }
                let name = e.file_name();
                let name = name.to_string_lossy();
                if !how.hidden && name.starts_with('.') {
                    continue;
                }
                let (path, kind) = (shown.join(e.file_name()), e.file_type().ok());
                let mut place = e.path();
                let link = kind.is_some_and(|k| k.is_symlink());
                let mut denied = c.rt.policy.found_denied(&path, rules)
                    || shown != real && c.rt.policy.found_denied(&place, rules)
                    || kind.is_some_and(|k| healix_platform::paths::is_device(&k));
                if !denied && link && how.links {
                    if !self.spend(PATH) {
                        return;
                    }
                    let to = normalize(&place);
                    denied = c.rt.policy.read_denied(&to, &c.session.workspace)
                        || of_another_program(&place)
                        || is_device(&place)
                        || holds_secrets(c, &to, true);
                    place = to;
                }
                if denied {
                    let why = format!("reads everything below {}, where secrets are", shown.display());
                    return self.ask(&why);
                }
                // The beginning of an option that names a list of files.
                if how.names && name.contains("--f") {
                    return self.ask("xargs: which files it is given is not known");
                }
                if !kind.is_some_and(|k| k.is_dir()) && !(link && how.links && place.is_dir()) {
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
                if deep && name != ".git" && (!how.links || been.insert(place.clone())) {
                    dirs.push((path, place));
                }
            }
        }
    }

    /// What a command makes or removes on Windows, and whether that is certain.
    fn acts(
        &mut self,
        n: usize,
        kind: Option<ShellKind>,
        words: &[Word],
        bases: &[PathBuf],
        end: Option<Option<&Path>>,
    ) -> bool {
        let Some(act) = windows::act(kind.map_or(Caller::Program, Caller::Shell), words) else { return false };
        let (mut files, mut at) = (vec![], vec![]);
        for path in &act.paths {
            let word = Word::plain(path);
            let found = self.places(&word, bases, false);
            if let Some(end) = end {
                let one = end.map(|e| self.places(&word, &[e.into()], false)).filter(|p| p.len() == 1);
                at.push(one.and_then(|mut p| p.pop()));
            }
            // Rules for files look here.
            self.mentions.extend(found.iter().cloned());
            if act.does != Does::RemovesFiles {
                self.makes.extend(found.iter().map(|p| (n, p.clone())));
            }
            files.push(found);
        }
        self.acts.insert(n, Acted { does: act.does, files, at, from: bases.to_vec() });
        true
    }

    fn altered(&mut self, n: usize, name: &str, args: &[Word], bases: &[PathBuf]) {
        if !matches!(name, "rm" | "cp") {
            return;
        }
        let Some(Ok(g)) = options(name).map(|o| o.read(args, false)) else { return };
        let words: Vec<&Word> = g.operands.iter().map(|i| &args[*i]).collect();
        let odd = |w: &&&Word| {
            let t = w.text.as_str();
            !w.certain() || t.is_empty() || t.len() > MAX_PATH || t.starts_with('~') || goes_back(t)
        };
        if args.iter().any(|a| !a.certain()) || words.iter().any(|w| odd(&w)) {
            return;
        }
        match (name, words.as_slice()) {
            ("rm", all) if all.iter().all(|w| !w.text.ends_with('/')) => {
                for w in all {
                    let found = self.places(w, bases, false);
                    self.alters.extend(found.into_iter().map(|p| (n, p, None)));
                }
            }
            ("cp", [from, to]) => {
                for b in bases {
                    let b = std::slice::from_ref(b);
                    let (from, to) = (self.places(from, b, false), self.places(to, b, false));
                    for (f, t) in from.iter().flat_map(|f| to.iter().map(move |t| (f, t))) {
                        let into = if t.is_dir() { f.file_name().map(|f| t.join(f)) } else { None };
                        self.alters.push((n, into.unwrap_or_else(|| t.clone()), Some(f.clone())));
                    }
                }
            }
            _ => {}
        }
    }

    /// Where a word leads from each of these directories.
    fn places(&mut self, w: &Word, bases: &[PathBuf], quiet: bool) -> Vec<PathBuf> {
        let mut out = vec![];
        if w.text.len() > MAX_PATH {
            // A program that was given as an argument, for example.
            // To look for its parts takes time as well.
            let known = !w.glob && self.spend(w.text.len() / 1024 + 1) && is_no_path(&w.text);
            if !quiet && !known {
                self.ask("a path that is too long to look at");
            }
            return out;
        }
        // Each part can lead elsewhere, and what is missing is tried again.
        let parts = w.text.bytes().filter(|b| matches!(b, b'/' | b'\\')).count() / 8;
        for b in bases {
            if !self.spend(PATH + parts * parts) {
                break;
            }
            let (home, here) = (resolve(b, "~/"), b.to_string_lossy());
            let home_text = home.to_string_lossy();
            // Known is only what stands in front. A directory can have such a
            // name, too, and the rest of the word can mean either.
            let first = |t: &str, v: &str, to: &str| t.strip_prefix(v).map(|rest| format!("{to}{rest}"));
            let front = first(&w.text, "$HOME", &home_text).or_else(|| first(&w.text, "$PWD", &here));
            let text = w.text.replace("$HOME", &home_text).replace("$PWD", &here);
            if w.text.starts_with('~') || text != w.text {
                out.push(b.join(&w.text));
                out.extend(front.filter(|f| *f != text).map(|f| resolve(b, &f)));
            }
            let text = if text == "~" { home.to_string_lossy().into_owned() } else { text };
            match w.glob {
                false => out.push(resolve(b, &text)),
                true => match matching(b, &text, &mut self.left) {
                    Some(found) if self.spend(found.len() * PATH / 2) => out.extend(found),
                    _ if quiet => {}
                    _ => self.ask("more names than are looked at"),
                },
            }
        }
        out
    }

    /// `opens`: the program may show what is in the files.
    fn word(&mut self, w: &Word, bases: &[PathBuf], quiet: bool, opens: bool) {
        let t = w.text.as_str();
        let part = |s: &str| Word { text: s.into(), ..w.clone() };
        if let Some((scheme, rest)) = t.split_once("://") {
            if scheme.eq_ignore_ascii_case("file") {
                let path = &rest[rest.find('/').unwrap_or(rest.len())..];
                let found = self.places(&part(path), &bases[..1], quiet);
                self.reads.extend(found);
            }
            // Unless somebody made such a directory.
            if !bases.iter().any(|b| b.join(format!("{scheme}:")).symlink_metadata().is_ok()) {
                return;
            }
        }
        let option = t.starts_with('-');
        if !option && !t.is_empty() {
            for p in self.places(w, bases, quiet) {
                // A word may be anything, but a path or an existing file is one.
                let path = t.contains(['/', '\\']) || w.glob || t.starts_with('~') || p.symlink_metadata().is_ok();
                self.found(p, path, opens);
            }
        }
        // `--file=x`, `if=x` and `@x`. Behind letters that stand together a
        // value can begin anywhere, as in `-rFx`.
        let value = t.split_once('=').map(|v| v.1);
        let letters = t.strip_prefix('-').filter(|s| !s.starts_with('-')).unwrap_or("");
        let ends = letters.char_indices().skip(1).map(|(i, _)| &letters[i..]);
        for v in [value, t.strip_prefix('@')].into_iter().flatten().chain(ends).filter(|v| !v.is_empty()) {
            if self.left == 0 {
                return;
            }
            let v = v.trim_start_matches('@');
            for p in self.places(&part(v), bases, quiet) {
                let path = option && value == Some(v) && v.contains(['/', '\\']) || p.symlink_metadata().is_ok();
                self.found(p, path, opens);
            }
        }
    }

    /// A file that a word may mean. `path`: it means a file if anything.
    fn found(&mut self, p: PathBuf, path: bool, opens: bool) {
        if opens && of_another_program(&p) {
            self.ask("a file that only the program itself can tell");
        }
        if opens && (path || p.starts_with("/dev")) && is_device(&p) {
            self.ask("reads a device");
        }
        if path {
            self.reads.insert(p.clone());
        }
        self.mentions.insert(p);
    }
}

/// Whether no file can have this path, whatever a program leaves out of it: one
/// of its parts is too long for a name, and no `..` takes that away again.
fn is_no_path(t: &str) -> bool {
    !cfg!(windows) && t.split('/').any(|p| p.len() > MAX_NAME) && !t.split('/').any(|p| p == "..")
}

/// A path without `..`, as if there were no links.
pub(crate) fn lexical(p: &Path) -> PathBuf {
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
fn matching(base: &Path, pattern: &str, left: &mut usize) -> Option<Vec<PathBuf>> {
    let full = resolve(base, pattern);
    let mut found = vec![PathBuf::new()];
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
                if *left == 0 || next.len() > MAX_NAMES {
                    return None;
                }
                *left -= 1;
                let n = e.file_name();
                let dot = n.to_string_lossy().starts_with('.') && !name.starts_with(['.', '[']);
                if !dot && glob.as_ref().is_none_or(|g| g.is_match(&n)) {
                    next.push(dir.join(n));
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
        "find" => c.iter().any(|w| w == "-L" || w == "-follow"),
        _ => false,
    }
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

/// Options of `rg` that make it look at files which it leaves out otherwise.
fn widens(w: &str) -> bool {
    ["--hidden", "--unrestricted", "--no-ignore", "--glob", "--iglob", "--ignore-file"].iter().any(|o| w.starts_with(o))
        || w.starts_with('-') && !w.starts_with("--") && w.contains(['.', 'u', 'g'])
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
        || dir.starts_with("/dev") && !dir.starts_with("/dev/shm")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::read;
    use crate::session::Session;
    use healix_core::{Config, Paths};
    use std::sync::Arc;

    fn ctx(dir: &Path) -> ToolCtx {
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join("sub/.ssh")).unwrap();
        std::fs::create_dir_all(ws.join("fine")).unwrap();
        std::fs::write(ws.join("sub/.ssh/id_x"), "x").unwrap();
        std::fs::write(ws.join("fine/x"), "x").unwrap();
        let paths = Paths::under(&dir.join("home"));
        paths.ensure().unwrap();
        let db = healix_storage::Db::open(&paths.database()).unwrap();
        let rt = crate::Runtime::new(Config::default(), paths, db).unwrap();
        let session: Arc<Session> = rt.create_session("chat", &ws).unwrap();
        ToolCtx {
            rt,
            session,
            ui: Arc::new(crate::QuietUi),
            cancel: tokio_util::sync::CancellationToken::new(),
            call_id: "c".into(),
        }
    }

    /// There is no such shell on most machines that run this, so only what is
    /// found in the line is looked at.
    #[test]
    fn files_are_found_as_other_shells_write_them() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let ws = &c.session.workspace;
        let secret = ws.join("sub/.ssh/id_x");
        for (kind, s) in [
            (ShellKind::PowerShell, "Get-Content -Path:sub/.ssh/id_x"),
            (ShellKind::PowerShell, "Get-Content -LiteralPath:sub/.ssh/id_x"),
            (ShellKind::PowerShell, "Get-Content -LiteralPath 'sub/.ssh/id_x'"),
            (ShellKind::PowerShell, "Get-Content fine/x,sub/.ssh/id_x"),
            (ShellKind::PowerShell, "Get-Content -Path:fine/x,sub/.ssh/id_x"),
            (ShellKind::PowerShell, "sls key sub/.ssh/id_x"),
            (ShellKind::PowerShell, "cd sub; Get-Content .ssh/id_x"),
            (ShellKind::PowerShell, "Set-Location -Path:sub; gc .ssh/id_x"),
            (ShellKind::Cmd, "type fine/x,sub/.ssh/id_x"),
            (ShellKind::Cmd, "type fine/x;sub/.ssh/id_x"),
        ] {
            let n = named(&c, None, &read(kind, s), &[]);
            assert!(n.reads.iter().any(|p| normalize(p) == normalize(&secret)), "{s}: {:?}", n.reads);
            assert!(n.reads.iter().any(|p| c.rt.policy.path_denied(p)), "{s}");
        }
        let ask = |s: &str| named(&c, None, &read(ShellKind::PowerShell, s), &[]).ask;
        for s in [
            "Get-ChildItem -Recurse | Get-Content",
            "gci sub -Recurse | Select-String key",
            "gci -Path:sub -Depth 3 | sort-object Name | gc",
            "Get-ChildItem sub/.ssh | Get-Content",
        ] {
            assert!(ask(s).is_some(), "{s}");
        }
        for s in ["gci fine -Recurse | Get-Content", "Get-ChildItem -Recurse", "Get-Content fine/x | Select-String x"] {
            assert_eq!(ask(s), None, "{s}");
        }
    }

    #[test]
    fn a_directory_has_to_be_certain() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let ws = c.session.workspace.clone();
        std::fs::create_dir_all(ws.join("sub/deep")).unwrap();
        std::fs::write(ws.join("sub/deep/x"), "").unwrap();
        let go = |kind, s: &str| named(&c, None, &read(kind, s), &[]);
        for (kind, s) in [
            (ShellKind::Posix, "cd ws sub; cat x"),
            (ShellKind::Posix, "cd -1; cat x"),
            (ShellKind::PowerShell, "cd -ErrorAction SilentlyContinue sub; Get-Content x"),
            (ShellKind::PowerShell, "Get-Content list | Set-Location; Get-Content x"),
            (ShellKind::Cmd, "cd sub dir & type x"),
        ] {
            assert!(go(kind, s).ask.is_some(), "{s}");
        }
        for (kind, s) in [
            (ShellKind::Posix, "cd sub/deep; cat x"),
            (ShellKind::Posix, "cd -P sub/deep && cat x"),
            (ShellKind::PowerShell, "cd sub/deep; Get-Content x"),
            (ShellKind::PowerShell, "Set-Location -Path sub/deep; Get-Content x"),
            (ShellKind::Cmd, "cd /d sub/deep & type x"),
        ] {
            let n = go(kind, s);
            assert!(n.ask.is_none(), "{s}: {:?}", n.ask);
            assert!(n.reads.contains(&ws.join("sub/deep/x")), "{s}: {:?}", n.reads);
        }
    }

    /// `cmd` gives no meaning to capitals, but a disk can: the sign for ohm is
    /// not the letter omega, and directories can tell `Sub` from `sub`.
    #[test]
    fn cmd_goes_where_it_was_told() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let ws = c.session.workspace.clone();
        for name in ["\u{2126}", "\u{212a}", "\u{212b}", "\u{1e9e}", "\u{130}", "Docs"] {
            std::fs::create_dir_all(ws.join(name)).unwrap();
            std::fs::write(ws.join(name).join("Notes.txt"), "").unwrap();
            for s in [
                format!("cd {name} & type Notes.txt"),
                format!("CD /D {name} && TYPE Notes.txt"),
                format!("type {name}\\Notes.txt").replace('\\', "/"),
                format!("type x;{name}/Notes.txt"),
            ] {
                let n = named(&c, None, &read(ShellKind::Cmd, &s), &[]);
                assert!(n.reads.contains(&ws.join(name).join("Notes.txt")), "{s}: {:?}", n.reads);
                assert!(n.mentions.iter().all(|p| p.starts_with(&ws)), "{s}");
            }
            let n = named(&c, None, &read(ShellKind::Cmd, &format!("git -C {name} log")), &[]);
            assert!(n.reads.contains(&ws.join(name)), "{name}: {:?}", n.reads);
        }
    }

    #[test]
    fn a_share_is_not_touched() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        for s in [r"type \\host\share\x", "type //host/share/x", "Get-Content -Path://host/x"] {
            let kind = if s.starts_with("type") { ShellKind::Cmd } else { ShellKind::PowerShell };
            let n = named(&c, None, &read(kind, s), &[]);
            assert_eq!(n.ask.is_some(), cfg!(windows), "{s}");
            assert_eq!(n.reads.is_empty(), cfg!(windows), "{s}");
        }
        assert_eq!(named(&c, Some("//host/share"), &Script::default(), &[]).ask.is_some(), cfg!(windows));
    }
}
