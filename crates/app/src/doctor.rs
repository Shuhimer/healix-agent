//! `doctor`: what works on this machine and what does not.
use crate::connect::App;
use crate::view;
use healix_core::brand;
use healix_platform::shell::{Shell, which};
use healix_platform::{host, service, sys};
use serde_json::{Value, json};
use std::io::IsTerminal;

struct Report(Vec<Value>);
impl Report {
    fn add(&mut self, area: &str, name: &str, status: &str, detail: impl Into<String>) {
        self.row(area, name, status, detail);
    }

    fn row(&mut self, area: &str, name: &str, status: &str, detail: impl Into<String>) -> &mut Value {
        self.0.push(json!({"area": area, "check": name, "status": status, "detail": healix_core::redact::redact(&detail.into())}));
        self.0.last_mut().unwrap()
    }

    // Probe even when off only on explicit request. On macOS this starts sandbox-exec.
    fn sandbox_support(&mut self, lang: healix_core::Lang) {
        match healix_platform::sandbox::support() {
            Ok(s) => {
                let detail = lang.tf("doctor.sandbox_available", &[("means", s.means)]);
                let row = self.row("tools", "sandbox support", "ok", detail);
                row["available"] = json!(true);
                row["means"] = json!(s.means);
                row["signals"] = json!(s.signals);
                row["devices"] = json!(s.devices);
            }
            Err(why) => {
                let detail = lang.tf("doctor.sandbox_unavailable", &[("why", &why.text(lang))]);
                let row = self.row("tools", "sandbox support", "fail", detail);
                row["available"] = json!(false);
                row["reason"] = json!(why.key);
            }
        }
    }
}

pub async fn check(app: &App, online: bool) -> Value {
    check_for(app, online, None).await
}

