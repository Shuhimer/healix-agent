//! What stands under the input: chosen items, and above them the output of a
//! program that the person configured (`statusLine`).
use super::transcript::{say, warn};
use super::{Chat, Msg, place};
use crate::connect::{App, Kind};
use crate::pick::{Item, Picked, arrange, wait};
use crate::view::{self, cyan, dim, red, yellow};
use anyhow::Result;
use healix_core::config::{Config, STATUS_ITEMS, StatusLineConfig};
use healix_core::settings::{self, StatusCommand};
use healix_core::text;
use healix_platform::ExecSpec;
use healix_platform::shell::Shell;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

/// Changes that come together start the program once.
const SETTLE: Duration = Duration::from_millis(300);
const TIMEOUT: Duration = Duration::from_secs(5);
/// More would push the conversation away.
const LINES: usize = 5;
/// What goes first when the terminal is narrow. The mode never does.
const LEAST: [&str; 12] = [
    "hints",
    // The longest; without it the others usually fit.
    "directory",
    "version",
    "host",
    "session",
    "cache",
    "tokens",
    "branch",
    "model",
    "work",
    "context",
    "state",
];

pub struct StatusLine {
    pub items: Vec<String>,
    program: Option<Program>,
    branch: Branch,
}

struct Program {
    setting: StatusCommand,
    spec: Result<ExecSpec, String>,
    /// What it printed last.
    lines: Vec<String>,
    /// What it was told last.
    told: Value,
    /// When it is to run next.
    due: Option<Instant>,
    running: Option<JoinHandle<()>>,
    /// The person was told that it does not work.
    complained: bool,
    stop: CancellationToken,
    _guard: DropGuard,
}

impl StatusLine {
    /// From the file as it is now, which may have changed since the start.
    pub fn new(app: &App) -> Self {
        let new = Config::load(&app.paths.config_file()).ok().filter(|c| c.validate().is_empty());
        let c = new.as_ref().unwrap_or(&app.config);
        let program = c.shared.status_line.clone().map(|setting| {
            let stop = CancellationToken::new();
            Program {
                spec: spec(c, &setting.command).map_err(|e| format!("{e:#}")),
                setting,
                lines: vec![],
                told: Value::Null,
                due: None,
                running: None,
                complained: false,
                _guard: stop.clone().drop_guard(),
                stop,
            }
        });
        Self { items: c.status_line.items.clone(), program, branch: Branch::default() }
    }
    pub fn due(&self) -> Option<Instant> {
        self.program.as_ref().filter(|p| p.running.is_none()).and_then(|p| p.due)
    }
    /// End the program. This program may end right afterwards, and must not
    /// leave it behind.
    pub async fn stop(&mut self) {
        if let Some(p) = &mut self.program
            && let Some(running) = p.running.take()
        {
            p.stop.cancel();
            let _ = tokio::time::timeout(Duration::from_secs(1), running).await;
        }
    }
}

fn spec(c: &Config, command: &str) -> Result<ExecSpec> {
    let mut s = Shell::select(&c.execution.shell)?.command(command);
    s.scrub = c.execution.scrub_env.clone();
    s.scrub.extend(c.secret_env_names());
    s.env = c.shared.env.clone().into_iter().collect();
    s.encoding = c.execution.encoding.clone();
    s.timeout = TIMEOUT;
    // It has nothing to finish.
    s.grace = Duration::from_millis(100);
    s.max_output = 64 * 1024;
    Ok(s)
}

/// The branch that is checked out, read from its file now and then.
#[derive(Default)]
struct Branch {
    name: Option<String>,
    read: Option<Instant>,
    /// A slow disk must not hold up the keys.
    reading: bool,
}

