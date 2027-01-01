//! Approval in advance: what a person has decided about calls that have not
//! come yet. The policy decides first. A grant only stands in for an answer.
use crate::aside::{LIMIT, aside};
use crate::policy::{Assessment, Decision, Risk, normalize};
use crate::runtime::{Answer, Runtime, fingerprint};
use crate::session::Session;
use crate::tool::{Tool, ToolCtx, opt};
use crate::tools::FILE_EDITS;
use crate::typed::{self, Command, plain};
use crate::ui::AgentEvent;
use anyhow::{Result, bail};
use healix_core::i18n::Said;
use healix_core::redact::{redact, redact_json};
use healix_core::text::{floor_boundary, unseen, visible};
use healix_core::{fmt_time, new_id, now, parse_time, sha256_hex};
use healix_platform::shell::ShellKind;
use healix_providers::ToolCall;
use healix_storage::Db;
use healix_storage::rusqlite::{self, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// How long a request stays open that nobody answered.
const OPEN_DAYS: i64 = 7;
/// How long a grant for the next work waits for it.
const NEXT_HOURS: i64 = 24;
/// Operations on one list.
pub const MAX_ITEMS: usize = 50;

/// A grant that still holds. `?1` is the time.
const HOLDS: &str = "withdrawn_at IS NULL AND (expires_at IS NULL OR expires_at>?1) AND NOT EXISTS
    (SELECT 1 FROM agent_tasks t WHERE t.id=g.task_id AND t.state IN ('completed','failed','cancelled'))";

/// So much of what stands beside a summary goes on a list. More is not read
/// there, and all of a list has to fit into one message.
const MAX_DETAILS: usize = 16 << 10;

/// The arguments that the summary of a tool says already. Whatever is not here
/// is shown beside it, so a new tool or argument cannot be forgotten.
const SAID: &[(&str, &[&str])] = &[
    ("exec", &["program", "args"]),
    ("process_start", &["program", "args"]),
    ("terminal", &["program", "args"]),
    ("shell", &["command"]),
    ("write", &["path"]),
    ("edit", &["path"]),
    ("http_request", &["method", "url"]),
];

/// An argument that the summary does not say, as a person may see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Detail {
    pub name: String,
    pub text: String,
    /// How many characters are missing at the end.
    #[serde(default)]
    pub left_out: usize,
}

/// Whether nothing of this argument is hidden by the summary.
fn said(tool: &str, key: &str, v: &Value) -> bool {
    let v = v.as_str().unwrap_or("");
    SAID.iter().any(|(t, keys)| *t == tool && keys.contains(&key))
        && match key {
            // A blank in it looks like the end of it.
            "program" => crate::tools::quote(v) == v,
            // The summary is one line, in which a remark would have no end.
            "command" => !v.contains(['\n', '\r']),
            _ => true,
        }
}

/// What the agent says about a call, on one line. It is never our reason.
pub fn in_words(s: &str) -> String {
    let s = visible(&healix_core::text::strip_ansi(&redact(s)).replace(char::is_control, " "));
    healix_core::text::fit(s.trim(), 300)
}

/// The arguments beside the summary, without secrets and with what nobody
/// would see made visible. `cwd` is the directory of a command.
fn details(tool: &str, args: &Value, summary: &str, cwd: Option<&Path>, ws: &Path) -> Vec<Detail> {
    let clean = |s: &str| visible(&redact(s));
    let unclear = unseen(summary).is_some();
    let mut all = vec![];
    // Another tool can have the same summary for the same program.
    if cwd.is_some() && !matches!(tool, "exec" | "shell") {
        all.push(("tool".to_string(), tool.to_string()));
    }
    let mut add = |name: String, v: &Value| {
        let text = match v {
            Value::String(s) if s.is_empty() => "\"\"".into(),
            // The name can say that the value is a secret.
            Value::String(s) => {
                let both = redact(&format!("{name}={s}"));
                both.strip_prefix(&format!("{name}=")).map_or_else(|| redact(s), String::from)
            }
            v => redact(&v.to_string()),
        };
        all.push((clean(&name), visible(&text)));
    };
    let shown = redact_json(args);
    for (k, v) in shown.as_object().into_iter().flatten() {
        match v {
            Value::Null => {}
            _ if k == "cwd" && cwd.is_some() => {
                let dir = cwd.unwrap_or(ws);
                if dir != normalize(ws) {
                    add(k.clone(), &json!(dir.to_string_lossy()));
                }
            }
            // With the arguments as they are: a secret is no reason to say it twice.
            _ if !unclear && said(tool, k, &args[k]) => {}
            Value::Object(o) => o.iter().for_each(|(name, v)| add(format!("{k}.{name}"), v)),
            Value::Array(a) if a.is_empty() => {}
            v => add(k.clone(), v),
        }
    }
    let mut room = MAX_DETAILS;
    let cut = |(name, text): (String, String)| {
        let mut part = |s: &str| {
            let at = floor_boundary(s, room);
            room -= at;
            (s[..at].to_string(), s[at..].chars().count())
        };
        let ((name, a), (text, b)) = (part(&name), part(&text));
        Detail { name, text, left_out: a + b }
    };
    all.into_iter().map(cut).collect()
}

/// What a grant is compared with. Commands are only here as hashes, because
/// they can contain secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Op {
    /// `exec` and `shell` are the same for a plain command.
    pub tool: String,
    /// Of the call with all arguments.
    fingerprint: String,
    /// Of the command, the shell and the directory, without a time limit.
    line: Option<String>,
    /// How many words similar commands share, and which. Only for those that
    /// are one of them themselves.
    prefix: Option<(usize, String)>,
    scope: Option<String>,
    /// The analysis knows all that it does.
    certain: bool,
    /// Of the files that it names, if it may run what is in them.
    files: Option<String>,
    /// Of high impact, and it may read more by itself than what it names.
    pub loads: bool,
    pub risk: Risk,
    pub summary: String,
    pub reason: String,
    /// What the summary does not say. Nothing if an older version stored it,
    /// so that nobody knows what else there is.
    #[serde(default)]
    details: Option<Vec<Detail>>,
}

/// Programs whose files are only data for them.
const DATA: &[&str] = &["touch", "mkdir", "cp", "mv", "ln", "chmod", "chown", "chgrp"];
/// Of high impact, but they do no more than what they are told.
const PLAIN: &[&str] = &[
    "rm",
    "rmdir",
    "shred",
    "dd",
    "del",
    "erase",
    "rd",
    "shutdown",
    "reboot",
    "halt",
    "poweroff",
    "userdel",
    "useradd",
    "usermod",
    "groupdel",
    "umount",
    "swapoff",
    "systemctl",
];
/// More of a file is not read for each call.
const MAX_FILE: u64 = 16 << 20;

