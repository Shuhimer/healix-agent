use super::named::{Named, named};
use crate::command::windows::{self, Caller, Does};
use crate::command::{Classifier, Script, Word, base_name, makes};
use crate::made::{self, Now};
use crate::policy::{Assessment, Risk, normalize};
use crate::tool::{Tool, ToolCtx, ToolOutput, opt, s, strings};
use anyhow::{Context, Result};
use healix_platform::paths::{is_direct, is_plain_on_windows};
use healix_platform::process::Foreground;
use healix_platform::shell::{ShellKind, of_git};
use healix_platform::{ExecOutput, ExecSpec, Shell, file};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;

/// Many models know a tool that takes a whole command line, and call `exec`
/// like it. A line belongs to `shell`, a list is a program with arguments.
/// This happens before anything looks at the call, so rules, hooks and people
/// judge what will run. Whatever is not clear stays as it is and is refused.
pub fn as_meant(name: &mut String, args: &mut Value, has: impl Fn(&str) -> bool) {
    const OF_SHELL: &[&str] = &["command", "cwd", "env", "stdin", "timeout_secs", "encoding"];
    let Some(a) = args.as_object_mut().filter(|a| name == "exec" && !a.contains_key("program")) else { return };
    match a.get("command") {
        Some(Value::String(line)) if !line.trim().is_empty() => {
            if has("shell") && a.keys().all(|k| OF_SHELL.contains(&k.as_str())) {
                *name = "shell".into();
            }
        }
        Some(Value::Array(words)) if !a.contains_key("args") && words.iter().all(Value::is_string) => {
            let Some((program, rest)) = words.split_first() else { return };
            let (program, rest) = (program.clone(), rest.to_vec());
            a.remove("command");
            a.insert("program".into(), program);
            a.insert("args".into(), rest.into());
        }
        _ => {}
    }
}

/// Why a call cannot run as it is, before anybody is asked about it: models
/// write a whole command line where only the program belongs. A program may have
/// blanks in its name, so what is there runs.
pub(crate) fn no_such_program(tool: &str, a: &Value, c: &ToolCtx) -> Option<String> {
    let program = s(a, "program");
    // Or the list of words as text.
    let list = serde_json::from_str::<Vec<String>>(program).ok();
    if !matches!(tool, "exec" | "process_start" | "terminal")
        || list.is_none() && !program.contains(char::is_whitespace)
        // To look there is for the policy to decide.
        || healix_platform::paths::is_remote(program)
        || opt(a, "cwd").is_some_and(healix_platform::paths::is_remote)
    {
        return None;
    }
    let sets_path = |k: &String| k.eq_ignore_ascii_case("PATH");
    if a["env"].as_object().is_some_and(|e| e.keys().any(sets_path)) || c.rt.config.shared.env.keys().any(sets_path) {
        return None;
    }
    let cwd = opt(a, "cwd").map_or_else(|| c.session.workspace.clone(), |d| c.path(d));
    let there = |p: &std::path::Path| p.exists() || healix_platform::which(&p.to_string_lossy()).is_some();
    if healix_platform::which(program).is_some() || program.contains(['/', '\\']) && there(&cwd.join(program)) {
        return None;
    }
    // What only looks like a list is not split: no hint is better than a wrong one.
    // A test in brackets is a command line: they are words of their own, and no commas follow words.
    let mut words = program.split_whitespace();
    let test = words.next() == Some("[") && words.clone().any(|w| w == "]") && !words.any(|w| w.ends_with(','));
    let like_list =
        serde_json::from_str::<Vec<Value>>(program).is_ok() || program.trim_start().starts_with('[') && !test;
    let split = match crate::command::split_posix(program) {
        _ if like_list => list.filter(|w| w.first().is_some_and(|p| !p.trim().is_empty())),
        Ok((mut l, None)) if l.len() == 1 => l.pop().filter(|w| w.len() > 1),
        _ => None,
    };
    let split = split.map_or(String::new(), |mut w| {
        w.extend(strings(a, "args"));
        format!(", here program={:?} and args={}", w[0], json!(w[1..]))
    });
    let shell = !like_list && c.rt.shell.is_some() && c.rt.tool_allowed(&c.session, "shell");
    let shell = if shell { ", or give the whole line to `shell`" } else { "" };
    Some(format!(
        "NOT EXECUTED: There is no program named {program:?}. `program` takes only the name or path of the program. Put \
         each word after it into `args`{split}{shell}."
    ))
}

fn classifier(c: &ToolCtx) -> Classifier<'_> {
    let p = &c.rt.config.policy;
    Classifier { rules: &p.commands, restricted_network: !p.allow_hosts.is_empty() || !p.allow_private_hosts }
}

