//! Commands about this installation: configuration, providers, skills,
//! remotes and stored data. OAuth requires a running local daemon.
use crate::cli::{self, *};
use crate::connect::{App, Exit, exit};
use crate::view;
use anyhow::{Context, Result, bail};
use healix_agent::a2a;
use healix_agent::skills::{self, Skills};
use healix_client::Connector;
use healix_client::transport::{Local, Remote};
use healix_core::config::A2aConfig;
use healix_core::i18n::Problem;
use healix_core::{Config, brand, mcp_json, settings};
use healix_providers::{ChatRequest, Message, ProviderError, ToolSpec};
use healix_storage::LockedDatabase;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Instant;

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

    /// Change the settings file, keeping the order of its keys. The result
    /// must be valid, or nothing is written.
    pub fn edit_config(&self, f: impl FnOnce(&mut Value) -> Result<()>) -> Result<()> {
        let path = self.paths.config_file();
        // What cannot be read is not empty, and must not be replaced.
        let old = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            r => r.with_context(|| path.display().to_string())?,
        };
        let before = settings::parse(&old, &path)?.validate();
        let text = old.trim_start_matches('\u{feff}').trim();
        let mut doc: Value = if text.is_empty() { json!({}) } else { serde_json::from_str(text)? };
        f(&mut doc)?;
        let new = serde_json::to_string_pretty(&doc)? + "\n";
        let problems = settings::parse(&new, &path)?.validate();
        if let Some(p) = problems.iter().find(|p| !before.contains(p)) {
            bail!(view::tf("err.not_changed", &[("problem", p)]));
        }
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        healix_core::paths::write_private(&path, new.as_bytes()).with_context(|| path.display().to_string())
    }

    /// The settings in effect, in the form of the file.
    pub fn effective(&self) -> Value {
        let s = &self.config.shared;
        let mut own = (*self.config).clone();
        let keys = own.providers.values_mut().filter_map(|p| p.api_key.as_mut());
        for k in keys.chain(own.search.api_key.as_mut()) {
            if healix_core::secret::is_key(k) {
                *k = "[REDACTED]".into();
            }
        }
        json!({
            "permissions": {"allow": s.allow, "ask": s.ask, "deny": s.deny,
                "defaultMode": if s.dont_ask { Some("dontAsk") } else { None }},
            // Only names: a value may be nobody's business.
            "env": s.env.keys().collect::<Vec<_>>(),
            "hooks": s.hooks.iter().map(|(e, g)| {
                let group = |g: &settings::HookGroup| {
                    json!({"matcher": g.matcher, "hooks": g.hooks.iter().map(settings::Hook::shown).collect::<Vec<_>>()})
                };
                (e.clone(), g.iter().map(group).collect())
            }).collect::<serde_json::Map<String, Value>>(),
            "statusLine": s.status_line,
            settings::OWN: own,
        })
    }
}

/// Copy a file next to itself before it is replaced.
pub fn keep(file: &Path) -> Result<PathBuf> {
    let kept = file.with_extension(format!("{}.json", healix_core::now().replace([':', '.'], "-")));
    std::fs::copy(file, &kept)?;
    Ok(kept)
}

fn import(app: &App, o: cli::Import) -> Result<i32> {
    may_change()?;
    let mine = app.paths.config_file();
    let old = mine.with_file_name("config.toml");
    let is_new = mine.exists() || !old.exists();
    let from = match o.file.clone() {
        Some(f) => f,
        None if is_new || !o.from.is_empty() => return crate::import::command(app, &o),
        None => old,
    };
    let src = std::fs::read_to_string(&from).with_context(|| from.display().to_string())?;
    let is_old = from.extension().is_some_and(|e| e == "toml");
    let kept = if mine.exists() { Some(keep(&mine)?) } else { None };
    let (mut left, mut plans, mut guard) = (vec![], false, false);
    app.edit_config(|doc| {
        if is_old {
            let new = Config::convert_toml(&src, &from)?;
            if doc.get(settings::OWN).is_some() {
                bail!(view::tf("err.has_settings", &[("path", &mine.display().to_string()), ("key", settings::OWN)]));
            }
            doc[settings::OWN] = new[settings::OWN].clone();
        } else {
            let other: Value =
                serde_json::from_str(src.trim_start_matches('\u{feff}')).with_context(|| from.display().to_string())?;
            let mode = doc.pointer("/permissions/defaultMode").cloned().unwrap_or_default();
            guard = healix_core::foreign::hooks_in(&other["hooks"]["PreToolUse"]).any(|h| h.kind == "command");
            left = settings::import(doc, other);
            plans = settings::carry_out_plans(doc, &mode);
        }
        Ok(())
    })?;
    let mut t =
        app.lang.tf("config.imported", &[("from", &from.display().to_string()), ("to", &mine.display().to_string())]);
    if let Some(k) = &kept {
        t.push_str(&format!("\n{}", app.lang.tf("config.kept", &[("path", &k.display().to_string())])));
    }
    if guard {
        t.push_str(&format!("\n{}", app.lang.t("import.guard")));
    }
    if plans {
        t.push_str(&format!("\n{}", app.lang.t("init.plans")));
    }
    if !left.is_empty() {
        t.push_str(&format!("\n{}\n  {}", app.lang.t("config.left_out"), left.join("\n  ")));
    }
    app.say(&json!({"from": from, "to": mine, "kept": kept, "left_out": left}), &t);
    Ok(0)
}