/// Programs for which there are similar ones, by their first word or two, and
/// the options with which they would do something else. Whatever starts other
/// programs has none, and nobody can list all that do.
type Similar = (&'static str, &'static [&'static str], &'static [&'static str]);
const SIMILAR: &[Similar] = &[
    ("touch", &[], &[]),
    ("mkdir", &[], &[]),
    ("git", &["add", "commit", "switch"], &[]),
    (
        "cargo",
        &["build", "check", "clippy", "doc", "fmt", "test"],
        &["--config", "--manifest-path", "--target-dir", "--artifact-dir", "--out-dir", "-C", "-Z"],
    ),
];

/// How many words similar commands begin with, if this is one of them.
fn prefix(argv: &[String]) -> Option<usize> {
    let (_, subs, not) = SIMILAR.iter().find(|s| argv.first().is_some_and(|a| a == s.0))?;
    // Short options can stand together, as in `-vZ`.
    let other = |w: &str, n: &str| match n.strip_prefix('-').filter(|n| n.len() == 1) {
        Some(short) => w.starts_with('-') && !w.starts_with("--") && w.contains(short),
        None => w.starts_with(n),
    };
    if argv.iter().any(|w| not.iter().any(|n| other(w, n))) {
        return None;
    }
    match subs.is_empty() {
        true => Some(1),
        false => argv.get(1).filter(|w| subs.contains(&w.as_str())).map(|_| 2),
    }
}

/// Whether a shell makes other words of this than those that are read.
fn expands(script: &str, posix: bool) -> bool {
    let mut quote = None;
    script.chars().any(|c| match quote {
        // A backslash can hide where the quotes end.
        _ if c == '\\' && posix => true,
        Some(q) => {
            if c == q {
                quote = None;
            }
            false
        }
        None if posix && matches!(c, '\'' | '"') => {
            quote = Some(c);
            false
        }
        None => matches!(c, '*' | '?' | '[' | '{' | '~') || !posix && matches!(c, '%' | '^'),
    })
}

/// The files that a command may name, also within a script that it is given.
fn named_files(ctx: &ToolCtx, a: &Assessment, cwd: &Path, all: bool) -> BTreeSet<PathBuf> {
    let ws = &ctx.session.workspace;
    let (mut bases, mut here) = (vec![cwd.to_path_buf(), ws.clone()], cwd.to_path_buf());
    let mut words: Vec<&str> = vec![];
    for (_, c) in a.as_written() {
        let Some((first, rest)) = c.split_first() else { continue };
        words.push(first);
        if all || !DATA.contains(&first.as_str()) {
            words.extend(rest.iter().map(String::as_str));
        }
        // As in `bash -c 'cd sub && ./x.sh now'`
        let apart = |c: char| c.is_whitespace() || "\"';&|()<>`".contains(c);
        let parts: Vec<&str> =
            rest.iter().filter(|w| w.contains(char::is_whitespace)).flat_map(|w| w.split(apart)).collect();
        let parts: Vec<&str> = parts.into_iter().filter(|w| !w.is_empty()).collect();
        let own: Vec<&str> = c.iter().map(String::as_str).collect();
        for w in own.windows(2).chain(parts.windows(2)).filter(|w| ["cd", "pushd"].contains(&w[0])) {
            here = crate::tool::resolve(&here, w[1]);
            bases.push(here.clone());
        }
        words.extend(parts);
    }
    let mut paths: BTreeSet<_> = if all { a.mentions.iter().cloned().collect() } else { Default::default() };
    for w in words {
        let value = w.split_once('=').map(|w| w.1);
        // Such as -fx.sql and -d @x.json
        let short = w.strip_prefix('-').and_then(|w| w.char_indices().nth(1).map(|(i, _)| &w[i..]));
        for w in [Some(w), value, short].into_iter().flatten() {
            let w = w.trim_start_matches('@');
            paths.extend(bases.iter().filter(|_| !w.is_empty()).map(|b| crate::tool::resolve(b, w)));
        }
    }
    paths
}

/// What is in these files, or nothing if that cannot be known. It can take as
/// long as a disk does not answer.
fn contents(paths: BTreeSet<PathBuf>) -> Option<String> {
    let special = |p: &Path| ["/proc", "/sys", "/dev"].iter().any(|d| p.starts_with(d));
    let mut out = vec![];
    for p in paths {
        let real = normalize(&p);
        // Reading from these can wait for ever, take something away, or never end.
        if special(&p) || special(&real) {
            if p == Path::new("/dev/null") {
                continue;
            }
            return None;
        }
        let m = match std::fs::metadata(&real) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return None,
            Err(_) => continue,
        };
        if m.is_dir() {
            continue;
        }
        if !m.is_file() || m.len() > MAX_FILE {
            return None;
        }
        // The size that is told need not be what comes.
        let mut body = vec![];
        std::fs::File::open(&real).ok()?.take(MAX_FILE + 1).read_to_end(&mut body).ok()?;
        if body.len() as u64 > MAX_FILE {
            return None;
        }
        out.push((p.to_string_lossy().into_owned(), sha256_hex(body)));
    }
    Some(sha256_hex(json!(out).to_string()))
}

impl Op {
    pub async fn of(ctx: &ToolCtx, tool: &Tool, args: &Value, a: &Assessment, risk: Risk, reason: &str) -> Self {
        let ws = &ctx.session.workspace;
        let runs = matches!(tool.name.as_str(), "exec" | "shell" | "process_start" | "terminal");
        let empty = |k: &str| match &args[k] {
            Value::Null => true,
            Value::Object(o) => o.is_empty(),
            v => v == "",
        };
        // Any of these can make something else of a harmless command.
        let bare = runs && ["env", "stdin", "input"].into_iter().all(empty);
        // Nothing looks at another computer before somebody has agreed.
        let far = |p: &Path| p.to_str().is_some_and(healix_platform::paths::is_remote) && !p.starts_with(ws);
        let cwd = opt(args, "cwd").map_or_else(|| ws.clone(), |d| ctx.path(d));
        let cwd = if far(&cwd) { cwd } else { normalize(&cwd) };
        let script = a.script.as_deref().map(str::trim);
        let hidden = script.is_some_and(|s| s.contains(['$', '<', '`']));
        let posix = script.is_some() && crate::tools::shell_kind(args, ctx) == Some(ShellKind::Posix);
        let named = risk < Risk::R4 || !script.is_some_and(|s| expands(s, posix));
        let certain = bare && a.analyzed && !a.commands.is_empty() && !hidden && named;
        let files = match runs && risk >= Risk::R3 {
            true => {
                let paths = named_files(ctx, a, &cwd, risk >= Risk::R4 || hidden);
                match paths.iter().any(|p| far(p)) {
                    true => None,
                    false => aside(LIMIT, "compare", ws, move || contents(paths)).await.flatten(),
                }
            }
            false => Some(String::new()),
        };
        let plain_one = |c: &[String]| c.first().is_some_and(|p| [DATA, PLAIN].iter().any(|l| l.contains(&p.as_str())));
        let line = bare.then(|| {
            let words = match script {
                None => a.commands.first().map(|c| c.1.clone()),
                Some(s) => posix.then(|| plain(s)).flatten(),
            };
            let what = match words {
                Some(w) => json!(["argv", w]),
                None => json!([script, args["shell"]]),
            };
            sha256_hex(json!([what, cwd]).to_string())
        });
        // Others beside it only read, such as `| tail`, and give it nothing.
        let mut similar = None;
        // The paths of `touch` and `mkdir`.
        let inside = |c: &[String]| {
            DATA.iter().all(|d| c.first().is_none_or(|f| f != d))
                || c[1..]
                    .iter()
                    .filter(|w| !w.starts_with('-'))
                    .all(|w| normalize(&crate::tool::resolve(&cwd, w)).starts_with(normalize(ws)))
        };
        if certain
            && risk <= Risk::R3
            && !script.is_some_and(|s| expands(s, posix))
            && cwd.starts_with(normalize(ws))
            && let Some(((_, first), others)) = a.as_written().collect::<Vec<_>>().split_first()
            && others.iter().all(|(r, c)| {
                *r <= Risk::R1 && !matches!(c.first().map(String::as_str), Some("cd" | "pushd" | "popd" | "chdir"))
            })
        {
            similar = Some(*first).filter(|c| inside(c));
        }
        // The same words do something else in another directory, so it is a part.
        let below = cwd.strip_prefix(normalize(ws)).unwrap_or(&cwd).to_string_lossy();
        let place = if below.is_empty() { String::new() } else { format!(" (cwd: {})", visible(&below)) };
        let prefix = similar
            .and_then(|c| prefix(c).map(|n| (n, format!("{} …{place}", c[..n].join(" ")))))
            .filter(|p| redact(&p.1) == p.1);
        let whole = a.scope.as_deref() == Some(FILE_EDITS) && risk > Risk::R2;
        let summary = redact(&a.summary);
        Self {
            details: Some(details(&tool.name, args, &summary, runs.then_some(cwd.as_path()), ws)),
            tool: if runs && matches!(tool.name.as_str(), "exec" | "shell") { "run".into() } else { tool.name.clone() },
            fingerprint: fingerprint(&tool.name, args, ws),
            line,
            prefix,
            // The answer "always" does not cover high impact either.
            scope: a.scope.clone().filter(|_| !runs && !whole && risk <= Risk::R3),
            certain,
            files,
            loads: runs && risk >= Risk::R4 && a.commands.iter().any(|(r, c)| *r > Risk::R1 && !plain_one(c)),
            risk,
            summary,
            reason: redact(reason),
        }
    }

    /// What was in the files that it names.
    pub fn files(&self) -> Option<&str> {
        self.files.as_deref()
    }
    /// Whether a person can see all of it on a list. Nobody approves the rest
    /// without knowing it.
    pub fn whole(&self) -> bool {
        self.details.as_ref().is_some_and(|d| d.iter().all(|d| d.left_out == 0))
    }
    /// Whether exactly this can be approved for more than one call.
    pub fn grantable(&self) -> bool {
        self.whole() && self.files.is_some() && (self.risk <= Risk::R3 || self.risk == Risk::R4 && self.certain)
    }
    /// What a grant for similar operations covers, if there can be one.
    pub fn similar(&self) -> Option<&str> {
        self.pattern().filter(|_| self.whole())
    }
    /// What one that was given covers.
    fn pattern(&self) -> Option<&str> {
        self.prefix.as_ref().map(|p| p.1.as_str()).or(self.scope.as_deref())
    }
    fn covered_by(&self, g: &Op, covers: &str) -> bool {
        if self.tool != g.tool || self.risk > g.risk {
            return false;
        }
        match covers {
            "exact" => {
                // Whoever gave it to an older version did not see the rest.
                let known = g.details.is_some() || self.details.as_ref().is_some_and(Vec::is_empty);
                known
                    && self.grantable()
                    && self.files == g.files
                    && (self.fingerprint == g.fingerprint || self.line.is_some() && self.line == g.line)
            }
            "similar" => match (&self.prefix, &g.prefix) {
                (None, None) => self.scope.is_some() && self.scope == g.scope,
                // An older version did not name the directory in it.
                (own, theirs) => g.details.is_some() && own == theirs,
            },
            _ => false,
        }
    }
    /// For people and programs. The rest is only for the comparison.
    pub fn json(&self) -> Value {
        json!({"tool": self.tool, "summary": self.summary, "risk": self.risk, "reason": self.reason,
            "similar": self.similar(), "grantable": self.grantable(), "loads": self.loads,
            "details": self.details, "whole": self.whole()})
    }
}

/// Who makes a call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Caller {
    /// The session that a person sees.
    pub session: String,
    pub workspace: String,
    pub task: Option<String>,
    pub subagent: bool,
    pub attended: bool,
}

impl Caller {
    pub fn of(s: &Session) -> Self {
        let turn = s.live().turn.clone();
        Self {
            session: turn.as_ref().map_or_else(|| s.id.clone(), |t| t.session.clone()),
            workspace: place(&s.workspace),
            attended: turn.as_ref().is_some_and(|t| t.attended),
            task: turn.map(|t| t.id),
            subagent: s.depth > 0,
        }
    }
}

impl Caller {
    /// The least of [`REACH`] that covers who asks.
    pub fn least(&self) -> usize {
        match (self.attended, self.subagent) {
            (false, _) => 2,
            (_, true) => 1,
            _ => 0,
        }
    }
}

pub fn place(workspace: &Path) -> String {
    normalize(workspace).to_string_lossy().into_owned()
}

/// Requests with the same command after which no more are made of it.
const MAX_UNDECIDED: i64 = 3;

/// The commands of a call that are the reason to ask: those with the highest
/// risk, with paths as they are in the workspace, and the directories where
/// they may run, since the same name is another file there. What a shell makes of a
/// variable can be something else each time, so these are left out.
fn needing(a: &Assessment, workspace: &Path) -> Vec<String> {
    let worst = a.commands.iter().map(|c| c.0).max().filter(|r| *r > Risk::R1);
    let root = workspace.display().to_string();
    let ws = format!("{root}{}", std::path::MAIN_SEPARATOR);
    let short = |w: &str| match w {
        w if w == root => ".".to_string(),
        w => w.strip_prefix(&ws).or_else(|| w.strip_prefix("./")).unwrap_or(w).to_string(),
    };
    let own = a.cwd.as_ref().map(|d| d.display().to_string());
    let moves = a.as_written().map(|c| c.1).filter(|w| w.first().is_some_and(|p| p == "cd"));
    let places = own.into_iter().chain(moves.map(|w| w[1..].join(" "))).map(|d| short(&d)).filter(|d| d != ".");
    let place: String = places.map(|d| format!("cd {d} && ")).collect();
    let mut out: Vec<String> = vec![];
    if place.contains(['$', '`']) {
        return out;
    }
    for (_, words) in a.as_written().filter(|c| Some(c.0) == worst) {
        if words.is_empty() || words.iter().any(|w| w.contains(['$', '`'])) {
            continue;
        }
        let part = place.clone() + &words.iter().map(|w| short(w)).collect::<Vec<_>>().join(" ");
        if !out.contains(&part) {
            out.push(part);
        }
    }
    out
}

/// How far a grant reaches.
pub const REACH: [&str; 3] = ["session", "subagents", "workspace"];

#[derive(Debug, Clone)]
pub enum Until {
    /// The end of this work, or of the next one.
    Work(Option<String>),
    At(String),
    Withdrawn,
}

pub struct New<'a> {
    pub session: &'a str,
    pub workspace: &'a str,
    pub reach: &'a str,
    pub covers: &'a str,
    pub until: Until,
    /// What led to it: `list`, `approval`, `command` or `prompt`.
    pub source: &'a str,
    pub by: &'a str,
}

