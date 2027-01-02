//! Executes [`Op`] commands through a link.
use crate::chat::transcript::Source;
use crate::cli::*;
use crate::connect::{Exit, exit};
use crate::events::Printer;
use crate::view;
use anyhow::{Context, Result, bail};
use healix_client::{Feed, Filter, Link};
use healix_core::Lang;
use serde_json::{Value, json};
use std::sync::Arc;

/// Where output goes: the terminal, or the scrollback of a session.
pub struct Out<'a> {
    pub json: bool,
    /// The command also owns the server and cannot leave it doing work.
    pub standalone_command: bool,
    /// Ask for confirmation; `None` when nobody can answer.
    pub confirm: Option<&'a (dyn Fn(&str) -> bool + Sync)>,
    pub write: &'a (dyn Fn(&str) + Sync),
    /// For what is laid out for the width, where that can change.
    pub show: Option<&'a (dyn Fn(Source) + Sync)>,
    /// The directory or session that is meant if none is named.
    pub place: Value,
    pub lang: Lang,
}
impl Out<'_> {
    fn put(&self, v: &Value, text: impl FnOnce(&Value) -> String) {
        if self.json {
            (self.write)(&serde_json::to_string_pretty(v).unwrap_or_default());
        } else {
            (self.write)(&text(v));
        }
    }
    /// The same for a table and anything else that depends on the width.
    fn wide(&self, v: &Value, text: impl Fn(&Value) -> String + Send + Sync + 'static) {
        match self.show {
            Some(show) if !self.json => {
                let v = v.clone();
                show(Source::laid(v.to_string().len(), move |_| text(&v)));
            }
            _ => self.put(v, text),
        }
    }
    fn done(&self, v: &Value, text: &str) {
        self.put(v, |_| self.lang.word("said", text));
    }
}

fn obj(pairs: &[(&str, Value)]) -> Value {
    Value::Object(pairs.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.to_string(), v.clone())).collect())
}

/// One word is the name for commands, anything longer a title for people.
pub fn rename(session: &str, to: &str) -> Value {
    let key = if to.contains(char::is_whitespace) { "title" } else { "name" };
    json!({"session": session, key: to})
}

/// Commands of a conversation that are prompts.
pub fn commands(v: &Value) -> String {
    let all: Vec<Value> = v["commands"].as_array().into_iter().flatten().map(view::command).collect();
    let mut t = view::list(
        &all.into(),
        &[("name", "COMMAND"), ("hint", "ARGUMENTS"), ("description", "DESCRIPTION"), ("source", "SOURCE")],
    );
    for (i, p) in v["problems"].as_array().into_iter().flatten().enumerate() {
        let p = healix_client::in_words(view::screen(), p.as_str().unwrap_or(""), &v["problems_say"][i]);
        t.push_str(&format!("\n{}", view::yellow(&view::cell(&p.into()))));
    }
    t
}

/// Changed files with at most `most` lines of difference.
pub fn changes(v: &Value, most: usize) -> String {
    let mut out = vec![];
    for f in v.as_array().into_iter().flatten() {
        let since = if f["changed_since"] == true {
            view::yellow(&format!(" {}", view::t("ops.changed_since")))
        } else {
            String::new()
        };
        out.push(format!("{} {}{since}", view::cell(&f["state"]), view::bold(&view::cell(&f["path"]))));
        for l in view::clean(f["diff"].as_str().unwrap_or("")).lines() {
            out.push(match l.as_bytes().first() {
                Some(b'+') => view::green(l),
                Some(b'-') => view::red(l),
                Some(b'@') => view::cyan(l),
                _ => l.into(),
            });
        }
    }
    if out.is_empty() {
        return view::t("ops.no_changes");
    }
    if out.len() > most {
        let more = out.len() - most;
        out.truncate(most);
        out.push(view::dim(&view::tf("ops.more_lines", &[("n", &more.to_string())])));
    }
    out.join("\n")
}

async fn reviewed(link: &Link, session: &str, path: Option<&str>) -> Result<Value> {
    if !link.hello().capabilities.iter().any(|s| s == "session.undo_file") {
        bail!(view::tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)]));
    }
    let mut v = link.get("session.file_changes", json!({"session": session})).await?;
    if let Some(path) = path {
        let files = v.as_array_mut().context(view::t("undo.file_missing"))?;
        files.retain(|f| f["relative"] == path || f["path"] == path);
        if files.len() != 1 {
            bail!(view::t("undo.file_missing"));
        }
    }
    Ok(v)
}

/// A selective undo cannot be downgraded to whole-prompt undo by an old host.
pub async fn undo_file(
    link: &Link,
    session: &str,
    path: &str,
    confirm: impl FnOnce(&str, &str) -> Result<bool>,
) -> Result<Option<Value>> {
    let v = reviewed(link, session, Some(path)).await?;
    let file = &v[0];
    if file["can_undo"] != true {
        bail!(view::t("undo.unavailable"));
    }
    let question = view::tf("undo.file_ask", &[("path", &view::cell(&file["relative"]))]);
    if !confirm(&changes(&v, usize::MAX), &question)? {
        return Ok(None);
    }
    let p = json!({"session":session, "file_id":file["file_id"], "last":file["last"]});
    Ok(Some(link.act_now("session.undo_file", p).await?))
}

pub fn undone(v: &Value) -> String {
    let files: Vec<String> = v["files"].as_array().into_iter().flatten().map(view::cell).collect();
    let of = v["prompt"].as_str().filter(|p| !p.is_empty()).map(|p| format!("  ({})", view::clean(p)));
    format!("{}{}", files.join("\n"), view::dim(&of.unwrap_or_default()))
}

pub fn mcp_list(v: &Value) -> String {
    let mut v = v.clone();
    for s in v.as_array_mut().into_iter().flatten() {
        if let Some(e) = s["error"].as_str() {
            s["error"] = healix_client::in_words(view::screen(), e, &s["error_say"]).into();
        }
    }
    for s in v.as_array_mut().into_iter().flatten() {
        let key = match s["state"].as_str() {
            Some("connecting") => "ops.mcp_connecting",
            Some("login_required") => "ops.mcp_login",
            Some("connected") => "ops.mcp_connected",
            Some("failed") => "ops.mcp_failed",
            _ => continue,
        };
        s["state"] = view::t(key).into();
    }
    let v = &v;
    let mut t = view::list(
        v,
        &[
            ("server", "SERVER"),
            ("scope", "FROM"),
            ("state", "STATE"),
            ("tools", "TOOLS"),
            ("target", "STARTS"),
            ("error", "PROBLEM"),
        ],
    );
    for s in v.as_array().into_iter().flatten().filter(|s| s["state"] == "unapproved") {
        let n = view::cell(&s["server"]);
        t.push_str(&view::yellow(&format!("\n{}", view::tf("ops.mcp_proposed", &[("name", &n)]))));
    }
    t
}

/// Files with instructions, what became of each and why.
pub fn files(lang: Lang, v: &Value) -> String {
    let all: Vec<&Value> = v.as_array().into_iter().flatten().collect();
    if all.is_empty() {
        return view::dim(&lang.t("files.none"));
    }
    let mut out = vec![lang.t("files.head")];
    for f in all {
        let (path, n) = (view::cell(&f["path"]), f["bytes"].as_u64().unwrap_or(0).to_string());
        if f["why"] == "more" {
            out.push(format!("  {} {}", view::yellow("!"), view::yellow(&lang.tf("files.more", &[("n", &n)]))));
            continue;
        }
        let state = f["state"].as_str().unwrap_or("");
        let what = match state {
            "read" | "cut" => lang.tf(&format!("files.{state}"), &[("n", &n)]),
            _ => {
                let why = format!("files.why.{}", f["why"].as_str().unwrap_or(""));
                lang.tf("files.left", &[("why", &lang.tf(&why, &[("path", &path)]))])
            }
        };
        let mut about = vec![];
        if let Some(from) = f["from"].as_str() {
            about.push(lang.tf("files.from", &[("from", &view::clean(from))]));
        } else if let Some(k) = f["scope"].as_str().filter(|s| *s != "project") {
            about.push(lang.t(&format!("files.{k}")));
        }
        about.extend(f["target"].as_str().map(|t| format!("→ {}", view::clean(t))));
        let about = if about.is_empty() { String::new() } else { view::dim(&format!("  ({})", about.join(", "))) };
        let line = match state {
            "read" => format!("  {} {path}  {}", view::green("✓"), view::dim(&what)),
            // Nothing is missing of these.
            _ if matches!(f["why"].as_str(), Some("same" | "points")) => format!("  - {path}  {}", view::dim(&what)),
            _ => format!("  {} {path}  {}", view::yellow("!"), view::yellow(&what)),
        };
        out.push(line + &about);
    }
    out.join("\n")
}