pub fn config(app: &App, cmd: ConfigCmd) -> Result<i32> {
    match cmd {
        ConfigCmd::Path => println!("{}", app.paths.config_file().display()),
        ConfigCmd::Show => println!("{}", serde_json::to_string_pretty(&app.effective())?),
        ConfigCmd::Validate => {
            let p = app.config.validate();
            let f = app.paths.config_file();
            let mut text = match (p.is_empty(), f.exists()) {
                (true, true) => view::tf("local.valid", &[("what", &f.display().to_string())]),
                (true, false) => view::tf("local.defaults", &[("file", &f.display().to_string())]),
                _ => p.join("\n"),
            };
            let notes = &app.config.shared.notes;
            for n in notes {
                text.push_str(&format!("\n{}", view::dim(n)));
            }
            app.say(&json!({"valid": p.is_empty(), "problems": p, "notes": notes, "path": f}), &text);
            return Ok(if p.is_empty() { 0 } else { exit::FAILED });
        }
        ConfigCmd::Set { key, value: v } => {
            let full = settings::full_key(&key);
            // `true`, `5` and `["a"]` keep their type; the rest is text.
            let v = serde_json::from_str(&v).unwrap_or(Value::String(v));
            app.edit_config(|doc| Ok(settings::set(doc, &full, v)?))?;
            let full = full.join(".");
            app.say(&json!({"changed": full}), &view::tf("local.config_changed", &[("key", &full)]));
        }
        ConfigCmd::Import(o) => return import(app, o),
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
                        Some(r) => healix_core::secret::resolve_key(r).map_or_else(|e| e.to_string(), |_| "found".into()),
                    };
                    json!({"name": n, "kind": p.kind, "base_url": p.address(), "models": p.models, "credential": key, "default": *n == app.config.model.provider})
                })
                .collect();
            let v = json!(v);
            let mut shown = v.clone();
            for p in shown.as_array_mut().into_iter().flatten() {
                let c = p["credential"].as_str().unwrap_or("").to_string();
                p["credential"] = json!(app.lang.word("said", &c));
            }
            app.say(
                &v,
                &view::list(
                    &shown,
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
                bail!(Exit(exit::USAGE, view::tf("err.no_provider_configured", &[("program", brand::BIN_NAME)])));
            }
            let mut out = vec![];
            for n in names {
                out.push(test_provider(app, &n).await);
            }
            let ok = out.iter().all(|r| r["ok"] == true);
            let v = Value::Array(out);
            let mut text = view::list(
                &v,
                &[
                    ("provider", "PROVIDER"),
                    ("model", "MODEL"),
                    ("ok", "ANSWERS"),
                    ("streaming", "STREAMS"),
                    ("tools", "TOOLS"),
                    ("first_token_ms", "FIRST TOKEN MS"),
                    ("total_ms", "TOTAL MS"),
                ],
            );
            // The error column used to cut off the provider's explanation.
            for row in v.as_array().into_iter().flatten().filter(|r| r["ok"] == false) {
                text.push_str(&format!("\n{}: {}", view::cell(&row["provider"]), view::cell(&row["error"])));
            }
            app.say(&v, &text);
            return Ok(if ok { 0 } else { exit::FAILED });
        }
    }
    Ok(0)
}

