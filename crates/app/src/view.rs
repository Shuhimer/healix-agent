//! Text output: tables, details, relative times. Everything that came from a
//! server is stripped of terminal control sequences first.
use crate::markdown::cell_lines;
use healix_core::config::Theme;
use healix_core::i18n::Said;
pub use healix_core::i18n::screen;
use healix_core::{Lang, brand, parse_time, text};
use serde_json::Value;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

static THEME: AtomicU8 = AtomicU8::new(Theme::Auto as u8);
static ASCII: AtomicBool = AtomicBool::new(false);

pub fn appearance(theme: Theme, ascii: bool) {
    THEME.store(theme.resolved(&std::env::var("COLORFGBG").unwrap_or_default()) as u8, Ordering::Relaxed);
    ASCII.store(ascii, Ordering::Relaxed);
}

/// Only interface decorations use this. Never rewrite a person's text.
pub fn symbol(unicode: &'static str, ascii: &'static str) -> &'static str {
    if ASCII.load(Ordering::Relaxed) { ascii } else { unicode }
}

pub fn prompt() -> String {
    bold(symbol("›", ">"))
}

static COLOR: AtomicBool = AtomicBool::new(false);
pub fn set_color(on: bool) {
    COLOR.store(on, Ordering::Relaxed);
}
pub fn color() -> bool {
    COLOR.load(Ordering::Relaxed) && THEME.load(Ordering::Relaxed) != Theme::Mono as u8
}

pub fn paint(code: &str, s: &str) -> String {
    let theme = THEME.load(Ordering::Relaxed);
    let code = match code {
        "36" if theme == Theme::Light as u8 => "34",
        "33" if theme == Theme::Light as u8 => "35",
        "36" if theme == Theme::Dark as u8 => "96",
        "33" if theme == Theme::Dark as u8 => "93",
        "31" if theme == Theme::Dark as u8 => "91",
        "32" if theme == Theme::Dark as u8 => "92",
        _ => code,
    };
    if color() && !s.is_empty() { format!("\x1b[{code}m{s}\x1b[0m") } else { s.into() }
}
pub fn dim(s: &str) -> String {
    paint("2", s)
}
pub fn bold(s: &str) -> String {
    paint("1", s)
}
pub fn red(s: &str) -> String {
    paint("31", s)
}
pub fn green(s: &str) -> String {
    paint("32", s)
}
pub fn yellow(s: &str) -> String {
    paint("33", s)
}
pub fn cyan(s: &str) -> String {
    paint("36", s)
}

/// A text of ours in the language of the screen.
pub fn t(key: &str) -> String {
    screen().t(key)
}
pub fn tf(key: &str, args: &[(&str, &str)]) -> String {
    screen().tf(key, args)
}
/// A label of ours.
pub fn screen_word(label: &str) -> String {
    screen().word("label", label)
}
/// An error as people are told of it.
pub fn error(e: &anyhow::Error) -> String {
    let all = format!("{e:#}");
    let lang = screen();
    if let Some(config) = e.downcast_ref::<healix_core::config::ConfigError>() {
        return all.replace(&config.to_string(), &config.text(lang));
    }
    if let Some(said) = e.downcast_ref::<Said>() {
        return all.replace(&said.to_string(), &said.text(lang));
    }
    if let Some(c) = e.downcast_ref::<healix_client::ConnectError>() {
        return all.replace(&c.message, &c.text(lang));
    }
    match e.downcast_ref::<healix_client::RpcError>() {
        Some(r) => all.replace(&r.message, &r.text(lang)),
        None => all,
    }
}

/// Make external text safe to print. Newlines and tabs stay.
pub fn clean(s: &str) -> String {
    text::strip_ansi(s).chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}
/// One value on one line.
pub fn cell(v: &Value) -> String {
    let s = match v {
        Value::Null => return "-".into(),
        Value::String(s) => clean(s),
        Value::Bool(b) => screen().word("said", if *b { "yes" } else { "no" }),
        Value::Array(a) => a.iter().map(cell).collect::<Vec<_>>().join(", "),
        v => v.to_string(),
    };
    let s = s.replace(['\n', '\t'], " ");
    if s.is_empty() { "-".into() } else { s }
}

/// All of a text on lines of its own that are not wider than the terminal, so
/// that nothing is cut and nothing in it looks like words of ours.
pub fn block(s: &str, max: usize) -> String {
    barred(&text::visible(s), max)
}
/// The same for a text that the daemon has made visible already.
fn barred(s: &str, max: usize) -> String {
    let room = max.saturating_sub(5).max(10);
    let (mut out, mut line, mut used) = (String::new(), String::new(), 0);
    let mut end = |line: &mut String| out.push_str(&format!("\n  │ {}", std::mem::take(line)));
    for c in s.chars() {
        let mut b = [0; 4];
        let w = text::width(c.encode_utf8(&mut b));
        if c == '\n' || used + w > room {
            end(&mut line);
            used = 0;
        }
        if c != '\n' {
            line.push(c);
            used += w;
        }
    }
    end(&mut line);
    out
}

thread_local! {
    static WIDTH: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}
/// What `f` makes for a terminal of so many columns, whatever this one has.
pub fn at_width<T>(cols: usize, f: impl FnOnce() -> T) -> T {
    struct Back(Option<usize>);
    impl Drop for Back {
        fn drop(&mut self) {
            WIDTH.set(self.0);
        }
    }
    let _back = Back(WIDTH.replace(Some(cols)));
    f()
}
pub fn width() -> usize {
    if let Some(w) = WIDTH.get() {
        return w;
    }
    crossterm::terminal::size().map_or(100, |(w, _)| usize::from(w)).max(20)
}