/// Store a grant. The caller has made sure that a person wants it.
pub fn add(db: &Db, host: &str, op: &Op, n: New) -> Result<Value> {
    get(db, &db.tx(|c| add_in(c, host, op, n))?)
}
/// Together with what else has to be stored with it.
pub fn add_in(c: &rusqlite::Connection, host: &str, op: &Op, n: New) -> Result<String> {
    if !REACH.contains(&n.reach) {
        bail!(Said::new("e.reach_must_be_session_subagents_or_workspace"));
    }
    match n.covers {
        "exact" if !op.grantable() => {
            bail!(Said::new("e.can_only_be_approved_each_time").with("summary", &op.summary).with("reason", &op.reason))
        }
        "similar" if op.similar().is_none() => {
            bail!(Said::new("e.there_are_no_similar_operations_to").with("summary", &op.summary))
        }
        "exact" | "similar" => {}
        _ => bail!(Said::new("e.covers_must_be_exact_or_similar")),
    }
    let (task, expires) = match n.until {
        Until::Work(_) if n.reach == "workspace" => bail!(Said::new("e.this_work_is_part_of_one_session")),
        Until::Work(Some(t)) => (Some(t), None),
        Until::Work(None) => {
            (Some(String::new()), Some(fmt_time(chrono::Utc::now() + chrono::Duration::hours(NEXT_HOURS))))
        }
        Until::At(t) => match parse_time(&t) {
            Some(t) if t > chrono::Utc::now() => (None, Some(fmt_time(t))),
            _ => bail!(Said::new("e.the_time_must_be_in_the_future")),
        },
        Until::Withdrawn if op.loads => {
            bail!(Said::new("e.it_can_read_files_that_are_not").with("summary", &op.summary))
        }
        Until::Withdrawn => (None, None),
    };
    let id = new_id("grt");
    c.execute(
        "INSERT INTO grants(id,session_id,workspace,host,reach,task_id,tool,covers,fingerprint,operation,risk,summary,source,granted_by,created_at,expires_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        params![
            id, n.session, n.workspace, host, n.reach, task, op.tool, n.covers, op.fingerprint, serde_json::to_string(op)?,
            op.risk.to_string(), op.summary, n.source, n.by, now(), expires
        ],
    )?;
    let until = task.as_ref().map_or(expires.as_deref().unwrap_or("withdrawn"), |_| "work");
    let detail =
        json!({"summary": op.summary, "covers": n.covers, "reach": n.reach, "until": until, "source": n.source});
    healix_storage::audit_in(c, &format!("user:{}", n.by), "grant.added", &id, &detail)?;
    Ok(id)
}