pub async fn check_for(app: &App, online: bool, purpose: Option<&str>) -> Value {
    // What a program reads stays English.
    let lang = if app.global.json { healix_core::Lang::En } else { app.lang };
    let say = |key: &str, args: &[(&str, &str)]| lang.tf(&format!("doctor.{key}"), args);
    let program = [("program", brand::BIN_NAME)];
    let mut r = Report(vec![]);
    let h = host::info();
    r.add("system", "platform", "ok", format!("{} ({} {})", h.os_version, h.os, h.arch));
    r.add("system", "host", "ok", say("cpus", &[("host", &h.hostname), ("n", &h.cpus.to_string())]));
    let who = format!("{}{}", sys::username(), if h.privileged { say("privileged", &[]) } else { String::new() });
    r.add("system", "account", if h.privileged { "warn" } else { "ok" }, who);
    r.add("system", "executable", "ok", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default());

    r.add("system", "updates", "ok", crate::update::status(app, lang));

    let running = app.daemon_running().await;
    // Do not start a daemon or let a stalled one block offline diagnostics.
    if running {
        let info = async {
            let c = app.open_daemon(app.identity("doctor")).await.ok()?;
            c.link.get("daemon.info", json!({})).await.ok()
        };
        if let Ok(Some(info)) = tokio::time::timeout(std::time::Duration::from_secs(2), info).await
            && let Some(n) = info["storage"]["pending_outcomes"].as_u64()
        {
            let healthy = n == 0
                && !["active_write_ms", "oldest_write_wait_ms"]
                    .iter()
                    .any(|key| info["storage"][*key].as_u64().is_some_and(|ms| ms >= 10_000))
                && info["storage"]["recovery_required"].as_u64().unwrap_or_default() == 0
                && !matches!(info["storage"]["pressure"].as_str(), Some("critical" | "conserve" | "warn"));
            let status = if healthy { "ok" } else { "warn" };
            let row = r.row("storage", "writer", status, view::writer_status(lang, &info["storage"]));
            row["pending_outcomes"] = json!(n);
            for key in [
                "waiting_writes",
                "oldest_write_wait_ms",
                "active_write_ms",
                "last_write_ms",
                "write_failure_ms",
                "wal_bytes",
                "wal_frames",
                "checkpointed_frames",
                "wal_sample_ms",
            ] {
                if let Some(n) = info["storage"][key].as_u64() {
                    row[key] = json!(n);
                }
            }
            for key in ["oldest_pending_ms", "recovery_required", "pressure"] {
                row[key] = info["storage"][key].clone();
            }
        }
    }
    let web = if running { crate::web::status(app) } else { json!({"state":"off"}) };
    if web["state"] != "off" {
        r.add("system", "web", if web["state"] == "failed" { "warn" } else { "ok" }, crate::web::describe(&web));
    }
    if purpose == Some("web") && web["state"] != "on" {
        r.add("system", "web", "fail", say("web_required", &program));
    }
    let tty = std::io::stdout().is_terminal();
    let (w, ht) = crossterm::terminal::size().unwrap_or((0, 0));
    r.add(
        "terminal",
        "terminal",
        if tty { "ok" } else { "warn" },
        if tty { format!("{w}x{ht}") } else { say("no_terminal", &[]) },
    );
    let utf8 = cfg!(windows)
        || ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .find(|v| !v.is_empty())
            .is_some_and(|v| v.to_lowercase().replace('-', "").contains("utf8"));
    r.add(
        "terminal",
        "character set",
        if utf8 { "ok" } else { "warn" },
        if utf8 { "UTF-8".into() } else { say("not_utf8", &[]) },
    );
    r.add(
        "terminal",
        "language",
        "ok",
        format!(
            "{} ({})",
            // That of the output is always English in JSON.
            app.config.language.interface().code(),
            say(if app.config.language.interface == "auto" { "from_system" } else { "configured" }, &[])
        ),
    );

    let shells = Shell::discover();
    let names: Vec<&str> = shells.iter().map(|s| s.name).collect();
    match Shell::select(&app.config.execution.shell) {
        Ok(s) => r.add("tools", "shell", "ok", say("shell", &[("shell", s.name), ("all", &names.join(", "))])),
        Err(e) => r.add("tools", "shell", "fail", view::error(&e)),
    }
    for (t, why) in [("git", "for_git"), ("ssh", "for_ssh"), ("kubectl", "for_kubectl")] {
        let found = which(t);
        let kube = app.config.remotes.values().any(|r| r.transport == healix_core::config::RemoteTransport::Kubernetes);
        let status = if found.is_some() {
            "ok"
        } else if t == "kubectl" && !kube {
            "info"
        } else {
            "warn"
        };
        r.add(
            "tools",
            t,
            status,
            found.map_or_else(|| say("not_found", &[("why", &say(why, &[]))]), |p| p.display().to_string()),
        );
    }

    let (status, detail) = web_search(app, online, &say).await;
    r.add("tools", "web search", status, detail);

    let f = app.paths.config_file();
    let problems = app.config.validate();
    let detail = if !f.exists() {
        say("no_file", &[("file", &f.display().to_string()), ("program", brand::BIN_NAME)])
    } else if problems.is_empty() {
        f.display().to_string()
    } else {
        problems.join("; ")
    };
    r.add(
        "configuration",
        "file",
        if !problems.is_empty() {
            "fail"
        } else if f.exists() {
            "ok"
        } else {
            "warn"
        },
        detail,
    );
    if !app.config.shared.notes.is_empty() {
        r.add("configuration", "without effect", "warn", app.config.shared.notes.join("; "));
    }
    #[cfg(unix)]
    if let Ok(m) = f.metadata() {
        use std::os::unix::fs::MetadataExt;
        if m.mode() & 0o077 != 0 {
            r.add("configuration", "permissions", "warn", say("readable", &[("file", &f.display().to_string())]));
        }
    }
    match crate::chat::input_history::load(app, "") {
        Ok((_, 0)) => {}
        Ok((_, n)) => r.add("storage", "input history", "warn", say("history_skipped", &[("n", &n.to_string())])),
        Err(_) => r.add("storage", "input history", "warn", say("history_unavailable", &[])),
    }
    match app.db().and_then(|db| Ok((db.integrity()?, db.verify_audit()?, db.schema_version()?))) {
        Ok((p, a, v)) if p.is_empty() && a.is_ok() => {
            let n = a.unwrap_or(0).to_string();
            r.add("storage", "database", "ok", say("schema", &[("version", &v.to_string()), ("n", &n)]))
        }
        Ok((p, a, _)) => r.add(
            "storage",
            "database",
            "fail",
            format!(
                "{} {}",
                p.join("; "),
                a.err().map(|n| say("altered", &[("record", &n.to_string())])).unwrap_or_default()
            ),
        ),
        Err(e) => r.add("storage", "database", "fail", view::error(&e)),
    }
    let require_sandbox = purpose == Some("sandbox");
    if require_sandbox {
        r.sandbox_support(lang);
    }
    if let (Ok(db), Ok(dir)) = (app.db(), std::env::current_dir()) {
        match healix_agent::PolicyEngine::new(&app.config, &app.paths, db) {
            Ok(p) => {
                let s = p.sandbox_status(Some(&dir));
                let state = s["state"].as_str();
                let status = match state {
                    _ if require_sandbox && state != Some("on") => "fail",
                    Some("off") => "info",
                    Some("on") if s["signals"] == true && s["devices"] == true => "ok",
                    Some("refused") => "fail",
                    _ => "warn",
                };
                let mut detail = view::sandbox(&s, lang);
                if state == Some("off") && !require_sandbox {
                    detail.push_str(&say("sandbox_probe", &program));
                }
                r.row("tools", "sandbox", status, detail)["state"] = s["state"].clone();
            }
            Err(e) => r.add("tools", "sandbox", "fail", format!("{e:#}")),
        }
    } else if require_sandbox {
        r.add("tools", "sandbox", "fail", say("sandbox_unknown", &[]));
    }
    if let (Ok(db), Ok(dir)) = (app.db(), std::env::current_dir()) {
        use healix_agent::project_hooks::{Project, State, soon};
        let read = soon(&db, app.config.shared.hooks_off, &Default::default(), &dir, None, &Default::default()).await;
        let (p, state) = read.unwrap_or_else(|| (Project::default(), State::Off));
        if matches!(state, State::Unapproved | State::Changed | State::Invalid) {
            let why = match &p.problem {
                Some(e) => healix_client::in_words(lang, e, &e.say()),
                None => {
                    let why = lang.t(&format!("hooks.state.{}", state.name()));
                    say("hooks_unused", &[("why", &why), ("events", &p.events()), ("program", brand::BIN_NAME)])
                }
            };
            r.add("configuration", "hooks of this project", "warn", why);
        }
        let own = app.config.shared.hooks.get("PreToolUse").into_iter().flatten();
        let mut all = own.chain(p.hooks.iter().filter(|h| h.event == "PreToolUse").map(|h| &h.group));
        if all.any(|g| g.hooks.iter().any(|h| h.kind == "command")) {
            r.add("configuration", "hooks before calls", "info", say("guards", &[]));
        }
    }
    for (n, d) in [("data directory", &app.paths.data_dir), ("log directory", &app.paths.log_dir)] {
        let probe = d.join(format!(".write-test-{}", std::process::id()));
        match std::fs::write(&probe, "x") {
            Ok(()) => {
                let _ = std::fs::remove_file(probe);
                r.add("storage", n, "ok", d.display().to_string());
            }
            Err(e) => r.add("storage", n, "fail", format!("{}: {e}", d.display())),
        }
    }

    if app.config.providers.is_empty() {
        r.add("model", "provider", "warn", say("no_provider", &program));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let f = app.paths.config_file();
        let open = f.metadata().is_ok_and(|m| m.permissions().mode() & 0o077 != 0);
        let keys = app.config.providers.values().filter_map(|p| p.api_key.as_deref());
        let mut keys = keys.chain(app.config.search.api_key.as_deref());
        if open && keys.any(healix_core::secret::is_key) {
            let f = f.display();
            r.add("config", "keys", "warn", say("open_keys", &[("file", &f.to_string())]));
        }
    }
    for (n, p) in &app.config.providers {
        if online {
            let t = crate::local::test_provider(app, n).await;
            let (s, d) = if t["ok"] == true {
                ("ok", say("answered", &[("model", &view::cell(&t["model"])), ("ms", &t["total_ms"].to_string())]))
            } else {
                ("fail", view::cell(&t["error"]))
            };
            r.add("model", n, s, d);
            continue;
        }
        match p.api_key.as_ref().map(|k| healix_core::secret::resolve_key(k)) {
            Some(Err(e)) => r.add("model", n, "fail", e.to_string()),
            _ => r.add("model", n, "ok", say("not_contacted", &[("address", p.address())])),
        }
    }

    if purpose == Some("coding") {
        let router = healix_providers::ModelRouter::new((*app.config).clone());
        let presets = app.config.session_presets();
        let model = presets.get("coding").and_then(|p| p.model.as_deref());
        if router.ready_for(model, "default") {
            r.add("model", "coding", "ok", say("coding_ready", &[]));
        } else {
            r.add("model", "coding", "fail", say("coding_required", &program));
        }
    }
    if running {
        r.add("daemon", "daemon", "ok", lang.word("dash.state", "running"));
    } else {
        let required = matches!(purpose, Some("daemon" | "monitoring" | "web"));
        r.add("daemon", "daemon", if required { "fail" } else { "info" }, say("daemon_off", &program));
    }
    match service::available() {
        Ok(m) => {
            let s = service::status(false).ok().filter(|s| s.installed).or_else(|| service::status(true).ok());
            let d = s.map_or_else(
                || lang.word("dash.state", "not installed"),
                |s| if s.installed { s.detail } else { say("no_service", &[]) },
            );
            r.add("daemon", "service manager", "ok", format!("{m}, {d}"));
        }
        Err(e) => {
            let why = if lang == healix_core::Lang::En { e.to_string() } else { view::error(&e) };
            r.add("daemon", "service manager", "info", why)
        }
    }
    let ok = r.0.iter().all(|c| c["status"] != "fail");
    let mut report = json!({"ok": ok, "version": brand::VERSION, "checks": r.0});
    if let Some(purpose) = purpose {
        report["for"] = json!(purpose);
    }
    report
}

