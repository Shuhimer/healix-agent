//! Commands about this installation: configuration, providers, skills,
//! remotes and stored data. None of them needs a running server.
use crate::cli::*;
use crate::connect::{App, Exit, exit};
use crate::view;
use anyhow::{Context, Result, bail};
use healix_agent::skills::{self, Skills};
use healix_client::Connector;
use healix_client::transport::{Local, Remote};
use healix_core::{Config, brand};
use healix_providers::{ChatRequest, Message, ToolSpec};
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Instant;
use toml_edit::{DocumentMut, Item, Table, value};

impl App {
    /// Print a result as JSON or text, depending on `--json`.
    pub fn say(&self, v: &Value, text: &str) {
        if self.global.json {
            println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
        } else {
            println!("{text}");
        }
    }
    /// The directory that holds everything, if it is not split by OS rules.
    pub fn home_dir(&self) -> Option<PathBuf> {
        let home = self.global.home.clone().or_else(|| brand::env("HOME").map(PathBuf::from));
        home.and_then(|h| std::path::absolute(h).ok()).or_else(|| {
            // Windows services run under another account and need a fixed place.
            cfg!(windows)
                .then(|| std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join(brand::BIN_NAME)))
                .flatten()
        })
    }

    /// Change the configuration file, keeping its comments. The result must
    /// be valid, or nothing is written.
    pub fn edit_config(&self, f: impl FnOnce(&mut DocumentMut) -> Result<()>) -> Result<()> {
        let path = self.paths.config_file();
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let mut doc: DocumentMut =
            old.trim_start_matches('\u{feff}').parse().with_context(|| path.display().to_string())?;
        f(&mut doc)?;
        let new = doc.to_string();
        let problems = Config::parse(&new, &path)?.validate();
        let before = Config::parse(&old, &path).map(|c| c.validate()).unwrap_or_default();
        if let Some(p) = problems.iter().find(|p| !before.contains(p)) {
            bail!("not changed: {p}");
        }
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        healix_core::paths::write_private(&path, new.as_bytes()).with_context(|| path.display().to_string())
    }
}

pub fn config(app: &App, cmd: ConfigCmd) -> Result<i32> {
    match cmd {
        ConfigCmd::Path => println!("{}", app.paths.config_file().display()),
        ConfigCmd::Show => app.say(&json!(*app.config), &toml::to_string_pretty(&*app.config)?),
        ConfigCmd::Validate => {
            let p = app.config.validate();
            let f = app.paths.config_file();
            let text = match (p.is_empty(), f.exists()) {
                (true, true) => format!("{} is valid", f.display()),
                (true, false) => format!("{} does not exist; defaults apply", f.display()),
                _ => p.join("\n"),
            };
            app.say(&json!({"valid": p.is_empty(), "problems": p, "path": f}), &text);
            return Ok(if p.is_empty() { 0 } else { exit::FAILED });
        }
        ConfigCmd::Set { key, value: v } => {
            app.edit_config(|doc| {
                let mut keys: Vec<&str> = key.split('.').collect();
                let last = keys.pop().filter(|k| !k.is_empty()).context("empty key")?;
                let mut t: &mut Table = doc.as_table_mut();
                for k in keys {
                    let i = t.entry(k).or_insert_with(|| {
                        let mut t = Table::new();
                        t.set_implicit(true);
                        Item::Table(t)
                    });
                    t = i.as_table_mut().with_context(|| format!("{k} is not a section"))?;
                }
                // `true`, `5` and `["a"]` keep their type; the rest is text.
                t[last] = v.parse::<toml_edit::Value>().map_or_else(|_| value(v.as_str()), Item::Value);
                Ok(())
            })?;
            app.say(&json!({"changed": key}), &format!("{key} changed; a running daemon uses it after a restart"));
        }
    }
    Ok(0)
}

