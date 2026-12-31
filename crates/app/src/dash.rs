//! Starts the dashboard and lends it the session interface.
use crate::chat::{self, Drafts, Entry, Outcome};
use crate::cli::Dashboard;
use crate::connect::{App, Conn, Exit, Kind, Known, exit};
use anyhow::Result;
use async_trait::async_trait;
use healix_client::client::Identity;
use healix_client::transport::{Local, Remote};
use healix_client::{Connector, Hello, Link};
use healix_core::Config;
use healix_tui::app::{Mode, Scope};
use healix_tui::model::Profile;
use healix_tui::rows::View;
use healix_tui::{End, HostSpec, Options, Shell, prefs};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use tokio::sync::Mutex;

struct Host<'a> {
    app: &'a App,
    choice: Dashboard,
    me: Identity,
    drafts: Mutex<Drafts>,
    watching: bool,
    visited: AtomicBool,
}

pub async fn open(app: &App, o: &Dashboard) -> Result<i32> {
    look(app, o, false, &mut Drafts::new()).await.map(|_| 0)
}

/// Returns whether a session was opened from it, which the terminal then shows.
/// `watching`: with `--readonly`, which holds for these sessions too.
pub async fn look(app: &App, o: &Dashboard, watching: bool, drafts: &mut Drafts) -> Result<bool> {
    if !App::interactive() {
        anyhow::bail!(Exit(exit::USAGE, app.lang.t("err.dash_terminal")));
    }
    let c = &app.config.dashboard;
    if !c.enabled {
        anyhow::bail!(Exit(exit::USAGE, app.lang.t("err.dash_disabled")));
    }
    let view = match &o.view {
        Some(v) => Some(View::parse(v).ok_or_else(|| {
            let (v, all) = (format!("{v:?}"), healix_core::config::VIEWS.join(", "));
            Exit(exit::USAGE, app.lang.tf("err.no_view", &[("view", &v), ("views", &all)]))
        })?),
        None => None,
    };
    if let Some(g) = &o.group
        && !c.groups.iter().any(|x| x.name == *g)
    {
        anyhow::bail!(Exit(exit::USAGE, app.lang.tf("err.no_group", &[("group", &format!("{g:?}"))])));
    }
    app.paths.ensure()?;
    let shell = Host {
        app,
        choice: o.clone(),
        me: app.identity("dashboard"),
        drafts: Mutex::new(std::mem::take(drafts)),
        watching,
        visited: AtomicBool::new(false),
    };
    let opts = Options {
        config: healix_core::config::DashboardConfig { ascii: c.ascii || app.config.ui.ascii, ..c.clone() },
        theme: app.config.ui.theme.resolved(&std::env::var("COLORFGBG").unwrap_or_default()),
        lang: app.lang,
        view,
        scope: o.group.clone().map(Scope::Group),
        readonly: o.readonly,
        offline: o.offline,
        refresh: Duration::from_secs(o.refresh.unwrap_or(c.refresh_interval_seconds).clamp(1, 3600)),
        color: crate::view::color(),
        store: prefs::Store {
            prefs_file: Some(app.paths.data_dir.join("dashboard.json")),
            cache_file: Some(app.paths.cache_dir.join("dashboard.json")),
        },
        export_dir: app.paths.artifacts(),
        scrub: chat::copy::scrub(app),
    };
    let r = healix_tui::run(&shell, opts).await;
    *drafts = shell.drafts.into_inner();
    r.map(|()| shell.visited.into_inner())
}