/// Whether the agent can search the web. `online` spends one search.
async fn web_search(app: &App, online: bool, say: &impl Fn(&str, &[(&str, &str)]) -> String) -> (&'static str, String) {
    use healix_agent::tools::search::{Query, host_denied, search};
    let c = &app.config.search;
    if c.kind.is_none() {
        return ("info", say("search_none", &[]));
    }
    if let Some(p) = c.problems().first() {
        return ("fail", format!("search.{p}"));
    }
    let start = std::time::Instant::now();
    let r = async {
        let policy = healix_agent::PolicyEngine::new(&app.config, &app.paths, app.db()?)?;
        if !policy.tool_available("web_search") {
            return Ok(("warn", say("search_off", &[])));
        }
        if !online {
            if let Some(k) = &c.api_key {
                healix_core::secret::resolve_key(k)?;
            }
            return Ok(("ok", say("not_contacted", &[("address", c.address())])));
        }
        let here = std::env::current_dir()?;
        let denied = |host: &str| host_denied(&policy, host, &here);
        let q = Query { text: "weather", count: 1, domains: vec![] };
        search(&app.config, &denied, &Default::default(), q).await?;
        let ms = start.elapsed().as_millis().to_string();
        anyhow::Ok(("ok", say("search_ok", &[("host", c.address()), ("ms", &ms)])))
    };
    r.await.unwrap_or_else(|e| ("fail", view::error(&e)))
}

pub fn text(v: &Value) -> String {
    let mut out = vec![];
    let mut area = "";
    for c in v["checks"].as_array().into_iter().flatten() {
        let a = c["area"].as_str().unwrap_or("");
        if a != area {
            area = a;
            out.push(view::bold(&view::screen().word("doctor.area", a)));
        }
        let mark = match c["status"].as_str() {
            Some("ok") => view::green(&view::t("doctor.mark.ok")),
            Some("warn") => view::yellow(&view::t("doctor.mark.warn")),
            Some("fail") => view::red(&view::t("doctor.mark.fail")),
            _ => view::dim(&view::t("doctor.mark.info")),
        };
        let name = view::screen().word("doctor.check", &view::cell(&c["check"]));
        out.push(format!("  {mark}  {} {}", healix_core::text::pad(&name, 16), view::cell(&c["detail"])));
    }
    out.join("\n")
}