/// Subagents that files describe, and the files that are not used.
pub fn definitions(lang: Lang, v: &Value) -> String {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let (all, left) = (list(&v["agents"]), list(&v["left"]));
    let mut out = vec![];
    for a in &all {
        let about = healix_core::text::fit(&view::cell(&a["description"]), 160);
        out.push(format!("{}  {about}", view::bold(&view::cell(&a["name"]))));
        let mut more = vec![view::cell(&a["file"])];
        for (k, label) in [
            ("tools", "tools"),
            ("deny", "disallowedTools"),
            ("uses", "model"),
            ("mode", "permissionMode"),
            ("skills", "skills"),
        ] {
            if !a[k].is_null() && a[k] != json!([]) {
                more.push(format!("{label}: {}", view::cell(&a[k])));
            }
        }
        out.push(view::dim(&format!("  {}", more.join(" · "))));
        for n in list(&a["notes"]) {
            let key = format!("agents.note.{}", n["why"].as_str().unwrap_or(""));
            out.push(format!("  {}", view::yellow(&lang.tf(&key, &[("what", &view::cell(&n["what"]))]))));
        }
    }
    if all.is_empty() {
        out.push(view::dim(&lang.t("agents.none")));
    }
    if !left.is_empty() {
        out.push(lang.t("agents.left"));
    }
    for l in left {
        let why = lang.t(&format!("agents.why.{}", l["why"].as_str().unwrap_or("")));
        let detail = l["detail"].as_str().filter(|d| !d.is_empty());
        let detail = detail.map(|d| format!(" ({})", view::clean(&healix_client::in_words(lang, d, &l["say"]))));
        out.push(format!("  {}: {}", view::cell(&l["file"]), view::yellow(&(why + &detail.unwrap_or_default()))));
    }
    out.join("\n")
}

/// Decide about a file outside the project, by the name in the list or its place.
async fn decide_file(link: &Link, path: &str, allow: bool, yes: bool, out: &Out<'_>) -> Result<()> {
    let v = link.get("instruction.list", out.place.clone()).await?;
    let mut all = v.as_array().into_iter().flatten().filter(|f| !f["fingerprint"].is_null());
    let f = all
        .find(|f| f["path"] == path || f["target"] == path)
        .with_context(|| out.lang.tf("err.no_outside_file", &[("path", &format!("{path:?}"))]))?;
    let q = [("path", &*view::cell(&f["path"])), ("target", &*view::cell(&f["target"]))];
    if allow && !yes && !out.confirm.is_some_and(|ask| ask(&out.lang.tf("files.ask", &q))) {
        bail!(Exit(exit::USAGE, out.lang.t("err.not_allowed_yes")));
    }
    let p = json!({"fingerprint": f["fingerprint"], "allow": allow});
    let v = link.act("instruction.decide", merge(out.place.clone(), p)).await?;
    out.done(&v, &out.lang.t(if allow { "files.allowed" } else { "files.denied" }));
    Ok(())
}

async fn mcp(link: &Link, cmd: McpCmd, out: &Out<'_>) -> Result<i32> {
    let list = async || link.get("mcp.list", out.place.clone()).await;
    let find = async |name: &str| -> Result<Value> {
        let v = list().await?;
        let mut all = v.as_array().cloned().unwrap_or_default().into_iter();
        all.find(|s| s["server"] == name).with_context(|| view::tf("err.no_mcp", &[("name", &format!("{name:?}"))]))
    };
    match cmd {
        McpCmd::List => out.wide(&list().await?, mcp_list),
        McpCmd::Show { name } => {
            let v = find(&name).await?;
            out.put(&v, |v| view::clean(&serde_json::to_string_pretty(v).unwrap_or_default()));
        }
        McpCmd::Test { name } => {
            let v = link.act("mcp.test", merge(out.place.clone(), json!({"name": name}))).await?;
            out.put(&v, |v| {
                let t: Vec<String> = v["tools"].as_array().into_iter().flatten().map(view::cell).collect();
                let said = view::tf("ops.mcp_tools", &[("n", &t.len().to_string()), ("tools", &t.join(", "))]);
                format!("{} {said}", view::green("✓"))
            });
        }
        McpCmd::Approve { .. } | McpCmd::Deny { .. } => {
            let (name, allow, yes) = match cmd {
                McpCmd::Approve { name, yes } => (name, true, yes),
                McpCmd::Deny { name } => (name, false, true),
                _ => return Ok(0),
            };
            let v = find(&name).await?;
            if v["fingerprint"].is_null() {
                bail!(view::tf("err.own_mcp", &[("name", &name)]));
            }
            let entry = view::clean(&serde_json::to_string_pretty(&v["entry"]).unwrap_or_default());
            let from = out.lang.tf("ops.mcp_ask", &[("program", healix_core::brand::DISPLAY_NAME)]);
            let q = format!("{entry}\n{from}");
            if !yes && !out.confirm.is_some_and(|ask| ask(&q)) {
                bail!(Exit(exit::USAGE, out.lang.t("err.not_approved_yes")));
            }
            let p = json!({"name": name, "fingerprint": v["fingerprint"], "allow": allow});
            let v = link.act("mcp.decide", merge(out.place.clone(), p)).await?;
            let done = if allow { out.lang.t("ops.mcp_approved") } else { "refused".into() };
            out.done(&v, &done);
        }
        McpCmd::Add { .. } | McpCmd::Remove { .. } | McpCmd::Login { .. } | McpCmd::Logout { .. } => {
            bail!(view::t("err.mcp_local_only"))
        }
    }
    Ok(0)
}

pub fn hooks_list(l: Lang, v: &Value) -> String {
    let (theirs, mut own): (Vec<Value>, Vec<Value>) =
        v["hooks"].as_array().into_iter().flatten().cloned().partition(|h| h["source"] == "project");
    for h in &mut own {
        let state = format!("hooks.state.{}", view::cell(&h["state"]));
        h["state"] = json!(l.t(&state));
        if h["async"] == true {
            h["runs"] = json!(format!("{} (async)", h["runs"].as_str().unwrap_or("")));
        }
    }
    let mut t = String::new();
    if !own.is_empty() || theirs.is_empty() {
        t = view::list(
            &json!(own),
            &[("event", "EVENT"), ("matcher", "MATCHER"), ("source", "FROM"), ("state", "STATE"), ("runs", "RUNS")],
        );
    }
    for h in &own {
        hook_warnings(l, h, &mut t);
    }
    for h in &theirs {
        if !t.is_empty() {
            t.push_str("\n\n");
        }
        hook_in_full(l, h, &mut t);
    }
    for n in v["unused"].as_array().into_iter().flatten() {
        t.push_str(&view::dim(&format!("\n{}", view::cell(n))));
    }
    let p = &v["project"];
    for f in p["files"].as_array().into_iter().flatten() {
        t.push_str(&view::dim(&format!("\n{}", l.tf("hooks.file", &[("file", &view::cell(f))]))));
    }
    if let Some(e) = p["problem"].as_str() {
        let e = view::clean(&healix_client::in_words(l, e, &p["problem_say"]));
        t.push_str(&view::yellow(&format!("\n{}", l.tf("hooks.problem", &[("why", &e)]))));
    } else if matches!(p["state"].as_str(), Some("unapproved" | "changed")) {
        t.push_str(&view::yellow(&format!("\n{}", l.t(&format!("hooks.waiting.{}", view::cell(&p["state"]))))));
    }
    if p["guard"] == true {
        t.push_str(&view::yellow(&format!("\n{}", l.t("hooks.guard"))));
    }
    t
}

fn hook_warnings(l: Lang, h: &Value, t: &mut String) {
    for w in h["warnings"].as_array().into_iter().flatten() {
        let names = view::cell(&h["kept_back"]);
        let text =
            l.tf(&format!("hooks.warn.{}", view::cell(w)), &[("event", &view::cell(&h["event"])), ("names", &names)]);
        t.push_str(&view::yellow(&format!("\n  ! {text}")));
    }
}

/// A hook of a project, of which a person has to see all.
fn hook_in_full(l: Lang, h: &Value, t: &mut String) {
    let text = |v: &Value| match v {
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        v => v.as_str().unwrap_or("").to_string(),
    };
    let state = l.t(&format!("hooks.state.{}", view::cell(&h["state"])));
    let aside = if h["async"] == true { " · async" } else { "" };
    t.push_str(&format!("{} · {state}{aside}", view::bold(&view::cell(&h["event"]))));
    t.push_str(&view::block(&text(&h["runs"]), view::width()));
    for k in ["matcher", "if", "variables", "headers", "file"] {
        let v = text(&h[k]);
        if !v.is_empty() {
            t.push_str(&format!("\n  {}", l.t(&format!("hooks.field.{k}"))));
            t.push_str(&view::block(&v, view::width()));
        }
    }
    hook_warnings(l, h, t);
}

async fn hooks(link: &Link, cmd: HooksCmd, out: &Out<'_>) -> Result<i32> {
    let l = out.lang;
    let v = link.get("hooks.list", out.place.clone()).await?;
    let (allow, yes) = match cmd {
        HooksCmd::List => {
            out.wide(&v, move |v| hooks_list(l, v));
            return Ok(0);
        }
        HooksCmd::Allow { yes } => (true, yes),
        HooksCmd::Forbid => (false, true),
    };
    let p = &v["project"];
    if p.is_null() {
        bail!("{}", l.t("hooks.none"));
    }
    let theirs: Vec<&Value> =
        v["hooks"].as_array().into_iter().flatten().filter(|h| h["source"] == "project").collect();
    let q = format!("{}\n{}", hooks_list(l, &json!({"hooks": theirs, "project": p})), l.t("hooks.ask"));
    if !yes && !out.confirm.is_some_and(|ask| ask(&q)) {
        bail!(Exit(exit::USAGE, out.lang.t("err.not_allowed_yes")));
    }
    let p = json!({"fingerprint": p["fingerprint"], "allow": allow});
    let v = link.act("hooks.decide", merge(out.place.clone(), p)).await?;
    out.done(&v, &l.t(if allow { "hooks.allowed" } else { "hooks.refused" }));
    Ok(0)
}