/// Commands of a line whose files decide about them.
#[derive(Default)]
struct Own {
    /// By number, with what is said of them instead of the class of their words.
    commands: BTreeMap<usize, (Risk, String)>,
    /// Those that only make something.
    makes: BTreeSet<usize>,
    /// Files which the session made, or where nothing is, and whether the
    /// command writes there.
    files: BTreeMap<PathBuf, bool>,
}

fn own(name: &str) -> (Risk, String) {
    (Risk::R2, format!("{name}: removes or writes only files of this session"))
}

/// More at once is no cleaning up, and would fill what is kept for undoing.
const MAX_OWN: usize = 20;

fn own_files(c: &ToolCtx, read: &Script, n: &Named) -> Own {
    let mut out = Own::default();
    if cfg!(windows) || !file::MARKS || n.alters.is_empty() || n.ask.is_some() || read.kind.is_some() {
        return out;
    }
    let (rules, ws) = (classifier(c), normalize(&c.session.workspace));
    let ours = c.session.live().made.clone();
    for (i, words) in read.commands.iter().enumerate() {
        let known = |name: &str| rules.is_plain(words, name);
        let risk = rules.judge_for(ShellKind::Posix, words).0;
        if !rules.has_rule(words) && risk <= Risk::R1 || known("mkdir") && risk == Risk::R2 {
            continue;
        }
        let files: Vec<_> = n.alters.iter().filter(|a| a.0 == i).collect();
        let made = |a: &&(usize, PathBuf, Option<PathBuf>)| {
            let place = made::place(&a.1).filter(|p| p.starts_with(&ws))?;
            let small = || place.symlink_metadata().is_ok_and(|m| m.len() <= crate::undo::MAX_FILE as u64);
            let fits = match ours.now(&place) {
                Now::Absent => true,
                Now::Ours => small(),
                Now::Other => false,
            };
            // Nor a copy that is too large to be taken back.
            let from =
                |f: &PathBuf| f.metadata().map_or(true, |m| m.is_file() && m.len() <= crate::undo::MAX_FILE as u64);
            let from = a.2.as_ref().is_none_or(from);
            (fits && from).then_some((place, a.2.is_some()))
        };
        let places: Option<Vec<(PathBuf, bool)>> = files.iter().map(made).collect();
        match places {
            Some(p) if !p.is_empty() && !read.piped.contains(&i) && (known("rm") || known("cp")) => {
                out.commands.insert(i, own(&words[0].text));
                for (p, writes) in p {
                    *out.files.entry(p).or_default() |= writes;
                }
            }
            // What comes after this may find other files under the names.
            _ => break,
        }
    }
    if out.files.len() > MAX_OWN { Own::default() } else { out }
}