fn public(mut g: Value) -> Value {
    let op: Option<Op> = serde_json::from_value(g["operation"].clone()).ok();
    g["similar"] = json!(op.as_ref().and_then(Op::pattern).filter(|_| g["covers"] == "similar"));
    g["until"] = match (&g["task_id"], &g["expires_at"]) {
        (Value::String(_), _) => json!("work"),
        (_, Value::Null) => json!("withdrawn"),
        (_, t) => t.clone(),
    };
    if let Some(o) = g.as_object_mut() {
        o.remove("operation");
        o.remove("fingerprint");
    }
    g
}

/// Grants, the ones that hold first. Without a session, all.
pub fn list(db: &Db, session: &str, workspace: &str, all: bool) -> Result<Vec<Value>> {
    let sql = format!(
        "SELECT * FROM (SELECT g.*, CASE WHEN withdrawn_at IS NOT NULL THEN 'withdrawn' WHEN {HOLDS} THEN 'active'
           WHEN task_id IS NULL OR task_id='' THEN 'expired' ELSE 'done' END AS status FROM grants g)
         WHERE (?2='' OR session_id=?2 OR reach='workspace' AND workspace=?3) AND (?4 OR status='active')
         ORDER BY status='active' DESC, created_at DESC, id LIMIT 1000"
    );
    Ok(db.rows(&sql, params![now(), session, workspace, all])?.into_iter().map(public).collect())
}

pub fn get(db: &Db, id: &str) -> Result<Value> {
    let mut v = list(db, "", "", true)?;
    v.retain(|g| {
        let own = g["id"].as_str().unwrap_or("");
        own == id || id.len() >= 4 && own.ends_with(id)
    });
    match v.len() {
        1 => Ok(v.remove(0)),
        0 => bail!(Said::new("e.no_grant").with("id", format!("{:?}", id))),
        _ => bail!(Said::new("e.matches_several_grants").with("id", format!("{:?}", id))),
    }
}

/// End a grant. False if it had ended before.
pub fn withdraw(db: &Db, id: &str, by: &str) -> Result<bool> {
    let sql = "UPDATE grants SET withdrawn_at=?2, withdrawn_by=?3 WHERE id=?1 AND withdrawn_at IS NULL";
    let n = db.exec(sql, params![id, now(), by])?;
    if n > 0 {
        db.audit(&format!("user:{by}"), "grant.withdrawn", id, &Value::Null)?;
    }
    Ok(n > 0)
}

/// The session is gone, and with it what only counted there.
pub fn forget(db: &Db, session: &str, by: &str) -> Result<()> {
    for g in
        db.rows("SELECT id FROM grants WHERE session_id=?1 AND reach<>'workspace' AND withdrawn_at IS NULL", [session])?
    {
        withdraw(db, g["id"].as_str().unwrap_or(""), by)?;
    }
    db.exec("UPDATE grant_lists SET status='closed' WHERE session_id=?1 AND status='open'", [session])?;
    Ok(())
}

/// A person begins this work: it is the one that some grants waited for.
pub fn begin(db: &Db, session: &str, task: &str) -> Result<()> {
    db.exec(
        "UPDATE grants SET task_id=?3, expires_at=NULL WHERE session_id=?2 AND task_id='' AND withdrawn_at IS NULL AND expires_at>?1",
        params![now(), session, task],
    )?;
    Ok(())
}

/// The grant that covers this call, if there is one. Those that come from a
/// prompt only count together with what was said since.
pub fn find(db: &Db, host: &str, c: &Caller, op: &Op) -> Result<Option<String>> {
    search(db, host, c, op, false)
}
fn search(db: &Db, host: &str, c: &Caller, op: &Op, prompt: bool) -> Result<Option<String>> {
    let sql = format!(
        "SELECT id, covers, operation FROM grants g WHERE {HOLDS} AND workspace=?2 AND host=?3 AND tool=?4
         AND (reach='workspace' OR session_id=?5 AND ?6 AND (reach='subagents' OR NOT ?7))
         AND (task_id IS NULL OR task_id=?8) AND (source='prompt')=?9 ORDER BY covers, created_at, id"
    );
    let p = params![now(), c.workspace, host, op.tool, c.session, c.attended, c.subagent, c.task, prompt];
    let hit = db.rows(&sql, p)?.into_iter().find(|g| {
        serde_json::from_value::<Op>(g["operation"].clone())
            .is_ok_and(|o| op.covered_by(&o, g["covers"].as_str().unwrap_or("")))
    });
    Ok(hit.and_then(|g| g["id"].as_str().map(String::from)))
}

/// Use a grant for one call, unless it has ended at this moment.
pub fn take(db: &Db, id: &str) -> Result<bool> {
    let sql = format!("UPDATE grants AS g SET uses=uses+1, last_used=?1 WHERE id=?2 AND {HOLDS}");
    Ok(db.exec(&sql, params![now(), id])? > 0)
}

// ---- lists to choose from ----

/// Names what a list held when it was shown.
pub fn fingerprint_of(id: &str, items: &str) -> String {
    sha256_hex(format!("{id}\n{items}").as_bytes())
}

/// Put operations on the open list of a session, or begin one.
pub fn offer(db: &Db, session: &str, task: Option<&str>, new: Vec<Value>) -> Result<Value> {
    let id = db.tx(|c| {
        let open = c.query_row(
            "SELECT id, items FROM grant_lists WHERE session_id=?1 AND status='open'",
            [session],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        );
        let (id, mut items) = match open {
            Ok((id, items)) => (id, serde_json::from_str::<Vec<Value>>(&items)?),
            Err(rusqlite::Error::QueryReturnedNoRows) => (new_id("lst"), vec![]),
            Err(e) => return Err(e.into()),
        };
        let mut n = items.iter().filter_map(|i| i["n"].as_u64()).max().unwrap_or(0);
        for mut i in new {
            let same = |x: &Value| x["op"]["fingerprint"] == i["op"]["fingerprint"];
            if let Some(old) = items.iter_mut().find(|x| same(x)) {
                old["op"] = i["op"].take();
                // It waits now, and was only expected before.
                if !i["approval"].is_null() {
                    (old["approval"], old["once"]) = (i["approval"].take(), i["once"].take());
                }
            } else if items.len() < MAX_ITEMS {
                n += 1;
                i["n"] = json!(n);
                items.push(i);
            }
        }
        let items = json!(items).to_string();
        c.execute(
            "INSERT INTO grant_lists(id,session_id,task_id,items,fingerprint,created_at) VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(id) DO UPDATE SET task_id=excluded.task_id, items=excluded.items, fingerprint=excluded.fingerprint, answer=NULL",
            params![id, session, task, items, fingerprint_of(&id, &items), now()],
        )?;
        Ok(id)
    })?;
    db.row("SELECT * FROM grant_lists WHERE id=?1", [id])?
        .ok_or_else(|| anyhow::anyhow!(Said::new("e.the_list_is_gone")))
}

/// The open list of a session, without what was decided elsewhere meanwhile.
pub fn open_list(db: &Db, session: &str) -> Result<Option<Value>> {
    current_list(db, session, true)
}

/// For attachment only. A decision always reopens and validates the list.
pub fn list_snapshot(db: &Db, session: &str) -> Result<Option<Value>> {
    current_list(db, session, false)
}

fn current_list(db: &Db, session: &str, maintain: bool) -> Result<Option<Value>> {
    let Some(mut l) = db.row("SELECT * FROM grant_lists WHERE session_id=?1 AND status='open'", [session])? else {
        return Ok(None);
    };
    let mut items = l["items"].as_array().cloned().unwrap_or_default();
    items.retain(|i| match i["approval"].as_str() {
        Some(a) if !maintain => db
            .count("SELECT count(*) FROM approvals WHERE id=?1 AND status='pending' AND expires_at>?2", [a, &now()])
            .is_ok_and(|n| n == 1),
        Some(a) => db.approval_status(a).is_ok_and(|s| s == "pending"),
        None => true,
    });
    if items.is_empty() {
        if maintain {
            db.exec("UPDATE grant_lists SET status='closed' WHERE id=?1 AND status='open'", [l["id"].as_str()])?;
        }
        return Ok(None);
    }
    l["items"] = json!(items);
    Ok(Some(l))
}