fn branch(dir: &Path) -> Option<String> {
    let small = |p: &Path| {
        let m = p.metadata().ok()?;
        (m.is_file() && m.len() < 4096).then(|| std::fs::read_to_string(p).ok())?
    };
    let git = dir.ancestors().map(|d| d.join(".git")).find(|g| g.exists())?;
    let git: PathBuf = if git.is_dir() {
        git
    } else {
        // A worktree or submodule says where its directory is.
        let to = small(&git)?;
        let to = git.parent()?.join(to.strip_prefix("gitdir:")?.lines().next()?.trim());
        // On Windows a path can name another computer, which would be told who
        // the person is, only because a file in the project says so.
        if let Some(Component::Prefix(p)) = to.components().next()
            && !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        {
            return None;
        }
        to
    };
    let head = small(&git.join("HEAD"))?;
    let head = head.lines().next()?.trim();
    let name = match head.strip_prefix("ref:") {
        Some(r) => r.trim().trim_start_matches("refs/heads/").to_string(),
        None => head.chars().take(7).collect(),
    };
    Some(view::clean(&name).replace('\t', " ")).filter(|n| !n.is_empty())
}

/// Text of a program with its colors, and nothing else that could move the
/// cursor or change the terminal.
fn colors_only(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('\u{1b}') {
        out.push_str(&view::clean(&rest[..i]));
        let end = rest[i + 1..]
            .strip_prefix('[')
            .map(|t| t.find(|c: char| !matches!(c, '0'..='9' | ';' | ':')).unwrap_or(t.len()) + i + 2);
        if let Some(e) = end
            && rest[e..].starts_with('m')
        {
            out.push_str(&rest[i..=e]);
            rest = &rest[e + 1..];
            continue;
        }
        // Another sequence ends where stripping it from the rest says.
        let next = rest[i + 1..].find('\u{1b}').map_or(rest.len(), |n| n + i + 1);
        // The end of a link is a sequence of its own: `ESC ] 8 ; ; URL ESC \`.
        let next = if rest[i + 1..].starts_with(']') && rest[next..].starts_with("\u{1b}\\") { next + 2 } else { next };
        out.push_str(&view::clean(&rest[i..next]));
        rest = &rest[next..];
    }
    out.push_str(&view::clean(rest));
    out.replace('\t', " ")
}

fn lines_of(out: &str, padding: u8) -> Vec<String> {
    let mut l: Vec<String> = out
        .lines()
        .map(|l| colors_only(l.trim_end()))
        .map(|l| if view::color() { l } else { text::strip_ansi(&l) })
        .map(|l| {
            let end = if l.contains('\u{1b}') { "\u{1b}[0m" } else { "" };
            format!("{}{l}{end}", " ".repeat(2 + usize::from(padding)))
        })
        .take(LINES)
        .collect();
    while l.last().is_some_and(|l| text::strip_ansi(l).trim().is_empty()) {
        l.pop();
    }
    l
}

