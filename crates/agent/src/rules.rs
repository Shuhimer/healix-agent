//! Permission rules in the form that Claude Code uses, such as
//! `Bash(npm run *)` or `Read(./.env)`. Only [`crate::policy`] applies them.
//!
//! Rules that restrict match generously, a rule that allows only what is
//! certain: every command of a script, by the name it was called with.
use crate::command::{MAX_DEPTH, base_name, git_plain, is_assignment, rough_split, unwrapped};
use crate::policy::{Assessment, Risk, normalize};
use globset::{Glob, GlobBuilder, GlobMatcher};
use healix_core::sandbox::Tighter;
use healix_core::settings::{Shared, expand_home, project_rules, split_rule};
use healix_platform::paths::without_streams;
use healix_platform::sys::{CASE_INSENSITIVE_PATHS, familiar_path};
use regex::{Regex, RegexBuilder};
use std::path::{Path, PathBuf};

/// Settings files of a project, whose rules may restrict but not allow.
pub const PROJECT_FILES: [&str; 4] =
    [".healix/settings.json", ".healix/settings.local.json", ".claude/settings.json", ".claude/settings.local.json"];

/// The name under which Claude Code knows a tool with the same purpose.
pub fn claude_name(tool: &str) -> &str {
    match tool {
        "exec" | "shell" | "process_start" | "terminal" => "Bash",
        "read" => "Read",
        "grep" => "Grep",
        "glob" => "Glob",
        "write" => "Write",
        "edit" => "Edit",
        "web_fetch" => "WebFetch",
        "web_search" => "WebSearch",
        "agent_spawn" => "Agent",
        "skill_load" => "Skill",
        t => t,
    }
}

enum What {
    Anything,
    Command(Regex),
    Path(Vec<GlobMatcher>),
    Host(GlobMatcher),
    Name(GlobMatcher),
}

struct Rule {
    /// As written.
    text: String,
    /// From a file of the project.
    project: bool,
    tools: GlobMatcher,
    /// Written for file tools, so it also restricts commands naming the file.
    kind: Kind,
    what: What,
    /// Patterns for paths in small letters, for a rule that restricts.
    folded: Vec<GlobMatcher>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Read,
    Edit,
    Other,
}

/// Where relative patterns start.
struct Bases<'a> {
    workspace: &'a Path,
    /// Directory for patterns beginning with one slash.
    source: &'a Path,
    /// Whether a relative pattern also applies further down.
    any_depth: bool,
}

fn glob(p: &str) -> Result<GlobMatcher, String> {
    let g = GlobBuilder::new(p).literal_separator(true).case_insensitive(CASE_INSENSITIVE_PATHS).build();
    Ok(g.map_err(|e| e.to_string())?.compile_matcher())
}

fn slashed(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// The same patterns in small letters. `globset` compares only those of English
/// without their case.
fn folded(globs: &[GlobMatcher]) -> Vec<GlobMatcher> {
    let small = |g: &GlobMatcher| glob(&g.glob().glob().to_lowercase()).ok();
    globs.iter().filter(|_| CASE_INSENSITIVE_PATHS).filter_map(small).collect()
}

/// A path and what it is without the names of streams, which lead to the same
/// file or directory. Windows alone knows them.
pub fn with_streams(p: &Path) -> Vec<PathBuf> {
    let real = normalize(p);
    let mut out = vec![real.clone()];
    if cfg!(windows) {
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.into());
        for plain in [&abs, &real].into_iter().filter_map(|p| without_streams(&p.to_string_lossy())) {
            let plain = PathBuf::from(plain);
            out.extend([normalize(&plain), plain]);
        }
    }
    out
}

/// Whether a path names a stream of a file or a directory.
pub fn names_stream(p: &Path) -> bool {
    let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.into());
    cfg!(windows) && [abs(p), normalize(p)].iter().any(|p| without_streams(&p.to_string_lossy()).is_some())
}