/// The same on Windows, also for what makes directories and empty files: there
/// the words alone say too little. Where a path can mean something else to the
/// program, or its way goes over a link, it asks (ADR 78). `waits`: files may be
/// removed. `found`: as for a program.
fn on_windows(c: &ToolCtx, a: &Value, read: &Script, n: &Named, caller: Caller, (waits, found): (bool, bool)) -> Own {
    let mut out = Own::default();
    let rules = classifier(c);
    let kind = read.kind.unwrap_or(ShellKind::Posix);
    let real = normalize(&c.session.workspace);
    let from = [c.session.workspace.as_path(), &real];
    // From another directory the same words lead elsewhere.
    let plain = |d: &str| d == "." || is_plain_on_windows(d, true, true);
    // PowerShell could take the workspace itself for a pattern.
    let pattern = caller == Caller::Shell(ShellKind::PowerShell) && real.to_string_lossy().contains(['[', ']', '`']);
    let known = !pattern
        && opt(a, "cwd").is_none_or(plain)
        && read.commands.iter().all(|w| windows::leads_somewhere_known(caller, w));
    let msys = matches!(caller, Caller::Program | Caller::Shell(ShellKind::Posix));
    // Otherwise it is found with another `PATH`, or is some other program.
    let of_git = |program: &str| {
        let changed = c.rt.config.shared.env.keys().any(|k| k.eq_ignore_ascii_case("PATH"));
        let there = || of_git(program).is_some_and(|p| !normalize(&p).starts_with(&real));
        caller != Caller::Program || found && !changed && there()
    };
    let made = c.session.live().made.clone();
    // Whether nothing before can have put a link or another file under a name.
    let mut still = true;
    let mut order = waits && n.ask.is_none() && caller != Caller::Shell(ShellKind::Posix);
    for (i, words) in read.commands.iter().enumerate() {
        let (risk, _) = rules.judge_for(kind, words);
        if rules.has_rule(words) {
            still &= risk <= Risk::R1;
            continue;
        }
        order &= still;
        // What removes a whole disk is refused.
        let act = n.acts.get(&i).filter(|_| still && risk < Risk::R5);
        let direct = |p: &PathBuf| is_direct(p, &from, msys);
        let program = || known && of_git(&words[0].text);
        let mut allowed = None;
        match act {
            Some(act) if act.does != Does::RemovesFiles => {
                let directories = act.does == Does::MakesDirectories;
                let what = if directories { "makes directories" } else { "makes empty files" };
                if act.files.iter().all(|f| !f.is_empty() && f.iter().all(direct)) && program() {
                    out.makes.insert(i);
                    allowed = Some((Risk::R2, format!("{}: {what}", words[0].text)));
                }
                order &= directories && allowed.is_some();
            }
            Some(act) if order => {
                // Of a file that is its own, whether it is there.
                let fits = |p: &PathBuf| {
                    let place = made::place(p).filter(|q| q.starts_with(&real) && direct(p))?;
                    let small = || place.symlink_metadata().is_ok_and(|m| m.len() <= crate::undo::MAX_FILE as u64);
                    match made.now(&place) {
                        Now::Absent => Some((place, false)),
                        Now::Ours => small().then_some((place, true)),
                        Now::Other => None,
                    }
                };
                // That nothing is there says only after a `cd` that it leads
                // elsewhere than was thought. So the file has to be found, where
                // the line should be then.
                let ours = |p: &PathBuf| fits(p).is_some_and(|f| f.1);
                let found = act.at.iter().all(|p| p.as_ref().is_some_and(ours));
                let here = act.from.iter().all(|d| d.is_dir() && direct(d));
                let known = |f: &Vec<PathBuf>| {
                    let f = f.iter().map(fits).collect::<Option<Vec<_>>>()?;
                    (!f.is_empty()).then_some(f)
                };
                let files = act.files.iter().map(known).collect::<Option<Vec<_>>>();
                match files.filter(|_| here && found && !read.piped.contains(&i)) {
                    Some(f) if program() => {
                        out.files.extend(f.into_iter().flatten().map(|f| (f.0, false)));
                        allowed = Some(own(&words[0].text));
                    }
                    _ => still = false,
                }
            }
            _ => still &= risk <= Risk::R1,
        }
        // What is low for its words alone is not, if the way is not certain.
        let plain = allowed.is_none() && risk == Risk::R2 && words.first().is_some_and(|p| makes(&base_name(&p.text)));
        if plain {
            let why = (Risk::R3, format!("{}: which place is meant is not certain", words[0].text));
            allowed = Some(why);
        }
        out.commands.extend(allowed.map(|v| (i, v)));
    }
    if out.files.len() > MAX_OWN {
        out.files.clear();
        out.commands.retain(|i, _| n.acts.get(i).is_none_or(|a| a.does != Does::RemovesFiles));
    }
    out
}

/// Turn a classification into an assessment, and check the files that the
/// words name. `known`: the commands are certainly all that it does.
fn assess(
    c: &ToolCtx,
    read: &Script,
    (risk, why): (Risk, String),
    shown: String,
    (n, mine): (Named, Own),
    scope: String,
    known: bool,
) -> Assessment {
    let analyzed = known && n.ask.is_none();
    let (risk, why) = match n.ask {
        Some(ask) if risk < Risk::R3 => (Risk::R3, ask),
        // Otherwise nobody would know why a rule that allows it does not count.
        Some(ask) if risk == Risk::R3 && why != ask => (risk, format!("{why}; {ask}")),
        _ => (risk, why),
    };
    let mut a = Assessment::new(risk, shown).mutating(risk >= Risk::R2).because(why).scope(scope);
    // For a rule, a word of a command can mean a file of the workspace.
    a.mentions = n.mentions.into_iter().collect();
    a.analyzed = analyzed;
    a.reads = n.reads.into_iter().filter(|p| *p != c.session.workspace).collect();
    // With this the policy judges the place, as for a file that is written.
    // Above this class it asks anyway, and a class of the operator is the last word.
    if risk == Risk::R2 || risk == Risk::R3 && analyzed {
        let own = classifier(c);
        a.writes = n.makes.into_iter().filter(|m| !own.has_rule(&read.commands[m.0])).map(|m| m.1).collect();
        a.writes.extend(mine.files.keys().cloned());
        a.alters = mine.files;
        let kind = read.kind.unwrap_or(ShellKind::Posix);
        a.elsewhere = read.commands.iter().enumerate().any(|(i, c)| {
            let makes =
                mine.makes.contains(&i) || c.first().is_some_and(|p| makes(&base_name(&p.text))) && !own.has_rule(c);
            !makes && own.judge_for(kind, c).0 > Risk::R1
        });
    }
    a
}