pub async fn provider(app: &App, cmd: ProviderCmd) -> Result<i32> {
    match cmd {
        ProviderCmd::List => {
            let v: Vec<Value> = app
                .config
                .providers
                .iter()
                .map(|(n, p)| {
                    let key = match &p.api_key {
                        None => "not needed".to_string(),
                        Some(r) => healix_core::secret::resolve(r).map_or_else(|e| e.to_string(), |_| "found".into()),
                    };
                    json!({"name": n, "kind": p.kind, "base_url": p.address(), "models": p.models, "credential": key, "default": *n == app.config.model.provider})
                })
                .collect();
            let v = json!(v);
            app.say(
                &v,
                &view::list(
                    &v,
                    &[
                        ("name", "NAME"),
                        ("kind", "KIND"),
                        ("base_url", "ADDRESS"),
                        ("models", "MODELS"),
                        ("credential", "CREDENTIAL"),
                        ("default", "DEFAULT"),
                    ],
                ),
            );
        }
        ProviderCmd::Test { name } => {
            let names: Vec<String> = name.map_or_else(|| app.config.providers.keys().cloned().collect(), |n| vec![n]);
            if names.is_empty() {
                bail!(Exit(exit::USAGE, format!("no provider is configured; run `{} init`", brand::BIN_NAME)));
            }
            let mut out = vec![];
            for n in names {
                out.push(test_provider(app, &n).await);
            }
            let ok = out.iter().all(|r| r["ok"] == true);
            let v = json!(out);
            app.say(
                &v,
                &view::list(
                    &v,
                    &[
                        ("provider", "PROVIDER"),
                        ("model", "MODEL"),
                        ("ok", "ANSWERS"),
                        ("streaming", "STREAMS"),
                        ("tools", "TOOLS"),
                        ("first_token_ms", "FIRST TOKEN MS"),
                        ("total_ms", "TOTAL MS"),
                        ("error", "ERROR"),
                    ],
                ),
            );
            return Ok(if ok { 0 } else { exit::FAILED });
        }
    }
    Ok(0)
}

/// One small streamed request with one tool.
pub async fn test_provider(app: &App, name: &str) -> Value {
    let r = async {
        let cfg = app.config.providers.get(name).with_context(|| format!("no provider {name:?}"))?;
        let model = if app.config.model.provider == name {
            app.config.model.name.clone()
        } else {
            cfg.models.first().cloned().unwrap_or_default()
        };
        if model.is_empty() {
            bail!("no model is configured for this provider");
        }
        let router = healix_providers::ModelRouter::new((*app.config).clone());
        let req = ChatRequest {
            system: "You are a connection test.".into(),
            messages: vec![Message::user("Call the tool `ping` once.")],
            tools: vec![ToolSpec {
                name: "ping".into(),
                description: "Answers the connection test.".into(),
                schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            }],
            max_output_tokens: Some(1024),
            model_override: Some(format!("{name}/{model}")),
            ..Default::default()
        };
        let start = Instant::now();
        let first = std::sync::Mutex::new(None);
        let mark = |_| {
            first.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(start.elapsed().as_millis() as u64);
        };
        let a = router.chat("default", req, &mark, &Default::default()).await.map_err(|e| anyhow::anyhow!("{e}"))?;
        let first = *first.lock().unwrap_or_else(|e| e.into_inner());
        anyhow::Ok(
            json!({"provider": name, "model": model, "ok": true, "streaming": cfg.supports_streaming && first.is_some(),
            "tools": a.tool_calls.iter().any(|c| c.name == "ping"), "first_token_ms": first, "total_ms": start.elapsed().as_millis() as u64}),
        )
    };
    r.await.unwrap_or_else(
        |e| json!({"provider": name, "ok": false, "error": healix_core::redact::redact(&format!("{e:#}"))}),
    )
}

pub fn model(app: &App, cmd: ModelCmd) -> Result<i32> {
    match cmd {
        ModelCmd::List => {
            let current = (&app.config.model.provider, &app.config.model.name);
            let mut v = vec![];
            for (p, c) in &app.config.providers {
                let mut models = c.models.clone();
                if current.0 == p && !models.contains(current.1) && !current.1.is_empty() {
                    models.insert(0, current.1.clone());
                }
                for m in models {
                    v.push(json!({"model": format!("{p}/{m}"), "context_window": c.context_window, "default": (p, &m) == current}));
                }
            }
            let v = json!(v);
            app.say(&v, &view::list(&v, &[("model", "MODEL"), ("context_window", "CONTEXT"), ("default", "DEFAULT")]));
        }
        ModelCmd::Select { model } => {
            let m = healix_providers::ModelRouter::new((*app.config).clone())
                .parse(&model)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            app.edit_config(|d| {
                d["model"]["provider"] = value(&m.provider);
                d["model"]["name"] = value(&m.model);
                Ok(())
            })?;
            app.say(&json!({"model": m.to_string()}), &format!("default model is now {m}"));
        }
    }
    Ok(0)
}