fn path_globs(p: &str, b: &Bases) -> Result<Vec<GlobMatcher>, String> {
    let under = |base: &Path, rest: &str| {
        // A link in the base must not make the rule miss.
        let mut v = vec![format!("{}/{rest}", globset::escape(slashed(base).trim_end_matches('/')))];
        let real = format!("{}/{rest}", globset::escape(slashed(&normalize(base)).trim_end_matches('/')));
        if !v.contains(&real) {
            v.push(real);
        }
        v
    };
    let p = if cfg!(windows) { p.replace('\\', "/") } else { p.to_string() };
    let p = p.trim_end_matches('/');
    let drive = |s: &str| {
        // `//c/x` is C:\x.
        let mut c = s.chars();
        match (c.next(), c.next()) {
            (Some(d), None | Some('/')) if cfg!(windows) && d.is_ascii_alphabetic() => format!("{d}:{}", &s[1..]),
            _ => format!("/{s}"),
        }
    };
    let globs = if let Some(abs) = p.strip_prefix("//") {
        vec![drive(abs)]
    } else if cfg!(windows) && p.get(1..3) == Some(":/") {
        vec![p.to_string()]
    } else if let Some(rest) = p.strip_prefix("~/") {
        under(&expand_home("~/"), rest)
    } else if let Some(rest) = p.strip_prefix('/') {
        under(b.source, rest)
    } else {
        let rest = p.strip_prefix("./").unwrap_or(p);
        let mut v = under(b.workspace, rest);
        if b.any_depth && !rest.starts_with("**/") {
            v.extend(under(b.workspace, &format!("**/{rest}")));
        }
        v
    };
    // What matches a directory applies to everything in it.
    globs.iter().flat_map(|g| [g.clone(), format!("{g}/**")]).map(|g| glob(&g)).collect()
}

fn command_regex(p: &str) -> Result<Regex, String> {
    let p = p.strip_suffix(":*").map_or(p.to_string(), |s| format!("{s} *"));
    let text = |s: &str| s.split('*').map(regex::escape).collect::<Vec<_>>().join(".*");
    let r = match p.strip_suffix(" *") {
        // `git log *` also means `git log`.
        Some(head) if !head.contains('*') => format!("^{}(?: .*)?$", text(head)),
        _ => format!("^{}$", text(&p)),
    };
    let r = RegexBuilder::new(&r).dot_matches_new_line(true).case_insensitive(cfg!(windows)).build();
    r.map_err(|e| e.to_string())
}

impl Rule {
    fn parse(text: &str, b: &Bases) -> Result<Rule, String> {
        let (tool, what) = split_rule(text)?;
        let (tools, kind) = match tool {
            "Bash" | "PowerShell" => ("{exec,shell,process_start,terminal}", Kind::Other),
            "exec" | "shell" | "process_start" | "terminal" => (tool, Kind::Other),
            "Read" => ("{read,grep,glob,diff,list_directory}", Kind::Read),
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "write" | "edit" => ("{write,edit}", Kind::Edit),
            "Grep" | "grep" => ("grep", Kind::Read),
            "Glob" | "glob" => ("glob", Kind::Read),
            "LS" | "list_directory" => ("list_directory", Kind::Read),
            "read" | "diff" => (tool, Kind::Read),
            "WebFetch" => ("{web_fetch,http_request}", Kind::Other),
            "WebSearch" | "web_search" => ("web_search", Kind::Other),
            "Agent" | "Task" => ("agent_spawn", Kind::Other),
            "Skill" => ("skill_load", Kind::Other),
            t => (t, Kind::Other),
        };
        // `mcp__server` stands for all of its tools.
        let whole = tools.strip_prefix("mcp__").is_some_and(|s| !s.contains("__"));
        let tools = if whole { format!("{tools}{{,__*}}") } else { tools.to_string() };
        let name = |p: &str| Glob::new(p).map(|g| g.compile_matcher()).map_err(|e| format!("{text:?}: {e}"));
        let what = match what {
            None => What::Anything,
            Some(p) if kind != Kind::Other => What::Path(path_globs(p, b).map_err(|e| format!("{text:?}: {e}"))?),
            Some(p) if name(&tools)?.is_match("exec") || name(&tools)?.is_match("shell") => {
                What::Command(command_regex(p).map_err(|e| format!("{text:?}: {e}"))?)
            }
            Some(p) => match p.strip_prefix("domain:") {
                Some(d) => What::Host(name(&d.to_lowercase())?),
                // Claude Code knows this rule only without a pattern. What
                // else stands here is not guessed: every search is meant.
                None if tools == "web_search" => What::Anything,
                None => What::Name(name(p)?),
            },
        };
        let small = if let What::Path(globs) = &what { folded(globs) } else { vec![] };
        Ok(Rule { text: text.into(), project: false, tools: name(&tools)?, kind, what, folded: small })
    }