pub fn assess_exec(a: &Value, c: &ToolCtx) -> Assessment {
    exec_with(a, c, false, true)
}

/// `waits`: the tool returns when the program has ended, so that it is known
/// what became of the files. `found`: Windows finds the program as we do.
fn exec_with(a: &Value, c: &ToolCtx, waits: bool, found: bool) -> Assessment {
    let (prog, args) = (s(a, "program"), strings(a, "args"));
    let shown = program_line(prog, &args);
    let words = std::iter::once(prog).chain(args.iter().map(String::as_str)).map(Word::plain).collect();
    let read = Script { commands: vec![words], ..Default::default() };
    let v = with_input(a, &read, classifier(c).argv(prog, &args));
    let command = std::iter::once(prog.to_string()).chain(args.iter().cloned()).collect();
    let n = named(c, opt(a, "cwd"), &read, &[]);
    let mine = match cfg!(windows) {
        true => on_windows(c, a, &read, &n, Caller::Program, (waits && !has_env(a), found)),
        false if waits && !has_env(a) => own_files(c, &read, &n),
        false => Own::default(),
    };
    let v = mine.commands.get(&0).cloned().unwrap_or(v);
    let commands = vec![(v.0, command)];
    let x = assess(c, &read, with_env(a, v), shown, (n, mine), format!("exec:{prog}"), !has_env(a));
    Assessment { commands, ..x }
}

/// Extra environment variables can change what a harmless program does. What
/// is asked about anyway says so too.
fn with_env(a: &Value, v: (Risk, String)) -> (Risk, String) {
    const WHY: &str = "sets environment variables";
    match has_env(a) {
        true if v.0 < Risk::R3 => (Risk::R3, WHY.into()),
        true => (v.0, format!("{}; {WHY}", v.1)),
        false => v,
    }
}

/// The input can name files as well.
fn with_input(a: &Value, read: &Script, v: (Risk, String)) -> (Risk, String) {
    if opt(a, "stdin").is_some() && v.0 < Risk::R3 && crate::command::reads_listed(&read.commands) {
        return (Risk::R3, "xargs: which files it is given is not known".into());
    }
    v
}

fn has_env(a: &Value) -> bool {
    a["env"].as_object().is_some_and(|e| !e.is_empty())
}

fn program_line(program: &str, args: &[String]) -> String {
    std::iter::once(program.to_string()).chain(args.iter().map(|x| quote(x))).collect::<Vec<_>>().join(" ")
}

pub fn quote(x: &str) -> String {
    if x.is_empty() || x.contains(|c: char| c.is_whitespace() || "\"'$|&;<>()*".contains(c)) {
        format!("{x:?}")
    } else {
        x.into()
    }
}

fn pick_shell(c: &ToolCtx, a: &Value) -> Result<Shell> {
    match opt(a, "shell") {
        Some(n) => Shell::select(n),
        None => c.rt.shell.clone().context("no shell is installed; use exec"),
    }
}

/// The kind of shell that a call uses.
pub fn shell_kind(a: &Value, c: &ToolCtx) -> Option<healix_platform::shell::ShellKind> {
    pick_shell(c, a).ok().map(|s| s.kind)
}

pub fn assess_shell(a: &Value, c: &ToolCtx) -> Assessment {
    shell_with(a, c, false)
}

