//! Finding or creating the session server a command talks to.
use crate::cli::Global;
use crate::view;
use anyhow::{Context, Result, bail};
use healix_agent::Runtime;
use healix_client::client::Identity;
use healix_client::transport::{Local, Memory, Remote};
use healix_client::{Connector, ErrorKind, Link, LinkOptions, Role};
use healix_core::config::RemoteConfig;
use healix_core::{Config, Lang, Paths, brand};
use healix_server::{Mode, Options, Server};
use healix_storage::Db;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::Duration;

/// What every command needs.
#[derive(Clone)]
pub struct App {
    pub global: Global,
    pub paths: Paths,
    pub config: Arc<Config>,
    pub lang: Lang,
}

/// Exit statuses of the program.
pub mod exit {
    pub const FAILED: i32 = 1;
    pub const USAGE: i32 = 2;
    /// Work ended because an action was not approved.
    pub const DECLINED: i32 = 3;
    pub const UNREACHABLE: i32 = 4;
    pub const INTERRUPTED: i32 = 130;
}

/// An error with its own exit status.
#[derive(Debug, thiserror::Error)]
#[error("{1}")]
pub struct Exit(pub i32, pub String);

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Daemon,
    Standalone,
    Remote(String),
}

pub struct Conn {
    pub link: Arc<Link>,
    pub kind: Kind,
    server: Option<Arc<Server>>,
}
impl Conn {
    /// A connection that belongs to somebody else.
    pub fn borrowed(link: Arc<Link>, kind: Kind) -> Self {
        Self { link, kind, server: None }
    }
    pub async fn close(self) {
        self.link.close();
        if let Some(s) = self.server {
            s.shutdown().await;
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    pub server_id: String,
    pub hostname: String,
    pub last_connected: String,
}

/// The language of the screen as the settings in this directory ask for it, or
/// as the system does where they cannot be read.
pub fn language(home: Option<std::path::PathBuf>) -> Lang {
    let paths = home.map_or_else(|| Paths::discover().ok(), |h| Some(Paths::under(&h)));
    let config = paths.and_then(|p| Config::load(&p.config_file()).ok());
    config.map_or_else(|| Lang::resolve("auto", "en"), |c| c.language.interface())
}

/// The daemon keeps 80 characters. A long host name must not push out what the
/// client is.
fn client_name(who: &str, host: &str, purpose: &str) -> String {
    format!("{}@{} ({purpose})", healix_core::text::fit(who, 24), healix_core::text::fit(host, 32))
}

impl App {
    pub fn load(global: Global) -> Result<Self> {
        Self::load_for(global, false)
    }

    /// With `old`, a file in the format before this one is no obstacle.
    pub fn load_for(global: Global, old: bool) -> Result<Self> {
        let paths = match &global.home {
            Some(h) => Paths::under(h),
            None => Paths::discover()?,
        };
        let config = match Config::load(&paths.config_file()) {
            Err(healix_core::config::ConfigError::Old(_)) if old => Config::default(),
            c => c?,
        };
        let lang = if global.json { healix_core::Lang::En } else { config.language.interface() };
        healix_core::i18n::set_screen(lang);
        crate::view::appearance(config.ui.theme, config.ui.ascii);
        Ok(Self { global, paths, config: Arc::new(config), lang })
    }

    pub fn check(&self) -> Result<()> {
        let problems = self.config.validate();
        if !problems.is_empty() {
            let file = self.paths.config_file().display().to_string();
            bail!(view::tf("err.config_problems", &[("file", &file), ("problems", &problems.join("\n  "))]));
        }
        Ok(())
    }

    pub fn interactive() -> bool {
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    pub fn db(&self) -> Result<Db> {
        self.paths.ensure()?;
        Db::open(&self.paths.database())
    }
    pub fn runtime(&self, owner: Option<&healix_storage::LockedDatabase>) -> Result<Arc<Runtime>> {
        self.check()?;
        self.paths.ensure()?;
        let db = match owner {
            Some(locked) => locked.open()?,
            None => Db::open(&self.paths.database())?,
        };
        Runtime::new((*self.config).clone(), self.paths.clone(), db)
    }

    pub fn identity(&self, purpose: &str) -> Identity {
        let who = healix_platform::sys::username();
        let host = healix_platform::host::info().hostname;
        Identity::new(&client_name(&who, &host, purpose), Role::Operator)
    }

    // ---- remembered remote identities ----

    fn known_file(&self) -> std::path::PathBuf {
        self.paths.data_dir.join("remotes.json")
    }
    pub fn known(&self) -> BTreeMap<String, Known> {
        std::fs::read(self.known_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn remember(&self, name: &str, k: Option<Known>) -> Result<()> {
        let mut all = self.known();
        match k {
            Some(k) => all.insert(name.into(), k),
            None => all.remove(name),
        };
        self.paths.ensure()?;
        healix_core::paths::write_private(&self.known_file(), &serde_json::to_vec_pretty(&all)?)?;
        Ok(())
    }

    /// A configured remote or `user@host`.
    pub fn remote(&self, name: &str) -> Result<RemoteConfig> {
        if let Some(r) = self.config.remotes.get(name) {
            return Ok(r.clone());
        }
        Remote::parse_ssh(name).with_context(|| {
            let known: Vec<&String> = self.config.remotes.keys().collect();
            let (name, known) = (format!("{name:?}"), format!("{known:?}"));
            view::tf("err.no_remote_known", &[("name", &name), ("known", &known), ("program", brand::BIN_NAME)])
        })
    }

    pub async fn open_remote(&self, name: &str, me: Identity) -> Result<Conn> {
        let cfg = self.remote(name)?;
        let known = self.known().remove(name).unwrap_or_default();
        let mut o = LinkOptions::new(me);
        o.server_id = if cfg.server_id.is_empty() { known.server_id } else { cfg.server_id.clone() };
        let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let c = Arc::new(Remote::new(name, cfg, interactive));
        let link = Link::connect(c, o).await.map_err(|e| {
            let hint = match e.kind {
                ErrorKind::Identity => {
                    format!("\n{}", view::tf("err.trust_hint", &[("program", brand::BIN_NAME), ("name", name)]))
                }
                _ => String::new(),
            };
            Exit(exit::UNREACHABLE, format!("{name}: {}{hint}", e.text(view::screen())))
        })?;
        let h = link.hello();
        let k = Known { server_id: h.server_id, hostname: h.hostname, last_connected: healix_core::now() };
        self.remember(name, Some(k))?;
        Ok(Conn { link, kind: Kind::Remote(name.into()), server: None })
    }

    pub async fn open_daemon(&self, me: Identity) -> Result<Conn> {
        let link = Link::connect(Arc::new(Local::new(&self.paths)), LinkOptions::new(me))
            .await
            .map_err(|e| Exit(exit::UNREACHABLE, e.text(view::screen())))?;
        Ok(Conn { link, kind: Kind::Daemon, server: None })
    }

    pub async fn open_standalone(&self, me: Identity) -> Result<Conn> {
        let server = Server::start(self.runtime(None)?, Options { mode: Mode::Standalone, safe_mode: false }).await?;
        let weak = Arc::downgrade(&server);
        let child = crate::update::by_agent();
        // A program the agent started may look, but not act as its operator.
        let me = Identity { role: if child { Role::Observer } else { me.role }, ..me };
        let c = Arc::new(Memory(Box::new(move || {
            let (a, b) = tokio::io::duplex(256 * 1024);
            if let Some(s) = weak.upgrade() {
                tokio::spawn(s.serve(Box::new(b), Default::default()));
            }
            Box::new(a)
        })));
        let link = Link::connect(c, LinkOptions::new(me)).await?;
        Ok(Conn { link, kind: Kind::Standalone, server: Some(server) })
    }

    /// The server a command should use, by the documented rules: an explicit
    /// choice first, then `execution.default_mode`. In `auto` mode a running
    /// daemon is used, and otherwise this process does the work itself.
    pub async fn open(&self, purpose: &str) -> Result<Conn> {
        let me = self.identity(purpose);
        if let Some(r) = &self.global.remote {
            return self.open_remote(r, me).await;
        }
        let e = &self.config.execution;
        if self.global.standalone || e.default_mode == "standalone" {
            return self.open_standalone(me).await;
        }
        let mut asked = false;
        let mut tries = 0;
        loop {
            tries += 1;
            if tries > 4 {
                return self.open_daemon(me).await;
            }
            // Meanwhile there may be none, and another one beside it would do harm.
            crate::daemon::being_replaced(self).await;
            match Local::new(&self.paths).open().await {
                Ok(s) => drop(s),
                // Present but not usable is an error, not a reason to start another.
                Err(e) if e.kind != ErrorKind::Unavailable => {
                    bail!(Exit(exit::UNREACHABLE, e.text(view::screen())))
                }
                // It began after the look above.
                Err(_) if crate::daemon::being_replaced(self).await => continue,
                Err(_) => break,
            }
            let conn = match self.open_daemon(me.clone()).await {
                Ok(c) => c,
                // It came between, and is refused by one that ends.
                Err(_) if crate::daemon::being_replaced(self).await => continue,
                Err(e) => return Err(e),
            };
            if asked || !self.outdated(&conn, purpose) {
                return Ok(conn);
            }
            asked = true;
            let old = conn.link.hello().version;
            if crate::daemon::replace(self, conn).await?.is_some() {
                crate::chat::transcript::warn(view::dim(&crate::daemon::replaced(&old)));
            }
        }
        if e.auto_start_daemon && !crate::update::by_agent() {
            crate::daemon::start(self, Duration::from_secs(20)).await?;
            return self.open_daemon(me).await;
        }
        if e.default_mode == "daemon" {
            let m = view::tf("err.daemon_not_running_start", &[("program", brand::BIN_NAME)]);
            bail!(Exit(exit::UNREACHABLE, m));
        }
        self.open_standalone(me).await
    }

    /// Whether this is an occasion to put this version in the place of the
    /// daemon: it is older, and a person starts work in a terminal.
    fn outdated(&self, conn: &Conn, purpose: &str) -> bool {
        let person = matches!(purpose, "terminal" | "run") && Self::interactive() && std::env::var_os("CI").is_none();
        person
            && healix_core::version::newer(brand::version(), &conn.link.hello().version)
            && crate::update::replaces_daemon(self)
    }

    pub async fn daemon_running(&self) -> bool {
        Local::new(&self.paths).open().await.is_ok()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_host_names_do_not_hide_what_a_client_is() {
        let n = super::client_name(&"u".repeat(40), &"sjc22-build-machine-".repeat(5), "dashboard");
        assert!(n.chars().count() <= 80 && n.ends_with(" (dashboard)"), "{n}");
        assert_eq!(super::client_name("me", "box", "terminal"), "me@box (terminal)");
    }
}