pub async fn skill(app: &App, cmd: SkillCmd) -> Result<i32> {
    let store = Skills::new(&app.paths, app.db()?);
    let here = std::env::current_dir()?;
    match cmd {
        SkillCmd::List => {
            let (s, problems) = store.discover(&here);
            let v = json!(s);
            let mut t = view::list(
                &v,
                &[
                    ("name", "NAME"),
                    ("version", "VERSION"),
                    ("enabled", "ON"),
                    ("max_risk", "RISK"),
                    ("source", "SOURCE"),
                    ("description", "DESCRIPTION"),
                ],
            );
            for p in &problems {
                t.push_str(&format!("\n{}", view::yellow(p)));
            }
            app.say(&json!({"skills": v, "problems": problems}), &t);
        }
        SkillCmd::Show { name } => {
            let (all, _) = store.discover(&here);
            let s = all.into_iter().find(|s| s.name == name).with_context(|| format!("no skill {name:?}"))?;
            let mut v = json!(s);
            v["body"] = json!(s.body);
            let head = view::fields(
                &v,
                &[
                    ("name", "Skill"),
                    ("version", "Version"),
                    ("description", "Description"),
                    ("requires", "Requires"),
                    ("tools", "Tools"),
                    ("max_risk", "Highest risk"),
                    ("source", "Source"),
                ],
            );
            app.say(&v, &format!("{head}\n\n{}", view::clean(&s.body)));
        }
        SkillCmd::Validate { path } => {
            let s = skills::read_file(&path)?;
            app.say(&json!({"valid": true, "name": s.name}), &format!("{} {} is valid", s.name, s.version));
        }
        SkillCmd::Test { name } => {
            let (all, _) = store.discover(&here);
            let s = all.into_iter().find(|s| s.name == name).with_context(|| format!("no skill {name:?}"))?;
            let r = healix_ops::learning::evaluate(&s).await?;
            let ok = r["passed"] == true;
            app.say(&r, &crate::ops::pretty(&r));
            return Ok(if ok { 0 } else { exit::FAILED });
        }
        SkillCmd::Install { path } => {
            let s = store.install(&path)?;
            app.say(
                &json!({"installed": s.name, "version": s.version}),
                &format!("installed {} {}", s.name, s.version),
            );
        }
        SkillCmd::Enable { name } => {
            store.set_enabled(&name, true)?;
            app.say(&json!({"enabled": name}), "enabled");
        }
        SkillCmd::Disable { name } => {
            store.set_enabled(&name, false)?;
            app.say(&json!({"disabled": name}), "disabled");
        }
        SkillCmd::Rollback { name } => {
            store.rollback_installed(&name)?;
            app.say(&json!({"rolled_back": name}), "rolled back");
        }
    }
    Ok(0)
}

// ---- remotes ----

fn remote_rows(app: &App) -> Value {
    let known = app.known();
    json!(
        app.config
            .remotes
            .iter()
            .map(|(n, r)| {
                let c = Remote::new(n, r.clone(), false);
                let k = known.get(n);
                json!({"name": n, "transport": r.transport, "endpoint": c.endpoint(), "environment": r.environment, "enabled": !r.disabled,
                    "description": r.description, "default_session": r.default_session, "hostname": k.map(|k| &k.hostname),
                    "server_id": k.map(|k| &k.server_id), "last_connected_at": k.map(|k| &k.last_connected)})
            })
            .collect::<Vec<_>>()
    )
}
pub fn remotes(app: &App) -> String {
    view::list(
        &remote_rows(app),
        &[
            ("name", "NAME"),
            ("transport", "TRANSPORT"),
            ("endpoint", "ENDPOINT"),
            ("environment", "ENVIRONMENT"),
            ("enabled", "ON"),
            ("last_connected_at", "CONNECTED"),
        ],
    )
}