/// `waits`: as for a program.
fn shell_with(a: &Value, c: &ToolCtx, waits: bool) -> Assessment {
    let script = s(a, "command");
    let kind = pick_shell(c, a).map(|s| s.kind);
    let mut read = kind.as_ref().map(|k| crate::command::read(*k, script)).unwrap_or_default();
    let raw: Vec<Vec<String>> = script
        .split(['|', ';', '&', '\r', '\n', '(', ')', '{', '}', '`'])
        .map(|c| c.split(|c: char| c.is_whitespace() || "'\"<>".contains(c)))
        .map(|c| c.filter(|w| !w.is_empty()).map(String::from).collect())
        .collect();
    let n = named(c, opt(a, "cwd"), &read, &raw);
    for (command, word) in &n.settled {
        read.commands[*command][*word].open = false;
    }
    for (command, word) in &n.literal {
        let w = &mut read.commands[*command][*word];
        (w.glob, w.many, w.open) = (false, false, false);
    }
    for (command, word) in &n.whole {
        read.commands[*command][*word].place = false;
    }
    let (mut v, (mut commands, analyzed)) = match &kind {
        Ok(k) => (classifier(c).script_read(*k, script, &read), classifier(c).parts(*k, script, &read)),
        Err(e) => ((Risk::R3, e.to_string()), Default::default()),
    };
    // Remembering one script does not cover others.
    let scope = format!("shell:{script}");
    let analyzed = analyzed && !(opt(a, "stdin").is_some() && crate::command::reads_listed(&read.commands));
    let mine = match &kind {
        Ok(k) if cfg!(windows) && analyzed => {
            on_windows(c, a, &read, &n, Caller::Shell(*k), (waits && opt(a, "stdin").is_none() && !has_env(a), true))
        }
        _ if waits && analyzed && !has_env(a) => own_files(c, &read, &n),
        _ => Own::default(),
    };
    if !mine.commands.is_empty() {
        // All that the line does is in its commands, so the worst of them counts.
        let rules = classifier(c);
        let kind = read.kind.unwrap_or(ShellKind::Posix);
        v = (Risk::R0, "read-only".into());
        for (i, words) in read.commands.iter().enumerate() {
            let one = mine.commands.get(&i).cloned().unwrap_or_else(|| rules.judge_for(kind, words));
            commands[i].0 = one.0;
            if one.0 > v.0 {
                v = one;
            }
        }
    }
    let v = with_env(a, with_input(a, &read, v));
    let x = assess(c, &read, v, script.replace('\n', "; "), (n, mine), scope, analyzed && !has_env(a));
    let shown = |c: &Vec<Word>| {
        let words =
            c.iter().enumerate().map(|(i, w)| if i == 0 { &w.text } else { w.typed.as_ref().unwrap_or(&w.text) });
        words.cloned().collect()
    };
    let typed = match read.kind {
        // Otherwise `commands` was read in another way.
        Some(ShellKind::Cmd) if read.floor.is_none() && read.commands.len() == commands.len() => {
            read.commands.iter().map(shown).collect()
        }
        _ => vec![],
    };
    Assessment { commands, typed, script: Some(script.into()), ..x }
}

fn sanitized(raw: &str) -> String {
    healix_core::redact::redact(&healix_core::text::strip_ansi(raw))
}

fn render(o: &ExecOutput) -> ToolOutput {
    let mut t = format!("[{}]\n", o.status_line());
    if !o.stdout.is_empty() {
        t.push_str(healix_core::text::strip_ansi(&o.stdout).trim_end());
        t.push('\n');
    }
    let stderr_at = (!o.stderr.trim().is_empty()).then_some(t.len());
    if stderr_at.is_some() {
        let _ = writeln!(t, "[stderr]\n{}", healix_core::text::strip_ansi(&o.stderr).trim_end());
    }
    if o.truncated {
        t.push_str("[output exceeded the capture limit; the middle was dropped]\n");
    }
    if o.cancelled {
        t.push_str(
            "[Stopped by request. Side effects may be incomplete. Check the resulting state before retrying.]\n",
        );
    }
    if o.background_killed {
        t.push_str("[background children were still attached and have been stopped; use process_start for long-running programs]\n");
    }
    ToolOutput { stderr_at, ..ToolOutput::external(t).error(!o.success()) }
}

fn prepare(a: &Value, c: &ToolCtx, mut spec: ExecSpec) -> Result<ExecSpec> {
    let cwd = opt(a, "cwd").map_or_else(|| c.session.workspace.clone(), |d| c.path(d));
    spec.stdin = opt(a, "stdin").map(String::from);
    for (k, v) in a["env"].as_object().into_iter().flatten() {
        spec.env.push((k.clone(), v.as_str().unwrap_or("").into()));
    }
    let mut spec = c.rt.limit(spec, &cwd, a["timeout_secs"].as_u64());
    if let Some(e) = opt(a, "encoding") {
        spec.encoding = e.into();
    }
    Ok(c.rt.confine(spec, &c.session.workspace, &c.session.id)?)
}

/// Say what the sandbox had to do with a result, as far as that is known.
fn with_note(c: &ToolCtx, mut o: ToolOutput, failed: bool) -> ToolOutput {
    let note = c.rt.sandbox_note(&c.session.workspace, failed);
    if !note.is_empty() && !o.text.ends_with('\n') {
        o.text.push('\n');
    }
    o.text.push_str(&note);
    o
}

/// Keep unfinished lines private. After a gap we cannot tell whether a
/// fragment starts inside a credential. Resume only at a complete line.
const LIVE_LIMIT: usize = 64 * 1024;