/// Columns padded by display width; the widest text column gives way when the
/// terminal is too narrow. In a terminal its text goes on in further lines,
/// elsewhere it is cut.
pub fn table(head: &[&str], rows: &[Vec<String>], max: usize) -> String {
    let terminal = std::io::stdout().is_terminal() && crossterm::terminal::size().is_ok_and(|(columns, _)| columns > 0);
    laid_out(head, rows, max, terminal)
}

/// The least room for text that goes on in further lines.
const READABLE: usize = 14;

fn laid_out(head: &[&str], rows: &[Vec<String>], max: usize, terminal: bool) -> String {
    if rows.is_empty() {
        return dim(&t("said.no_rows"));
    }
    let head: Vec<String> = head.iter().map(|h| screen().word("col", h)).collect();
    let mut w: Vec<usize> = head.iter().map(|h| text::width(h)).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            w[i] = w[i].max(text::width(&text::strip_ansi(c)));
        }
    }
    let natural = w.clone();
    while w.iter().sum::<usize>() + 2 * (w.len() - 1) > max {
        let Some(i) = (0..w.len()).max_by_key(|i| w[*i]).filter(|i| w[*i] > 8) else { break };
        w[i] -= 1;
    }
    // One column of text may go on below. Names would be broken in the middle,
    // and columns of a few letters make a list that nobody can read.
    let narrower: Vec<usize> = (0..w.len()).filter(|i| w[*i] < natural[*i]).collect();
    let wraps = terminal && matches!(narrower[..], [i] if w[i] >= READABLE);
    let line = |cells: &[String]| {
        let mut s = String::new();
        for (i, c) in cells.iter().enumerate() {
            let plain = text::strip_ansi(c);
            let c = if text::width(&plain) > w[i] { text::fit(&plain, w[i]) } else { c.clone() };
            let pad = w[i].saturating_sub(text::width(&text::strip_ansi(&c)));
            s.push_str(&c);
            if i + 1 < cells.len() {
                s.push_str(&" ".repeat(pad + 2));
            }
        }
        s
    };
    // The lines of one row. Only a table that wraps has more than one.
    let lines = |cells: &[String]| -> Vec<String> {
        if !wraps {
            return vec![line(cells)];
        }
        let c: Vec<Vec<String>> = cells.iter().enumerate().map(|(i, c)| cell_lines(c, w[i])).collect();
        (0..c.iter().map(Vec::len).max().unwrap_or(1))
            .map(|k| {
                let part: Vec<String> = c.iter().map(|c| c.get(k).cloned().unwrap_or_default()).collect();
                line(&part).trim_end().to_string()
            })
            .collect()
    };
    let head: Vec<String> = lines(&head).iter().map(|l| dim(l)).collect();
    let body: Vec<Vec<String>> = rows.iter().map(|r| lines(r)).collect();
    // There are no lines around the cells, so an empty one is what shows where
    // a row of several ends.
    let tall = head.len() > 1 || body.iter().any(|r| r.len() > 1);
    let between = if tall { "\n\n" } else { "\n" };
    let body: Vec<String> = body.iter().map(|r| r.join("\n")).collect();
    format!("{}{between}{}", head.join("\n"), body.join(between))
}

/// A prompt command, with the words of the ones that are built in translated.
pub fn command(c: &Value) -> Value {
    let lang = screen();
    let mut c = c.clone();
    let name = c["name"].as_str().unwrap_or("").to_string();
    if c["source"] != "built-in" || lang == healix_core::Lang::En {
        return c;
    }
    for (field, key) in [("description", format!("command.{name}.about")), ("hint", format!("command.{name}.hint"))] {
        let word = lang.t(&key);
        if word != key {
            c[field] = word.into();
        }
    }
    c["source"] = lang.t("command.built_in").into();
    c
}