/// `1234` as `1.2k`.
fn short(n: f64) -> String {
    match n {
        n if n >= 999_500.0 => format!("{:.1}M", n / 1e6),
        n if n >= 9_950.0 => format!("{:.0}k", n / 1e3),
        n if n >= 1_000.0 => format!("{:.1}k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

/// The total only if every request has an amount, and which part of it was
/// calculated from entered prices.
fn cost_facts(v: &mut Value, cost: &Value) {
    if let Ok(cost) = serde_json::from_value::<healix_core::cost::Cost>(cost.clone())
        && let Some(usd) = cost.usd()
    {
        v["cost"]["total_cost_usd"] = json!(usd);
        v["healix"]["estimated_cost_usd"] = json!(cost.estimate("USD").unwrap_or(0.0));
    }
}

impl Chat<'_> {
    /// Look what changed since the program ran, before each drawing.
    pub(super) fn notice(&mut self) {
        if !matches!(self.kind, Kind::Remote(_))
            && !self.bar.branch.reading
            && self.bar.branch.read.is_none_or(|t| t.elapsed() > Duration::from_secs(1))
        {
            self.bar.branch.reading = true;
            let (dir, tx) = (self.info["workspace"].as_str().map(PathBuf::from), self.tx.clone());
            tokio::task::spawn_blocking(move || {
                let _ = tx.send(Msg::Branch(dir.and_then(|d| branch(&d))));
            });
        }
        if self.bar.program.is_none() {
            return;
        }
        let now = self.facts();
        if let Some(p) = &mut self.bar.program
            && p.told != now
        {
            let soon = Instant::now() + SETTLE;
            p.due = Some(p.due.map_or(soon, |d| d.min(soon)));
        }
    }

    pub(super) fn branch_read(&mut self, name: Option<String>) {
        self.bar.branch = Branch { name, read: Some(Instant::now()), reading: false };
    }

    /// Start the program. Its answer comes as a message.
    pub(super) fn run_program(&mut self) {
        let mut told = self.facts();
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let Some(p) = &mut self.bar.program else { return };
        p.told = told.clone();
        p.due = None;
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(self.info["created_at"].as_str().unwrap_or("")) {
            told["cost"]["total_duration_ms"] =
                json!((chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_milliseconds().max(0));
        }
        let spec = p.spec.clone().map(|mut s| {
            s.cwd = told["cwd"].as_str().map(PathBuf::from).filter(|d| told["remote"].is_null() && d.is_dir());
            s.stdin = Some(told.to_string());
            s.env.extend([("COLUMNS".into(), w.to_string()), ("LINES".into(), h.to_string())]);
            s
        });
        let (tx, stop) = (self.tx.clone(), p.stop.clone());
        p.running = Some(tokio::spawn(async move {
            let r = match spec {
                Err(e) => Err(e),
                Ok(s) => match s.run(&stop).await {
                    Err(e) => Err(e.to_string()),
                    Ok(o) if o.success() => Ok(o.stdout),
                    Ok(o) => Err(format!("{} {}", o.status_line(), text::fit(o.stderr.trim(), 200))),
                },
            };
            let _ = tx.send(Msg::Bar(r));
        }));
    }

    pub(super) fn program_ended(&mut self, r: Result<String, String>) {
        let Some(p) = &mut self.bar.program else { return };
        p.running = None;
        p.due = p.setting.refresh_interval.map(|s| Instant::now() + Duration::from_secs(s));
        match r {
            Ok(out) => {
                p.lines = lines_of(&out, p.setting.padding);
                p.complained = false;
            }
            Err(why) => {
                // Old facts would look like new ones.
                p.lines.clear();
                if !std::mem::replace(&mut p.complained, true) {
                    let why = healix_core::redact::redact(&view::clean(why.trim()));
                    self.print(yellow(&self.app.lang.tf("status.failed", &[("why", &why)])));
                }
            }
        }
    }

    /// What the program is told, in the form that Claude Code uses. What is
    /// not known here is left out instead of invented, such as a cost without a price.
    fn facts(&self) -> Value {
        let i = &self.info;
        let n = |k: &str| i[k].as_u64();
        let model = i["model"].as_str().unwrap_or("");
        let dir = &i["workspace"];
        let mut v = json!({
            "hook_event_name": "Status",
            "session_id": i["id"],
            "cwd": dir,
            "model": {"id": model, "display_name": model.rsplit('/').next()},
            "workspace": {"current_dir": dir, "project_dir": dir, "added_dirs": []},
            "version": healix_core::brand::VERSION,
            "output_style": {"name": "default"},
            "cost": {},
            "context_window": {
                "total_input_tokens": n("input_tokens").unwrap_or(0),
                "total_output_tokens": n("output_tokens").unwrap_or(0),
                "context_window_size": n("context_window"),
                "used_percentage": null,
                "remaining_percentage": null,
                "current_usage": null,
            },
            "permission_mode": match (i["permission"].as_str(), i["accept_edits"] == true) {
                _ if self.plans() => "plan",
                // Nobody is asked, and nothing that changes something runs.
                (Some("read_only"), _) => "dontAsk",
                (Some("autonomous"), _) => "auto",
                (_, true) => "acceptEdits",
                _ => "default",
            },
            "healix": {
                "permission": i["permission"], "state": i["state"], "host": place(&self.kind), "queued": n("tasks_queued").unwrap_or(0),
                "processes": n("processes").unwrap_or(0), "clients": n("clients").unwrap_or(0),
                "cached_tokens": n("cached_tokens").unwrap_or(0), "context_tokens": n("context_tokens"),
            },
        });
        if i["named"] == true {
            v["session_name"] = i["name"].clone();
        }
        if let Some(b) = &self.bar.branch.name {
            v["healix"]["branch"] = json!(b);
        }
        if let Some(s) = self.step_facts() {
            v["healix"]["steps"] = s;
        }
        if let Kind::Remote(r) = &self.kind {
            v["remote"] = json!({ "name": r });
        }
        cost_facts(&mut v, &i["cost"]);
        if let Some(p) = self.context_used() {
            let p = p.round().clamp(0.0, 100.0) as u64;
            v["context_window"]["used_percentage"] = json!(p);
            v["context_window"]["remaining_percentage"] = json!(100 - p);
        }
        v
    }

    fn context_used(&self) -> Option<f64> {
        let used = self.info["context_tokens"].as_f64()?;
        let all = self.info["context_window"].as_f64().filter(|w| *w > 0.0)?;
        Some(used / all * 100.0)
    }

    pub(super) fn session_status(&self) {
        let host = place(&self.kind);
        let branch = self.bar.branch.name.clone();
        let lang = self.app.lang;
        let observer = self.mode != "interactive";
        let children = self.activity.active_children();
        self.query("session.get", json!({"session":self.id}), move |info, _| {
            let mut s = info.clone();
            s["host"] = json!(host);
            s["branch"] = json!(branch);
            let active = &s["auto_approve"];
            let mut mode = lang.t(permission(&s).0);
            if active.is_object() {
                mode.push_str(&format!(" · {}", lang.auto_scope(active)));
            }
            if observer {
                mode.push_str(&format!(" · {}", lang.t("chat.mode.observer")));
            }
            s["permission"] = mode.into();
            s["effort"] = json!(effort(lang, info));
            let mut out = view::fields(
                &s,
                &[
                    ("name", "Session"),
                    ("workspace", "Workspace"),
                    ("branch", "Branch"),
                    ("host", "Host"),
                    ("state", "Status"),
                    ("model", "Model"),
                    ("effort", "Effort"),
                    ("permission", "Permission"),
                    ("tasks", "Tasks"),
                    ("processes", "Processes"),
                    ("approvals", "Approvals"),
                    ("input_tokens", "Tokens in"),
                    ("cached_tokens", "From cache"),
                    ("output_tokens", "Tokens out"),
                ],
            );
            if let (Some(used), Some(total)) =
                (info["context_tokens"].as_u64(), info["context_window"].as_u64().filter(|n| *n > 0))
            {
                out += &format!(
                    "\n{}  {:.0}% ({used}/{total})",
                    lang.t("chat.context"),
                    used as f64 * 100.0 / total as f64
                );
            }
            if let Some(n) = info["changed_files"].as_u64() {
                let count = if n >= 1000 { "1000+".into() } else { n.to_string() };
                out += &format!("\n{}  {count} · /changes", lang.t("activity.changes"));
            }
            if children > 0 {
                out += &format!("\n{}  {children} · /agents", lang.t("activity.agents"));
            }
            if info["cost"].is_object() {
                out += &format!("\n{}  {}", lang.t("dash.col.cost"), healix_core::cost::display(&info["cost"], lang));
            }
            out += &format!("\n{}", dim(&lang.t("chat.status.more")));
            out
        });
    }

    fn item(&self, name: &str) -> Option<String> {
        let i = &self.info;
        let n = |k: &str| i[k].as_u64().unwrap_or(0);
        Some(match name {
            "mode" => {
                if self.mode != "interactive" {
                    return None;
                }
                let (key, warn) = permission(&self.info);
                let t = self.t(key);
                let key = dim(&format!(" ({})", self.t("chat.mode_key")));
                let t = match warn {
                    true => yellow(&t),
                    false if self.plans() => cyan(&t),
                    false => dim(&t),
                };
                let active = &i["auto_approve"];
                if active.is_object() {
                    let scope = self.t(if active["minutes"].as_u64().unwrap_or(0) > 0 {
                        "chat.auto_timed"
                    } else if active["bound"] == true {
                        "chat.auto_bound"
                    } else {
                        "chat.auto_next"
                    });
                    return Some(format!(
                        "{t}{key} · {scope} · {} {}",
                        self.t("browser.autoUses"),
                        active["uses"].as_u64().unwrap_or(0)
                    ));
                }
                format!("{t}{key}")
            }
            // What is usual needs no word.
            "state" if self.running.is_none() => match i["state"].as_str()? {
                "idle" | "running" | "completed" => return None,
                s => yellow(&view::clean(&self.app.lang.word("dash.state", s))),
            },
            "model" => {
                let mut name = view::cell(&i["model"]);
                if let Some(requested) = effort(self.app.lang, i) {
                    name += &format!(" · {requested}");
                }
                dim(&name)
            }
            "directory" => dim(&self.workspace()),
            "branch" => dim(&format!("git:{}", self.bar.branch.name.as_ref()?)),
            "context" => {
                let p = self.context_used()?;
                let t = format!("{} {p:.0}%", self.t("chat.context"));
                match p {
                    p if p >= 90.0 => red(&t),
                    p if p >= 70.0 => yellow(&t),
                    _ => dim(&t),
                }
            }
            "tokens" if n("input_tokens") + n("output_tokens") > 0 => {
                dim(&format!("↑{} ↓{}", short(n("input_tokens") as f64), short(n("output_tokens") as f64)))
            }
            "cache" if n("input_tokens") > 0 => {
                let p = n("cached_tokens") as f64 / n("input_tokens") as f64 * 100.0;
                dim(&format!("{} {p:.0}%", self.t("status.cache")))
            }
            "session" => dim(&view::cell(if i["title"].as_str().is_some_and(|t| !t.is_empty()) {
                &i["title"]
            } else {
                &i["name"]
            })),
            "host" => dim(&place(&self.kind)),
            "version" => dim(&format!("v{}", healix_core::brand::VERSION)),
            "work" => {
                let mut parts = vec![];
                if self.shells > 0 {
                    parts.push(cyan("!"));
                }
                for (k, t, least) in [
                    ("tasks_queued", "chat.queued", 1),
                    ("processes", "chat.processes", 1),
                    ("clients", "chat.clients", 2),
                ] {
                    if n(k) >= least {
                        parts.push(dim(&format!("{} {}", n(k), self.t(t))));
                    }
                }
                if parts.is_empty() {
                    return None;
                }
                parts.join(&dim(view::symbol(" · ", " | ")))
            }
            "hints" if self.editor.buf.is_empty() => dim(&self.t("chat.hints")),
            _ => return None,
        })
    }

    pub(super) fn footer(&self, width: usize) -> String {
        let mut items: Vec<&str> = self.bar.items.iter().map(String::as_str).collect();
        // That less is asked must not be hidden by a choice of looks, nor why
        // nothing is changed.
        if !items.contains(&"mode") && (permission(&self.info).1 || self.plans()) {
            items.insert(0, "mode");
        }
        let mut parts: Vec<(&str, String)> = items.into_iter().filter_map(|i| Some((i, self.item(i)?))).collect();
        let line = |parts: &[(&str, String)]| {
            format!(
                "  {}",
                parts.iter().map(|p| p.1.as_str()).collect::<Vec<_>>().join(&dim(view::symbol(" · ", " | ")))
            )
        };
        for least in LEAST {
            if text::width(&text::strip_ansi(&line(&parts))) <= width || parts.len() < 2 {
                break;
            }
            parts.retain(|p| p.0 != least);
        }
        let mut out = self.bar.program.as_ref().map(|p| p.lines.clone()).unwrap_or_default();
        if !parts.is_empty() {
            out.push(line(&parts));
        }
        out.join("\n")
    }
}

/// `/statusline`: choose the items, or set the program.
pub fn change(app: &App, what: &str) {
    if let Err(e) = wait(|| set(app, what)) {
        warn(red(&view::clean(&view::error(&e))));
    }
}

fn set(app: &App, what: &str) -> Result<()> {
    let t = |k: &str| app.lang.t(k);
    let done = |k: &str| say(dim(&t(k)));
    let program = |v: Value| app.edit_config(|doc| Ok(settings::set(doc, &["statusLine".into()], v)?));
    let items = |v: Value| app.edit_config(|doc| Ok(settings::set(doc, &settings::full_key("status_line.items"), v)?));
    match what {
        "" => {}
        "default" => {
            items(Value::Null)?;
            program(Value::Null)?;
            done("status.default");
            return Ok(());
        }
        "off" | "clear" | "delete" | "remove" => {
            program(Value::Null)?;
            done("status.off");
            return Ok(());
        }
        what => {
            let Some(command) = what.strip_prefix("command ").map(str::trim).filter(|c| !c.is_empty()) else {
                say(yellow(&t("status.usage")));
                return Ok(());
            };
            program(json!({"type": "command", "command": command}))?;
            say(dim(&app.lang.tf("status.program", &[("command", &view::clean(command))])));
            if Config::load(&app.paths.config_file())?.shared.status_line.is_none() {
                say(yellow(&t("status.no_hooks")));
            }
            return Ok(());
        }
    }
    let now = StatusLine::new(app);
    let mut about = String::new();
    if let Some(p) = &now.program {
        let command = view::clean(&p.setting.command);
        about = dim(&app.lang.tf("status.program", &[("command", &command)]));
        say(&about);
    }
    // Chosen ones first, in their order.
    let mut names: Vec<&str> =
        now.items.iter().filter_map(|i| STATUS_ITEMS.iter().find(|s| *s == i).copied()).collect();
    let chosen = names.len();
    names.extend(STATUS_ITEMS.iter().filter(|s| !now.items.iter().any(|i| i == *s)));
    let mut list: Vec<Item> = names
        .iter()
        .enumerate()
        .map(|(n, name)| Item { on: n < chosen, ..Item::new(*name, t(&format!("status.item.{name}"))) })
        .collect();
    let Picked::These(i) = arrange(&about, &t("status.title"), &t("status.keys"), &mut list)? else { return Ok(()) };
    let new: Vec<&str> = i.iter().map(|i| list[*i].label.as_str()).collect();
    let usual = StatusLineConfig::default().items;
    items(if new == usual { Value::Null } else { json!(new) })?;
    if new.is_empty() {
        done("status.none");
    }
    Ok(())
}

/// A selected effort is a preference. Unsupported models and a
/// per-request downgrade must never look like confirmed provider usage.
fn effort(lang: healix_core::Lang, i: &Value) -> Option<String> {
    if i["effort"].is_string() {
        let key = if i["effort_default"].is_string() { "chat.effort_requested" } else { "chat.effort_unconfirmed" };
        Some(lang.tf(key, &[("level", &view::cell(&i["effort"]))]))
    } else {
        i["effort_default"]
            .as_str()
            .map(|_| lang.tf("chat.effort_default", &[("level", &view::cell(&i["effort_default"]))]))
    }
}

/// Name of the permission mode, and whether it asks less than usual.
fn permission(info: &Value) -> (&'static str, bool) {
    match (info["permission"].as_str(), info["accept_edits"] == true) {
        _ if info["planning"] == true => ("chat.mode.plan", false),
        _ if info["auto_approve"].is_object() => ("chat.mode.auto", true),
        (Some("read_only"), _) => ("chat.mode.read_only", false),
        (Some("autonomous"), _) => ("chat.mode.autonomous", true),
        (Some("supervised"), _) => ("chat.mode.supervised", true),
        (_, true) => ("chat.mode.accept_edits", true),
        _ => ("chat.mode.ask", false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_colors_of_a_program_reach_the_terminal() {
        assert_eq!(colors_only("a\u{1b}[1;32mb\u{1b}[0mc"), "a\u{1b}[1;32mb\u{1b}[0mc");
        assert_eq!(colors_only("\u{1b}[2J\u{1b}[Hx\u{1b}[5Ay\u{7}\r"), "xy");
        assert_eq!(colors_only("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\!"), "link!");
        assert_eq!(colors_only("\u{1b}]0;title\u{7}한글\u{1b}"), "한글");
        for bad in ["\u{1b}[", "\u{1b}[3", "\u{1b}", "\u{1b}]", "\u{1b}한\u{1b}[글"] {
            assert!(!colors_only(bad).contains('\u{1b}'), "{bad:?}");
        }
        assert_eq!(lines_of("a\n\n", 1), ["   a"]);
        assert_eq!(lines_of(&"x\n".repeat(50), 0).len(), LINES);
        assert!(lines_of("  \n", 0).is_empty());
    }

    #[test]
    fn the_branch_is_read_without_git() {
        let d = tempfile::tempdir().unwrap();
        let (repo, tree) = (d.path().join("repo"), d.path().join("tree"));
        std::fs::create_dir_all(repo.join(".git/worktrees/tree")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/한글\n").unwrap();
        assert_eq!(branch(&repo.join("src/deep")).as_deref(), Some("feature/한글"));
        std::fs::write(repo.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
        assert_eq!(branch(&repo).as_deref(), Some("0123456"));
        std::fs::write(tree.join(".git"), "gitdir: ../repo/.git/worktrees/tree\n").unwrap();
        std::fs::write(repo.join(".git/worktrees/tree/HEAD"), "ref: refs/heads/\u{1b}[31mx\n").unwrap();
        assert_eq!(branch(&tree).as_deref(), Some("x"));
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/x\n  FAKE\tline\n").unwrap();
        assert_eq!(branch(&repo).as_deref(), Some("x"));
        #[cfg(windows)]
        {
            std::fs::write(tree.join(".git"), "gitdir: \\\\localhost\\share\\x\n").unwrap();
            assert_eq!(branch(&tree), None);
        }
        std::fs::write(tree.join(".git"), "nonsense").unwrap();
        assert_eq!(branch(&tree), None);
    }

    #[test]
    fn a_program_is_told_which_part_of_a_cost_is_estimated() {
        let told = |cost: Value| {
            let mut v = json!({"cost": {}, "healix": {}});
            cost_facts(&mut v, &cost);
            (v["cost"]["total_cost_usd"].clone(), v["healix"]["estimated_cost_usd"].clone())
        };
        let none = (Value::Null, Value::Null);
        // A daemon before 0.1.7 had only estimates.
        assert_eq!(told(json!({"amounts": {"USD": 2.0}, "unknown": 0, "unpriced": 0})), (json!(2.0), json!(2.0)));
        let new = |unknown: u64| json!({"amounts": {"USD": 2.5}, "unknown": unknown, "unpriced": 0, "reported": 1, "estimated": {"USD": 2.0}});
        assert_eq!(told(new(0)), (json!(2.5), json!(2.0)));
        assert_eq!(told(new(1)), none);
        let free = json!({"amounts": {"USD": 0.0}, "unknown": 0, "unpriced": 0, "reported": 3, "estimated": {}});
        assert_eq!(told(free), (json!(0.0), json!(0.0)));
        assert_eq!(told(Value::Null), none);
    }

    #[test]
    fn preferences_are_not_provider_confirmation() {
        let lang = healix_core::Lang::En;
        assert_eq!(effort(lang, &json!({})), None);
        assert_eq!(effort(lang, &json!({"effort_default":"medium"})).unwrap(), "default medium");
        assert_eq!(effort(lang, &json!({"effort_default":"medium", "effort":"high"})).unwrap(), "requested high");
        assert!(effort(lang, &json!({"effort":"low"})).unwrap().contains("support unknown"));
    }

    #[test]
    fn numbers_are_short() {
        let all = [0.0, 999.0, 1234.0, 12_345.0, 999_499.0, 1_234_567.0].map(short);
        assert_eq!(all, ["0", "999", "1.2k", "12k", "999k", "1.2M"]);
    }
}