#[derive(Default)]
struct Live {
    pending: String,
    bytes: usize,
    skip_line: bool,
    private: bool,
    partial: bool,
}

impl Live {
    fn part(&mut self, part: &healix_platform::exec::Part) -> Option<String> {
        if part.offset != self.bytes {
            self.partial = true;
            self.skip_line = true;
            self.pending.clear();
        }
        self.bytes = part.end;
        self.push(&part.text)
    }

    fn push(&mut self, mut chunk: &str) -> Option<String> {
        if self.private {
            return None;
        }
        if self.skip_line {
            let end = chunk.find(['\n', '\r'])? + 1;
            chunk = &chunk[end..];
            self.skip_line = false;
        }
        let offset = self.pending.len();
        self.pending.push_str(chunk);
        let Some(last) = chunk.rfind(['\n', '\r']) else {
            if self.pending.len() > LIVE_LIMIT {
                self.pending.clear();
                self.skip_line = true;
                self.partial = true;
            }
            return None;
        };
        let ready = sanitized(&self.pending.drain(..offset + last + 1).collect::<String>());
        if ready.contains("-----BEGIN ") {
            self.private = true;
            self.partial = true;
            return None;
        }
        Some(ready)
    }
}

/// Run while forwarding output to the interface.
pub(crate) async fn run(
    c: &ToolCtx,
    spec: ExecSpec,
    tool: &str,
    summary: &str,
    args: Option<&Value>,
) -> Result<ToolOutput> {
    // A bundled command uses its own temporary authorization. It may not
    // leave its task, even when the scope expires before the user asks.
    let assessment = args
        .filter(|_| {
            spec.stdin.is_none()
                && c.ui.somebody()
                && c.session.depth == 0
                && !c.session.planning()
                && !c.session.live().auto.active()
                && c.rt.tool_allowed(&c.session, "process_start")
        })
        .and_then(|a| c.rt.registry.get(tool, &c.session.workspace).map(|t| t.assessment(a, c)))
        .filter(|a| a.alters.is_empty());
    if c.cancel.is_cancelled() {
        return Ok(with_note(c, render(&ExecOutput { cancelled: true, ..Default::default() }), true));
    }
    let run = spec.spawn()?;
    let handoff = assessment.and_then(|a| {
        Some(crate::ui::Handoff { foreground: Foreground::new(&run, &spec)?, assessment: std::sync::Arc::new(a) })
    });
    let ticket = handoff.as_ref().map(|h| h.foreground.clone());
    let watch = c.ui.command(&c.call_id, tool, summary, run.pid, c.cancel.clone(), handoff);
    let (stdout, out) = tokio::sync::mpsc::channel(64);
    let (stderr, err) = tokio::sync::mpsc::channel(64);
    let forward = |mut rx: tokio::sync::mpsc::Receiver<healix_platform::exec::Part>, stderr| {
        let (ui, id, watch) = (c.ui.clone(), c.call_id.clone(), watch.clone());
        tokio::spawn(async move {
            let mut live = Live::default();
            while let Some(part) = rx.recv().await {
                let chunk = live.part(&part);
                if let Some(watch) = &watch {
                    watch.output(stderr, part.end, live.partial, chunk.as_deref().unwrap_or(""));
                }
                if part.offset < LIVE_LIMIT
                    && let Some(chunk) = chunk
                {
                    ui.event(crate::ui::AgentEvent::ToolOutput { call_id: id.clone(), chunk, stderr });
                }
                if watch.is_none() && live.bytes >= LIVE_LIMIT {
                    break;
                }
            }
            // The final capture alone can safely publish unterminated lines.
        })
    };
    let (a, b) = (forward(out, false), forward(err, true));
    let cancel = c.cancel.clone();
    let observing = ticket.clone();
    let mut owner = Box::pin(async move { spec.run_started(run, &cancel, stdout, stderr, observing.as_deref()).await });
    let out = match &ticket {
        Some(t) => tokio::select! {
            biased;
            _ = t.moved() => {
                // Keep polling the very same wait future. Only the session's
                // background job can stop the tree from this point onward.
                tokio::spawn(owner);
                None
            }
            result = &mut owner => Some(result)
        },
        None => Some(owner.await),
    };
    if let Some(id) = ticket.and_then(|t| t.id()) {
        // The platform readers keep the complete bounded job log. Foreground
        // listeners must not attribute later bytes to the next model turn.
        a.abort();
        b.abort();
        if let Some(watch) = watch {
            watch.finish(None);
        }
        return Ok(ToolOutput::text(
            healix_core::i18n::Said::new("activity.move_result").with("id", id).text(c.rt.config.language.interface()),
        ));
    }
    let out = out.expect("a moved command always has a job id");
    let _ = tokio::join!(a, b);
    if let Some(watch) = watch {
        watch.finish(out.as_ref().ok());
    }
    let out = out?;
    Ok(with_note(c, render(&out), !out.success()))
}