    fn path(&self, p: &Path) -> bool {
        let What::Path(globs) = &self.what else { return matches!(self.what, What::Anything) };
        spellings(p).iter().any(|s| globs.iter().any(|g| g.is_match(s)) || self.is_folded(s))
    }

    /// Only for rules that restrict: more can match than the disk would say.
    fn is_folded(&self, path: &str) -> bool {
        !self.folded.is_empty() && {
            let path = path.to_lowercase();
            self.folded.iter().any(|g| g.is_match(&path))
        }
    }

    /// Whether the rule restricts this call.
    fn restricts(&self, tool: &str, a: &Assessment) -> bool {
        // Commands are looked at for the files they name, even though nothing
        // can be promised: a program may open what it likes.
        let command = !a.commands.is_empty() || a.script.is_some();
        if command && matches!(self.what, What::Path(_)) {
            return (self.kind == Kind::Read || a.risk > Risk::R1) && a.mentions.iter().any(|p| self.path(p));
        }
        if !self.tools.is_match(tool) {
            return false;
        }
        match &self.what {
            What::Anything => true,
            What::Command(r) => command_forms(a).iter().any(|c| r.is_match(c)),
            What::Path(_) => a.reads.iter().chain(&a.writes).any(|p| self.path(p)),
            What::Host(g) => a.target.as_ref().is_some_and(|h| g.is_match(h.trim_end_matches('.').to_lowercase())),
            What::Name(g) => a.target.as_ref().is_some_and(|n| g.is_match(n)),
        }
    }
}

/// The names under which one file can be reached.
fn spellings(p: &Path) -> Vec<String> {
    let mut v = vec![slashed(&std::path::absolute(p).unwrap_or_else(|_| p.into()))];
    for (n, p) in with_streams(p).iter().enumerate() {
        v.push(slashed(p));
        // The first is the file without links.
        v.extend(familiar_path(p).filter(|_| n == 0).map(|p| slashed(&p)));
    }
    v
}

/// The command inside others, also those that change more than how it runs.
/// It may find one that would not run.
pub(crate) fn unwrap(c: &[String]) -> Option<&[String]> {
    let (first, rest) = c.split_first()?;
    if is_assignment(first) {
        return Some(rest);
    }
    let at = rest.iter().position(|a| !a.starts_with('-') && !is_assignment(a));
    match base_name(first).as_str() {
        "nohup" | "time" | "nice" | "stdbuf" | "command" | "sudo" | "doas" | "env" | "setsid" | "ionice" | "exec"
        | "eval" | "xargs" | "runas" => at.map(|i| &rest[i..]),
        "timeout" => at.and_then(|i| rest.get(i + 1..)),
        _ => None,
    }
    .filter(|c| !c.is_empty())
}

/// The forms of a command that a rule may allow.
fn certain_forms(c: &[String]) -> Vec<String> {
    let mut forms = vec![c.join(" ")];
    let (mut c, mut more) = (c, "");
    for _ in 0..=MAX_DEPTH {
        let Some(inner) = unwrapped(c) else { break };
        // Only a rule that allows any words allows those that it adds.
        more = if c[0] == "xargs" { " …" } else { more };
        forms.push(format!("{}{more}", inner.join(" ")));
        c = inner;
    }
    forms
}