/// Let a person change a text in their editor. `None` if it stays the same.
pub fn edit(text: &str) -> Result<Option<String>> {
    let set = ["VISUAL", "EDITOR"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.trim().is_empty()));
    let editor = set.unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "vi" }.into());
    // A path with spaces and no arguments is common on Windows.
    let words = if std::path::Path::new(&editor).exists() {
        vec![editor.clone()]
    } else {
        editor.split_whitespace().map(String::from).collect()
    };
    let file = std::env::temp_dir().join(format!("{}.md", healix_core::new_id("edit")));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    std::io::Write::write_all(&mut o.open(&file)?, text.as_bytes())?;
    let r = std::process::Command::new(&words[0]).args(&words[1..]).arg(&file).status();
    let new = std::fs::read_to_string(&file);
    let _ = std::fs::remove_file(&file);
    let r = r.with_context(|| view::tf("err.editor", &[("editor", &editor)]))?;
    if !r.success() {
        bail!(view::t("err.editor_failed"));
    }
    let new = new?.replace("\r\n", "\n");
    Ok((new.trim() != text.trim()).then_some(new))
}

/// Edit what the model remembers of a session's shortened part.
pub async fn edit_summary(link: &Link, session: &str) -> Result<Value> {
    let get = || link.get("session.summary", json!({"session": session}));
    let mut old = get().await?;
    if old["summary"] == "" {
        link.act("session.compact", json!({"session": session})).await?;
        old = get().await?;
    }
    match edit(old["summary"].as_str().unwrap_or(""))? {
        Some(t) => Ok(link.act("session.summarize", json!({"session": session, "text": t})).await?),
        None => Ok(Value::Null),
    }
}

pub async fn edit_memory(link: &Link, id: &str) -> Result<Value> {
    let old = link.get("memory.get", json!({"id": id})).await?;
    match edit(old["content"].as_str().unwrap_or(""))? {
        Some(t) => Ok(link.act("memory.update", json!({"id": old["id"], "content": t})).await?),
        None => Ok(Value::Null),
    }
}

fn changed(v: &Value) -> String {
    view::t(if v.is_null() { "said.nothing_changed" } else { "said.saved" })
}

/// Directories are resolved here for the local host and sent as they are to a
/// remote one.
pub fn new_session(n: &NewSession, local: bool, link: &Link) -> Result<Value> {
    check_effort(n, link)?;
    let cwd = if n.workspace.is_none() { session_cwd(n.cwd.as_deref(), local)? } else { None };
    Ok(obj(&[
        ("profile", json!(n.profile)),
        ("model", json!(n.model)),
        ("effort", json!(n.effort)),
        ("permission", json!(n.permission.as_ref().map(|p| p.replace('-', "_")))),
        ("cwd", json!(cwd)),
        ("workspace", json!(n.workspace)),
        ("worktree", json!(n.worktree)),
    ]))
}

pub fn check_effort(n: &NewSession, link: &Link) -> Result<()> {
    if n.effort.is_some() && !link.hello().capabilities.iter().any(|s| s == "session.effort") {
        bail!(view::tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)]));
    }
    Ok(())
}

pub fn task_params(o: &TaskOpts) -> Value {
    obj(&[
        ("priority", json!(o.priority)),
        ("timeout_secs", json!(o.timeout)),
        ("not_before", json!(o.at)),
        ("deadline", json!(o.deadline)),
        ("depends_on", if o.after.is_empty() { Value::Null } else { json!(o.after) }),
        ("max_attempts", json!(o.attempts)),
        ("max_steps", json!(o.max_steps)),
        ("labels", if o.label.is_empty() { Value::Null } else { json!(o.label) }),
        ("notify", if o.notify { json!(true) } else { Value::Null }),
    ])
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}

fn monitor_spec(name: &str, a: &MonitorSpecArgs) -> Result<Value> {
    if let Some(f) = &a.spec {
        let t = std::fs::read_to_string(f).with_context(|| f.display().to_string())?;
        let mut v: Value =
            if f.extension().is_some_and(|e| e == "json") { serde_json::from_str(&t)? } else { toml::from_str(&t)? };
        v["name"] = json!(name);
        return Ok(v);
    }
    let check = if let Some(c) = &a.command {
        json!({"type": "command", "command": c})
    } else if let Some(s) = &a.shell {
        json!({"type": "command", "shell": s})
    } else if let Some(c) = &a.stream {
        json!({"type": "stream", "command": c})
    } else if let Some(p) = &a.process {
        json!({"type": "process", "process": p})
    } else if let Some(p) = &a.file {
        json!({"type": "file", "path": p})
    } else if let Some(p) = &a.log {
        json!({"type": "log", "path": p})
    } else if let Some(u) = &a.http {
        obj(&[("type", json!("http")), ("url", json!(u)), ("status", json!(a.status)), ("contains", json!(a.contains))])
    } else if let Some(t) = &a.tcp {
        json!({"type": "tcp", "address": t})
    } else if let Some(u) = &a.websocket {
        obj(&[("type", json!("websocket")), ("url", json!(u)), ("contains", json!(a.contains))])
    } else if a.resources {
        // Without a limit of the operator's own: the usual ones.
        let usual = a.cpu.is_none() && a.memory.is_none() && a.disk.is_none();
        let or = |v: Option<f64>, n: f64| v.or(usual.then_some(n));
        obj(&[
            ("type", json!("resources")),
            ("cpu", json!(or(a.cpu, 95.0))),
            ("memory", json!(or(a.memory, 90.0))),
            ("disk", json!(or(a.disk, 90.0))),
        ])
    } else if let Some(p) = &a.prompt {
        json!({"type": "agent", "prompt": p})
    } else {
        bail!(Exit(exit::USAGE, view::t("err.say_check")));
    };
    let on = a.on_event.map(|e| format!("{e:?}").to_lowercase());
    Ok(obj(&[
        ("name", json!(name)),
        ("description", json!(a.description)),
        ("check", check),
        ("interval_secs", json!(a.interval)),
        ("timeout_secs", json!(a.timeout)),
        ("filter", json!(a.filter)),
        ("exclude", json!(a.exclude)),
        ("failures", json!(a.failures)),
        ("severity", json!(a.severity)),
        ("cooldown_secs", json!(a.cooldown)),
        ("on_event", json!(on)),
        ("remediate", json!(a.remediate)),
        ("service", json!(a.service)),
        ("max_runs", json!(a.max_runs)),
        ("expires_at", json!(a.expires)),
    ]))
}

/// Resolve paths only on the machine that owns them. In particular, do not
/// disclose the client's working directory to a remote daemon.
fn session_cwd(cwd: Option<&str>, local: bool) -> Result<Option<String>> {
    if !local {
        return Ok(cwd.map(str::to_owned));
    }
    let dir = match cwd {
        Some(d) => std::path::absolute(d)?,
        None => std::env::current_dir()?,
    };
    Ok(Some(dir.to_string_lossy().into_owned()))
}

fn schedule_spec(name: &str, a: &ScheduleSpecArgs, local: bool) -> Result<Value> {
    let when = if let Some(c) = &a.cron {
        json!({"cron": c})
    } else if let Some(n) = a.every {
        json!({"every_secs": n})
    } else if let Some(t) = &a.at {
        json!({"at": t})
    } else {
        bail!(Exit(exit::USAGE, view::t("err.say_when")));
    };
    let what = if let Some(p) = &a.prompt {
        let cwd = if a.session.is_none() { session_cwd(a.cwd.as_deref(), local)? } else { None };
        obj(&[("type", json!("prompt")), ("prompt", json!(p)), ("session", json!(a.session)), ("cwd", json!(cwd))])
    } else if let Some(k) = &a.report {
        json!({"type": "report", "kind": k})
    } else if let Some(n) = &a.action {
        json!({"type": "remediation", "action": n})
    } else {
        bail!(Exit(exit::USAGE, view::t("err.say_what")));
    };
    Ok(obj(&[
        ("name", json!(name)),
        ("when", when),
        ("timezone", json!(a.timezone)),
        ("action", what),
        ("misfire", json!(a.misfire)),
        ("retries", json!(a.retries)),
        ("expires_at", json!(a.expires)),
    ]))
}

/// Show an approval, ask, and decide about exactly what was shown.
pub async fn decide(link: &Link, id: &str, approve: bool, remember: bool, yes: bool, out: &Out<'_>) -> Result<Value> {
    let a = link.get("approval.get", json!({"id": id})).await?;
    if approve && !yes {
        (out.write)(&view::approval(&a, out.lang));
        match out.confirm {
            Some(ask) if ask(&out.lang.t("approval.ask_exact")) => {}
            Some(_) => bail!(Exit(exit::DECLINED, out.lang.t("err.still_open"))),
            None => bail!(Exit(exit::USAGE, out.lang.t("err.confirm_request"))),
        }
    }
    let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": if approve { "approve" } else { "deny" }, "remember": remember});
    Ok(link.act("approval.resolve", p).await?)
}

/// Ask whether to do what was just shown.
fn sure(q: &str, yes: bool, out: &Out<'_>) -> Result<()> {
    match out.confirm {
        _ if yes => Ok(()),
        Some(ask) if ask(q) => Ok(()),
        Some(_) => bail!(Exit(exit::DECLINED, out.lang.t("err.nothing_approved"))),
        None => bail!(Exit(exit::USAGE, out.lang.t("err.confirm_it"))),
    }
}

fn terms(p: &mut Value, t: Terms) {
    match (t.time, t.until) {
        (Some(s), _) => p["for_secs"] = json!(s),
        (_, Some(u)) => p["until"] = json!(u),
        _ if t.until_withdrawn => p["until"] = json!("withdrawn"),
        _ => {}
    }
    if let Some(r) = t.reach {
        p["reach"] = json!(r);
    }
}