/// `key  value` lines for the given fields that are present.
pub fn fields(v: &Value, keys: &[(&str, &str)]) -> String {
    let keys: Vec<(&str, String)> = keys.iter().map(|(k, l)| (*k, screen().word("label", l))).collect();
    let w = keys.iter().map(|(_, l)| healix_core::text::width(l)).max().unwrap_or(0);
    keys.iter()
        .filter(|(k, _)| !v[*k].is_null() && v[*k] != "" && !v[*k].as_array().is_some_and(|a| a.is_empty()))
        .map(|(k, l)| {
            let x = if matches!(*k, "reach" | "source" | "scope") {
                screen().word("cell", &cell(&v[*k]))
            } else if *k == "when" {
                when(&cell(&v[*k]))
            } else if matches!(*k, "activity" | "operation") {
                match v["state"].as_str() {
                    Some(wait @ ("waiting_for_approval" | "waiting_for_input")) => screen().activity(wait),
                    _ => screen().activity(&cell(&v[*k])),
                }
            } else if *k == "state" || *k == "status" {
                screen().word("dash.state", &cell(&v[*k]))
            } else if k.ends_with("_at") || *k == "at" {
                format!("{} ({})", cell(&v[*k]), ago(&v[*k]))
            } else {
                cell(&v[*k])
            };
            let pad = " ".repeat(w - healix_core::text::width(l));
            format!("{}  {x}", dim(&format!("{l}{pad}")))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether commands are limited, and to what. `v` is what
/// `PolicyEngine::sandbox_status` says, perhaps on another computer.
pub fn sandbox(v: &Value, lang: Lang) -> String {
    let say = |key: &str, args: &[(&str, &str)]| lang.tf(&format!("sandbox.{key}"), args);
    let text = |v: &Value| clean(v.as_str().unwrap_or(""));
    let dirs = |k: &str| v[k].as_array().into_iter().flatten().map(text).collect::<Vec<_>>();
    match v["state"].as_str() {
        Some(state @ ("refused" | "without")) => {
            let args: Vec<(&str, String)> =
                v["why"]["args"].as_object().into_iter().flatten().map(|(k, v)| (k.as_str(), text(v))).collect();
            let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let why = match v["why"]["key"].as_str().filter(|k| k.starts_with("e.sandbox_")) {
                Some(k) if lang.t(k) != k => lang.tf(k, &args),
                _ => text(&v["why"]["text"]),
            };
            say(state, &[("why", &why)])
        }
        Some("on") => {
            let mut write = dirs("write");
            write.push(say("temporary", &[]));
            let network = say(if v["network"] == true { "network_on" } else { "network_off" }, &[]);
            let on = [("means", text(&v["means"])), ("write", write.join(", ")), ("network", network)];
            let mut out = vec![say("on", &on.each_ref().map(|(k, v)| (*k, v.as_str())))];
            for (k, missing) in [("signals", "no_signals"), ("devices", "no_devices")] {
                if v[k] == false {
                    out.push(say(missing, &[]));
                }
            }
            let closed = dirs("closed");
            if !closed.is_empty() {
                let (dirs, why) = (closed.join(", "), dirs("closed_by").join(", "));
                // An earlier version does not say why.
                out.push(match &why[..] {
                    "" => say("closed", &[("dirs", &dirs)]),
                    _ => say("closed_by", &[("dirs", &dirs), ("why", &why)]),
                });
            }
            out.join("; ")
        }
        _ => say("off", &[]),
    }
}

pub fn secs(n: i64) -> String {
    match n {
        ..0 => "0s".into(),
        0..=59 => format!("{n}s"),
        60..=3599 => format!("{}m{:02}s", n / 60, n % 60),
        3600..=86399 => format!("{}h{:02}m", n / 3600, n % 3600 / 60),
        _ => format!("{}d{:02}h", n / 86400, n % 86400 / 3600),
    }
}
/// Age of a time, or the time until it.
pub fn ago(v: &Value) -> String {
    let Some(t) = v.as_str().and_then(parse_time) else { return "-".into() };
    let s = (chrono::Utc::now() - t).num_seconds();
    if s < -1 { tf("said.in", &[("time", &secs(-s))]) } else { tf("said.ago", &[("time", &secs(s))]) }
}
/// A state of the protocol, in its colour.
pub fn state(s: &str) -> String {
    let word = screen().word("dash.state", s);
    let s = match s {
        "running" | "completed" | "ok" | "resolved" | "approved" | "settled" | "healthy" | "connected" => green(s),
        "failed" | "interrupted" | "denied" | "critical" | "unavailable" | "firing" => red(s),
        "waiting_for_input" | "waiting_for_approval" | "pending" | "paused" | "retrying" | "recovering" | "open" => {
            yellow(s)
        }
        "archived" | "stopped" | "cancelled" | "disabled" => dim(s),
        _ => s.into(),
    };
    if word == text::strip_ansi(&s) { s } else { s.replace(&text::strip_ansi(&s), &word) }
}
pub fn severity(s: &str) -> String {
    match s {
        "P0" | "P1" => red(s),
        "P2" => yellow(s),
        _ => s.into(),
    }
}
pub fn short(id: &Value) -> String {
    let s = id.as_str().unwrap_or("-");
    // One such as `agent_1552fb` is short as it is.
    if s.len() <= 12 {
        return s.into();
    }
    // The last characters of a time-ordered id are the random ones.
    s.char_indices().rev().nth(7).map_or(s, |(i, _)| &s[i..]).into()
}

fn rows(v: &Value, f: impl Fn(&Value) -> Vec<String>) -> Vec<Vec<String>> {
    v.as_array().into_iter().flatten().map(f).collect()
}

pub fn sessions(v: &Value) -> String {
    let r = rows(v, |s| {
        let doing = match (s["activity"].as_str(), s["tool"].as_str()) {
            (Some(a), Some(t)) if !t.is_empty() => format!("{a} ({t})"),
            (Some(a), _) if !a.is_empty() => a.into(),
            _ => "-".into(),
        };
        vec![
            short(&s["id"]),
            cell(&s["name"]),
            text::fit(&cell(&s["title"]), 40),
            state(s["state"].as_str().unwrap_or("-")),
            clean(&doing),
            cell(&s["model"]),
            cell(&s["tasks"]),
            cell(&s["clients"]),
            ago(&s["updated_at"]),
            cell(&s["workspace"]),
        ]
    });
    table(
        &["ID", "NAME", "TITLE", "STATUS", "ACTIVITY", "MODEL", "TASKS", "CLIENTS", "UPDATED", "WORKSPACE"],
        &r,
        width(),
    )
}

pub fn tasks(v: &Value) -> String {
    let r = rows(v, |t| {
        vec![
            short(&t["id"]),
            state(if t["limit_kind"].is_string() { "limited" } else { t["state"].as_str().unwrap_or("-") }),
            cell(&t["session_name"]),
            cell(&t["title"]),
            cell(&t["priority"]),
            cell(&t["operation"]),
            ago(&t["created_at"]),
        ]
    });
    table(&["ID", "STATUS", "SESSION", "TITLE", "PRIORITY", "NOW", "CREATED"], &r, width())
}

pub fn task(t: &Value) -> String {
    let mut s = fields(
        t,
        &[
            ("id", "Task"),
            ("title", "Title"),
            ("state", "Status"),
            ("recovery", "Recovery"),
            ("session_name", "Session"),
            ("origin", "Origin"),
            ("priority", "Priority"),
            ("operation", "Now"),
            ("attempt", "Attempt"),
            ("depends_on", "Depends on"),
            ("labels", "Labels"),
            ("not_before", "Not before"),
            ("deadline", "Deadline"),
            ("created_at", "Created"),
            ("started_at", "Started"),
            ("finished_at", "Finished"),
            ("steps", "Steps"),
            ("input_tokens", "Tokens in"),
            ("output_tokens", "Tokens out"),
        ],
    );
    if t["pending_save"] == true {
        s.push_str(&format!("\n\n{}", yellow(&screen().t("progress.pending_save"))));
    }
    if let Some(left) = screen().left_over(t) {
        s.push_str(&format!("\n\n{}", yellow(&left)));
    }
    for (k, l) in [("prompt", "Prompt"), ("result", "Result"), ("error", "Error")] {
        if let Some(x) = t[k].as_str().filter(|x| !x.is_empty()) {
            let shown = if k == "error" {
                screen().task_limit(t["limit_kind"].as_str().unwrap_or("")).unwrap_or_else(|| clean(x))
            } else {
                clean(x)
            };
            s.push_str(&format!("\n\n{}\n{}", bold(&screen().word("label", l)), shown));
        }
    }
    for command in t["interrupted_commands"].as_array().into_iter().flatten() {
        let key = match command["state"].as_str() {
            Some("running") => "ops.interrupted_running",
            Some("gone") => "ops.interrupted_gone",
            _ => "ops.interrupted_unknown",
        };
        let message = screen().tf(
            key,
            &[
                ("pid", &cell(&command["pid"])),
                ("command", &cell(&command["command"])),
                ("task", &cell(&t["id"])),
                ("id", &cell(&command["id"])),
            ],
        );
        s.push_str(&format!("\n\n{}", yellow(&message)));
    }
    if let Some(c) = t["children"].as_array().filter(|c| !c.is_empty()) {
        s.push_str(&format!("\n\n{}", bold(&screen().word("label", "Subtasks"))));
        for c in c {
            s.push_str(&format!(
                "\n{}  {}  {}",
                short(&c["id"]),
                state(c["state"].as_str().unwrap_or("")),
                cell(&c["title"])
            ));
        }
    }
    s
}

pub fn session(s: &Value) -> String {
    let mut out = fields(
        s,
        &[
            ("name", "Session"),
            ("id", "Id"),
            ("description", "Description"),
            ("state", "Status"),
            ("activity", "Activity"),
            ("tool", "Tool"),
            ("kind", "Kind"),
            ("profile", "Profile"),
            ("permission", "Permission"),
            ("model", "Model"),
            ("effort", "Effort"),
            ("workspace", "Workspace"),
            ("priority", "Priority"),
            ("labels", "Labels"),
            ("parent_id", "Parent"),
            ("incident_id", "Incident"),
            ("tasks", "Tasks"),
            ("approvals", "Approvals"),
            ("processes", "Processes"),
            ("clients", "Clients"),
            ("controller", "Controller"),
            ("input_tokens", "Tokens in"),
            ("cached_tokens", "From cache"),
            ("output_tokens", "Tokens out"),
            ("created_at", "Created"),
            ("updated_at", "Updated"),
            ("objective", "Objective"),
        ],
    );
    let lang = screen();
    let counts = lang.attempt_counts(s);
    if !counts.is_empty() {
        out.push_str(&format!("\n{counts}"));
    }
    if s["cost"].is_object() {
        out.push_str(&format!("\n{}  {}", dim(&lang.t("dash.col.cost")), healix_core::cost::display(&s["cost"], lang)));
    }
    if let Some(t) = s["recent_tasks"].as_array().filter(|t| !t.is_empty()) {
        out.push_str(&format!(
            "\n\n{}\n{}",
            bold(&screen().word("label", "Recent tasks")),
            tasks(&Value::Array(t.clone()))
        ));
    }
    if let Some(t) = s["steps"].as_array().filter(|t| !t.is_empty()) {
        out.push_str(&format!("\n\n{}", bold(&screen().word("label", "Plan"))));
        for t in t {
            out.push_str(&format!("\n{}  {}", state(t["status"].as_str().unwrap_or("")), cell(&t["title"])));
        }
    }
    out
}

pub fn approvals(v: &Value) -> String {
    let r = rows(v, |a| {
        vec![
            short(&a["id"]),
            state(a["status"].as_str().unwrap_or("")),
            cell(&a["risk"]),
            cell(&a["session_name"]),
            cell(&a["context"]["summary"]),
            ago(&a["requested_at"]),
            ago(&a["expires_at"]),
        ]
    });
    table(&["ID", "STATUS", "RISK", "SESSION", "ACTION", "REQUESTED", "EXPIRES"], &r, width())
}

fn covers(g: &Value) -> String {
    match g["similar"].as_str() {
        Some(s) => clean(s),
        None => cell(&g["summary"]),
    }
}
/// The words for an approval in advance are not those of one request.
fn grant_state(s: &str) -> String {
    let word = screen().word("grant.state", s);
    state(s).replace(&screen().word("dash.state", s), &word)
}
fn until(g: &Value) -> String {
    match g["until"].as_str() {
        Some("work") => t("said.work ends"),
        Some("withdrawn") | None => t("said.withdrawn"),
        _ => ago(&g["until"]),
    }
}

/// What is approved in advance, and the lists that wait.
pub fn grants(v: &Value) -> String {
    let r = rows(&v["grants"], |g| {
        vec![
            short(&g["id"]),
            grant_state(g["status"].as_str().unwrap_or("")),
            cell(&g["risk"]),
            covers(g),
            until(g),
            match g["reach"].as_str() {
                Some("workspace") => t("said.directory"),
                Some("subagents") => tf("said.with_agents", &[("session", &cell(&g["session_name"]))]),
                _ => cell(&g["session_name"]),
            },
            screen().word("cell", &cell(&g["source"])),
            cell(&g["uses"]),
        ]
    });
    let head = ["ID", "STATUS", "RISK", "APPROVED", "UNTIL", "FOR", "FROM", "USED"];
    let mut out = vec![table(&head, &r, width())];
    out.extend(v["waiting"].as_array().into_iter().flatten().map(proposed));
    out.join("\n\n")
}

/// What an operation does beside its summary, one argument after the other.
/// Nothing if the daemon does not say it.
pub fn details(i: &Value) -> Option<Vec<String>> {
    let one = |d: &Value| format!("{} = {}", cell(&d["name"]), clean(d["text"].as_str().unwrap_or("")));
    Some(i["details"].as_array()?.iter().map(one).collect())
}
/// All of it for people, below the summary, and why it may not be enough.
pub fn beside(i: &Value, lang: Lang, width: usize) -> String {
    let mut out = String::new();
    match details(i) {
        Some(all) => out.extend(all.iter().map(|d| barred(d, width))),
        None => out.push_str(&format!("\n     {}", yellow(&lang.t("grant.details_missing")))),
    }
    let cut: u64 = i["details"].as_array().into_iter().flatten().filter_map(|d| d["left_out"].as_u64()).sum();
    if cut > 0 {
        out.push_str(&format!("\n     {}", yellow(&lang.tf("grant.left_out", &[("n", &cut.to_string())]))));
    }
    if i["whole"] == false {
        out.push_str(&format!("\n     {}", yellow(&lang.t("grant.not_whole"))));
        if let Some(id) = i["approval"].as_str() {
            let command = format!("{} approval show {}", healix_core::brand::BIN_NAME, clean(id));
            out.push_str(&format!("\n     {}", yellow(&lang.tf("grant.show_whole", &[("command", &command)]))));
        }
    }
    if i["loads"] == true {
        out.push_str(&format!("\n     {}", yellow(&lang.t("grant.loads"))));
    }
    out
}

pub fn proposed(l: &Value) -> String {
    let r = rows(&l["items"], |i| {
        vec![
            cell(&i["n"]),
            cell(&i["risk"]),
            format!("{}{}", cell(&i["summary"]), if i["loads"] == true { " *" } else { "" }),
            cell(&i["similar"]),
            if i["approval"].is_null() { String::new() } else { t("said.waiting") },
            screen().reason(&cell(&i["why"])),
        ]
    });
    let mut t = table(&["#", "RISK", "ACTION", "SIMILAR", "NOW", "AGENT SAYS"], &r, width());
    if l["items"].as_array().into_iter().flatten().any(|i| i["loads"] == true) {
        t.push_str(&format!("\n{}", yellow(&screen().t("grant.loads_note"))));
    }
    // The table may cut what is long, and has no room for the arguments.
    for i in l["items"].as_array().into_iter().flatten() {
        let more = beside(i, screen(), width());
        let summary = clean(i["summary"].as_str().unwrap_or(""));
        if !more.is_empty() || text::width(&summary) > width() / 3 {
            t.push_str(&format!("\n{}. {summary}{more}", i["n"]));
        }
    }
    format!("{}\n{t}", bold(&tf("grant.list_title", &[("id", &short(&l["id"]))])))
}

pub fn grant(g: &Value) -> String {
    let mut g = g.clone();
    if let Some(s) = g["status"].as_str() {
        g["status"] = screen().word("grant.state", s).into();
    }
    g["approved"] = covers(&g).into();
    g["until"] = until(&g).into();
    fields(
        &g,
        &[
            ("id", "Approval"),
            ("status", "Status"),
            ("approved", "Covers"),
            ("summary", "Given for"),
            ("risk", "Risk up to"),
            ("until", "Until"),
            ("reach", "Reach"),
            ("workspace", "Directory"),
            ("source", "From"),
            ("granted_by", "Given by"),
            ("created_at", "Given"),
            ("uses", "Used"),
            ("last_used", "Last used"),
            ("withdrawn_by", "Withdrawn by"),
        ],
    )
}

/// An operation that somebody is about to approve in advance.
pub fn operation(o: &Value, similar: bool) -> String {
    let mut o = o.clone();
    if let Some(r) = o["reason"].as_str() {
        o["reason"] = screen().reason(r).into();
    }
    let o = &o;
    let mut s = fields(o, &[("summary", "Action"), ("risk", "Risk"), ("reason", "Reason"), ("workspace", "Directory")]);
    s.push_str(&beside(o, screen(), width()));
    if similar {
        s.push_str(&format!("\n{}", yellow(&tf("grant.covers_all", &[("similar", &cell(&o["similar"]))]))));
    }
    if o["loads"] == true {
        s.push_str(&format!("\n{}", yellow(&t("grant.loads_until"))));
    }
    s
}

pub fn grant_report(v: &Value) -> String {
    let part = |title: &str, list: &Value, last: &str, key: &str| {
        let r = rows(list, |e| {
            vec![
                cell(&e["risk"]),
                state(e["status"].as_str().unwrap_or("")),
                cell(&e["summary"]),
                ago(if e["started_at"].is_null() { &e["requested_at"] } else { &e["started_at"] }),
                if key == "grant_id" { short(&e[key]) } else { cell(&e[key]) },
            ]
        });
        let n = list.as_array().map_or(0, Vec::len);
        format!(
            "{}\n{}",
            bold(&format!("{}: {n}", screen().word("said", title))),
            table(&["RISK", "STATUS", "ACTION", "WHEN", last], &r, width())
        )
    };
    [
        part("Ran by an approval in advance", &v["ran"], "APPROVAL", "grant_id"),
        part("Waits for approval", &v["waiting"], "REASON", "reason"),
        part("Not done, because it was not approved", &v["not_done"], "BY", "decided_by"),
    ]
    .join("\n\n")
}

pub fn requester(a: &Value, lang: Lang) -> String {
    let child = a["context"]["caller"]["subagent"] == true || a["agent_id"].is_string();
    let name = lang.t(if child { "approval.child" } else { "approval.main" });
    if child {
        let mut parts = vec![name];
        parts.extend([&a["agent_role"], &a["agent_id"]].into_iter().filter(|v| v.is_string()).map(cell));
        parts.join(" ")
    } else {
        name
    }
}

/// Everything a person needs to decide.
pub fn approval(a: &Value, lang: healix_core::Lang) -> String {
    let c = &a["context"];
    let mut flat = a.clone();
    flat["requester"] = requester(a, lang).into();
    flat["scope"] = lang.t(if c["rememberable"] == true { "approval.session" } else { "approval.once" }).into();
    for k in ["summary", "workspace", "user", "why", "reason_detail", "kubernetes_context", "impact"] {
        if !c[k].is_null() {
            flat[k] = c[k].clone();
        }
    }
    if let Some(r) = a["reason"].as_str() {
        flat["reason"] = lang.reason(r).into();
    }
    if let Some(s) = a["status"].as_str() {
        flat["status"] = lang.word("dash.state", s).into();
    }
    let labels: Vec<(&str, String)> = [
        "id",
        "status",
        "hostname",
        "server_id",
        "session_name",
        "requester",
        "scope",
        "workspace",
        "user",
        "kubernetes_context",
        "tool",
        "summary",
        "risk",
        "reason",
        "why",
        "impact",
        "requested_at",
        "expires_at",
        "decided_by",
    ]
    .into_iter()
    .map(|k| (k, lang.t(&format!("approval.field.{k}"))))
    .collect();
    let mut s = fields(&flat, &labels.iter().map(|(k, l)| (*k, l.as_str())).collect::<Vec<_>>());
    s.push_str(&format!(
        "\n{}\n{}",
        dim(&lang.t("approval.field.args")),
        clean(&serde_json::to_string_pretty(&a["args"]).unwrap_or_default())
    ));
    s
}

/// The version to show where a program talks to a daemon: with the daemon of
/// this computer that of the program, which is what an update changes; with a
/// remote host that of its daemon. The other one is named if it differs.
pub fn versions(lang: Lang, remote: bool, own: &str, daemon: &str) -> String {
    let (first, other, key) = match remote {
        true => (daemon, own, "version.with_program"),
        false => (own, daemon, "version.with_daemon"),
    };
    if daemon.is_empty() || daemon == own {
        return own.into();
    }
    lang.tf(key, &[("version", &clean(first)), ("other", &clean(other))])
}

pub(crate) fn writer_status(lang: Lang, storage: &Value) -> String {
    let count = |k: &str| storage[k].as_u64().map_or_else(|| "-".to_string(), |n| n.to_string());
    let mut status = lang.tf(
        "said.writer_status",
        &[
            ("pending", &count("pending")),
            ("outcomes", &count("pending_outcomes")),
            ("age", &count("oldest_pending_ms")),
            ("recovery", &count("recovery_required")),
            (
                "pressure",
                &lang.t(match storage["pressure"].as_str() {
                    Some("critical") => "said.disk_critical",
                    Some("conserve") => "said.disk_conserve",
                    Some("warn") => "said.disk_warn",
                    Some("normal") => "said.disk_normal",
                    _ => "said.disk_unknown",
                }),
            ),
            ("busy", &count("busy")),
            ("wait", &count("max_write_wait_us")),
        ],
    );
    if storage["waiting_writes"].is_u64() {
        status.push_str(" · ");
        status.push_str(&lang.tf(
            "said.writer_pressure",
            &[
                ("waitingWrites", &count("waiting_writes")),
                ("longestWrite", &count("oldest_write_wait_ms")),
                ("activeWrite", &count("active_write_ms")),
                ("writeFailures", &count("write_failure_ms")),
                ("lastWrite", &count("last_write_ms")),
                ("walBytes", &count("wal_bytes")),
                ("walProgress", &count("checkpointed_frames")),
                ("walFrames", &count("wal_frames")),
                ("walAge", &count("wal_sample_ms")),
            ],
        ));
    }
    status
}

pub fn daemon(v: &Value, remote: bool) -> String {
    let r = &v["resources"];
    let ran = v["version"].as_str().unwrap_or("").to_string();
    let mut shown = v.clone();
    if !ran.is_empty() {
        shown["version"] = versions(screen(), remote, brand::VERSION, &ran).into();
    }
    // Also not left out: nobody should take it for healthy.
    if v.get("healthy").is_some_and(Value::is_null) {
        shown["healthy"] = t("daemon.not_checked_yet").into();
    }
    let mut s = fields(
        &shown,
        &[
            ("hostname", "Host"),
            ("server_id", "Daemon"),
            ("version", "Version"),
            ("mode", "Mode"),
            ("pid", "Process"),
            ("user", "Account"),
            ("os", "OS"),
            ("arch", "Arch"),
            ("model", "Model"),
            ("started_at", "Started"),
            ("clients", "Clients"),
            ("running_tasks", "Running tasks"),
            ("safe_mode", "Safe mode"),
            ("paused", "Emergency pause"),
            ("healthy", "Healthy"),
        ],
    );
    if !r.is_null() {
        s.push_str(&format!(
            "\n{}  {}",
            dim(&screen().word("label", "Resources")),
            tf(
                "said.resources",
                &[
                    ("cpu", &cell(&r["host"]["cpu_percent"])),
                    ("memory", &cell(&r["host"]["memory_percent"])),
                    ("disk", &cell(&r["host"]["disk_percent"])),
                    ("own", &cell(&r["daemon"]["rss_mb"])),
                ]
            )
        ));
    }
    let storage = &v["storage"];
    if storage["pending_outcomes"].is_u64() {
        s.push('\n');
        s.push_str(&writer_status(screen(), storage));
    }
    // A newer daemon is no reason to put the older program in its place.
    if !remote && healix_core::version::newer(brand::version(), &ran) {
        let n = screen().tf("update.daemon_old", &[("program", brand::BIN_NAME)]);
        s.push_str(&format!("\n{}", yellow(&n)));
    }
    s
}

/// When a schedule runs, which the daemon writes as `every 60s` or `at TIME`.
fn when(s: &str) -> String {
    let secs = s.strip_prefix("every ").and_then(|s| s.strip_suffix('s'));
    match (secs, s.strip_prefix("at ")) {
        (Some(n), _) => tf("cell.every", &[("seconds", n)]),
        (_, Some(at)) => tf("cell.at", &[("time", at)]),
        _ => s.to_string(),
    }
}

/// A measured number, with so many digits after the point.
fn rounded(v: &Value, digits: usize) -> String {
    v.as_f64().map_or_else(|| cell(v), |n| format!("{n:.digits$}"))
}

/// A table of the listed keys, for simple lists.
pub fn list(v: &Value, cols: &[(&str, &str)]) -> String {
    let r = rows(v, |x| {
        cols.iter()
            .map(|(k, _)| match *k {
                "id" => short(&x[*k]),
                "state" | "status" | "health" => state(x[*k].as_str().unwrap_or("-")),
                "scope" | "source" | "covers" | "reach" => screen().word("cell", &cell(&x[*k])),
                "when" => when(&cell(&x[*k])),
                "severity" => severity(x[*k].as_str().unwrap_or("-")),
                k if k.ends_with("_at") || k == "at" || k == "next_run" || k == "last_run" => ago(&x[k]),
                "latency_ms" => rounded(&x[*k], 0),
                "tokens_per_sec" => rounded(&x[*k], 1),
                "interval_secs" => x[*k].as_u64().map_or("-".into(), |n| format!("{n}s")),
                k => cell(k.split('.').fold(x, |v, k| &v[k])),
            })
            .collect()
    });
    table(&cols.iter().map(|(_, l)| *l).collect::<Vec<_>>(), &r, width())
}

/// Usage per day and model. An amount that is cut looks like a smaller one, or
/// hides that it is an estimate, so without room for it as a column it goes
/// below the table as a whole.
pub fn usage(v: &Value, lang: Lang) -> String {
    let mut v = v.clone();
    for row in v.as_array_mut().into_iter().flatten() {
        row["amount"] = healix_core::cost::display(&row["cost"], lang).into();
    }
    let title = lang.t("dash.col.cost");
    let cols = [
        ("day", "DAY"),
        ("model", "MODEL"),
        ("requests", "REQUESTS"),
        ("input", "TOKENS IN"),
        ("cached", "FROM CACHE"),
        ("output", "TOKENS OUT"),
        ("amount", &title),
    ];
    let whole = at_width(usize::MAX, || list(&v, &cols));
    if whole.lines().all(|l| text::width(&text::strip_ansi(l)) <= width()) {
        return whole;
    }
    let mut out = format!("{}\n\n{}", list(&v, &cols[..6]), dim(&title));
    for row in v.as_array().into_iter().flatten() {
        let line = ["day", "model", "amount"].map(|k| cell(&row[k])).join("  ");
        for l in cell_lines(&line, width()) {
            out.push_str(&format!("\n{l}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writer_pressure_includes_only_numeric_observations() {
        for lang in [Lang::En, Lang::Ko] {
            let status = writer_status(
                lang,
                &json!({"waiting_writes":2,"active_write_ms":423,
            "last_write_ms":"private","pending":"private","checkpointed_frames":5,"wal_frames":99}),
            );
            assert!(status.contains("423") && status.contains("5/99") && !status.contains("private"), "{status}");
            assert!(!writer_status(lang, &json!({})).contains("WAL"));
        }
    }

    #[test]
    fn progress_uses_observed_counts_and_cost_only() {
        let old = session(&json!({"state":"running"}));
        assert!(!old.contains("USD") && !old.contains("42"));
        let now = session(&json!({"state":"running", "changed_files":42, "activity":"waiting_for_model",
            "cost":{"amounts":{"USD":1.5}, "reported":1, "estimated":{}, "unknown":0, "unpriced":0}}));
        assert!(now.contains("USD 1.50") && now.contains("42") && !now.contains("waiting_for_model"), "{now}");
        assert!(task(&json!({"pending_save":true})).contains(&screen().t("progress.pending_save")));
    }

    #[test]
    fn an_amount_is_never_cut() {
        let cost =
            json!({"amounts": {"USD": 1.5}, "unknown": 1, "unpriced": 2, "reported": 1, "estimated": {"USD": 1.0}});
        let row = json!({"day": "2026-12-28", "model": "openrouter/deepseek/deepseek-v4.1-flash-1214", "requests": 5,
            "input": 1_000_000, "cached": 0, "output": 9, "cost": cost});
        for lang in [Lang::En, Lang::Ko] {
            let amount = healix_core::cost::display(&row["cost"], lang);
            for cols in [40, 60, 80, 100, 250] {
                let s = at_width(cols, || usage(&json!([row]), lang));
                let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(words(&s).contains(&words(&amount)) && s.contains(&lang.t("dash.col.cost")), "{cols}: {s}");
                assert!(s.lines().all(|l| text::width(&text::strip_ansi(l)) <= cols.max(80)), "{cols}: {s}");
                assert_eq!(s.lines().count() == 2, cols == 250, "{cols}: {s}");
            }
        }
        // Without usage there is nothing below.
        assert!(!usage(&json!([]), Lang::En).contains("Cost"));
    }

    #[test]
    fn the_version_is_that_of_the_program_and_names_another() {
        for lang in [Lang::En, Lang::Ko] {
            for remote in [false, true] {
                assert_eq!(versions(lang, remote, "0.1.5", "0.1.5"), "0.1.5");
            }
        }
        assert_eq!(versions(Lang::En, false, "0.1.5", "0.1.4"), "0.1.5 (daemon 0.1.4)");
        assert_eq!(versions(Lang::Ko, false, "0.1.5", "0.1.4"), "0.1.5 (데몬 0.1.4)");
        assert_eq!(versions(Lang::En, true, "0.1.5", "0.1.4"), "0.1.4 (this program 0.1.5)");
        assert_eq!(versions(Lang::Ko, true, "0.1.5", "0.1.4"), "0.1.4 (이 프로그램 0.1.5)");
    }

    #[test]
    fn tables_align_wide_text_and_hide_control_sequences() {
        let v = json!([{"id": "ses_0123456789", "name": "한글 세션", "state": "idle"}, {"id": "ses_1", "name": "a\u{1b}]0;x\u{7}\u{1b}[31mb\u{8}", "state": "idle"}]);
        let t = list(&v, &[("id", "ID"), ("name", "NAME"), ("state", "S")]);
        let l: Vec<&str> = t.lines().collect();
        let col = |s: &str| text::width(&s[..s.rfind(if s.contains("idle") { "idle" } else { "S" }).unwrap()]);
        assert_eq!(col(l[1]), col(l[2]));
        assert!(!t.contains('\u{1b}') && !t.contains('\u{8}') && t.contains("ab"));
        assert!(table(&["A", "B"], &[vec!["x".repeat(100), "y".into()]], 40).lines().all(|l| text::width(l) <= 40));
    }

    #[test]
    fn a_terminal_wraps_cells_and_a_pipe_does_not() {
        let rows = [vec!["a1".into(), "하나 둘 셋 넷 다섯 여섯 일곱 여덟".into()], vec!["b2".into(), "x".into()]];
        for width in [20, 30, 40, 60, 80, 100] {
            let t = laid_out(&["ID", "TITLE"], &rows, width, true);
            assert!(t.lines().all(|l| text::width(l) <= width), "{width}: {t}");
            assert!(!t.contains('…') && t.contains("여덟"), "{width}: {t}");
        }
        // Head, a row of three lines and one of a single line, an empty one between.
        assert_eq!(
            laid_out(&["ID", "TITLE"], &rows, 20, true),
            "ID  TITLE\n\na1  하나 둘 셋 넷\n    다섯 여섯 일곱\n    여덟\n\nb2  x"
        );
        // What is not a terminal gets what it got before.
        assert_eq!(laid_out(&["ID", "TITLE"], &rows, 20, false), "ID  TITLE\na1  하나 둘 셋 넷 …\nb2  x");
        assert_eq!(laid_out(&["ID", "TITLE"], &rows, 60, true), laid_out(&["ID", "TITLE"], &rows, 60, false));
        // Names are not broken into lines, but cut as before.
        let tools = [vec!["agent_cancel_all".to_string(), "Stops all agents of the session".into()]];
        assert_eq!(laid_out(&["A", "B"], &tools, 30, true), laid_out(&["A", "B"], &tools, 30, false));
        assert!(laid_out(&["A", "B"], &tools, 40, true).contains("agent_cancel_all  Stops"));
        // Too many columns for any width.
        let many = [vec!["abcdefghij".to_string(); 4]];
        let head = ["A", "B", "C", "D"];
        assert_eq!(laid_out(&head, &many, 20, true), laid_out(&head, &many, 20, false));
    }

    #[test]
    fn a_short_id_is_shown_whole() {
        let v = json!([{"id": "agent_1552fb"}, {"id": "proc_12"}, {"id": "task_19a2b3c4d5e6f7"}]);
        let t = list(&v, &[("id", "ID")]);
        assert_eq!(t.lines().skip(1).map(str::trim).collect::<Vec<_>>(), ["agent_1552fb", "proc_12", "c4d5e6f7"]);
    }

    #[test]
    fn measured_numbers_are_rounded() {
        let v = json!([{"latency_ms": 2687.6761370093, "tokens_per_sec": 41.25839}, {"latency_ms": 12, "tokens_per_sec": 0.5}, {}]);
        let t = list(&v, &[("latency_ms", "LATENCY MS"), ("tokens_per_sec", "TOKENS/S")]);
        let rows: Vec<Vec<&str>> = t.lines().skip(1).map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(rows, [["2688", "41.3"], ["12", "0.5"], ["-", "-"]]);
    }
}