/// Every form of the commands of a call that a restricting rule may mean.
fn command_forms(a: &Assessment) -> Vec<String> {
    let mut out: Vec<String> = a.script.iter().map(|s| s.trim().to_string()).collect();
    // The commands, and how many others they stand in. What is deeper is asked
    // about anyway.
    let mut all: Vec<(usize, Vec<String>)> = a.commands.iter().map(|(_, c)| (0, c.clone())).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((depth, c)) = all.pop() {
        if out.len() > 2000 || c.is_empty() || depth > MAX_DEPTH || !seen.insert(c.clone()) {
            continue;
        }
        let mut todo: Vec<Vec<String>> = vec![];
        let name = base_name(&c[0]);
        out.push(c.join(" "));
        out.push(std::iter::once(&name).chain(&c[1..]).cloned().collect::<Vec<_>>().join(" "));
        todo.extend(unwrap(&c).map(<[String]>::to_vec));
        // `git -C dir push` is `git push`.
        todo.extend(git_plain(&c));
        // The option may have a value, and the command begins after it.
        todo.extend(unwrapped(&c).map(<[String]>::to_vec));
        if matches!(name.as_str(), "sh" | "bash" | "zsh" | "dash" | "cmd" | "pwsh" | "powershell") {
            let script =
                c.iter().skip(1).skip_while(|a| !(a.starts_with(['-', '/']) && a.to_lowercase().ends_with('c')));
            let script = script.skip(1).cloned().collect::<Vec<_>>().join(" ");
            // Each step is shorter than the one before, so this ends.
            todo.extend(rough_split(&script));
        }
        all.extend(todo.into_iter().map(|c| (depth + 1, c)));
    }
    out
}

/// The rules for one workspace.
#[derive(Default)]
pub struct Rules {
    allow: Vec<Rule>,
    ask: Vec<Rule>,
    deny: Vec<Rule>,
    /// What the project adds to the sandbox.
    pub sandbox: Tighter,
}

impl Rules {
    pub fn new(shared: &Shared, workspace: &Path) -> Result<Rules, String> {
        let b = |any_depth| Bases { workspace, source: &shared.base, any_depth };
        let all = |l: &[String], any| l.iter().map(|r| Rule::parse(r, &b(any))).collect::<Result<_, _>>();
        Ok(Rules {
            allow: all(&shared.allow, false)?,
            ask: all(&shared.ask, true)?,
            deny: all(&shared.deny, true)?,
            ..Default::default()
        })
    }

    /// Add what a project forbids or wants to be asked about.
    pub fn restrict(&mut self, src: &str, workspace: &Path) -> Result<(), String> {
        let (deny, ask) = project_rules(src)?;
        let (more, vain) = healix_core::sandbox::of_project(src, workspace)?;
        if !vain.is_empty() {
            tracing::warn!(workspace = %workspace.display(), keys = vain.join(", "), "sandbox of a project: without effect");
        }
        self.sandbox.add(&more);
        self.add(&deny, &ask, workspace)
    }

    /// What was added by [`Rules::restrict`], as text. Without what cannot be
    /// used, or correcting it would not help.
    pub fn restrictions(&self) -> (Vec<String>, Vec<String>, Tighter) {
        let texts = |l: &[Rule]| l.iter().filter(|r| r.project).map(|r| r.text.clone()).collect();
        (texts(&self.deny), texts(&self.ask), Tighter { unusable: vec![], ..self.sandbox.clone() })
    }

    pub fn add(&mut self, deny: &[String], ask: &[String], workspace: &Path) -> Result<(), String> {
        let b = Bases { workspace, source: workspace, any_depth: true };
        for (new, to) in [(deny, &mut self.deny), (ask, &mut self.ask)] {
            for r in new {
                // The same text can mean another place in the user's file.
                if !to.iter().any(|x| x.project && x.text == *r) {
                    to.push(Rule { project: true, ..Rule::parse(r, &b)? });
                }
            }
        }
        Ok(())
    }

    /// The rule that forbids this call.
    pub fn denies(&self, tool: &str, a: &Assessment) -> Option<&str> {
        self.deny.iter().find(|r| r.restricts(tool, a)).map(|r| r.text.as_str())
    }
    pub fn asks(&self, tool: &str, a: &Assessment) -> Option<&str> {
        self.ask.iter().find(|r| r.restricts(tool, a)).map(|r| r.text.as_str())
    }
    pub fn read_denied(&self, p: &Path) -> bool {
        self.deny.iter().any(|r| r.kind == Kind::Read && matches!(r.what, What::Path(_)) && r.path(p))
    }