async fn grant(link: &Link, cmd: GrantCmd, local: bool, out: &Out<'_>) -> Result<i32> {
    let here = |s: Option<String>| s.or_else(|| out.place["session"].as_str().map(String::from));
    match cmd {
        GrantCmd::List { session, all } => {
            let v = link.get("grant.list", json!({"session": here(session), "all": all})).await?;
            out.wide(&v, view::grants);
        }
        GrantCmd::Show { id } => {
            let v = link.get("grant.list", json!({"all": true})).await?;
            let is = |g: &&Value| g["id"].as_str().is_some_and(|i| i == id || id.len() >= 4 && i.ends_with(&id));
            let mut found = v["grants"].as_array().into_iter().chain(v["waiting"].as_array()).flatten().filter(is);
            let (Some(g), None) = (found.next(), found.next()) else {
                bail!(out.lang.tf("err.no_single_grant", &[("id", &format!("{id:?}"))]))
            };
            out.wide(g, |g| if g["items"].is_array() { view::proposed(g) } else { view::grant(g) });
        }
        GrantCmd::Add { session, workspace, terms: t, similar, yes, command } => {
            let covers = if similar { "similar" } else { "exact" };
            // One word is a whole command line.
            let mut p = match command.as_slice() {
                [line] => json!({"command": line, "covers": covers}),
                all => json!({"tool": "exec", "arguments": {"program": all[0], "args": all[1..]}, "covers": covers}),
            };
            let dir = workspace.or_else(|| out.place["workspace"].as_str().map(String::from));
            match (here(session), dir) {
                (Some(s), _) => p["session"] = json!(s),
                (_, Some(d)) => {
                    let d = if local { std::path::absolute(&d)?.to_string_lossy().into_owned() } else { d };
                    p["workspace"] = json!(d);
                    p["reach"] = json!("workspace");
                    if t.time.is_none() && t.until.is_none() && !t.until_withdrawn {
                        bail!(Exit(exit::USAGE, out.lang.t("err.say_how_long")));
                    }
                }
                _ => bail!(Exit(exit::USAGE, out.lang.t("err.name_reach"))),
            }
            terms(&mut p, t);
            let shown = link.get("grant.check", p.clone()).await?;
            if similar && shown["similar"].is_null() {
                bail!(out.lang.t("err.no_similar"));
            }
            // In a conversation the person has just typed it.
            if !yes && out.place["session"].is_null() {
                (out.write)(&view::operation(&shown, similar));
                sure(&out.lang.t("grant.ask_advance"), false, out)?;
            }
            p["fingerprint"] = shown["fingerprint"].clone();
            let g = link.act("grant.add", p).await?;
            out.wide(&g, view::grant);
        }
        GrantCmd::Choose { list, items, similar, refuse, terms: t, yes } => {
            let v = link.get("grant.list", json!({})).await?;
            let is = |l: &&Value| l["id"].as_str().is_some_and(|i| i == list || list.len() >= 4 && i.ends_with(&list));
            let l = v["waiting"].as_array().into_iter().flatten().find(is);
            let l = l.with_context(|| out.lang.tf("err.no_list", &[("list", &format!("{list:?}"))]))?;
            if !yes {
                (out.write)(&view::proposed(l));
                let n = items.len().max(similar.len()).to_string();
                sure(&out.lang.tf("grant.ask_many", &[("n", &n)]), false, out)?;
            }
            let exact = items.iter().filter(|n| !similar.contains(n)).map(|n| json!({"n": n, "covers": "exact"}));
            let like = similar.iter().map(|n| json!({"n": n, "covers": "similar"}));
            let chosen: Vec<Value> = exact.chain(like).collect();
            let mut p = json!({"id": l["id"], "fingerprint": l["fingerprint"], "chosen": chosen, "refused": refuse});
            terms(&mut p, t);
            let v = link.act("grant.answer", p).await?;
            out.wide(&v, view::grants);
        }
        GrantCmd::Withdraw { id, all, session } => {
            let v = link.act("grant.withdraw", json!({"id": id, "all": all, "session": here(session)})).await?;
            let n = v["withdrawn"].as_array().map_or(0, Vec::len);
            out.put(&v, |_| out.lang.tf("ops.withdrawn", &[("n", &n.to_string())]));
        }
        GrantCmd::Report { session, since } => {
            let v = link.get("grant.report", json!({"session": here(session), "since": since})).await?;
            out.wide(&v, view::grant_report);
        }
    }
    Ok(0)
}

pub async fn wait_task(link: &Link, id: &str, limit: Option<u64>) -> Result<Value> {
    let end = limit.map(|s| std::time::Instant::now() + std::time::Duration::from_secs(s));
    loop {
        let t = link.get("task.wait", json!({"id": id, "timeout_secs": 20})).await?;
        let s = t["state"].as_str().unwrap_or("");
        if matches!(s, "completed" | "failed" | "cancelled" | "interrupted" | "paused")
            || end.is_some_and(|e| std::time::Instant::now() > e)
        {
            return Ok(link.complete_result(t).await?);
        }
    }
}

pub fn task_exit(t: &Value) -> i32 {
    match t["state"].as_str() {
        Some("completed") => 0,
        Some("cancelled") => exit::INTERRUPTED,
        _ => exit::FAILED,
    }
}

async fn follow(link: &Arc<Link>, filter: Filter, after: i64, out: &Out<'_>, until: Option<&str>) -> Result<i32> {
    let mut feed = link.feed(filter, after);
    let mut p = Printer::default();
    while let Some(f) = feed.recv().await {
        match f {
            Feed::Event(e) => {
                if out.json {
                    (out.write)(&serde_json::to_string(&e)?);
                } else if let Some(t) = p.event(&e) {
                    (out.write)(&t);
                }
                let ended =
                    matches!(e.payload["state"].as_str(), Some("completed" | "failed" | "cancelled" | "interrupted"));
                if ended && e.kind.starts_with("task.") && until.is_some_and(|id| e.payload["id"] == id) {
                    return Ok(task_exit(&e.payload));
                }
            }
            Feed::Interrupted(m) => eprintln!("{}", view::dim(&out.lang.tf("ops.lost", &[("why", &m)]))),
            Feed::Resumed => eprintln!("{}", view::dim(&out.lang.t("said.reconnected"))),
            Feed::Ended(m) => bail!(Exit(exit::UNREACHABLE, m)),
        }
    }
    Ok(0)
}

fn folder(v: &Value, monitor: bool) -> String {
    let path = if monitor { &v["investigation_cwd"] } else { &v["cwd"] };
    let value = if !path.is_null() {
        view::cell(path)
    } else if !monitor && v["spec"]["action"]["session"].is_string() {
        // A previous daemon only returns the definition.
        view::tf("ops.session_folder", &[("session", &view::cell(&v["spec"]["action"]["session"]))])
    } else if !monitor && v["spec"]["action"]["cwd"].is_string() {
        view::cell(&v["spec"]["action"]["cwd"])
    } else if (monitor && v["on_event"] == "investigate") || (!monitor && v["spec"]["action"]["type"] == "prompt") {
        view::t("ops.host_home")
    } else {
        return String::new();
    };
    let key = if monitor { "ops.investigation_folder" } else { "ops.schedule_folder" };
    view::tf(key, &[("path", &value)])
}

/// A folder must be readable in full, even when the table is narrow.
fn with_folders(mut list: String, rows: &Value, monitor: bool) -> String {
    for row in rows.as_array().into_iter().flatten() {
        let line = folder(row, monitor);
        if !line.is_empty() {
            list.push_str(&format!("\n{}  {line}", view::cell(&row["name"])));
        }
    }
    list
}