fn write_remote(t: &mut Table, s: &RemoteSpec) -> Result<()> {
    let mut set = |k: &str, v: Option<&String>| {
        if let Some(v) = v {
            t[k] = value(v.as_str());
        }
    };
    if s.ssh.is_some() || s.pod.is_some() || s.selector.is_some() || s.command.is_some() {
        let kind = if s.ssh.is_some() {
            "ssh"
        } else if s.command.is_some() {
            "command"
        } else {
            "kubernetes"
        };
        set("transport", Some(&kind.to_string()));
    }
    set("pod", s.pod.as_ref());
    set("selector", s.selector.as_ref());
    for (k, v) in [
        ("identity_file", &s.identity_file),
        ("jump_host", &s.jump_host),
        ("context", &s.context),
        ("namespace", &s.namespace),
        ("container", &s.container),
        ("kubeconfig", &s.kubeconfig),
        ("executable", &s.executable),
        ("remote_home", &s.remote_home),
        ("default_session", &s.default_session),
        ("environment", &s.environment),
        ("description", &s.description),
    ] {
        set(k, v.as_ref());
    }
    if s.windows {
        set("platform", Some(&"windows".to_string()));
    }
    if s.start_daemon {
        t["start_daemon"] = value(true);
    }
    if let Some(target) = &s.ssh {
        match Remote::parse_ssh(target) {
            Some(r) => {
                t["host"] = value(r.host);
                t["user"] = value(r.user);
                if let Some(p) = r.port {
                    t["port"] = value(i64::from(p));
                }
            }
            None if target.contains('@') => bail!("{target:?} is not a valid SSH target"),
            None => {
                let (h, p) = target.rsplit_once(':').filter(|(h, _)| !h.contains(':')).unwrap_or((target, ""));
                t["host"] = value(h);
                if !p.is_empty() {
                    t["port"] = value(i64::from(p.parse::<u16>().context("port")?));
                }
            }
        }
    }
    if let Some(c) = &s.command {
        let (mut v, _) = healix_agent::command::split_posix(c).map_err(|e| anyhow::anyhow!(e))?;
        if v.len() != 1 {
            bail!("--command takes one program with its arguments");
        }
        t["command"] = value(v.remove(0).into_iter().collect::<toml_edit::Array>());
    }
    Ok(())
}

fn section<'a>(d: &'a mut DocumentMut, name: &str, create: bool) -> Result<&'a mut Table> {
    let all = d.entry("remotes").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let all = all.as_table_mut().context("[remotes] is not a table")?;
    match (all.contains_key(name), create) {
        (true, true) => bail!("remote {name:?} already exists; use `remote edit`"),
        (false, false) => bail!("no remote {name:?}"),
        _ => {}
    }
    all.entry(name).or_insert(Item::Table(Table::new())).as_table_mut().context("not a table")
}

pub fn add_remote(app: &App, name: &str, spec: &RemoteSpec) -> Result<()> {
    if name.is_empty() || name == "local" || name.contains(['/', '@', ':']) || name.contains(char::is_whitespace) {
        bail!("{name:?} cannot be used as the name of a remote");
    }
    app.edit_config(|d| write_remote(section(d, name, true)?, spec))
}
pub fn enable_remote(app: &App, name: &str, on: bool) -> Result<()> {
    app.edit_config(|d| {
        let s = section(d, name, false)?;
        if on {
            s.remove("disabled");
        } else {
            s["disabled"] = value(true);
        }
        Ok(())
    })
}
pub fn remove_remote(app: &App, name: &str) -> Result<()> {
    app.edit_config(|d| {
        section(d, name, false)?;
        d["remotes"].as_table_mut().context("remotes")?.remove(name);
        Ok(())
    })?;
    app.remember(name, None)
}