    /// Whether a file on another computer is closed, without looking for it.
    pub fn closes(&self, p: &Path) -> bool {
        let name = slashed(p);
        let plain = without_streams(&name).filter(|_| cfg!(windows));
        let names: Vec<String> = std::iter::once(name).chain(plain).collect();
        let named = |r: &Rule| match &r.what {
            What::Path(globs) => names.iter().any(|n| globs.iter().any(|g| g.is_match(n)) || r.is_folded(n)),
            _ => false,
        };
        self.deny.iter().any(|r| matches!(r.kind, Kind::Read | Kind::Edit) && named(r))
    }

    /// Whether every part of this call is allowed.
    pub fn allows(&self, tool: &str, a: &Assessment) -> bool {
        self.allows_from(tool, a, Risk::R1)
    }

    /// Whether rules allow what is left of a line, where a level allows R2
    /// anyway. After a part that needs a rule each one does: it could have put
    /// something else under the names that were looked at.
    pub fn allows_rest(&self, tool: &str, a: &Assessment) -> bool {
        !a.commands.is_empty() && self.allows_from(tool, a, Risk::R2)
    }

    fn allows_from(&self, tool: &str, a: &Assessment, free: Risk) -> bool {
        let rules = || self.allow.iter().filter(|r| r.tools.is_match(tool));
        if !a.commands.is_empty() || a.script.is_some() {
            // The whole can be worse than its parts, such as where one gives
            // another the names of files. No rule was made for that.
            let worst = a.commands.iter().map(|c| c.0).max().unwrap_or(Risk::R0);
            let mut first = true;
            return a.analyzed
                && !a.commands.is_empty()
                && a.risk <= worst.max(Risk::R1)
                && a.commands.iter().all(|(risk, c)| {
                    let forms = certain_forms(c);
                    if *risk <= Risk::R1 || first && *risk <= free {
                        return true;
                    }
                    first = false;
                    rules().any(|r| match &r.what {
                        What::Anything => true,
                        What::Command(r) => forms.iter().any(|f| r.is_match(f)),
                        _ => false,
                    })
                });
        }
        rules().any(|r| match &r.what {
            What::Anything => true,
            What::Path(globs) => {
                let mut all = a.reads.iter().chain(&a.writes).peekable();
                all.peek().is_some()
                    && all.all(|p| {
                        // Only where it really leads counts.
                        let real = normalize(p);
                        let names = [Some(slashed(&real)), familiar_path(&real).map(|p| slashed(&p))];
                        names.iter().flatten().any(|n| globs.iter().any(|g| g.is_match(n)))
                    })
            }
            What::Name(_) => r.restricts(tool, a),
            // Fetching is allowed anyway; sending data is more than that.
            What::Host(_) => tool == "web_fetch" && r.restricts(tool, a),
            What::Command(_) => false,
        })
    }
}

/// One rule by itself, for the condition of a hook.
pub fn matches_rule(rule: &str, tool: &str, a: &Assessment, workspace: &Path) -> Result<bool, String> {
    Ok(Rule::parse(rule, &Bases { workspace, source: workspace, any_depth: true })?.restricts(tool, a))
}

/// The settings files that apply to a workspace. A linked worktree also has
/// those of the repository it belongs to.
pub fn project_files(workspace: &Path) -> Vec<PathBuf> {
    roots(workspace).iter().flat_map(|r| PROJECT_FILES.map(|f| r.join(f))).collect()
}

/// The workspace, and the main repository if it is a linked worktree.
pub fn roots(workspace: &Path) -> Vec<PathBuf> {
    let mut roots = vec![workspace.to_path_buf()];
    let main = read_small(&workspace.join(".git")).ok().and_then(|s| {
        let dir = workspace.join(s.strip_prefix("gitdir:")?.trim());
        // <main>/.git/worktrees/<name>
        dir.ancestors().nth(3).map(Path::to_path_buf)
    });
    roots.extend(main);
    roots
}