// Translate the known category only. Keep provider detail as data and
// preserve the original English Display representation for JSON consumers.
fn provider_failure(app: &App, error: &ProviderError) -> String {
    if app.global.json {
        return error.to_string();
    }
    let (key, detail) = match error {
        ProviderError::Auth(s) => ("err.provider.auth", s),
        ProviderError::RateLimited { message, .. } => ("err.provider.rate", message),
        ProviderError::Unavailable(o) => ("err.provider.unavailable", &o.message),
        ProviderError::Timeout(s) => ("err.provider.timeout", s),
        ProviderError::Network(s) => ("err.provider.network", s),
        ProviderError::Invalid(s) => ("err.provider.invalid", s),
        ProviderError::ContextTooLong(s) => ("err.provider.context", s),
        ProviderError::Malformed(s) => ("err.provider.malformed", s),
        ProviderError::NotConfigured(s) => ("err.provider.config", s),
        ProviderError::Cancelled => return app.lang.t("err.provider.cancelled"),
    };
    app.lang.tf(key, &[("detail", detail)])
}

/// One small streamed request with one tool.
pub async fn test_provider(app: &App, name: &str) -> Value {
    let r = async {
        let cfg = app
            .config
            .providers
            .get(name)
            .with_context(|| view::tf("err.no_provider", &[("name", &format!("{name:?}"))]))?;
        let model = if app.config.model.provider == name {
            app.config.model.name.clone()
        } else {
            cfg.models.first().cloned().unwrap_or_default()
        };
        if model.is_empty() {
            bail!(view::t("err.no_model"));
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
        let a = router
            .chat("default", req, &mark, &Default::default())
            .await
            .map_err(|e| anyhow::Error::msg(provider_failure(app, &e)))?;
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
            let m = healix_providers::ModelRouter::new((*app.config).clone()).parse(&model).map_err(|e| {
                let message = if !app.global.json && matches!(e, ProviderError::NotConfigured(_)) {
                    view::tf("err.provider.model", &[("model", &format!("{model:?}")), ("program", brand::BIN_NAME)])
                } else {
                    provider_failure(app, &e)
                };
                anyhow::Error::msg(message)
            })?;
            app.edit_config(|d| {
                // The shorter form wins over the one below our own key.
                Ok(settings::set(d, &["model".into()], json!(m.to_string()))?)
            })?;
            app.say(&json!({"model": m.to_string()}), &view::tf("local.default_model", &[("model", &m.to_string())]));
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
                let p = healix_client::in_words(view::screen(), p, &p.say());
                t.push_str(&format!("\n{}", view::yellow(&view::cell(&p.into()))));
            }
            let (problems, _) = Problem::listed(&problems);
            app.say(&json!({"skills": v, "problems": problems}), &t);
        }
        SkillCmd::Show { name } => {
            let (all, _) = store.discover(&here);
            let s = all
                .into_iter()
                .find(|s| s.name == name)
                .with_context(|| view::tf("err.no_skill", &[("name", &format!("{name:?}"))]))?;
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
            app.say(
                &json!({"valid": true, "name": s.name}),
                &view::tf("local.valid", &[("what", &format!("{} {}", s.name, s.version))]),
            );
        }
        SkillCmd::Test { name } => {
            let (all, _) = store.discover(&here);
            let s = all
                .into_iter()
                .find(|s| s.name == name)
                .with_context(|| view::tf("err.no_skill", &[("name", &format!("{name:?}"))]))?;
            let r = healix_ops::learning::evaluate(&s).await?;
            let ok = r["passed"] == true;
            app.say(&r, &crate::ops::pretty(&r));
            return Ok(if ok { 0 } else { exit::FAILED });
        }
        SkillCmd::Install { path } => {
            let s = store.install(&path)?;
            app.say(
                &json!({"installed": s.name, "version": s.version}),
                &view::tf("local.installed", &[("what", &format!("{} {}", s.name, s.version))]),
            );
        }
        SkillCmd::Enable { name } => {
            store.set_enabled(&name, true)?;
            app.say(&json!({"enabled": name}), &view::t("said.enabled"));
        }
        SkillCmd::Disable { name } => {
            store.set_enabled(&name, false)?;
            app.say(&json!({"disabled": name}), &view::t("said.disabled"));
        }
        SkillCmd::Rollback { name } => {
            store.rollback_installed(&name)?;
            app.say(&json!({"rolled_back": name}), &view::t("said.rolled back"));
        }
    }
    Ok(0)
}