pub async fn remote(app: &App, cmd: RemoteCmd) -> Result<i32> {
    match cmd {
        RemoteCmd::List => app.say(&remote_rows(app), &remotes(app)),
        RemoteCmd::Show { name } => {
            let r = app.remote(&name)?;
            let argv = Remote::new(&name, r.clone(), false).ssh_argv();
            let text = toml::to_string_pretty(&r)?;
            app.say(
                &json!(r),
                &if r.host.is_empty() { text } else { format!("{text}\n{}", view::dim(&argv.join(" "))) },
            );
        }
        RemoteCmd::Add { name, spec } => {
            if spec.ssh.is_none() && spec.pod.is_none() && spec.selector.is_none() && spec.command.is_none() {
                bail!(Exit(exit::USAGE, "say where it is: --ssh, --pod, --selector or --command".into()));
            }
            add_remote(app, &name, &spec)?;
            app.say(
                &json!({"added": name}),
                &format!("remote {name} added; check it with `{} remote test {name}`", brand::BIN_NAME),
            );
        }
        RemoteCmd::Edit { name, spec } => {
            app.edit_config(|d| write_remote(section(d, &name, false)?, &spec))?;
            app.say(&json!({"changed": name}), "changed");
        }
        RemoteCmd::Remove { name } => {
            remove_remote(app, &name)?;
            app.say(&json!({"removed": name}), "removed; nothing on the remote host was changed");
        }
        RemoteCmd::Enable { name } | RemoteCmd::Disable { name } if !app.config.remotes.contains_key(&name) => {
            bail!("no remote {name:?}")
        }
        RemoteCmd::Enable { name } => {
            enable_remote(app, &name, true)?;
            app.say(&json!({"enabled": name}), "enabled");
        }
        RemoteCmd::Disable { name } => {
            enable_remote(app, &name, false)?;
            app.say(&json!({"disabled": name}), "disabled");
        }
        RemoteCmd::Trust { name } => {
            app.remote(&name)?;
            app.remember(&name, None)?;
            app.say(&json!({"trusted": name}), "the next daemon found under this name will be remembered");
        }
        RemoteCmd::Test { name } => {
            let start = Instant::now();
            let c = app.open_remote(&name, app.identity("test")).await?;
            let connect = start.elapsed().as_millis() as u64;
            let start = Instant::now();
            let info = c.link.get("daemon.info", json!({})).await?;
            let mut v = json!({"ok": true, "remote": name, "connect_ms": connect, "round_trip_ms": start.elapsed().as_millis() as u64});
            for k in ["hostname", "server_id", "version", "os", "arch", "user", "mode", "role", "model"] {
                v[k] = info[k].clone();
            }
            app.say(
                &v,
                &format!(
                    "{}\n{}",
                    view::green("connected"),
                    view::fields(
                        &v,
                        &[
                            ("hostname", "Host"),
                            ("server_id", "Daemon"),
                            ("version", "Version"),
                            ("os", "OS"),
                            ("arch", "Arch"),
                            ("user", "Account"),
                            ("role", "Role"),
                            ("model", "Model"),
                            ("connect_ms", "Connect ms"),
                            ("round_trip_ms", "Round trip ms")
                        ]
                    )
                ),
            );
            c.close().await;
        }
        RemoteCmd::Sessions { name } => {
            let c = app.open_remote(&name, app.identity("list")).await?;
            let v = c.link.get("session.list", json!({})).await?;
            app.say(&v, &view::sessions(&v));
            c.close().await;
        }
        RemoteCmd::Status { name } => {
            let c = app.open_remote(&name, app.identity("status")).await?;
            let v = c.link.get("daemon.info", json!({})).await?;
            app.say(&v, &view::daemon(&v));
            c.close().await;
        }
    }
    Ok(0)
}

// ---- data ----

pub async fn data(app: &App, cmd: DataCmd) -> Result<i32> {
    match cmd {
        DataCmd::Backup { path } => {
            let p = path.unwrap_or_else(|| {
                app.paths.backups().join(format!(
                    "{}-{}.db",
                    brand::BIN_NAME,
                    healix_core::now().replace([':', '.'], "-")
                ))
            });
            app.db()?.backup(&p)?;
            app.say(&json!({"backup": p}), &format!("backup written to {}", p.display()));
        }
        DataCmd::Restore { path } => {
            let _lock = healix_platform::sys::FileLock::acquire(&app.paths.daemon_lock())?;
            if _lock.is_none() || Local::new(&app.paths).open().await.is_ok() {
                bail!("stop the daemon first");
            }
            let kept = Db::restore(&app.paths.database(), &path)?;
            app.say(
                &json!({"restored": path, "previous": kept}),
                &format!("restored; the previous database is {}", kept.display()),
            );
        }
        DataCmd::Check => {
            let db = app.db()?;
            let problems = db.integrity()?;
            let audit = db.verify_audit()?;
            let ok = problems.is_empty() && audit.is_ok();
            let v = json!({"ok": ok, "database": problems, "audit_records": audit.ok(), "audit_broken_at": audit.err(), "schema": db.schema_version()?});
            let text = match (&problems[..], audit) {
                ([], Ok(n)) => format!("database and {n} audit records are intact"),
                (_, Err(seq)) => format!("audit log was altered at record {seq}; {} database problems", problems.len()),
                _ => problems.join("\n"),
            };
            app.say(&v, &text);
            return Ok(if ok { 0 } else { exit::FAILED });
        }
        DataCmd::Export { path } => {
            let v = healix_core::redact::redact_json(&app.db()?.export()?);
            healix_core::paths::write_private(&path, &serde_json::to_vec_pretty(&v)?)?;
            app.say(&json!({"path": path}), &format!("written to {}", path.display()));
        }
        DataCmd::Prune => {
            let s = &app.config.storage;
            let v = app.db()?.retention(s.event_retention_days, s.session_retention_days, s.audit_retention_days)?;
            app.say(&v, &crate::ops::pretty(&v));
        }
    }
    Ok(0)
}