/// A settings file of a project. Anybody may have put anything there, such as
/// a link to a device that never ends.
pub fn read_small(f: &Path) -> std::io::Result<String> {
    const MAX: u64 = 1 << 20;
    let check = |m: std::fs::Metadata| match m.len() {
        _ if !m.is_file() => Err(std::io::Error::other("this is no regular file")),
        n if n > MAX => Err(std::io::Error::other("the file is larger than 1 MiB")),
        _ => Ok(()),
    };
    check(f.metadata()?)?;
    let file = std::fs::File::open(f)?;
    check(file.metadata()?)?;
    let mut out = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(file, MAX + 1), &mut out)?;
    Ok(out)
}

/// Whether this is a settings file of some project.
pub fn is_project_file(p: &Path) -> bool {
    let p = slashed(p).to_lowercase();
    PROJECT_FILES.iter().any(|f| p.ends_with(&format!("/{f}")))
}

/// Whether a file belongs to a repository of `git` itself. Its settings and
/// hooks name programs that run with the next harmless command.
pub fn is_git_file(p: &Path) -> bool {
    // Windows takes away what is at the end.
    p.components().any(|c| c.as_os_str().to_string_lossy().trim_end_matches(['.', ' ']).eq_ignore_ascii_case(".git"))
}

/// The directories to which a `.git` file of a workspace leads.
pub fn git_dirs(workspace: &Path) -> Vec<PathBuf> {
    let line = |f: PathBuf| read_small(&f).ok().map(|s| s.trim().to_string());
    let Some(dir) = line(workspace.join(".git")).and_then(|s| Some(workspace.join(s.strip_prefix("gitdir:")?.trim())))
    else {
        return vec![];
    };
    let common = line(dir.join("commondir")).map(|d| dir.join(d));
    common.into_iter().chain([dir]).map(|d| normalize(&d)).collect()
}