pub async fn exec(link: &Arc<Link>, op: Op, local: bool, out: &Out<'_>) -> Result<i32> {
    let lang = out.lang;
    // Most commands are one request and one way to show the answer.
    macro_rules! get {
        ($m:expr, $p:expr, $f:expr) => {{
            let v = link.get($m, $p).await?;
            out.wide(&v, $f);
        }};
    }
    macro_rules! act {
        ($m:expr, $p:expr, $t:expr) => {{
            let v = link.act($m, $p).await?;
            out.done(&v, $t);
        }};
    }
    match op {
        Op::Status => get!("daemon.info", json!({}), move |v| view::daemon(v, !local)),
        Op::Session { cmd } => return session(link, cmd, local, out).await,
        Op::Tasks(l) | Op::Task { cmd: TaskCmd::List(l) } => {
            get!(
                "task.list",
                json!({"session": l.session.unwrap_or_default(), "state": l.state.unwrap_or_default(), "limit": l.limit}),
                view::tasks
            )
        }
        Op::Task { cmd } => return task(link, cmd, out).await,
        Op::Clients { session } => get!("client.list", json!({"session": session.unwrap_or_default()}), |v| {
            view::list(
                v,
                &[
                    ("id", "ID"),
                    ("name", "NAME"),
                    ("user", "ACCOUNT"),
                    ("role", "ROLE"),
                    ("connected_at", "CONNECTED"),
                    ("controls", "CONTROLS"),
                ],
            )
        }),
        Op::Approval { cmd } => match cmd {
            ApprovalCmd::List { all } => get!("approval.list", json!({"all": all}), view::approvals),
            ApprovalCmd::Show { id } => {
                get!("approval.get", json!({"id": id}), move |a| view::approval(a, lang))
            }
            ApprovalCmd::Approve { id, remember, yes } => {
                let v = decide(link, &id, true, remember, yes, out).await?;
                out.done(&v, "approved");
            }
            ApprovalCmd::Deny { id } => {
                let v = decide(link, &id, false, false, true, out).await?;
                out.done(&v, "denied");
            }
        },
        Op::Grant { cmd } => return grant(link, cmd, local, out).await,
        Op::Workspace { cmd } => match cmd {
            WorkspaceCmd::List => get!("workspace.list", json!({}), |v| view::list(
                v,
                &[("name", "NAME"), ("policy", "POLICY"), ("path", "PATH")]
            )),
            WorkspaceCmd::Add { name, path, policy } => {
                let path = if local { std::path::absolute(&path)?.to_string_lossy().into_owned() } else { path };
                act!("workspace.add", json!({"name": name, "path": path, "policy": policy}), "workspace added")
            }
            WorkspaceCmd::Show { name } => get!("workspace.get", json!({"name": name}), |v| {
                let mut s = view::fields(v, &[("name", "Workspace"), ("path", "Path"), ("policy", "Policy")]);
                s.push_str(&format!("\n\n{}\n\n{}", view_status(&v["status"]), view::sessions(&v["sessions"])));
                s
            }),
            WorkspaceCmd::Status { session } => get!("workspace.status", json!({"session": session}), view_status),
            WorkspaceCmd::Remove { name } => {
                act!("workspace.remove", json!({"name": name}), "workspace removed; its files were kept")
            }
        },
        Op::Process { cmd } => match cmd {
            ProcessCmd::List => get!("process.list", json!({}), |v| {
                view::list(
                    v,
                    &[
                        ("id", "ID"),
                        ("state", "STATUS"),
                        ("pid", "PID"),
                        ("session_name", "SESSION"),
                        ("command", "COMMAND"),
                        ("started_at", "STARTED"),
                    ],
                )
            }),
            ProcessCmd::Output { id } => {
                get!("process.output", json!({"id": id}), |v| view::clean(v["text"].as_str().unwrap_or("")))
            }
            ProcessCmd::Stop { id } => act!("process.stop", json!({"id": id}), "stopped"),
        },
        Op::Agent { cmd } => match cmd {
            AgentCmd::List => get!("agent.list", json!({}), |v| {
                view::list(
                    v,
                    &[
                        ("id", "ID"),
                        ("state", "STATUS"),
                        ("role", "ROLE"),
                        ("tool", "TOOL"),
                        ("model", "MODEL"),
                        ("tokens", "TOKENS"),
                        ("task", "TASK"),
                    ],
                )
            }),
            AgentCmd::Definitions => get!("agent.definitions", out.place.clone(), move |v| definitions(lang, v)),
            AgentCmd::Show { id } => get!("agent.get", json!({"id": id}), |v| {
                let mut s = view::fields(
                    v,
                    &[
                        ("id", "Agent"),
                        ("role", "Role"),
                        ("state", "Status"),
                        ("parent", "Parent session"),
                        ("task", "Task"),
                        ("tool", "Tool"),
                        ("model", "Model"),
                        ("tokens", "Tokens"),
                        ("started_at", "Started"),
                        ("updated_at", "Updated"),
                        ("result", "Result"),
                    ],
                );
                s.push_str(&format!(
                    "\n\n{}",
                    view::list(
                        &v["tools"],
                        &[("tool", "TOOL"), ("status", "STATUS"), ("summary", "ACTION"), ("started_at", "STARTED")]
                    )
                ));
                s
            }),
            AgentCmd::Cancel { id } => act!("agent.cancel", json!({"id": id}), "cancelled"),
        },
        Op::Monitor { cmd } => match cmd {
            MonitorCmd::List => get!("monitor.list", json!({}), |v| {
                let table = view::list(
                    v,
                    &[
                        ("name", "NAME"),
                        ("health", "HEALTH"),
                        ("type", "TYPE"),
                        ("interval_secs", "EVERY"),
                        ("last_run_at", "CHECKED"),
                        ("summary", "LAST RESULT"),
                    ],
                );
                with_folders(table, v, true)
            }),
            MonitorCmd::Add { name, spec } => {
                let mut definition = monitor_spec(&name, &spec)?;
                let supports = link.hello().capabilities.iter().any(|c| c == "monitor.investigation_cwd");
                if spec.cwd.is_some() && definition["on_event"] != "investigate" {
                    bail!(Exit(exit::USAGE, out.lang.t("err.investigation_cwd")));
                }
                if spec.cwd.is_some() && !supports {
                    bail!(out.lang.tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)]));
                }
                if supports
                    && definition["on_event"] == "investigate"
                    && definition["investigation_cwd"].is_null()
                    && let Some(cwd) = session_cwd(spec.cwd.as_deref(), local)?
                {
                    definition["investigation_cwd"] = json!(cwd);
                }
                let v = link.act("monitor.create", json!({"spec": definition})).await?;
                out.put(&v, |v| {
                    let title = out.lang.tf("ops.monitor_added", &[("name", &name)]);
                    format!("{title}\n{}", folder(v, true)).trim_end().to_owned()
                });
            }
            MonitorCmd::Show { name } => get!("monitor.get", json!({"name": name}), pretty),
            MonitorCmd::Enable { name } => act!("monitor.enable", json!({"name": name}), "enabled"),
            MonitorCmd::Disable { name } => act!("monitor.disable", json!({"name": name}), "disabled"),
            MonitorCmd::Remove { name } => {
                act!("monitor.remove", json!({"name": name}), "removed; its past events were kept")
            }
            MonitorCmd::Logs { name, limit } => get!("monitor.logs", json!({"name": name, "limit": limit}), |v| {
                view::list(
                    v,
                    &[
                        ("created_at", "WHEN"),
                        ("severity", "SEV"),
                        ("kind", "KIND"),
                        ("count", "N"),
                        ("handled", "HANDLED"),
                        ("message", "MESSAGE"),
                    ],
                )
            }),
            MonitorCmd::Run { name } => {
                let v = link.act("monitor.run", json!({"name": name})).await?;
                out.put(&v, |v| {
                    view::fields(v, &[("ok", "Healthy"), ("message", "Result"), ("duration_ms", "Took ms")])
                });
                return Ok(if v["ok"] == true { 0 } else { exit::FAILED });
            }
        },
        Op::Schedule { cmd } => match cmd {
            ScheduleCmd::List => get!("schedule.list", json!({}), |v| {
                let table = view::list(
                    v,
                    &[
                        ("name", "NAME"),
                        ("enabled", "ON"),
                        ("when", "WHEN"),
                        ("what", "WHAT"),
                        ("next_run", "NEXT"),
                        ("last_run", "LAST"),
                        ("last_status", "RESULT"),
                        ("last_denied_count", "DENIED"),
                    ],
                );
                with_folders(table, v, false)
            }),
            ScheduleCmd::Show { name } => {
                let rows = link.get("schedule.list", json!({})).await?;
                let row = rows
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|v| v["name"] == name || v["id"] == name)
                    .with_context(|| out.lang.tf("err.no_schedule", &[("name", &name)]))?;
                out.put(row, |v| {
                    let mut text = pretty(v);
                    if v["cwd"].is_null() {
                        text = format!("{}\n{text}", folder(v, false)).trim_start().to_owned();
                    }
                    if let Some(n) = v["last_denied_count"].as_u64().filter(|n| *n > 0) {
                        text.push_str(&format!(
                            "\n{}",
                            out.lang.tf("ops.schedule_denied", &[("count", &n.to_string())])
                        ));
                    }
                    text
                });
            }
            ScheduleCmd::Add { name, spec } => {
                let v = link.act("schedule.create", json!({"spec": schedule_spec(&name, &spec, local)?})).await?;
                out.put(&v, |v| {
                    let title =
                        out.lang.tf("ops.schedule_added", &[("name", &name), ("next", &view::cell(&v["next_run"]))]);
                    format!("{title}\n{}", folder(v, false)).trim_end().to_owned()
                });
            }
            ScheduleCmd::Remove { name } => act!("schedule.remove", json!({"name": name}), "removed"),
            ScheduleCmd::Enable { name } => act!("schedule.enable", json!({"name": name}), "enabled"),
            ScheduleCmd::Disable { name } => act!("schedule.disable", json!({"name": name}), "disabled"),
            ScheduleCmd::Run { name } => act!("schedule.run", json!({"name": name}), "started"),
            ScheduleCmd::History { name } => get!("schedule.runs", json!({"name": name}), |v| {
                view::list(
                    v,
                    &[
                        ("due_at", "DUE"),
                        ("status", "STATUS"),
                        ("denied_count", "DENIED"),
                        ("attempt", "ATTEMPT"),
                        ("started_at", "STARTED"),
                        ("detail", "DETAIL"),
                    ],
                )
            }),
        },
        Op::Incident { cmd } => {
            match cmd {
                IncidentCmd::List { all, severity } => {
                    get!("incident.list", json!({"all": all, "severity": severity}), |v| {
                        view::list(
                            v,
                            &[
                                ("id", "ID"),
                                ("severity", "SEV"),
                                ("status", "STATUS"),
                                ("service", "SERVICE"),
                                ("title", "TITLE"),
                                ("occurrences", "N"),
                                ("opened_at", "OPENED"),
                            ],
                        )
                    })
                }
                IncidentCmd::Show { id } => get!("incident.get", json!({"id": id}), incident),
                IncidentCmd::Create { title, severity, service, description } => {
                    let v = link.act("incident.create", json!({"title": title, "severity": severity, "service": service, "description": description})).await?;
                    out.put(&v, |v| out.lang.tf("ops.incident_opened", &[("id", &view::short(&v["id"]))]));
                }
                IncidentCmd::Acknowledge { id } => act!("incident.acknowledge", json!({"id": id}), "acknowledged"),
                IncidentCmd::Resolve { id, note, cause, false_positive } => {
                    act!(
                        "incident.resolve",
                        json!({"id": id, "note": note.unwrap_or_default(), "cause": cause, "false_positive": false_positive}),
                        "resolved"
                    )
                }
                IncidentCmd::Note { id, text } => act!("incident.note", json!({"id": id, "text": text}), "noted"),
                IncidentCmd::Investigate { id } => {
                    act!("incident.investigate", json!({"id": id}), "investigation started")
                }
            }
        }
        Op::Report(r) => return report(link, r, out).await,
        Op::Notification { cmd } => match cmd {
            NotificationCmd::List => get!("notification.list", json!({}), |v| {
                view::list(
                    v,
                    &[
                        ("created_at", "WHEN"),
                        ("channel", "CHANNEL"),
                        ("severity", "SEV"),
                        ("status", "STATUS"),
                        ("attempts", "TRIES"),
                        ("title", "TITLE"),
                        ("last_error", "ERROR"),
                    ],
                )
            }),
            NotificationCmd::Test { channel } => act!("notification.test", json!({"channel": channel}), "delivered"),
        },
        Op::Learning { cmd } => {
            let decide = |name: String, to: &str| json!({"name": name, "decision": to});
            match cmd {
                LearningCmd::List => get!("learning.list", json!({}), move |v| {
                    format!(
                        "{}\n{}\n\n{}\n{}\n\n{}\n{}",
                        view::bold(&lang.word("label", "Skill versions")),
                        view::list(
                            &v["skills"],
                            &[
                                ("name", "NAME"),
                                ("version", "V"),
                                ("state", "STATE"),
                                ("origin", "ORIGIN"),
                                ("uses", "USES"),
                                ("successes", "OK"),
                                ("failures", "FAILED")
                            ]
                        ),
                        view::bold(&lang.word("label", "Proposals")),
                        view::list(
                            &v["proposals"],
                            &[("id", "ID"), ("kind", "KIND"), ("status", "STATUS"), ("title", "TITLE")]
                        ),
                        view::bold(&lang.word("label", "Experiences")),
                        view::list(
                            &v["experiences"],
                            &[
                                ("id", "ID"),
                                ("service", "SERVICE"),
                                ("title", "TITLE"),
                                ("outcome", "OUTCOME"),
                                ("created_at", "WHEN")
                            ]
                        )
                    )
                }),
                LearningCmd::Metrics => get!("learning.get", json!({"id": "metrics"}), pretty),
                LearningCmd::Show { id } => get!("learning.get", json!({"id": id}), pretty),
                LearningCmd::Run => {
                    let v = link.act("learning.run", json!({})).await?;
                    out.put(&v, pretty);
                }
                LearningCmd::Validate { name } => {
                    let v = link.act("learning.decide", decide(name, "validate")).await?;
                    out.put(&v, pretty);
                }
                LearningCmd::Approve { name } => act!("learning.decide", decide(name, "approve"), "approved"),
                LearningCmd::Activate { name } => act!("learning.decide", decide(name, "activate"), "active"),
                LearningCmd::Reject { name } => act!("learning.decide", decide(name, "reject"), "rejected"),
                LearningCmd::Deprecate { name } => act!("learning.decide", decide(name, "deprecate"), "deprecated"),
                LearningCmd::Rollback { name } => act!("learning.decide", decide(name, "rollback"), "rolled back"),
            }
        }
        Op::Policy { cmd } => match cmd {
            PolicyCmd::Status => get!("policy.status", json!({}), |v| {
                view::fields(
                    v,
                    &[
                        ("paused", "Emergency pause"),
                        ("remediation_disabled", "Remediation off"),
                        ("profile", "Interactive work"),
                        ("daemon_profile", "Unattended work"),
                    ],
                )
            }),
            PolicyCmd::Pause => act!("policy.pause", json!({}), "paused: no agent action runs until `policy resume`"),
            PolicyCmd::Resume => {
                let v = link.act("policy.resume", json!({})).await?;
                out.put(&v, |_| out.lang.t("ops.policy_resumed"));
            }
            PolicyCmd::Remediation { state } => {
                let on = matches!(state, Switch::On);
                act!(
                    "policy.remediation",
                    json!({"enabled": on}),
                    if on { "automatic remediation is on" } else { "automatic remediation is off" }
                )
            }
        },
        Op::Memory { cmd } => match cmd {
            MemoryCmd::Files => get!("instruction.list", out.place.clone(), move |v| files(lang, v)),
            MemoryCmd::Allow { path, yes } => decide_file(link, &path, true, yes, out).await?,
            MemoryCmd::Deny { path } => decide_file(link, &path, false, true, out).await?,
            MemoryCmd::Search { query } => get!("memory.search", json!({"query": query.join(" ")}), |v| {
                view::list(
                    v,
                    &[("id", "ID"), ("kind", "KIND"), ("scope", "SCOPE"), ("title", "TITLE"), ("content", "CONTENT")],
                )
            }),
            MemoryCmd::Show { id } => get!("memory.get", json!({"id": id}), |v| format!(
                "{} {}\n{}",
                view::cell(&v["id"]),
                view::cell(&v["title"]),
                view::clean(v["content"].as_str().unwrap_or(""))
            )),
            MemoryCmd::Add { text } => {
                let v = link.act("memory.save", json!({"content": text.join(" ")})).await?;
                out.put(&v, |v| out.lang.tf("ops.saved_as", &[("id", &view::cell(&v["id"]))]));
            }
            MemoryCmd::Edit { id } => {
                if out.confirm.is_none() {
                    bail!(out.lang.t("err.editor_memory"));
                }
                out.put(&edit_memory(link, &id).await?, changed);
            }
            MemoryCmd::Delete { id } => act!("memory.delete", json!({"id": id}), "deleted"),
        },
        Op::Mcp { cmd } => return mcp(link, cmd, out).await,
        Op::Hooks { cmd } => return hooks(link, cmd.unwrap_or(HooksCmd::List), out).await,
        Op::Commands => get!("command.list", out.place.clone(), commands),
        Op::Tools => get!("tool.list", json!({}), |v| view::list(
            v,
            &[("name", "NAME"), ("category", "CATEGORY"), ("risk", "MIN RISK"), ("description", "DESCRIPTION")]
        )),
        Op::Usage => {
            let v = link.get("daemon.snapshot", json!({"tasks": 0})).await?;
            out.wide(&json!({"usage": v["usage"], "providers": v["providers"]}), move |v| {
                let models: Vec<Value> = v["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|p| {
                        p["models"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|m| {
                                let mut m = m.clone();
                                m["state"] = p["state"].clone();
                                m["provider"] = p["provider"].clone();
                                m
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect();
                format!(
                    "{}\n\n{}",
                    view::usage(&v["usage"], lang),
                    view::list(
                        &json!(models),
                        &[
                            ("provider", "PROVIDER"),
                            ("model", "MODEL"),
                            ("state", "STATUS"),
                            ("latency_ms", "LATENCY MS"),
                            ("tokens_per_sec", "TOKENS/S"),
                            ("failures", "FAILURES")
                        ]
                    )
                )
            })
        }
        Op::Audit { limit } => get!("audit.list", json!({"limit": limit}), |v| {
            view::list(
                v,
                &[("at", "WHEN"), ("actor", "ACTOR"), ("action", "ACTION"), ("target", "TARGET"), ("detail", "DETAIL")],
            )
        }),
        Op::Logs { limit } => get!("daemon.logs", json!({"limit": limit}), |v| {
            v["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| view::clean(l.as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n")
        }),
        Op::Events(a) => {
            let f = Filter {
                session: a.session.unwrap_or_default(),
                kinds: a.kind,
                exclude: vec!["message.delta".into()],
                ..Default::default()
            };
            let v = link.get("event.query", json!({"filter": f, "since": a.since, "limit": a.limit})).await?;
            let mut p = Printer::new(true).speaking(out.lang);
            let mut last = 0;
            for e in v.as_array().into_iter().flatten() {
                last = e["seq"].as_i64().unwrap_or(0);
                if out.json {
                    (out.write)(&e.to_string());
                } else if let Some(t) = p.event(&serde_json::from_value(e.clone())?) {
                    (out.write)(&t);
                }
            }
            if a.follow {
                return follow(link, f, last, out, None).await;
            }
        }
    }
    Ok(0)
}

pub fn pretty(v: &Value) -> String {
    view::clean(&toml::to_string_pretty(&strip_null(v)).unwrap_or_else(|_| v.to_string()))
}
fn strip_null(v: &Value) -> Value {
    match v {
        Value::Object(o) => o.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), strip_null(v))).collect(),
        Value::Array(a) => a.iter().filter(|v| !v.is_null()).map(strip_null).collect(),
        v => v.clone(),
    }
}