/// Whether a process belongs to this session or to one below it.
fn is_own(c: &ToolCtx, owner: &str) -> bool {
    let mut id = owner.to_string();
    // Nobody nests sessions so deep.
    for _ in 0..32 {
        if id == c.session.id {
            return true;
        }
        match c.rt.sessions.get(&id).ok().and_then(|s| s.parent_id) {
            Some(up) => id = up,
            None => return false,
        }
    }
    false
}

/// What this session started needs no approval. An id that nobody has does
/// nothing.
fn of_process(a: &Value, c: &ToolCtx, what: &str, risk: Risk) -> Assessment {
    let id = s(a, "id");
    let shown = format!("{what} {}", if id.is_empty() { "all processes" } else { id });
    match c.rt.procs.status(id) {
        Ok(p) if !is_own(c, &p.owner) => {
            Assessment::new(Risk::R3, format!("{shown}: {}", p.command)).because("another session started this process")
        }
        _ => Assessment::new(risk, shown),
    }
}

pub fn tools() -> Vec<Tool> {
    let cwd = json!({"type": "string", "description": "Working directory, default the workspace"});
    let env = json!({"type": "object", "additionalProperties": {"type": "string"}});
    let timeout = json!({"type": "integer", "minimum": 1, "description": "Default 120"});
    let args = json!({"type": "array", "items": {"type": "string"}});
    let enc = json!({"type": "string", "description": "Output encoding if not detected, e.g. euc-kr"});
    vec![
        Tool::new(
            "execution", "exec", "Run a program directly with an argument list. Nothing is interpreted by a shell.",
            json!({"program": {"type": "string", "minLength": 1}, "args?": args, "cwd?": cwd, "env?": env, "stdin?": {"type": "string"},
                   "timeout_secs?": timeout, "encoding?": enc}),
        )
        .core()
        .output("[exit status] then stdout and stderr")
        .assess(|a, c| exec_with(a, c, true, true))
        .run(|a, c| async move {
            let spec = prepare(&a, &c, ExecSpec::new(s(&a, "program"), strings(&a, "args")))?;
            let shown = program_line(&spec.program, &spec.args);
            run(&c, spec, "exec", &shown, Some(&a)).await
        }),
        Tool::new(
            "execution", "shell", "Run a command line in a shell, for pipes and other shell features.",
            json!({"command": {"type": "string", "minLength": 1}, "shell?": {"type": "string", "enum": ["bash", "sh", "zsh", "pwsh", "powershell", "cmd"]},
                   "cwd?": cwd, "env?": env, "stdin?": {"type": "string"}, "timeout_secs?": timeout, "encoding?": enc}),
        )
        .core()
        .output("[exit status] then stdout and stderr")
        .assess(|a, c| shell_with(a, c, true))
        .run(|a, c| async move {
            let spec = prepare(&a, &c, pick_shell(&c, &a)?.command(s(&a, "command")))?;
            run(&c, spec, "shell", s(&a, "command"), Some(&a)).await
        }),
        Tool::new(
            "execution", "process_start", "Start a long-running program in the background and return its id.",
            json!({"program": {"type": "string", "minLength": 1}, "args?": args, "cwd?": cwd, "env?": env}),
        )
        .core()
        .output("JSON with id and pid")
        .assess(|a, c| {
            let x = assess_exec(a, c);
            Assessment { mutates: true, ..x }
        })
        .run(|a, c| async move {
            let spec = prepare(&a, &c, ExecSpec::new(s(&a, "program"), strings(&a, "args")))?;
            let label = assess_exec(&a, &c).summary;
            Ok(ToolOutput::json(&c.rt.procs.start(spec, &label, &c.session.id, c.rt.config.execution.max_background)?))
        }),
        Tool::new("execution", "process_status", "Status of one background process, or of all that this session and its subagents started.", json!({"id?": {"type": "string"}}))
            .core()
            .output("JSON")
            .assess(|a, c| of_process(a, c, "status of", Risk::R0))
            .run(|a, c| async move {
                Ok(match opt(&a, "id") {
                    Some(id) => {
                        super::agent::no_process(&c, id)?;
                        ToolOutput::json(&c.rt.procs.status(id)?)
                    }
                    None => {
                        let all = c.rt.procs.list();
                        ToolOutput::json(&all.into_iter().filter(|p| is_own(&c, &p.owner)).collect::<Vec<_>>())
                    }
                })
            }),
        Tool::new(
            "execution", "process_output", "Read output of a background process. Optionally wait for more.",
            json!({"id": {"type": "string"}, "since?": {"type": "integer", "minimum": 0, "description": "Offset returned by the previous call"},
                   "wait_secs?": {"type": "integer", "minimum": 0, "maximum": 100}}),
        )
        .core()
        .output("output text and the next offset")
        .assess(|a, c| of_process(a, c, "output of", Risk::R0))
        .run(|a, c| async move {
            let (id, since) = (s(&a, "id"), a["since"].as_u64().unwrap_or(0));
            super::agent::no_process(&c, id)?;
            let end = tokio::time::Instant::now() + std::time::Duration::from_secs(a["wait_secs"].as_u64().unwrap_or(0));
            loop {
                let (t, next, _) = c.rt.procs.display_output(id, since)?;
                let st = c.rt.procs.status(id)?;
                if !t.is_empty() || !st.running || tokio::time::Instant::now() >= end || c.cancel.is_cancelled() {
                    let state = if st.running { "running".into() } else { format!("exited with {:?}", st.exit_code) };
                    let text = format!("[{state}; next offset {next}]\n{}", healix_core::text::strip_ansi(&t));
                    let failed = !st.running && st.exit_code != Some(0);
                    return Ok(with_note(&c, ToolOutput::external(text), failed));
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }),
        Tool::new("execution", "process_stop", "Stop a background process that process_start created, with all its children.", json!({"id": {"type": "string"}}))
            .core()
            .output("JSON")
            .assess(|a, c| of_process(a, c, "stop", Risk::R1).mutating(true))
            .run(|a, c| async move {
                super::agent::no_process(&c, s(&a, "id"))?;
                Ok(ToolOutput::json(&c.rt.procs.stop(s(&a, "id")).await?))
            }),
        Tool::new(
            "execution", "terminal", "Run a program that needs a terminal, sending it the given input. Returns the screen text.",
            json!({"program": {"type": "string", "minLength": 1}, "args?": args, "input?": {"type": "string"}, "cwd?": cwd, "timeout_secs?": timeout}),
        )
        .output("[exit status] then terminal text")
        .assess(|a, c| {
            // It looks in the registry for `PATH` there.
            let mut x = exec_with(a, c, true, false);
            // Input can drive the program to do anything.
            if opt(a, "input").is_some() && x.risk < Risk::R3 {
                x.risk = Risk::R3;
                x.mutates = true;
                x.analyzed = false;
                x.reason = "sends input to an interactive program".into();
            }
            x
        })
        .run(|a, c| async move {
            let argv: Vec<String> = std::iter::once(s(&a, "program").to_string()).chain(strings(&a, "args")).collect();
            let spec = prepare(&a, &c, ExecSpec::new("", [""; 0]))?;
            let (input, cancel) = (s(&a, "input").to_string(), c.cancel.clone());
            let o = tokio::task::spawn_blocking(move || {
                healix_platform::pty::run(&argv, &input, &spec, &cancel)
            })
            .await??;
            let status = if o.timed_out { "timed out".into() } else { format!("exit {:?}", o.exit_code) };
            let failed = o.exit_code != Some(0);
            Ok(with_note(&c, ToolOutput::external(format!("[{status}]\n{}", o.text)).error(failed), failed))
        }),
    ]
}

#[cfg(test)]
mod output_tests {
    use super::*;

    #[test]
    fn pipe_boundaries_never_split_a_token() {
        let token = "sk-testfakecredentials123456789";
        for i in 0..=token.len() {
            let mut live = Live::default();
            assert!(live.push(&token[..i]).is_none());
            assert_eq!(live.push(&format!("{}\n", &token[i..])).unwrap(), "[REDACTED]\n");
        }
    }

    #[test]
    fn both_streams_survive_preview_and_model_limits() {
        for len in [65535, 65536, 65537, 2 * 1024 * 1024] {
            let o = ExecOutput {
                stdout: format!("{}출력끝", "x".repeat(len)),
                stderr: format!("{}오류끝", "y".repeat(len)),
                exit_code: Some(7),
                ..Default::default()
            };
            let result = render(&o);
            for max in [6000, 32000] {
                let (text, _) = result.program_preview(max);
                for marker in ["출력끝", "오류끝", "exit 7"] {
                    assert_eq!(text.matches(marker).count(), 1);
                }
                assert_eq!(text.matches("bytes omitted").count(), 2);
            }
            assert!(result.text.len() > 2 * len);
        }
    }
}