/// The files that the settings of the repository in a workspace name: more
/// settings, and programs that a command which only reads would run.
pub fn git_named(workspace: &Path) -> Vec<PathBuf> {
    const KEYS: &[&str] = &[
        "path",
        "hookspath",
        "fsmonitor",
        "external",
        "textconv",
        "command",
        "cmd",
        "clean",
        "smudge",
        "process",
        "driver",
        "program",
        "editor",
        "pager",
        "sshcommand",
        "helper",
    ];
    // More files with settings than anybody has.
    const FILES: usize = 16;
    let dirs = git_dirs(workspace).into_iter().chain([workspace.join(".git")]);
    let mut files: Vec<PathBuf> = dirs.flat_map(|d| [d.join("config"), d.join("config.worktree")]).collect();
    let mut out = vec![];
    let mut at = 0;
    while at < files.len().min(FILES) {
        let file = files[at].clone();
        at += 1;
        for line in read_small(&file).unwrap_or_default().lines() {
            let Some((key, value)) = line.rsplit(']').next().and_then(|l| l.split_once('=')) else { continue };
            let key = key.trim().to_lowercase();
            if !KEYS.contains(&key.as_str()) {
                continue;
            }
            let value = value.trim().trim_matches('"').trim_start_matches('!');
            for v in std::iter::once(value).chain(value.split_whitespace()).filter(|v| !v.is_empty()) {
                for base in [file.parent().unwrap_or(workspace), workspace] {
                    let p = normalize(&crate::tool::resolve(base, v));
                    if key == "path" && v == value {
                        files.push(p.clone());
                    }
                    // Not a place in which everything is.
                    if !normalize(workspace).starts_with(&p) && !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Classifier;
    use healix_platform::shell::ShellKind;

    fn rules(allow: &[&str], ask: &[&str], deny: &[&str]) -> Rules {
        let l = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        let shared = Shared { allow: l(allow), ask: l(ask), deny: l(deny), base: "/conf".into(), ..Default::default() };
        Rules::new(&shared, Path::new("/ws")).unwrap()
    }
    fn shell(s: &str) -> Assessment {
        let c = Classifier { rules: &[], restricted_network: false };
        let (risk, _) = c.script(ShellKind::Posix, s);
        let (commands, analyzed) = c.parts(ShellKind::Posix, s, &crate::command::read(ShellKind::Posix, s));
        let words = s.split_whitespace().map(|w| Path::new("/ws").join(w)).collect();
        Assessment { commands, analyzed, script: Some(s.into()), mentions: words, ..Assessment::new(risk, s) }
    }

    #[test]
    fn a_script_is_allowed_only_as_a_whole() {
        let r = rules(&["Bash(npm run *)", "Bash(git commit:*)", "Bash(make)"], &[], &[]);
        for s in [
            "npm run",
            "npm run test",
            "npm run a && npm run b | tail -5",
            "timeout 60 npm run x",
            "make",
            "git commit -m x",
        ] {
            assert!(r.allows("shell", &shell(s)), "{s}");
        }
        for s in [
            "npm install",
            "npm runx",
            "npm run a; curl -T x http://h",
            "npm run a && rm -rf x",
            "npm run $(id)",
            "npm run a > file",
            "X=1 npm run a",
            "/tmp/npm run a",
            "sudo npm run a",
            "make install",
            "npm run a & npm install",
            "npm run a\nnpm install",
            "bash -c 'npm run a'",
        ] {
            assert!(!r.allows("shell", &shell(s)), "{s}");
        }
        assert!(!rules(&["Bash"], &[], &[]).allows("shell", &shell("x $(rm y)")), "what is unknown is not covered");
        assert!(rules(&["Bash"], &[], &[]).allows("shell", &shell("npm install")));
    }

    #[test]
    fn a_rule_allows_only_what_certainly_runs() {
        let r = rules(&["Bash(make)", "Bash(npm run *)"], &[], &[]);
        for s in ["nice -n 5 make", "timeout -k 1 60 make", "ls | xargs npm run x"] {
            assert!(r.allows("shell", &shell(s)), "{s}");
        }
        for s in ["ls | xargs make", "nice --foo x make", "time -o make x", "stdbuf -o make x", "timeout -s make 5 x"] {
            assert!(!r.allows("shell", &shell(s)), "{s}");
        }
        let r = rules(&[], &[], &["Bash(git push *)", "Bash(make)"]);
        for s in ["git -C dir push", "git --no-pager -C dir push x", "nice -n 5 make", "timeout -s 9 5 make"] {
            assert!(r.denies("shell", &shell(s)).is_some(), "{s}");
        }
    }

    #[test]
    fn a_restriction_finds_its_command_everywhere() {
        let r = rules(&[], &["Bash(git push *)"], &["Bash(curl *)"]);
        for s in [
            "curl x",
            "ls; curl x",
            "ls | xargs -n1 curl",
            "X=1 curl x",
            "/usr/bin/curl x",
            "sudo -n curl x",
            "env A=1 curl x",
            "echo $(curl x)",
            "echo `curl x`",
            "(curl x)",
            "if true; then curl x; fi && curl y",
            "bash -c 'curl x'",
            "bash -lc \"ls; curl x\"",
            "timeout 5 nohup curl x",
        ] {
            assert_eq!(r.denies("shell", &shell(s)), Some("Bash(curl *)"), "{s}");
        }
        assert!(r.denies("shell", &shell("curlx")).is_none() && r.asks("shell", &shell("ls && git push")).is_some());
    }

    #[test]
    fn path_rules_start_where_claude_code_starts_them() {
        let at = |p: &str| Assessment::new(Risk::R0, "r").reads(p.into());
        let hit = |rule: &str, p: &str| rules(&[], &[], &[rule]).denies("read", &at(p)).is_some();
        if cfg!(windows) {
            assert!(hit("Read(//c/x/**)", r"C:\x\y") && hit(r"Read(C:\x)", r"c:\x\y"));
            return;
        }
        for (rule, p, want) in [
            ("Read(./.env)", "/ws/.env", true),
            ("Read(.env)", "/ws/a/b/.env", true),
            ("Read(.env)", "/ws/a/.env.example", false),
            ("Read(.env.*)", "/ws/.env.local", true),
            ("Read(secrets/**)", "/ws/secrets/a/b", true),
            ("Read(secrets)", "/ws/secrets/a", true),
            ("Read(//etc/app/**)", "/etc/app/x", true),
            ("Read(//etc/app/**)", "/ws/etc/app/x", false),
            ("Read(/own)", "/conf/own", true),
            ("Read(/own)", "/ws/own", false),
            ("Read(src/*.rs)", "/ws/src/a.rs", true),
            ("Read(src/*.rs)", "/ws/src/b/a.rs", false),
            ("Read(**/*.key)", "/ws/x/y.key", true),
            ("Read", "/anything", true),
            ("Edit(./.env)", "/ws/.env", false),
        ] {
            assert_eq!(hit(rule, p), want, "{rule} {p}");
        }
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(home.is_empty() || hit("Read(~/.netrc)", &format!("{home}/.netrc")));

        let r = rules(&["Edit(docs/**)"], &[], &["Read(.env)", "Edit(gen/**)"]);
        let w = |p: &str| Assessment::new(Risk::R2, "w").writes(p.into());
        assert!(r.allows("write", &w("/ws/docs/a.md")) && r.allows("edit", &w("/ws/docs/a.md")));
        assert!(!r.allows("write", &w("/ws/x/docs/a.md")) && !r.allows("write", &w("/ws/docs/../a.md")));
        assert!(r.denies("write", &w("/ws/gen/a")).is_some());
        // Commands are looked at too.
        assert!(r.denies("shell", &shell("cat .env")).is_some() && r.denies("shell", &shell("cat gen/a")).is_none());
        assert!(r.denies("shell", &shell("tee gen/a")).is_some());
        assert!(r.read_denied(Path::new("/ws/sub/.env")) && !r.read_denied(Path::new("/ws/gen/a")));
    }

    #[test]
    fn other_tools_by_name_and_target() {
        let r = rules(
            &["mcp__tickets", "mcp__db__read_*", "Agent(review)"],
            &[],
            &["WebFetch(domain:*.example.com)", "mcp__db__read_secrets"],
        );
        let a = |t: &str| Assessment::new(Risk::R3, "x").target(t);
        assert!(r.allows("mcp__tickets__close", &a("")) && r.allows("mcp__db__read_a", &a("")));
        assert!(!r.allows("mcp__ticketsx__close", &a("")) && !r.allows("mcp__db__write", &a("")));
        assert!(r.denies("mcp__db__read_secrets", &a("")).is_some());
        assert!(
            r.denies("web_fetch", &a("A.Example.com.")).is_some() && r.denies("web_fetch", &a("example.org")).is_none()
        );
        assert!(r.denies("http_request", &a("a.example.com")).is_some());
        assert!(r.allows("agent_spawn", &a("review")) && !r.allows("agent_spawn", &a("other")));
        assert!(matches_rule("Bash(rm *)", "shell", &shell("rm x"), Path::new("/ws")).unwrap());
    }

    #[test]
    fn a_search_is_restricted_by_its_name_and_its_service() {
        let a = Assessment::new(Risk::R1, "x").target("api.example.com");
        for rule in ["WebSearch", "WebSearch(domain:*.example.com)", "WebSearch(secret *)", "web_search"] {
            let r = rules(&[], &[rule], &[rule]);
            assert!(r.denies("web_search", &a).is_some() && r.asks("web_search", &a).is_some(), "{rule}");
            assert!(r.denies("web_fetch", &a).is_none(), "{rule}");
        }
        for rule in ["WebSearch(domain:example.org)", "WebFetch", "conversation_search"] {
            assert!(rules(&[], &[], &[rule]).denies("web_search", &a).is_none(), "{rule}");
        }
        assert!(rules(&["WebSearch"], &[], &[]).allows("web_search", &a));
        assert_eq!(claude_name("web_search"), "WebSearch");
    }

    #[test]
    fn mistakes_are_errors() {
        for r in ["Bash(x", "(x)", "Read([)"] {
            let shared = Shared { deny: vec![r.into()], ..Default::default() };
            assert!(Rules::new(&shared, Path::new("/ws")).is_err(), "{r}");
        }
        assert!(Rules::default().restrict("{", Path::new("/ws")).is_err());
    }
}