/// How many calls of a piece of work wait for a person while it goes on
/// without them.
pub fn left_open(db: &Db, session: &str, task: Option<&str>) -> Result<i64> {
    db.count(
        "SELECT count(*) FROM approvals WHERE status='pending' AND json_extract(context,'$.deferred')=1
         AND json_extract(context,'$.caller.session')=?1 AND json_extract(context,'$.caller.task') IS ?2",
        params![session, task],
    )
}

/// Requests that wait only because an allowed hook did not run, after somebody
/// has decided about the hooks. Nobody waits for them any more.
pub fn without_reason(db: &Db) -> Result<Vec<String>> {
    let rows = db.rows(
        "SELECT id, context FROM approvals WHERE status='pending' AND json_extract(context,'$.deferred')=1
         AND json_extract(context,'$.lost') IS NOT NULL",
        [],
    )?;
    let over = |a: &Value| {
        let c = &a["context"];
        let (ws, lost) = (c["workspace"].as_str()?, c["lost"].as_str()?);
        crate::project_hooks::decided_since(db, Path::new(ws), lost).then(|| a["id"].as_str().map(String::from))?
    };
    Ok(rows.iter().filter_map(over).collect())
}

/// A list as people see it.
pub fn shown(l: &Value) -> Value {
    let items = l["items"].as_array().into_iter().flatten().map(|i| {
        let mut v = serde_json::from_value::<Op>(i["op"].clone()).map_or(Value::Null, |o| o.json());
        for k in ["n", "why", "approval", "least"] {
            v[k] = i[k].clone();
        }
        // Only this one call can be approved.
        if i["once"] == true {
            (v["grantable"], v["similar"]) = (json!(false), Value::Null);
        }
        v
    });
    json!({"id": l["id"], "session": l["session_id"], "task": l["task_id"], "fingerprint": l["fingerprint"],
        "items": items.collect::<Vec<_>>(), "created_at": l["created_at"]})
}

/// Whether somebody may be there who can answer a list: a person gave this
/// work in a program that can show one.
fn followed(db: &Db, c: &Caller) -> Result<bool> {
    Ok(c.attended
        && !c.subagent
        && db.count(
            "SELECT count(*) FROM agent_tasks WHERE id=?1 AND background=0 AND json_extract(overrides,'$.typed') IS NOT NULL",
            [&c.task],
        )? > 0)
}

/// All that people said for a piece of work, the prompt first, also what it has
/// not taken in yet. Nothing if a part of that was not typed, if something was
/// answered, or if another prompt waits behind it.
fn typed_for(db: &Db, session: &str, task: &str) -> Result<Option<Vec<String>>> {
    let rows = db.rows(
        "SELECT prompt, json_extract(overrides,'$.typed') AS typed,
           started=0 AND json_extract(overrides,'$.join') IS NOT 1 OR json_extract(overrides,'$.answered') IS 1 AS more
         FROM agent_tasks
         WHERE id=?1 OR started=1 AND result='joined task '||?1
           OR session_id=?2 AND started=0 AND state IN ('queued','scheduled','waiting_for_dependency')
             AND origin IN ('operator','standalone')
         ORDER BY id<>?1, created_at, id",
        [task, session],
    )?;
    let one = |r: &Value| r["typed"].as_str().filter(|t| r["prompt"] == **t && r["more"] == 0).map(String::from);
    Ok(rows.iter().map(one).collect::<Option<Vec<_>>>().filter(|v| !v.is_empty()))
}

impl Runtime {
    /// The grant for a call that the policy would ask about.
    pub(crate) fn granted(&self, ctx: &ToolCtx, op: &Op, args: &Value) -> Result<Option<String>> {
        let c = Caller::of(&ctx.session);
        let host = &self.host.hostname;
        if let Some(g) = self.covered(ctx, &c, op, args)? {
            return Ok(Some(g));
        }
        let told = self.told(ctx, &c, op, args)?;
        let Some(task) = c.task.as_deref().filter(|_| told) else { return Ok(None) };
        // Whoever withdrew it does not want it again in this work.
        let known =
            "SELECT count(*) FROM grants WHERE task_id=?1 AND source='prompt' AND json_extract(operation,'$.line')=?2";
        if self.db.count(known, params![task, op.line])? > 0 {
            return Ok(None);
        }
        let by = healix_platform::sys::username();
        let n = New {
            session: &c.session,
            workspace: &c.workspace,
            reach: "session",
            covers: "exact",
            until: Until::Work(Some(task.into())),
            source: "prompt",
            by: &by,
        };
        Ok(add(&self.db, host, op, n)?["id"].as_str().map(String::from))
    }

    /// The grant that covers a call now.
    fn covered(&self, ctx: &ToolCtx, c: &Caller, op: &Op, args: &Value) -> Result<Option<String>> {
        let host = &self.host.hostname;
        if let Some(g) = find(&self.db, host, c, op)? {
            return Ok(Some(g));
        }
        // Something may have been said since that holds it back.
        match search(&self.db, host, c, op, true)? {
            Some(g) if self.told(ctx, c, op, args)? => Ok(Some(g)),
            _ => Ok(None),
        }
    }

    /// Whether the person told to run exactly this in what they typed.
    fn told(&self, ctx: &ToolCtx, c: &Caller, op: &Op, args: &Value) -> Result<bool> {
        let Some(task) = c.task.as_deref().filter(|_| c.attended && !c.subagent) else { return Ok(false) };
        if op.tool != "run"
            || !op.certain
            || !op.grantable()
            || opt(args, "cwd").is_some_and(|d| place(&ctx.path(d)) != c.workspace)
        {
            return Ok(false);
        }
        let script = opt(args, "command");
        let argv = match script {
            Some(s) => plain(s).filter(|_| crate::tools::shell_kind(args, ctx) == Some(ShellKind::Posix)),
            None => {
                let first = opt(args, "program").unwrap_or("").to_string();
                Some(std::iter::once(first).chain(crate::tool::strings(args, "args")).collect())
            }
        };
        let command = Command { script, argv: &argv.unwrap_or_default() };
        Ok(typed_for(&self.db, &c.session, task)?.is_some_and(|t| typed::named(&t, &command, op.risk >= Risk::R4)))
    }

    /// Right before a call with a grant begins: everything may have changed
    /// since it was looked at. Says why it must not run.
    pub(crate) async fn start_granted(
        &self,
        ctx: &ToolCtx,
        tool: &Tool,
        args: &Value,
        exec: &str,
    ) -> Result<Option<String>> {
        let s = &ctx.session;
        let a = tool.assessment(args, ctx);
        let no = |why: &str| {
            let call =
                ToolCall { id: ctx.call_id.clone(), name: tool.name.clone(), arguments: args.clone(), invalid: None };
            let mut input = crate::hooks::tool_input(&call);
            input["reason"] = json!(why);
            self.tell_hooks(Some(s), "PermissionDenied", &tool.name, Some(&a), input);
            Ok(Some(format!("NOT EXECUTED: {why}. Go on with work that needs no approval.")))
        };
        let op = match self.judge(s, tool, &a) {
            Decision::Allow => return Ok(None),
            Decision::Deny { reason } => return no(&reason),
            Decision::Ask { always: true, .. } => return no("this has to be asked about each time now"),
            Decision::Ask { risk, reason, .. } => Op::of(ctx, tool, args, &a, risk, &reason).await,
        };
        // A guard may have changed since it looked at the call.
        // Cancellation can interrupt the hook read. Report it before interpreting an incomplete guard.
        let lost = self.guard_lost(ctx, &tool.name, &a).await;
        if ctx.cancel.is_cancelled() {
            return no("cancelled by the operator");
        }
        if lost {
            return no("a hook that has to look at it has changed, so it has to be asked about");
        }
        let grant = match self.covered(ctx, &Caller::of(s), &op, args)? {
            Some(g) if take(&self.db, &g)? => g,
            _ => return no("the approval in advance for it has ended"),
        };
        self.not_open_any_more(ctx, &tool.name, args)?;
        self.db.exec("UPDATE tool_executions SET grant_id=?2 WHERE id=?1", params![exec, grant])?;
        let summary = healix_core::redact::redact(&a.summary);
        self.db.audit(
            &ctx.actor(),
            "grant.used",
            &grant,
            &json!({"tool": tool.name, "summary": summary, "risk": a.risk}),
        )?;
        let g = get(&self.db, &grant)?;
        let source = g["source"].as_str().unwrap_or("").to_string();
        ctx.ui.event(AgentEvent::Granted { grant, summary, source });
        Ok(None)
    }