fn view_status(v: &Value) -> String {
    let mut v = v.clone();
    // An older daemon says nothing about it.
    if v["sandbox"].is_object() {
        v["sandbox"] = json!(view::sandbox(&v["sandbox"], view::screen()));
    }
    view::fields(
        &v,
        &[
            ("path", "Directory"),
            ("exists", "Exists"),
            ("root", "Repository"),
            ("branch", "Branch"),
            ("head", "Commit"),
            ("dirty", "Uncommitted files"),
            ("changes", "Changes"),
            ("sandbox", "Sandbox"),
        ],
    )
}

fn incident(v: &Value) -> String {
    let mut s = view::fields(
        v,
        &[
            ("id", "Incident"),
            ("title", "Title"),
            ("severity", "Severity"),
            ("status", "Status"),
            ("service", "Service"),
            ("owner", "Owner"),
            ("monitor", "Monitor"),
            ("occurrences", "Occurrences"),
            ("opened_at", "Opened"),
            ("acknowledged_by", "Acknowledged by"),
            ("resolved_at", "Resolved"),
            ("description", "Description"),
            ("root_cause", "Verified cause"),
            ("plan", "Plan"),
            ("resolution", "Resolution"),
            ("related_to", "Related to"),
            ("session_id", "Session"),
        ],
    );
    if let Some(h) = v["hypotheses"].as_array().filter(|h| !h.is_empty()) {
        s.push_str(&format!("\n\n{}", view::bold(&view::screen_word("Hypotheses (not verified)"))));
        for h in h {
            let q = view::tf("ops.confidence", &[("n", &view::cell(&h["confidence"]))]);
            s.push_str(&format!("\n- {} ({q})", view::cell(&h["text"])));
        }
    }
    s.push_str(&format!("\n\n{}", view::bold(&view::screen_word("Timeline"))));
    for t in v["timeline"].as_array().into_iter().flatten() {
        s.push_str(&format!(
            "\n{}  {}  {}",
            view::cell(&t["at"]),
            view::cell(&t["actor"]),
            view::screen().word("cell", &view::cell(&t["message"]))
        ));
    }
    s
}

