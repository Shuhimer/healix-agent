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
        self.0.push(json!({"area": area, "check": name, "status": status, "detail": healix_core::redact::redact(&detail.into())}));
    }
}

const GUARDS: &str = "a PreToolUse command that ends with anything but 0 forbids the call; in Claude Code only 2 does";

pub async fn check(app: &App, online: bool) -> Value {
    let mut r = Report(vec![]);
    let h = host::info();
    r.add("system", "platform", "ok", format!("{} ({} {})", h.os_version, h.os, h.arch));
    r.add("system", "host", "ok", format!("{}, {} CPUs", h.hostname, h.cpus));
    let who = format!(
        "{}{}",
        sys::username(),
        if h.privileged { ", privileged: every action has full system access" } else { "" }
    );
    r.add("system", "account", if h.privileged { "warn" } else { "ok" }, who);
    r.add("system", "executable", "ok", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default());

    r.add("system", "updates", "ok", crate::update::status(app));

    let tty = std::io::stdout().is_terminal();
    let (w, ht) = crossterm::terminal::size().unwrap_or((0, 0));
    r.add(
        "terminal",
        "terminal",
        if tty { "ok" } else { "warn" },
        if tty { format!("{w}x{ht}") } else { "output is not a terminal".into() },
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
        if utf8 { "UTF-8" } else { "the locale is not UTF-8; Korean and box characters may be shown wrong" },
    );
    r.add(
        "terminal",
        "language",
        "ok",
        format!(
            "{} ({})",
            app.lang.code(),
            if app.config.language.interface == "auto" { "from the system" } else { "configured" }
        ),
    );

    let shells = Shell::discover();
    let names: Vec<&str> = shells.iter().map(|s| s.name).collect();
    match Shell::select(&app.config.execution.shell) {
        Ok(s) => r.add("tools", "shell", "ok", format!("{} (found: {})", s.name, names.join(", "))),
        Err(e) => r.add("tools", "shell", "fail", e.to_string()),
    }
    for (t, why) in [("git", "worktrees and change status"), ("ssh", "SSH remotes"), ("kubectl", "Kubernetes remotes")]
    {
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
            found.map_or_else(|| format!("not found; needed for {why}"), |p| p.display().to_string()),
        );
    }

    let f = app.paths.config_file();
    let problems = app.config.validate();
    let detail = if !f.exists() {
        format!("{} does not exist; run `{} init`", f.display(), brand::BIN_NAME)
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
            r.add("configuration", "permissions", "warn", format!("other accounts can read {}", f.display()));
        }
    }
    match app.db().and_then(|db| Ok((db.integrity()?, db.verify_audit()?, db.schema_version()?))) {
        Ok((p, a, v)) if p.is_empty() && a.is_ok() => {
            r.add("storage", "database", "ok", format!("schema {v}, {} audit records", a.unwrap_or(0)))
        }
        Ok((p, a, _)) => r.add(
            "storage",
            "database",
            "fail",
            format!(
                "{} {}",
                p.join("; "),
                a.err().map(|n| format!("audit log altered at record {n}")).unwrap_or_default()
            ),
        ),
        Err(e) => r.add("storage", "database", "fail", format!("{e:#}")),
    }
    if let (Ok(db), Ok(dir)) = (app.db(), std::env::current_dir()) {
        use healix_agent::project_hooks::{Project, State, soon};
        let read = soon(&db, app.config.shared.hooks_off, &Default::default(), &dir, None, &Default::default()).await;
        let (p, state) = read.unwrap_or_else(|| (Project::default(), State::Off));
        if matches!(state, State::Unapproved | State::Changed | State::Invalid) {
            let why = match &p.problem {
                Some(e) => e.clone(),
                None => format!("do not run ({}): {}; see `{} hooks`", state.name(), p.events(), brand::BIN_NAME),
            };
            r.add("configuration", "hooks of this project", "warn", why);
        }
        let own = app.config.shared.hooks.get("PreToolUse").into_iter().flatten();
        let mut all = own.chain(p.hooks.iter().filter(|h| h.event == "PreToolUse").map(|h| &h.group));
        if all.any(|g| g.hooks.iter().any(|h| h.kind == "command")) {
            r.add("configuration", "hooks before calls", "info", GUARDS);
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
        r.add(
            "model",
            "provider",
            "warn",
            format!("none is configured; monitors and incidents work without one. Run `{} init`", brand::BIN_NAME),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let f = app.paths.config_file();
        let open = f.metadata().is_ok_and(|m| m.permissions().mode() & 0o077 != 0);
        let mut keys = app.config.providers.values().filter_map(|p| p.api_key.as_deref());
        if open && keys.any(healix_core::secret::is_key) {
            let f = f.display();
            r.add("config", "keys", "warn", format!("others on this computer can read the keys: chmod 600 {f}"));
        }
    }
    for (n, p) in &app.config.providers {
        if online {
            let t = crate::local::test_provider(app, n).await;
            let (s, d) = if t["ok"] == true {
                ("ok", format!("{} answered in {} ms", view::cell(&t["model"]), t["total_ms"]))
            } else {
                ("fail", view::cell(&t["error"]))
            };
            r.add("model", n, s, d);
            continue;
        }
        match p.api_key.as_ref().map(|k| healix_core::secret::resolve_key(k)) {
            Some(Err(e)) => r.add("model", n, "fail", e.to_string()),
            _ => r.add("model", n, "ok", format!("{} (not contacted; use --online)", p.address())),
        }
    }

    if app.daemon_running().await {
        r.add("daemon", "daemon", "ok", "running");
    } else {
        r.add(
            "daemon",
            "daemon",
            "info",
            format!("not running; `{} daemon start` keeps work going in the background", brand::BIN_NAME),
        );
    }
    match service::available() {
        Ok(m) => {
            let s = service::status(false).ok().filter(|s| s.installed).or_else(|| service::status(true).ok());
            let d = s.map_or_else(
                || "not installed".into(),
                |s| if s.installed { s.detail } else { "service not installed".into() },
            );
            r.add("daemon", "service manager", "ok", format!("{m}, {d}"));
        }
        Err(e) => r.add("daemon", "service manager", "info", e.to_string()),
    }
    let ok = r.0.iter().all(|c| c["status"] != "fail");
    json!({"ok": ok, "version": brand::VERSION, "checks": r.0})
}

pub fn text(v: &Value) -> String {
    let mut out = vec![];
    let mut area = "";
    for c in v["checks"].as_array().into_iter().flatten() {
        let a = c["area"].as_str().unwrap_or("");
        if a != area {
            area = a;
            out.push(view::bold(a));
        }
        let mark = match c["status"].as_str() {
            Some("ok") => view::green("ok  "),
            Some("warn") => view::yellow("warn"),
            Some("fail") => view::red("FAIL"),
            _ => view::dim("info"),
        };
        out.push(format!("  {mark}  {:<16} {}", view::cell(&c["check"]), view::cell(&c["detail"])));
    }
    out.join("\n")
}