    /// The call runs, by a hook that allowed it or for another reason. A later
    /// yes to what was put off would let it run once more.
    pub(crate) fn not_open_any_more(&self, ctx: &ToolCtx, tool: &str, args: &Value) -> Result<()> {
        let s = &ctx.session;
        let open = "SELECT id FROM approvals WHERE session_id=?1 AND fingerprint=?2 AND status='pending'
             AND json_extract(context,'$.deferred')=1";
        for r in self.db.rows(open, [&s.id, &fingerprint(tool, args, &s.workspace)])? {
            let id = r["id"].as_str().unwrap_or("").to_string();
            if self.db.withdraw_approval(&id, "the call runs without an answer")? {
                ctx.ui.event(AgentEvent::ApprovalWithdrawn { id });
            }
        }
        Ok(())
    }

    /// What of a call was already in several requests of this work that nobody
    /// has decided on. Models put a command that was not approved into ever new
    /// lines, and each would be another request for a person to read.
    pub(crate) fn undecided(&self, ctx: &ToolCtx, a: &Assessment) -> Result<Option<String>> {
        let Some(turn) = ctx.session.live().turn.clone() else { return Ok(None) };
        let requested = turn.requested.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for part in needing(a, &ctx.session.workspace) {
            let mut n = 0;
            for (_, id) in requested.iter().filter(|r| r.0 == part) {
                n += self.db.count(
                    "SELECT count(*) FROM approvals WHERE id=?1 AND (status IN ('pending','expired')
                     OR status='denied' AND json_extract(context,'$.nobody')=1)",
                    [id],
                )?;
            }
            if n >= MAX_UNDECIDED {
                let part = healix_core::text::fit(&healix_core::redact::redact(&part), 200);
                return Ok(Some(format!(
                    "NOT APPROVED: `{part}` was already in {n} requests of this work and nobody has decided on them, so no \
                     further one was made. Every call with this command is refused until then, whatever else is in it. \
                     Leave it out, continue with work that does not need it, and say at the end that it was not done."
                )));
            }
        }
        Ok(None)
    }

    /// Remember what a request is about.
    pub(crate) fn requested(&self, ctx: &ToolCtx, a: &Assessment, id: &str) {
        if let Some(turn) = &ctx.session.live().turn {
            let mut all = turn.requested.lock().unwrap_or_else(|e| e.into_inner());
            for part in needing(a, &ctx.session.workspace) {
                // The same call again has the same request.
                if !all.iter().any(|r| r.0 == part && r.1 == id) {
                    all.push((part, id.into()));
                }
            }
        }
    }

    /// Nobody answered: the request stays open and goes on the list of the
    /// session, and the work goes on without it. `None` if it is answered.
    pub(crate) fn defer(&self, ctx: &ToolCtx, id: &str, op: &Op, once: bool, first: bool) -> Result<Option<Answer>> {
        let until = fmt_time(chrono::Utc::now() + chrono::Duration::days(OPEN_DAYS));
        let open = self.db.exec(
            "UPDATE approvals SET status='pending', expires_at=?2, context=json_set(context,'$.deferred',json('true'))
             WHERE id=?1 AND status IN ('pending','expired')",
            params![id, until],
        )?;
        if open == 0 {
            return Ok(None);
        }
        let c = Caller::of(&ctx.session);
        if let Some(t) = &ctx.session.live().turn {
            t.unanswered.store(true, Ordering::SeqCst);
        }
        let item = json!({"op": op, "approval": id, "once": once || !op.grantable(), "why": "", "least": c.least()});
        let list = offer(&self.db, &c.session, c.task.as_deref(), vec![item])?;
        ctx.ui.event(AgentEvent::Proposed {
            list: list["id"].as_str().unwrap_or("").into(),
            waits: false,
            news: vec![],
        });
        let why = format!(
            "NOT APPROVED: nobody {} request {id}. It stays open and stands on the list of the operator, and you are told \
             when they have decided. Do not try the same with a changed command: that needs approval as well. Continue with work that needs no approval and report what is waiting.",
            if first { "has decided on" } else { "is there to decide on" }
        );
        Ok(Some(Answer::Later { id: id.into(), why }))
    }

    /// Work out what of the calls that the model expects needs approval, and
    /// let a person choose from it.
    pub(crate) async fn propose_calls(&self, ctx: &ToolCtx, calls: &[Value]) -> Result<String> {
        let c = Caller::of(&ctx.session);
        let (mut items, mut said) = (vec![], vec![]);
        for call in calls.iter().take(MAX_ITEMS) {
            let (mut name, mut args) = (call["tool"].as_str().unwrap_or("").to_string(), call["arguments"].clone());
            crate::tools::as_meant(&mut name, &mut args, |t| self.registry.get(t, &ctx.session.workspace).is_some());
            let (name, args) = (name.as_str(), &args);
            let Some(tool) = self.registry.get(name, &ctx.session.workspace) else {
                said.push(format!("- there is no tool {name:?}"));
                continue;
            };
            if let Err(e) = tool.validate(args) {
                said.push(format!("- {name}: invalid arguments: {e}"));
                continue;
            }
            let a = tool.assessment(args, ctx);
            let about = healix_core::text::fit(&healix_core::redact::redact(&a.summary), 200);
            let (risk, reason) = match self.judge(&ctx.session, &tool, &a) {
                _ if !self.tool_allowed(&ctx.session, &tool.name) => {
                    said.push(format!("- {about}: not available in this session"));
                    continue;
                }
                Decision::Allow => {
                    said.push(format!("- {about}: needs no approval"));
                    continue;
                }
                Decision::Deny { reason } => {
                    said.push(format!("- {about}: DENIED by policy: {reason}"));
                    continue;
                }
                Decision::Ask { always: true, reason, .. } => {
                    said.push(format!("- {about}: is asked about each time: {reason}"));
                    continue;
                }
                Decision::Ask { risk, reason, .. } => (risk, reason),
            };
            if self.guard_lost(ctx, &tool.name, &a).await {
                said.push(format!(
                    "- {about}: is asked about when it is called: a hook that has to look at it has changed"
                ));
                continue;
            }
            let op = Op::of(ctx, &tool, args, &a, risk, &reason).await;
            if !op.whole() {
                said.push(format!(
                    "- {about}: can only be approved when it is called: it is too long to be shown on a list"
                ));
            } else if !op.grantable() {
                said.push(format!("- {about}: can only be approved when it is called: {reason}"));
            } else if healix_core::text::unseen(&op.summary).is_some() {
                said.push(format!("- {about}: has characters that the operator would not see"));
            } else if self.granted(ctx, &op, args)?.is_some() {
                said.push(format!("- {about}: is approved already"));
            } else {
                let why = in_words(call["reason"].as_str().unwrap_or(""));
                items.push(json!({"op": op, "why": why, "approval": null, "once": false, "least": c.least()}));
            }
        }
        if items.is_empty() {
            return Ok(format!("Nothing was put on the list.\n{}", said.join("\n")));
        }
        let before = open_list(&self.db, &c.session)?.unwrap_or_default();
        let list = offer(&self.db, &c.session, c.task.as_deref(), items)?;
        let numbers = |l: &Value| -> Vec<u64> {
            l["items"].as_array().into_iter().flatten().filter_map(|i| i["n"].as_u64()).collect()
        };
        let known = numbers(&before);
        let news = numbers(&list).into_iter().filter(|n| !known.contains(n)).collect();
        let id = list["id"].as_str().unwrap_or("").to_string();
        let unanswered = ctx.session.live().turn.as_ref().is_some_and(|t| t.unanswered.load(Ordering::SeqCst));
        let waits = !unanswered && followed(&self.db, &c)?;
        if waits {
            ctx.session.live().proposing = Some(id.clone());
        }
        ctx.ui.event(AgentEvent::Proposed { list: id.clone(), waits, news });
        let answer = if waits { self.wait_for_list(ctx, &id).await } else { Ok(None) };
        ctx.session.live().proposing = None;
        said.insert(0, match answer? {
            Some(a) => a,
            None => "The list was put before the operator, and nobody has decided on it yet. You are told when they do. \
                     Go on with the work: what needs approval is asked about when you call it."
                .into(),
        });
        Ok(said.join("\n"))
    }

    async fn wait_for_list(&self, ctx: &ToolCtx, id: &str) -> Result<Option<String>> {
        let began = tokio::time::Instant::now();
        let limit = std::time::Duration::from_secs(self.config.policy.approval_timeout_secs);
        let answer = loop {
            if let Some(l) = self.db.row("SELECT status, answer FROM grant_lists WHERE id=?1", [id])? {
                if let Some(a) = l["answer"].as_str() {
                    break Some(a.to_string());
                }
                if l["status"] != "open" {
                    break Some("The operator has decided on these elsewhere.".into());
                }
            }
            if began.elapsed() >= limit {
                if let Some(t) = &ctx.session.live().turn {
                    t.unanswered.store(true, Ordering::SeqCst);
                }
                break None;
            }
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
                _ = ctx.cancel.cancelled() => bail!(Said::new("e.cancelled_before_the_operator_had_decided_on")),
            }
        };
        ctx.session.live().waited += began.elapsed();
        Ok(answer)
    }
}