fn created(lang: Lang, v: &Value) -> String {
    lang.tf("ops.session_created", &[("name", &view::cell(&v["name"])), ("id", &view::short(&v["id"]))])
}

async fn session(link: &Arc<Link>, cmd: SessionCmd, local: bool, out: &Out<'_>) -> Result<i32> {
    let simple = |m: &'static str, s: String, t: &'static str| async move {
        let v = link.act(m, json!({"session": s})).await?;
        out.done(&v, t);
        anyhow::Ok(())
    };
    match cmd {
        SessionCmd::List { all, limit, search, cwd, running } => {
            let cwd = match cwd {
                Some(d) if local => Some(std::path::absolute(d)?.to_string_lossy().into_owned()),
                other => other,
            };
            let query = crate::sessions::Query { all, limit, search, cwd, running };
            let v = Value::Array(query.list(link).await?);
            out.wide(&v, view::sessions);
        }
        SessionCmd::Create { name, new, description, label, instructions, priority, tool, token_budget } => {
            let p = obj(&[
                ("name", json!(name)),
                ("description", json!(description)),
                ("labels", json!(label)),
                ("instructions", json!(instructions)),
                ("priority", json!(priority)),
                ("tools", if tool.is_empty() { Value::Null } else { json!(tool) }),
                ("token_budget", json!(token_budget)),
            ]);
            let v = link.act("session.create", merge(p, new_session(&new, local, link)?)).await?;
            out.put(&v, |v| created(out.lang, v));
        }
        SessionCmd::Check { ref session } | SessionCmd::Recover { ref session } => {
            if !link.hello().capabilities.iter().any(|s| s == "session.recovery") {
                bail!(view::tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)]));
            }
            let p = json!({"session": session});
            let v = if matches!(cmd, SessionCmd::Check { .. }) {
                link.get("session.check", p).await?
            } else {
                link.act_now("session.recover", p).await?
            };
            out.put(&v, |v| {
                out.lang.t(match v["issue"].as_str() {
                    Some("transcript_missing") => "ops.transcript_missing",
                    Some("transcript_access") => "ops.transcript_access",
                    _ if v["ok"] != true => "ops.transcript_invalid",
                    _ if v["isolated"] == true => "ops.transcript_held",
                    _ if v["released"] == true => "ops.transcript_recovered",
                    _ => "ops.transcript_ok",
                })
            });
            if v["ok"] != true {
                return Ok(1);
            }
        }
        SessionCmd::Show { session } => {
            let v = link.get("session.get", json!({"session": session})).await?;
            out.wide(&v, view::session);
        }
        SessionCmd::Rename { session, name } => {
            let v = link.act("session.update", rename(&session, &name.join(" "))).await?;
            out.done(&v, "renamed");
        }
        SessionCmd::Set {
            session,
            description,
            model,
            permission,
            priority,
            instructions,
            label,
            token_budget,
            notify,
        } => {
            let p = obj(&[
                ("session", json!(session)),
                ("description", json!(description)),
                ("model", json!(model)),
                ("permission", json!(permission)),
                ("priority", json!(priority)),
                ("instructions", json!(instructions)),
                ("labels", json!(label)),
                ("token_budget", json!(token_budget)),
                ("notify", json!(notify)),
            ]);
            let v = link.act("session.update", p).await?;
            out.done(&v, "updated");
        }
        SessionCmd::Resume { session } => simple("session.resume", session, "resumed").await?,
        SessionCmd::Pause { session } => simple("session.pause", session, "paused after the current step").await?,
        SessionCmd::Stop { session } => simple("session.stop", session, "stopped").await?,
        SessionCmd::Restart { session } => simple("session.restart", session, "restarted").await?,
        SessionCmd::Interrupt { session } => {
            simple("session.interrupt", session, "cancelling the current task").await?
        }
        SessionCmd::Archive { session } => simple("session.archive", session, "archived").await?,
        SessionCmd::Restore { session } => simple("session.restore", session, "restored").await?,
        SessionCmd::Summary { session, edit, set } => {
            if edit {
                if out.confirm.is_none() {
                    bail!(out.lang.t("err.editor_summary"));
                }
                out.put(&edit_summary(link, &session).await?, changed);
            } else if let Some(f) = set {
                let text = if f.as_os_str() == "-" {
                    std::io::read_to_string(std::io::stdin())?
                } else {
                    std::fs::read_to_string(&f).with_context(|| f.display().to_string())?
                };
                let v = link.act("session.summarize", json!({"session": session, "text": text})).await?;
                out.done(&v, "saved");
            } else {
                let v = link.get("session.summary", json!({"session": session})).await?;
                out.put(&v, |v| match v["summary"].as_str() {
                    Some("") | None => out.lang.t("ops.not_shortened"),
                    Some(t) => view::clean(t),
                });
            }
        }
        SessionCmd::Compact { session, focus } => {
            let v = link.act("session.compact", json!({"session": session, "focus": focus.join(" ")})).await?;
            out.put(&v, |v| {
                if v["compacted"] == true {
                    let (before, after) = (v["before"].to_string(), v["after"].to_string());
                    out.lang.tf("ops.compacted", &[("before", &before), ("after", &after)])
                } else {
                    out.lang.t("ops.nothing_to_shorten")
                }
            });
        }
        SessionCmd::Fork { session, name, empty } => {
            let v = link.act("session.fork", json!({"session": session, "name": name, "history": !empty})).await?;
            out.put(&v, |v| created(out.lang, v));
        }
        SessionCmd::Handoff { session, to, name, profile, prompt, note, preview } => {
            let p = obj(&[
                ("session", json!(session)),
                ("to", json!(to)),
                ("name", json!(name)),
                ("profile", json!(profile)),
                ("prompt", json!(prompt)),
                ("note", json!(note)),
                ("preview", json!(preview)),
            ]);
            let v = link.act("session.handoff", p).await?;
            out.put(&v, |v| {
                if preview {
                    view::clean(v["handoff"].as_str().unwrap_or(""))
                } else {
                    let (name, id) = (view::cell(&v["session"]["name"]), view::short(&v["session"]["id"]));
                    out.lang.tf("ops.handed_off", &[("name", &name), ("id", &id)])
                }
            });
        }
        SessionCmd::Export { session, output, markdown } => {
            let v = link.export(&session).await?;
            let t = if markdown { transcript(&v) } else { serde_json::to_string_pretty(&v)? };
            match output {
                Some(f) => {
                    healix_core::paths::write_private(&f, t.as_bytes()).with_context(|| f.display().to_string())?;
                    let path = f.display().to_string();
                    out.put(&json!({"path": f}), |_| out.lang.tf("ops.written", &[("path", &path)]));
                }
                None => (out.write)(&t),
            }
        }
        SessionCmd::Changes { session, latest, file } => {
            let v = if latest || file.is_some() {
                reviewed(link, &session, file.as_deref()).await?
            } else {
                link.get("session.changes", json!({"session": session})).await?
            };
            out.put(&v, |v| changes(v, usize::MAX));
        }
        SessionCmd::Undo { session, file: Some(path), yes, .. } => {
            let v = undo_file(link, &session, &path, |diff, question| {
                Ok(yes || out.confirm.is_some_and(|ask| ask(&format!("{diff}\n{question}"))))
            })
            .await?
            .ok_or_else(|| Exit(exit::USAGE, out.lang.t("undo.file_confirm")))?;
            out.put(&v, undone);
        }
        SessionCmd::Undo { session, leave_files: true, .. } => {
            let v = link.act("session.leave_files", json!({"session": session})).await?;
            out.put(&v, |v| format!("{}\n{}", out.lang.t("ops.left_alone"), undone(v)));
        }
        SessionCmd::Undo { session, force, .. } => {
            let mut p = json!({"session": session, "discard": force});
            let v = loop {
                let e = match link.act("session.undo", p.clone()).await {
                    Ok(v) => break v,
                    Err(e) => e,
                };
                if e.data["reason"] != "outside" {
                    return Err(e.into());
                }
                let files = e.data["files"].as_array().into_iter().flatten().map(view::cell);
                let said = files.fold(out.lang.t("undo.outside"), |all, f| format!("{all}\n  {f}"));
                let q = format!("{said}\n{}", out.lang.t("ops.go_back_anyway"));
                if !out.confirm.is_some_and(|ask| ask(&q)) {
                    bail!(Exit(exit::USAGE, format!("{said}\n{}", out.lang.t("err.force"))));
                }
                p["discard"] = e.data["files"].clone();
            };
            out.put(&v, undone);
        }
        SessionCmd::Redo { session } => {
            let v = link.act("session.redo", json!({"session": session})).await?;
            out.put(&v, undone);
        }
        SessionCmd::History { session, limit } => {
            let v = link.get("session.history", json!({"session": session, "limit": limit})).await?;
            out.put(&v, |v| transcript(&json!({"messages": v.as_array().into_iter().flatten().map(|m| m["message"].clone()).collect::<Vec<_>>()})));
        }
        SessionCmd::Delete { session, yes } => {
            let v = link.get("session.get", json!({"session": session})).await?;
            let q = out.lang.tf(
                "ops.delete_ask",
                &[
                    ("name", &view::cell(&v["name"])),
                    ("id", &view::cell(&v["id"])),
                    ("dir", &view::cell(&v["workspace"])),
                ],
            );
            if !yes && !out.confirm.is_some_and(|ask| ask(&q)) {
                bail!(Exit(exit::USAGE, out.lang.t("err.not_deleted")));
            }
            let v = link.act("session.delete", json!({"session": v["id"], "confirm": v["id"]})).await?;
            out.done(&v, "deleted");
        }
    }
    Ok(0)
}