// ---- remotes ----

pub fn remote_rows(app: &App) -> Value {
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
pub fn remote_table(rows: &Value) -> String {
    view::list(
        rows,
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

fn write_remote(t: &mut Value, s: &RemoteSpec) -> Result<()> {
    let mut set = |k: &str, v: Option<&String>| {
        if let Some(v) = v {
            t[k] = json!(v);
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
        t["start_daemon"] = json!(true);
    }
    if let Some(target) = &s.ssh {
        match Remote::parse_ssh(target) {
            Some(r) => {
                t["host"] = json!(r.host);
                t["user"] = json!(r.user);
                if let Some(p) = r.port {
                    t["port"] = json!(p);
                }
            }
            None if target.contains('@') => bail!(view::tf("err.ssh_target", &[("target", &format!("{target:?}"))])),
            None => {
                let (h, p) = target.rsplit_once(':').filter(|(h, _)| !h.contains(':')).unwrap_or((target, ""));
                t["host"] = json!(h);
                if !p.is_empty() {
                    t["port"] = json!(p.parse::<u16>().context("port")?);
                }
            }
        }
    }
    if let Some(c) = &s.command {
        let (mut v, _) = healix_agent::command::split_posix(c).map_err(|e| anyhow::anyhow!(e))?;
        if v.len() != 1 {
            bail!(view::t("err.one_program"));
        }
        t["command"] = json!(v.remove(0));
    }
    Ok(())
}

fn section<'a>(d: &'a mut Value, name: &str, create: bool) -> Result<&'a mut Value> {
    let key = [settings::OWN.to_string(), "remotes".into(), name.into()];
    let known = d[settings::OWN]["remotes"].get(name).is_some();
    match (known, create) {
        (true, true) => bail!(view::tf("err.remote_exists", &[("name", &format!("{name:?}"))])),
        (false, false) => bail!(view::tf("err.no_remote", &[("name", &format!("{name:?}"))])),
        (false, true) => settings::set(d, &key, json!({}))?,
        (true, false) => {}
    }
    d.pointer_mut(&format!("/{}/remotes/{}", key[0], name.replace('~', "~0").replace('/', "~1"))).context("remotes")
}

pub fn add_remote(app: &App, name: &str, spec: &RemoteSpec) -> Result<()> {
    if name.is_empty() || name == "local" || name.contains(['/', '@', ':']) || name.contains(char::is_whitespace) {
        bail!(view::tf("err.remote_name", &[("name", &format!("{name:?}"))]));
    }
    app.edit_config(|d| write_remote(section(d, name, true)?, spec))
}
pub fn enable_remote(app: &App, name: &str, on: bool) -> Result<()> {
    app.edit_config(|d| {
        let s = section(d, name, false)?;
        if on {
            s.as_object_mut().with_context(|| view::t("err.not_an_object"))?.shift_remove("disabled");
        } else {
            s["disabled"] = json!(true);
        }
        Ok(())
    })
}
pub fn remove_remote(app: &App, name: &str) -> Result<()> {
    app.edit_config(|d| {
        section(d, name, false)?;
        Ok(settings::set(d, &[settings::OWN.into(), "remotes".into(), name.into()], Value::Null)?)
    })?;
    app.remember(name, None)
}

pub async fn remote(app: &App, cmd: RemoteCmd) -> Result<i32> {
    match cmd {
        RemoteCmd::List => {
            let rows = remote_rows(app);
            app.say(&rows, &remote_table(&rows))
        }
        RemoteCmd::Show { name } => {
            let r = app.remote(&name)?;
            let argv = Remote::new(&name, r.clone(), false).ssh_argv();
            let text = serde_json::to_string_pretty(&r)?;
            app.say(
                &json!(r),
                &if r.host.is_empty() { text } else { format!("{text}\n{}", view::dim(&argv.join(" "))) },
            );
        }
        RemoteCmd::Add { name, spec } => {
            if spec.ssh.is_none() && spec.pod.is_none() && spec.selector.is_none() && spec.command.is_none() {
                bail!(Exit(exit::USAGE, view::t("err.say_where")));
            }
            add_remote(app, &name, &spec)?;
            app.say(
                &json!({"added": name}),
                &view::tf("local.remote_added", &[("name", &name), ("program", brand::BIN_NAME)]),
            );
        }
        RemoteCmd::Edit { name, spec } => {
            app.edit_config(|d| write_remote(section(d, &name, false)?, &spec))?;
            app.say(&json!({"changed": name}), &view::t("said.changed"));
        }
        RemoteCmd::Remove { name } => {
            remove_remote(app, &name)?;
            app.say(&json!({"removed": name}), &view::t("local.remote_removed"));
        }
        RemoteCmd::Enable { name } | RemoteCmd::Disable { name } if !app.config.remotes.contains_key(&name) => {
            bail!(view::tf("err.no_remote", &[("name", &format!("{name:?}"))]))
        }
        RemoteCmd::Enable { name } => {
            enable_remote(app, &name, true)?;
            app.say(&json!({"enabled": name}), &view::t("said.enabled"));
        }
        RemoteCmd::Disable { name } => {
            enable_remote(app, &name, false)?;
            app.say(&json!({"disabled": name}), &view::t("said.disabled"));
        }
        RemoteCmd::Trust { name } => {
            app.remote(&name)?;
            app.remember(&name, None)?;
            app.say(&json!({"trusted": name}), &view::t("local.trusted"));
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
            let mut shown = v.clone();
            let ran = v["version"].as_str().unwrap_or("").to_string();
            shown["version"] = view::versions(view::screen(), true, brand::VERSION, &ran).into();
            app.say(
                &v,
                &format!(
                    "{}\n{}",
                    view::green(&view::t("local.connected")),
                    view::fields(
                        &shown,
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
            let v = Value::Array(crate::sessions::Query::default().list(&c.link).await?);
            app.say(&v, &view::sessions(&v));
            c.close().await;
        }
        RemoteCmd::Status { name } => {
            let c = app.open_remote(&name, app.identity("status")).await?;
            let v = c.link.get("daemon.info", json!({})).await?;
            app.say(&v, &view::daemon(&v, true));
            c.close().await;
        }
    }
    Ok(0)
}

// ---- data ----

pub async fn data(app: &App, cmd: DataCmd) -> Result<i32> {
    match cmd {
        DataCmd::Transcripts { target } => {
            use healix_storage::TranscriptMode;
            let lock = LockedDatabase::acquire(&app.paths.database())?.with_context(|| view::t("err.stop_daemon"))?;
            if Local::new(&app.paths).open().await.is_ok() {
                bail!(view::t("err.stop_daemon"));
            }
            let mode = match target {
                TranscriptTarget::Compacted => TranscriptMode::Compacted,
                TranscriptTarget::Files => TranscriptMode::Files,
                TranscriptTarget::Inline => TranscriptMode::Inline,
            };
            app.paths.ensure()?;
            let n = lock.open()?.convert_transcripts(mode)?;
            app.say(&json!({"converted": n}), &view::tf("local.converted", &[("n", &n.to_string())]));
        }
        DataCmd::Backup { path } => {
            let p = path.unwrap_or_else(|| {
                app.paths.backups().join(format!(
                    "{}-{}.db",
                    brand::BIN_NAME,
                    healix_core::now().replace([':', '.'], "-")
                ))
            });
            app.db()?.backup(&p)?;
            app.say(&json!({"backup": p}), &view::tf("local.backup", &[("path", &p.display().to_string())]));
        }
        DataCmd::Restore { path } => {
            let lock = LockedDatabase::acquire(&app.paths.database())?.with_context(|| view::t("err.stop_daemon"))?;
            if Local::new(&app.paths).open().await.is_ok() {
                bail!(view::t("err.stop_daemon"));
            }
            let kept = lock.restore(&path)?;
            app.say(
                &json!({"restored": path, "previous": kept}),
                &view::tf("local.restored", &[("path", &kept.display().to_string())]),
            );
        }
        DataCmd::Check => {
            let db = app.db()?;
            let problems = db.integrity()?;
            let audit = db.verify_audit()?;
            let ok = problems.is_empty() && audit.is_ok();
            let v = json!({"ok": ok, "database": problems, "audit_records": audit.ok(), "audit_broken_at": audit.err(), "schema": db.schema_version()?});
            let text = match (&problems[..], audit) {
                ([], Ok(n)) => view::tf("local.intact", &[("n", &n.to_string())]),
                (_, Err(seq)) => {
                    view::tf("local.altered", &[("record", &seq.to_string()), ("n", &problems.len().to_string())])
                }
                _ => problems.join("\n"),
            };
            app.say(&v, &text);
            return Ok(if ok { 0 } else { exit::FAILED });
        }
        DataCmd::Export { path } => {
            let v = healix_core::redact::redact_json(&app.db()?.export()?);
            healix_core::paths::write_private(&path, &serde_json::to_vec_pretty(&v)?)?;
            app.say(&json!({"path": path}), &view::tf("ops.written", &[("path", &path.display().to_string())]));
        }
        DataCmd::ForgetPlaces => {
            may_change()?;
            let places = healix_agent::sandbox::forget_places(&app.db()?)?;
            let list: Vec<_> = places.iter().map(|p| view::clean(&p.display().to_string())).collect();
            let said = view::tf("local.places_forgotten", &[("n", &places.len().to_string())]);
            app.say(&json!({"forgotten": places}), &[&list[..], &[said]].concat().join("\n"));
        }
        DataCmd::Prune => {
            let s = &app.config.storage;
            let v = app.db()?.retention(s.event_retention_days, s.session_retention_days, s.audit_retention_days)?;
            app.say(&v, &crate::ops::pretty(&v));
        }
    }
    Ok(0)
}

// ---- MCP servers and agents elsewhere ----

/// Settings must not hold a secret, and neither must a file of the project.
fn no_secret(name: &str, value: &str, project: bool) -> Result<()> {
    let secret = healix_core::secret::looks_secret(name, value);
    let refers = if project { value.contains("${") } else { healix_core::secret::validate(value).is_ok() };
    if secret && !refers {
        let how = if project { "${VARIABLE}" } else { "env:VARIABLE, file:PATH or command:PROGRAM" };
        bail!(Exit(exit::USAGE, view::tf("err.secret", &[("name", name), ("how", how)])));
    }
    Ok(())
}

fn may_change() -> Result<()> {
    if crate::update::by_agent() {
        bail!(view::t("err.agent_reach"));
    }
    Ok(())
}

/// Add or remove an MCP server. The result is for `say`.
pub async fn mcp(app: &App, cmd: McpCmd) -> Result<(Value, String)> {
    may_change()?;
    let file = std::env::current_dir()?.join(mcp_json::FILE);
    let program = brand::BIN_NAME;
    let change = |name: &str, server: Option<Value>| -> Result<()> {
        let old = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            r => r.with_context(|| file.display().to_string())?,
        };
        let new = mcp_json::change(&old, name, server).map_err(anyhow::Error::msg)?;
        std::fs::write(&file, new).with_context(|| file.display().to_string())
    };
    match cmd {
        McpCmd::Login { name, session, client_id } => oauth(app, name, Some((session, client_id))).await,
        McpCmd::Logout { name } => oauth(app, name, None).await,
        McpCmd::Add { name, target, scope, env, header, token, risk } => {
            let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if name.is_empty() || name.len() > 40 || name.contains("__") || !name.chars().all(ok) {
                bail!(Exit(exit::USAGE, view::t("err.name_chars")));
            }
            let web = target[0].starts_with("https://") || target[0].starts_with("http://");
            if web && (target.len() > 1 || !env.is_empty()) || !web && (!header.is_empty() || token.is_some()) {
                bail!(Exit(exit::USAGE, view::t("err.address_or_program")));
            }
            let project = scope == Scope::Project;
            for (k, v) in env.iter().chain(&header) {
                no_secret(k, v, project)?;
            }
            let map = |v: &[(String, String)]| {
                v.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>()
            };
            if project {
                if token.is_some() {
                    bail!(Exit(exit::USAGE, view::t("err.project_token")));
                }
                let server = if web {
                    json!({"type": "http", "url": target[0], "headers": map(&header)})
                } else {
                    json!({"type": "stdio", "command": target[0], "args": target[1..], "env": map(&env)})
                };
                change(&name, Some(server))?;
                // Who writes it here has looked at it.
                let place = json!({"workspace": std::env::current_dir()?});
                let conn = app.open("command").await?;
                let r = async {
                    let all = conn.link.get("mcp.list", place.clone()).await?;
                    let it = all
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|s| s["server"] == name.as_str() && !s["fingerprint"].is_null());
                    let mut p = place;
                    p["name"] = json!(name);
                    p["fingerprint"] = it.map(|s| s["fingerprint"].clone()).unwrap_or_default();
                    p["allow"] = json!(true);
                    conn.link.act("mcp.decide", p).await
                }
                .await;
                conn.close().await;
                r?;
                let at = file.display().to_string();
                let t = view::tf("local.mcp_shared", &[("file", &at), ("program", program), ("name", &name)]);
                return Ok((json!({"added": name, "file": file}), t));
            }
            let mut s = json!({"risk": risk});
            if web {
                s["url"] = json!(target[0]);
                s["headers"] = json!(map(&header));
                if let Some(t) = token {
                    s["auth_token"] = json!(t);
                }
            } else {
                s["command"] = json!(target);
                s["env"] = json!(map(&env));
            }
            if let Some(o) = s.as_object_mut() {
                o.retain(|_, v| v.as_object().is_none_or(|m| !m.is_empty()));
            }
            app.edit_config(|d| {
                d[settings::OWN]["mcp"][&name] = s;
                Ok(())
            })?;
            Ok((json!({"added": name}), view::tf("local.mcp_added", &[("program", program), ("name", &name)])))
        }
        McpCmd::Remove { name, scope: Scope::Project } => {
            change(&name, None)?;
            Ok((json!({"removed": name}), view::t("said.removed")))
        }
        McpCmd::Remove { name, .. } => {
            remove_entry(app, "mcp", &name)?;
            Ok((json!({"removed": name}), view::t("said.removed")))
        }
        _ => bail!(view::t("err.nothing_to_change")),
    }
}

fn remove_entry(app: &App, part: &str, name: &str) -> Result<()> {
    app.edit_config(|d| {
        let all = d[settings::OWN][part].as_object_mut();
        all.and_then(|o| o.shift_remove(name)).with_context(|| {
            let at = format!("{}.{part}", settings::OWN);
            view::tf("err.no_entry", &[("name", &format!("{name:?}")), ("part", &at)])
        })?;
        Ok(())
    })
}

/// The registered agents, as the file says now.
pub fn a2a_list(app: &App) -> (Value, String) {
    let all = Config::load(&app.paths.config_file()).map(|c| c.a2a).unwrap_or_else(|_| app.config.a2a.clone());
    let v: Vec<Value> = all
        .iter()
        .map(|(n, a)| json!({"name": n, "url": a.url, "risk": a.risk, "enabled": a.enabled, "description": a.description}))
        .collect();
    let v = json!(v);
    let t = a2a_table(&v);
    (v, t)
}
pub fn a2a_table(v: &Value) -> String {
    view::list(
        v,
        &[("name", "AGENT"), ("url", "ADDRESS"), ("risk", "RISK"), ("enabled", "ON"), ("description", "DESCRIPTION")],
    )
}

pub async fn a2a(app: &App, cmd: A2aCmd) -> Result<i32> {
    let stop = tokio_util::sync::CancellationToken::new();
    let get = |name: &str| {
        let none = || view::tf("err.no_agent", &[("name", &format!("{name:?}"))]);
        app.config.a2a.get(name).cloned().with_context(none)
    };
    let show = |c: &a2a::Card| {
        let v = c.json();
        let mut t = format!(
            "{} {}\n{}",
            view::bold(&view::cell(&v["name"])),
            view::cell(&v["version"]),
            view::cell(&v["description"])
        );
        for k in &c.skills {
            t.push_str(&format!("\n  {} — {}", view::cyan(&view::cell(&k["name"])), view::cell(&k["description"])));
        }
        t + &view::dim(&format!("\n{} · A2A {}", view::cell(&v["endpoint"]), view::cell(&v["protocol"])))
    };
    let mut work = None;
    match cmd {
        A2aCmd::List => {
            let (v, t) = a2a_list(app);
            app.say(&v, &t);
        }
        A2aCmd::Add { name, url, token, header, description, risk } => {
            may_change()?;
            for (k, v) in &header {
                no_secret(k, v, false)?;
            }
            let c = A2aConfig {
                url,
                auth_token: token,
                headers: header.into_iter().collect(),
                description: description.unwrap_or_default(),
                risk,
                ..Default::default()
            };
            let mut v = json!({"url": c.url, "risk": c.risk});
            if c.auth_token.is_some() {
                v["auth_token"] = json!(c.auth_token);
            }
            if !c.headers.is_empty() {
                v["headers"] = json!(c.headers);
            }
            if !c.description.is_empty() {
                v["description"] = json!(c.description);
            }
            app.edit_config(|d| {
                d[settings::OWN]["a2a"][&name] = v;
                Ok(())
            })?;
            match a2a::card(&app.config, &c, &stop).await {
                Ok(card) => app.say(
                    &json!({"added": name, "card": card.json()}),
                    &format!("{}\n{}", view::t("local.added"), show(&card)),
                ),
                Err(e) => {
                    let m = view::clean(&format!("{e:#}"));
                    app.say(
                        &json!({"added": name, "problem": m}),
                        &view::yellow(&view::tf("local.added_silent", &[("problem", &m)])),
                    );
                }
            }
        }
        A2aCmd::Remove { name } => {
            may_change()?;
            remove_entry(app, "a2a", &name)?;
            app.say(&json!({"removed": name}), &view::t("said.removed"));
        }
        A2aCmd::Show { name } => {
            let c = a2a::card(&app.config, &get(&name)?, &stop).await?;
            app.say(&c.json(), &show(&c));
        }
        A2aCmd::Send { name, message, task, context, wait } => {
            may_change()?;
            let text = message.join(" ");
            let m = a2a::Send {
                text: &text,
                task: task.as_deref(),
                context: context.as_deref(),
                wait: std::time::Duration::from_secs(wait),
            };
            work = Some(a2a::send(&app.config, &get(&name)?, m, &stop).await?);
        }
        A2aCmd::Task { name, task, cancel: true } => {
            may_change()?;
            work = Some(a2a::stop(&app.config, &get(&name)?, &task, &stop).await?);
        }
        A2aCmd::Task { name, task, .. } => {
            work = Some(a2a::task(&app.config, &get(&name)?, &task, Default::default(), &stop).await?);
        }
    }
    let Some(v) = work else { return Ok(0) };
    app.say(&v, &view::clean(&a2a::describe(&v)));
    Ok(if matches!(v["state"].as_str(), Some("failed" | "rejected")) { exit::FAILED } else { 0 })
}

/// The redirect contains a short-lived code. Keep it off the screen and out
/// of the shell history, command line and environment.
fn callback() -> Result<String> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
    crossterm::terminal::enable_raw_mode()?;
    let _restore = Restore;
    let mut line = String::new();
    while line.len() < 8192 {
        let Event::Key(key) = event::read()? else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Enter => return Ok(line),
            KeyCode::Esc => break,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            KeyCode::Backspace => {
                line.pop();
            }
            KeyCode::Char(c) => line.push(c),
            _ => {}
        }
    }
    bail!(view::t("e.mcp_auth_failed"))
}

async fn oauth(app: &App, name: String, login: Option<(Option<String>, Option<String>)>) -> Result<(Value, String)> {
    if app.global.remote.is_some() || app.global.standalone || login.is_some() && !App::interactive() {
        bail!(view::t("local.mcp_auth_local"));
    }
    let conn = app.open_daemon(app.identity("command")).await?;
    let result = async {
        if !conn.link.hello().capabilities.iter().any(|c| c == "mcp.oauth") {
            bail!(view::t("local.mcp_auth_local"));
        }
        let client = conn.link.live().with_context(|| view::t("local.mcp_auth_local"))?;
        let send = async |method: &str, mut p: Value| {
            p["name"] = json!(name);
            p["request_id"] = json!(healix_core::new_id("mcp"));
            client.call(method, p).await
        };
        if let Some((session, id)) = login {
            let session = match session {
                Some(s) => s,
                None => {
                    eprintln!("{}", view::t("local.mcp_auth_session"));
                    let mut s = String::new();
                    std::io::stdin().read_line(&mut s)?;
                    s.trim().to_string()
                }
            };
            if session.is_empty() {
                bail!(view::t("e.mcp_auth_failed"));
            }
            let reply = send("mcp.oauth.login", json!({"session":session,"client_id":id})).await?;
            let address = reply["address"].as_str().with_context(|| view::t("e.mcp_auth_failed"))?;
            eprintln!(
                "{}\n{}\n{}",
                view::t("local.mcp_auth_open"),
                view::clean(address),
                view::t("local.mcp_auth_paste")
            );
            let url = callback()?;
            let done = send("mcp.oauth.complete", json!({"session":session,"callback":url})).await?;
            Ok((done, view::t("local.mcp_auth_done")))
        } else {
            let done = send("mcp.oauth.logout", json!({})).await?;
            Ok((done, view::t("local.mcp_auth_out")))
        }
    }
    .await;
    conn.close().await;
    result
}