/// What the policy says about a call that a person thinks of, as if it came
/// from this session after planning.
pub async fn look_at(ctx: &ToolCtx, name: &str, args: &Value) -> Result<Op> {
    let (rt, s) = (&ctx.rt, &ctx.session);
    let Some(tool) = rt.registry.get(name, &s.workspace) else {
        bail!(Said::new("e.there_is_no_tool").with("name", format!("{:?}", name)))
    };
    if let Err(e) = tool.validate(args) {
        bail!(Said::new("e.invalid_arguments").with("error", &e));
    }
    let a = tool.assessment(args, ctx);
    if !rt.tool_allowed(s, name) {
        bail!(Said::new("e.tool_is_not_available_in_this_session").with("name", name));
    }
    match rt.policy.decide(name, &a, s.permission_after(), &s.workspace) {
        Decision::Allow => {
            bail!(Said::new("e.needs_no_approval").with("summary", healix_core::redact::redact(&a.summary)))
        }
        Decision::Deny { reason } => bail!(Said::new("e.denied_by_policy").with("reason", &reason)),
        Decision::Ask { always: true, reason, .. } => {
            bail!(Said::new("e.this_is_asked_about_each_time").with("reason", &reason))
        }
        Decision::Ask { risk, reason, .. } => Ok(Op::of(ctx, &tool, args, &a, risk, &reason).await),
    }
}