pub fn transcript(v: &Value) -> String {
    let mut s = String::new();
    for m in v["messages"].as_array().into_iter().flatten() {
        let m = if m["body"].is_object() {
            &m["body"]
        } else if m["message"].is_object() {
            &m["message"]
        } else {
            m
        };
        let role = m["role"].as_str().unwrap_or("");
        let text = view::clean(m["content"].as_str().or(m["text"].as_str()).unwrap_or(""));
        if role == "tool" {
            s.push_str(&format!(
                "### tool result\n\n```\n{}\n```\n\n",
                healix_core::text::truncate_middle(&text, 2000).0
            ));
            continue;
        }
        if !text.is_empty() {
            s.push_str(&format!("## {role}\n\n{text}\n\n"));
        }
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            s.push_str(&format!(
                "### tool {}\n\n```json\n{}\n```\n\n",
                view::cell(&c["name"]),
                view::clean(&serde_json::to_string_pretty(&c["arguments"]).unwrap_or_default())
            ));
        }
    }
    s.trim_end().into()
}

async fn task(link: &Arc<Link>, cmd: TaskCmd, out: &Out<'_>) -> Result<i32> {
    match cmd {
        TaskCmd::List(_) => {}
        TaskCmd::Receipt { request } => {
            let v = link.get("request.status", json!({"request_id":request})).await?;
            let key = match v["outcome"].as_str() {
                Some("succeeded") => "ops.receipt_ok",
                Some("pending") => "ops.receipt_pending",
                Some("failed") => "ops.receipt_failed",
                _ => "ops.receipt_unknown",
            };
            out.put(&v, |_| out.lang.t(key));
            return Ok(i32::from(v["outcome"] != "succeeded"));
        }
        TaskCmd::Submit { session, prompt, opts } => {
            let p = json!({"session": session, "prompt": prompt.join(" "), "background": true});
            let p = merge(p, task_params(&opts));
            let v = if out.show.is_some() {
                link.act("task.submit", p).await?
            } else {
                crate::admission::submit(link, out.lang, p).await?
            };
            out.put(&v, |v| {
                out.lang.tf(
                    "ops.task_in",
                    &[
                        ("id", &view::short(&v["id"])),
                        ("state", &out.lang.word("dash.state", &view::cell(&v["state"]))),
                        ("session", &view::cell(&v["session_name"])),
                    ],
                )
            });
        }
        TaskCmd::Show { id } => {
            let v = link.get("task.get", json!({"id": id})).await?;
            out.wide(&link.complete_result(v).await?, view::task);
        }
        TaskCmd::Logs { id, follow: f, since } => {
            let v = link.get("task.logs", json!({"id": id, "since": since})).await?;
            let mut p = Printer::default();
            for e in v["events"].as_array().into_iter().flatten() {
                if out.json {
                    (out.write)(&e.to_string());
                } else if let Some(t) = p.event(&serde_json::from_value(e.clone())?) {
                    (out.write)(&t);
                }
            }
            let done = !v["task"]["finished_at"].is_null();
            if f && !done {
                let id = v["task"]["id"].as_str().unwrap_or("").to_string();
                let filter = Filter { task: id.clone(), exclude: vec!["message.delta".into()], ..Default::default() };
                return follow(link, filter, v["seq"].as_i64().unwrap_or(0), out, Some(&id)).await;
            }
        }
        TaskCmd::Pause { id } => {
            let v = link.act("task.pause", json!({"id": id})).await?;
            out.done(&v, "pausing after the current step");
        }
        TaskCmd::Resume { id, reviewed_attempt } => {
            let task = link.get("task.get", json!({"id":id})).await?;
            let mut p = json!({"id":task["id"]});
            if let Some(attempt) = reviewed_attempt {
                p["reviewed_attempt"] = json!(attempt);
                if let Some(why) = out.lang.task_limit(task["limit_kind"].as_str().unwrap_or("")) {
                    if out.json {
                        eprintln!("{why}");
                    } else {
                        (out.write)(&why);
                    }
                }
            }
            let here = out.standalone_command && task["can_resume"] == true;
            let v = link.act("task.resume", p).await?;
            if here {
                let end = wait_task(link, &id, None).await?;
                out.wide(&end, view::task);
                return Ok(task_exit(&end));
            }
            out.done(&v, "resumed");
        }
        TaskCmd::Cancel { id } => {
            let v = link.act("task.cancel", json!({"id": id})).await?;
            out.done(&v, "cancelling");
        }
        TaskCmd::StopCommand { id, command } => {
            let v = link.act("task.stop_command", json!({"id":id,"command":command})).await?;
            out.put(&v, |_| out.lang.t("ops.interrupted_stop_requested"));
        }
        TaskCmd::Retry { id } => {
            let v = link.act("task.retry", json!({"id": id})).await?;
            out.put(&v, |v| out.lang.tf("ops.resubmitted", &[("id", &view::short(&v["id"]))]));
        }
        TaskCmd::Wait { id, timeout } => {
            let v = wait_task(link, &id, timeout).await?;
            if !out.json && v["pending_save"] == true {
                eprintln!("{}", view::yellow(&out.lang.t("progress.pending_save")));
            }
            if !out.json
                && let Some(left) = out.lang.left_over(&v)
            {
                eprintln!("{left}");
            }
            out.put(&v, |v| {
                let r = view::clean(v["result"].as_str().unwrap_or(""));
                if let Some(why) = out.lang.task_limit(v["limit_kind"].as_str().unwrap_or("")) {
                    return format!("{why}\n{r}");
                }
                if r.is_empty() {
                    let state = out.lang.word("dash.state", &view::cell(&v["state"]));
                    format!("{state} {}", view::clean(v["error"].as_str().unwrap_or("")))
                } else {
                    r
                }
            });
            return Ok(task_exit(&v));
        }
        TaskCmd::Priority { id, priority } => {
            let v = link.act("task.priority", json!({"id": id, "priority": priority})).await?;
            out.done(&v, "changed");
        }
    }
    Ok(0)
}

async fn report(link: &Arc<Link>, r: Report, out: &Out<'_>) -> Result<i32> {
    if r.kind == "list" {
        let v = link.get("report.list", json!({})).await?;
        out.wide(&v, |v| {
            view::list(
                v,
                &[
                    ("id", "ID"),
                    ("kind", "KIND"),
                    ("period_start", "FROM"),
                    ("period_end", "TO"),
                    ("created_at", "CREATED"),
                    ("path", "FILE"),
                ],
            )
        });
        return Ok(0);
    }
    let format = if out.json { "json" } else { &r.format };
    let v = if r.kind == "show" {
        link.get("report.get", json!({"id": r.id, "format": format, "language": r.language})).await?
    } else {
        let p = obj(&[
            ("kind", json!(r.kind)),
            ("incident", json!(r.id)),
            ("from", json!(r.from)),
            ("to", json!(r.to)),
            ("format", json!(format)),
            ("language", json!(r.language)),
        ]);
        link.act("report.generate", p).await?
    };
    let text = match &v["content"] {
        Value::String(s) => s.clone(),
        v => serde_json::to_string_pretty(v)?,
    };
    match r.output {
        Some(f) => {
            std::fs::write(&f, text).with_context(|| f.display().to_string())?;
            let path = f.display().to_string();
            out.put(&json!({"path": f, "id": v["id"]}), |_| out.lang.tf("ops.written", &[("path", &path)]));
        }
        None => (out.write)(&view::clean(&text)),
    }
    Ok(0)
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn a_relative_schedule_directory_belongs_to_the_client() {
        let a = ScheduleSpecArgs {
            every: Some(600),
            prompt: Some("test".into()),
            cwd: Some("child".into()),
            ..Default::default()
        };
        let v = schedule_spec("local", &a, true).unwrap();
        assert_eq!(v["action"]["cwd"], json!(std::env::current_dir().unwrap().join("child")));
        assert_eq!(schedule_spec("remote", &a, false).unwrap()["action"]["cwd"], "child");
        let a = ScheduleSpecArgs { cwd: None, ..a };
        assert!(schedule_spec("remote", &a, false).unwrap()["action"].get("cwd").is_none());
    }
}