#[async_trait]
impl Shell for Host<'_> {
    fn hosts(&self) -> Result<Vec<HostSpec>> {
        // Read again: hosts are added and removed while the dashboard is open.
        let config = Config::load(&self.app.paths.config_file())?;
        let d = &config.dashboard;
        let groups = |n: &str| {
            d.groups.iter().filter(|g| g.hosts.iter().any(|h| h == n)).map(|g| g.name.clone()).collect::<Vec<_>>()
        };
        let known = self.app.known();
        let only = self.app.global.remote.as_deref();
        let mut out = vec![];
        if (d.show_local || self.choice.local) && only.is_none() {
            let c = Local::new(&self.app.paths);
            let p = Profile {
                name: "local".into(),
                local: true,
                transport: "local".into(),
                endpoint: c.endpoint(),
                environment: d.local_environment.clone(),
                groups: groups("local"),
                enabled: true,
                ..Default::default()
            };
            out.push(HostSpec { profile: p, connector: Arc::new(c), server_id: String::new() });
        }
        if !self.choice.local {
            for (name, r) in config.remotes.iter().filter(|(n, _)| only.is_none_or(|o| o == *n)) {
                // Nobody can answer a password prompt inside the dashboard.
                let c = Remote::new(name, r.clone(), false);
                let p = Profile {
                    name: name.clone(),
                    local: false,
                    transport: c.transport().into(),
                    endpoint: c.endpoint(),
                    environment: r.environment.clone(),
                    description: r.description.clone(),
                    groups: groups(name),
                    enabled: !r.disabled || self.choice.all,
                };
                let pinned = if r.server_id.is_empty() {
                    known.get(name).map(|k| k.server_id.clone()).unwrap_or_default()
                } else {
                    r.server_id.clone()
                };
                out.push(HostSpec { profile: p, connector: Arc::new(c), server_id: pinned });
            }
        }
        if let Some(g) = &self.choice.group {
            out.retain(|h| h.profile.groups.contains(g));
        }
        Ok(out)
    }

    fn identity(&self) -> Identity {
        self.me.clone()
    }

    fn connected(&self, host: &str, h: &Hello) {
        if host != "local" {
            let k = Known {
                server_id: h.server_id.clone(),
                hostname: h.hostname.clone(),
                last_connected: healix_core::now(),
            };
            if let Err(e) = self.app.remember(host, Some(k)) {
                tracing::warn!("{e:#}");
            }
        }
    }

    async fn attach(&self, host: &str, link: &Arc<Link>, session: &str, mode: Mode) -> End {
        // Hosts may have been added since the program started.
        let mut app = self.app.clone();
        if let Ok(c) = Config::load(&app.paths.config_file()) {
            app.config = Arc::new(c);
        }
        let app = &app;
        let kind = if host == "local" { Kind::Daemon } else { Kind::Remote(host.into()) };
        let conn = Conn::borrowed(link.clone(), kind);
        let mut entry = Entry { dashboard: true, watching: self.watching, ..Default::default() };
        let mut drafts = self.drafts.lock().await;
        chat::enter(&mut entry, &mut drafts, session, mode);
        entry.tail = 100;
        self.visited.store(true, Relaxed);
        let left = chat::visit(app, &conn, session, &mut entry, &mut drafts, None).await;
        // Whatever is next, the dashboard was in between.
        chat::leave(&mut entry, &mut drafts, false);
        match left {
            Err(e) => End::Ended(format!("{e:#}")),
            Ok(o) => match o {
                Outcome::Detached | Outcome::Dashboard => End::Back,
                // Done beside the visit.
                Outcome::Edit(_)
                | Outcome::Model
                | Outcome::Effort
                | Outcome::Login
                | Outcome::Copy(_)
                | Outcome::StatusLine(_)
                | Outcome::Past
                | Outcome::Rewind
                | Outcome::UndoFile(_)
                | Outcome::Sure(..) => End::Back,
                Outcome::Exit => End::Quit,
                Outcome::Update => {
                    match crate::update::from_chat(app, &conn.kind, session, chat::watched(&drafts, session)).await {
                        Ok(true) => End::Quit,
                        Ok(false) => End::Back,
                        Err(e) => End::Ended(format!("{e:#}")),
                    }
                }
                Outcome::Switch(s) => End::Switch(s),
                // The host is on the dashboard; its default session is chosen there.
                Outcome::Connect(h) => {
                    let s = app.config.remotes.get(&h).map(|r| r.default_session.clone()).unwrap_or_default();
                    if s.is_empty() { End::Switcher } else { End::Switch(format!("{h}/{s}")) }
                }
                Outcome::Switcher | Outcome::History => End::Switcher,
                Outcome::Next => End::Next,
                Outcome::Previous => End::Previous,
                Outcome::Clear => match chat::clear(app, &conn, session, &Default::default(), &mut drafts).await {
                    Ok(id) => End::Switch(id),
                    Err(e) => End::Ended(format!("{e:#}")),
                },
                Outcome::New(n) => End::New(n),
                Outcome::Ended(m) => End::Ended(m),
            },
        }
    }

    fn add_remote(&self, v: &Value) -> Result<String> {
        let s = |k: &str| Some(v[k].as_str().unwrap_or("").to_string()).filter(|s| !s.is_empty());
        let name = s("name").unwrap_or_default();
        let target = s("target");
        let mut spec = crate::cli::RemoteSpec {
            environment: s("environment"),
            description: s("description"),
            ..Default::default()
        };
        if v["transport"] == "kubernetes" {
            spec.namespace = s("namespace");
            spec.container = s("container");
            if target.as_ref().is_some_and(|t| t.contains('=')) { spec.selector = target } else { spec.pod = target }
        } else {
            spec.ssh = target;
        }
        crate::local::add_remote(self.app, &name, &spec)?;
        Ok(name)
    }
    fn enable(&self, host: &str, on: bool) -> Result<()> {
        crate::local::enable_remote(self.app, host, on)
    }
    fn remove(&self, host: &str) -> Result<()> {
        crate::local::remove_remote(self.app, host)
    }
}