/// Names the operation that was shown, so that nothing else is granted.
pub fn mark(op: &Op) -> String {
    sha256_hex(serde_json::to_string(op).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::QuietUi;
    use healix_core::{Config, Paths};
    use std::sync::Arc;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn a_command_is_the_same_in_another_line_but_not_in_another_place() {
        let ws = Path::new("/w");
        let of = |cwd: Option<&str>, commands: &[(Risk, &str)]| {
            let mut a = Assessment::new(Risk::R4, "");
            a.cwd = cwd.map(Into::into);
            a.commands = commands.iter().map(|(r, c)| (*r, words(c))).collect();
            needing(&a, ws)
        };
        let (rm, low) = ((Risk::R4, "rm -f x"), (Risk::R0, "ls"));
        let same = ["rm -f x".to_string()];
        assert_eq!(of(None, &[rm]), same);
        assert_eq!(of(Some("/w"), &[low, rm, (Risk::R3, "python3 y")]), same);
        #[cfg(unix)]
        assert_eq!(of(None, &[(Risk::R0, "cd /w"), (Risk::R4, "rm -f /w/x")]), same);
        assert_eq!(of(None, &[(Risk::R0, "cd ."), (Risk::R4, "rm -f ./x"), rm]), same);
        assert_eq!(of(None, &[(Risk::R0, "cd a"), rm]), ["cd a && rm -f x"]);
        assert_eq!(of(Some("/b"), &[rm]), ["cd /b && rm -f x"]);
        assert!(of(None, &[(Risk::R4, "rm -f $X")]).is_empty() && of(None, &[(Risk::R0, "cd $X"), rm]).is_empty());
        assert!(of(None, &[low]).is_empty());
    }

    #[test]
    fn similar_ones_begin_with_what_is_done() {
        for (c, n) in [
            ("cargo test --all", Some(2)),
            ("cargo test --config x", None),
            ("cargo publish", None),
            ("cargo run", None),
            ("cargo", None),
            ("git commit -m x", Some(2)),
            ("cargo test -Zunstable", None),
            ("cargo test -vZunstable", None),
            ("cargo build --manifest-path=/tmp/x/Cargo.toml", None),
            ("cargo add x --git y", None),
            ("git branch -D x", None),
            ("git stash drop", None),
            ("git tag -d x", None),
            ("git -C /other push", None),
            ("git push --receive-pack=x", None),
            ("touch a", Some(1)),
            ("./touch a", None),
            ("make", None),
            ("./deploy.sh ./prod", None),
        ] {
            assert_eq!(prefix(&words(c)), n, "{c}");
        }
        for c in [
            "npm run build",
            "npm exec x",
            "npx x",
            "pnpm dlx x",
            "yarn run x",
            "bun x y",
            "uv run x",
            "poetry run x",
            "pipenv run x",
            "bundle exec x",
            "busybox sh",
            "flock l x",
            "strace x",
            "systemd-run x",
            "env x",
            "nice x",
            "timeout 1 x",
            "xargs x",
            "watch x",
            "sudo make",
            "doas x",
            "ssh h x",
            "docker exec c x",
            "docker run x",
            "docker compose up -d",
            "kubectl exec p x",
            "python3.12 x.py",
            "/bin/bash x.sh",
            "find . -exec x",
            "awk x",
            "unshare x",
            "chroot / x",
            "gdb x",
            "just x",
            "mise exec x",
            "nix run x",
            "go run x",
        ] {
            assert_eq!(prefix(&words(c)), None, "{c}");
        }
    }

    #[test]
    fn a_shell_that_makes_other_words_is_seen() {
        for s in [
            "rm *",
            "rm a?",
            "rm [ab]",
            "rm {a,b}",
            "rm ~/x",
            "rm a'b'*",
            "rm a\\ b",
            "rm \"a\\\"*\"",
            "rm 'a' \"b\" *",
        ] {
            assert!(expands(s, true), "{s}");
        }
        for s in ["rm -rf build", "rm '*' \"[a]\" '~'", "rm \"it's\" b"] {
            assert!(!expands(s, true), "{s}");
        }
        assert!(expands("del '*'", false) && expands("del %X%", false) && !expands("del C:\\x", false));
    }

    #[test]
    fn only_what_can_be_read_to_its_end_is_compared() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x");
        std::fs::write(&f, "a").unwrap();
        let of = |p: &Path| contents([p.to_path_buf()].into());
        let a = of(&f).unwrap();
        std::fs::write(&f, "b").unwrap();
        assert_ne!(of(&f).unwrap(), a);
        assert_eq!(of(&dir.path().join("gone")), of(dir.path()), "neither has contents");
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink("/proc/kmsg", &link).unwrap();
            let up = dir.path().join("../".repeat(20)).join("proc/kmsg");
            for p in ["/proc/kmsg", "/proc/self/environ", "/sys/kernel/notes", "/dev/zero", "/dev/stdin"] {
                assert_eq!(of(Path::new(p)), None, "{p}");
            }
            assert!(of(&link).is_none() && of(&up).is_none() && of(Path::new("/dev/null")).is_some());
        }
    }

    /// What is left out of the details is really in the summary.
    #[tokio::test]
    async fn an_argument_is_shown_in_the_summary_or_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let db = Db::open(&paths.database()).unwrap();
        let rt = Runtime::new(Config::default(), paths, db).unwrap();
        let s = rt.create_session("chat", dir.path()).unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let ctx = ToolCtx { rt: rt.clone(), session: s.clone(), ui: Arc::new(QuietUi), cancel, call_id: "c".into() };
        for (name, keys) in SAID {
            let tool = rt.registry.get(name, &s.workspace).unwrap();
            for k in *keys {
                let of = |v: &str| {
                    let mut a = json!({"program": "p", "args": [], "command": "p", "path": "p", "url": "http://h/p"});
                    a[*k] = if *k == "args" { json!([v]) } else { json!(v) };
                    tool.assessment(&a, &ctx).summary
                };
                assert!(of("odd-value").contains("odd-value"), "{name} does not say {k}");
            }
        }
        // Every argument of every tool that is not said has a line of its own.
        for tool in rt.registry.every() {
            for k in tool.schema["properties"].as_object().unwrap().keys() {
                let args = json!({k.as_str(): "sub dir/x"});
                let runs = ["exec", "shell", "process_start", "terminal"].contains(&tool.name.as_str());
                let cwd = dir.path().join("sub");
                let d = details(&tool.name, &args, "", runs.then_some(cwd.as_path()), dir.path());
                assert_eq!(d.iter().any(|d| d.name == *k), !said(&tool.name, k, &args[k]), "{} {k}", tool.name);
            }
        }
    }

    #[test]
    fn details_are_whole_or_say_what_is_missing() {
        let ws = Path::new("/ws");
        let of = |tool: &str, args: Value| details(tool, &args, "x", None, ws);
        let one = |tool: &str, args: Value| {
            let d = of(tool, args);
            assert_eq!(d.len(), 1, "{d:?}");
            (d[0].name.clone(), d[0].text.clone())
        };
        assert_eq!(one("exec", json!({"program": "a b"})).1, "a b", "it looks like two words");
        assert_eq!(one("write", json!({"content": ""})).1, "\"\"", "it empties the file");
        assert_eq!(
            one("mcp__x__y", json!({"a": {"b\u{200b}": [1, true]}})),
            ("a.b\\u{200b}".into(), "[1,true]".into())
        );
        assert_eq!(one("new_tool", json!({"api_key": "zzzzyyyy"})).1, healix_core::redact::MASK);
        assert_eq!(of("exec", json!({"program": "a", "env": {}, "stdin": null})), vec![]);
        // Where characters are hidden in the summary, it does not count.
        let d = details("exec", &json!({"program": "a\u{202e}b"}), "a\u{202e}b", None, ws);
        assert_eq!(d[0].text, "a\\u{202e}b");
        let d = of("write", json!({"a": "가".repeat(MAX_DETAILS), "b": "x"}));
        let kept = d[0].text.chars().count();
        assert!(d[0].left_out + kept == MAX_DETAILS && kept > 5000 && d[1].left_out > 0, "{kept}");
        let old = json!({"tool": "run", "fingerprint": "f", "line": null, "prefix": [1, "touch …"], "scope": null,
            "certain": true, "files": "", "loads": false, "risk": "R3", "summary": "x", "reason": ""});
        let old: Op = serde_json::from_value(old).unwrap();
        assert!(!old.whole() && !old.grantable() && old.similar().is_none() && old.pattern().is_some());
        let new = Op { details: Some(vec![]), ..old.clone() };
        assert!(new.covered_by(&old, "exact") && !new.covered_by(&old, "similar") && new.covered_by(&new, "similar"));
        let more = Op { details: Some(of("exec", json!({"env": {"X": "1"}}))), ..old.clone() };
        assert!(!more.covered_by(&old, "exact") && more.covered_by(&more, "exact"));
    }

    /// Between the look at a grant and the start of the call.
    #[tokio::test]
    async fn what_ended_a_moment_ago_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let db = Db::open(&paths.database()).unwrap();
        let rt = Runtime::new(Config::default(), paths, db).unwrap();
        let s = rt.create_session("chat", dir.path()).unwrap();
        s.live().turn = Some(crate::session::Turn::new("tsk_1", &s.id, "x"));
        let cancel = tokio_util::sync::CancellationToken::new();
        let ctx = ToolCtx { rt: rt.clone(), session: s.clone(), ui: Arc::new(QuietUi), cancel, call_id: "c".into() };
        let args = json!({"program": "unknown-tool", "args": ["x"]});
        let tool = rt.registry.get("exec", &s.workspace).unwrap();
        let op = look_at(&ctx, "exec", &args).await.unwrap();
        let give = |until: Until| {
            let c = Caller::of(&s);
            let n = New {
                session: &c.session,
                workspace: &c.workspace,
                reach: "session",
                covers: "exact",
                until,
                source: "command",
                by: "me",
            };
            let g = add(&rt.db, &rt.host.hostname, &op, n).unwrap();
            assert!(rt.granted(&ctx, &op, &args).unwrap().is_some());
            g["id"].as_str().unwrap().to_string()
        };
        let start = async || rt.start_granted(&ctx, &tool, &args, "exe").await.unwrap();

        let g = give(Until::Withdrawn);
        assert_eq!(start().await, None);
        assert!(withdraw(&rt.db, &g, "me").unwrap() && !withdraw(&rt.db, &g, "me").unwrap());
        assert!(start().await.unwrap().contains("has ended") && !take(&rt.db, &g).unwrap());

        let g = give(Until::At(fmt_time(chrono::Utc::now() + chrono::Duration::hours(1))));
        rt.db.exec("UPDATE grants SET expires_at='2020-01-01T00:00:00.000Z' WHERE id=?1", [&g]).unwrap();
        assert!(start().await.is_some() && !take(&rt.db, &g).unwrap());

        give(Until::Work(Some("tsk_1".into())));
        assert_eq!(start().await, None);
        rt.db.set(crate::policy::KV_PAUSED, "now").unwrap();
        assert!(start().await.unwrap().contains("emergency pause"));
        rt.db.unset(crate::policy::KV_PAUSED).unwrap();
        s.live().planning.store(true, Ordering::SeqCst);
        assert!(start().await.unwrap().contains("read-only"));
        s.live().planning.store(false, Ordering::SeqCst);
        assert_eq!(start().await, None);
        // A guard that a person allowed is another one by now.
        let hooks = |command: &str| {
            let h = json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": command}]}]}});
            std::fs::create_dir_all(s.workspace.join(".claude")).unwrap();
            std::fs::write(s.workspace.join(".claude/settings.json"), h.to_string()).unwrap();
        };
        let decide = || {
            let p = crate::project_hooks::load(&s.workspace);
            crate::project_hooks::answer(&rt, &s.workspace, &p.fingerprint, true, "me").unwrap();
        };
        hooks("echo");
        decide();
        assert_eq!(start().await, None);
        hooks("echo changed");
        assert!(start().await.unwrap().contains("a hook that has to look at it"));
        let call = json!({"tool": "exec", "arguments": {"program": "other-tool"}});
        let said = rt.propose_calls(&ctx, &[call]).await.unwrap();
        assert!(
            said.contains("asked about when it is called") && open_list(&rt.db, &s.id).unwrap().is_none(),
            "{said}"
        );
        decide();
        assert_eq!(start().await, None);
        ctx.cancel.cancel();
        assert!(start().await.unwrap().contains("cancelled"));
        assert_eq!(rt.db.count("SELECT count(*) FROM audit WHERE action='grant.used'", []).unwrap(), 5);
    }
}
