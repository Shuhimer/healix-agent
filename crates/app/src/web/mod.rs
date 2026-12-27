//! Optional authenticated transport. Authorization stays in the session server.
mod auth;
mod transport;
use crate::{connect::App, view};
use anyhow::{Context, Result, bail, ensure};
use healix_core::config::WebConfig;
use healix_platform::{ipc, sys};
use healix_server::{Mode, Options, Server};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
    /// Listen on this IP address
    #[arg(long)]
    host: Option<IpAddr>,
    /// Listen on this port, or zero for an available port
    #[arg(long)]
    port: Option<u16>,
    /// Open a local browser if a desktop is available
    #[arg(long, conflicts_with = "no_open")]
    open: bool,
    /// Do not open a browser
    #[arg(long)]
    no_open: bool,
    /// Request observer access only
    #[arg(long)]
    read_only: bool,
    /// PEM certificate chain
    #[arg(long, requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    /// PEM private key
    #[arg(long, requires = "tls_cert")]
    tls_key: Option<PathBuf>,
}
#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Show the web listener of the local daemon
    Status,
    /// Issue a short-lived code for the daemon web listener
    Login,
    /// Invalidate web codes and disconnect browser sessions
    Revoke,
}
struct Gateway {
    auth: auth::Auth,
    addr: String,
    cfg: WebConfig,
    target: Target,
}
enum Target {
    Here(Arc<Server>),
    Local(String),
}
impl Gateway {
    fn authority(&self) -> &str {
        &self.addr
    }
    fn proxies(&self) -> &[IpAddr] {
        &self.cfg.trusted_proxies
    }
    fn hosts(&self) -> &[String] {
        &self.cfg.allowed_hosts
    }
    fn secure(&self) -> bool {
        self.cfg.tls_cert.is_some()
    }
    fn read_only(&self) -> bool {
        self.cfg.read_only
    }
    fn login(&self, code: &str, secure: bool) -> Option<String> {
        self.auth.login(code, secure)
    }
    fn session(&self, header: &str, secure: bool) -> Option<CancellationToken> {
        self.auth.session(header, secure)
    }
    fn logout(&self, header: &str) -> String {
        self.auth.logout(header)
    }
    async fn open(&self) -> Result<ipc::Stream> {
        match &self.target {
            Target::Here(server) => {
                let (a, b) = tokio::io::duplex(256 * 1024);
                tokio::spawn(server.clone().serve(Box::new(b), Default::default()));
                Ok(Box::new(a))
            }
            Target::Local(addr) => Ok(ipc::connect(addr).await?),
        }
    }
}

/// Browser assets are local even on installations without a JavaScript toolchain.
fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    use std::sync::LazyLock;
    static WORDS: LazyLock<Vec<u8>> = LazyLock::new(|| {
        let words = |src: &str| {
            let table: std::collections::BTreeMap<String, String> = toml::from_str(src).expect("tested locale");
            table
                .into_iter()
                .filter_map(|(key, value)| Some((key.strip_prefix("browser.")?.to_owned(), value)))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let en = words(include_str!("../../../core/locales/en.toml"));
        let ko = words(include_str!("../../../core/locales/ko.toml"));
        json!({"en":en,"ko":ko}).to_string().into_bytes()
    });
    Some(match path {
        "/" => ("text/html; charset=utf-8", include_bytes!("../../../../web/index.html")),
        "/app.css" => ("text/css", include_bytes!("../../../../web/app.css")),
        "/app.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/app.js")),
        "/wire.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/wire.js")),
        "/mark.svg" => ("image/svg+xml", include_bytes!("../../../../web/mark.svg")),
        "/words.json" => ("application/json", &WORDS),
        _ => return None,
    })
}

struct Listener {
    stop: CancellationToken,
    info: Value,
    gateway: Arc<Gateway>,
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
async fn start(cfg: WebConfig, target: Target, dir: PathBuf) -> Result<Listener> {
    let ip = cfg.host.parse::<IpAddr>().context(view::t("web.address"))?;
    ensure!(ip.is_loopback() || cfg.tls_cert.is_some(), view::t("web.tls"));
    let tls = match (&cfg.tls_cert, &cfg.tls_key) {
        (Some(c), Some(k)) if c.is_absolute() && k.is_absolute() => {
            Some(transport::tls(c, k).map_err(|_| anyhow::anyhow!(view::t("web.tls")))?)
        }
        (None, None) => None,
        _ => bail!(view::t("web.tls")),
    };
    let socket = tokio::net::TcpListener::bind(SocketAddr::new(ip, cfg.port)).await.context(view::t("web.bind"))?;
    let addr = socket.local_addr()?.to_string();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let info =
        json!({"state":"on","url":format!("{scheme}://{addr}"),"read_only":cfg.read_only,"pid":std::process::id()});
    let gateway = Arc::new(Gateway { auth: auth::Auth::new(dir)?, addr, cfg, target });
    let stop = CancellationToken::new();
    let state = gateway.clone();
    let done = stop.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let serve = transport::serve(socket, state.clone(), tls, done.clone());
        tokio::pin!(serve);
        loop {
            tokio::select! {
                _=tick.tick()=>state.auth.sweep(),
                _=&mut serve=>break,
                _=done.cancelled()=>break,
            }
        }
    });
    Ok(Listener { stop, info, gateway })
}

fn directory(app: &App) -> PathBuf {
    app.paths.data_dir.join("web-access")
}
pub(crate) fn status(app: &App) -> Value {
    auth::read(&directory(app), "status")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({"state":"off"}))
}
pub(crate) fn describe(info: &Value) -> String {
    let (key, value) = match info["state"].as_str() {
        Some("on") => ("web.on", info["url"].as_str()),
        Some("failed") => ("web.failed", info["reason"].as_str()),
        _ => return view::t("web.off"),
    };
    view::tf(key, &[("value", &view::clean(value.unwrap_or_default()))])
}
pub(crate) struct DaemonWeb {
    _listener: Option<Listener>,
    dir: PathBuf,
}
impl Drop for DaemonWeb {
    fn drop(&mut self) {
        let _ = auth::write(&self.dir, "status", r#"{"state":"off"}"#);
    }
}
pub(crate) async fn daemon(app: &App, server: Arc<Server>) -> Option<DaemonWeb> {
    let dir = directory(app);
    if !app.config.web.enabled || crate::update::by_agent() {
        if dir.exists() {
            let _ = auth::write(&dir, "status", r#"{"state":"off"}"#);
        }
        return None;
    }
    let (listener, info) = match start(app.config.web.clone(), Target::Here(server), dir.clone()).await {
        Ok(l) => {
            let info = l.info.clone();
            (Some(l), info)
        }
        Err(e) => (None, json!({"state":"failed","reason":e.to_string()})),
    };
    if auth::write(&dir, "status", &info.to_string()).is_err() {
        tracing::warn!("{}", view::t("web.private"));
        return None;
    }
    Some(DaemonWeb { _listener: listener, dir })
}

pub async fn command(app: &App, args: Args) -> Result<i32> {
    ensure!(!crate::update::by_agent() && app.global.remote.is_none(), view::t("web.operator"));
    app.paths.ensure()?;
    let running = app.daemon_running().await;
    if let Some(action) = args.action {
        let info = if running { status(app) } else { json!({"state":"off"}) };
        let dir = directory(app);
        if matches!(action, Action::Status) {
            app.say(&info, &describe(&info));
            return Ok(0);
        }
        ensure!(info["state"] == "on", view::t("web.off"));
        if matches!(action, Action::Revoke) {
            auth::write(&dir, "epoch", &auth::random())?;
            app.say(&json!({"revoked":true}), &view::t("web.revoked"));
        } else {
            let epoch = auth::read(&dir, "epoch").context(view::t("web.private"))?;
            let code = auth::issue(&dir, &epoch)?;
            show(app, info, code, false);
        }
        return Ok(0);
    }
    let mut cfg = app.config.web.clone();
    if let Some(ip) = args.host {
        cfg.host = ip.to_string()
    }
    if let Some(port) = args.port {
        cfg.port = port
    }
    cfg.read_only |= args.read_only;
    if args.tls_cert.is_some() {
        cfg.tls_cert = args.tls_cert;
        cfg.tls_key = args.tls_key
    }
    let mut standalone = None;
    let target = if running {
        Target::Local(ipc::address(&app.paths))
    } else {
        let s = Server::start(app.runtime(None)?, Options { mode: Mode::Standalone, safe_mode: false }).await?;
        standalone = Some(s.clone());
        Target::Here(s)
    };
    let dir = app.paths.data_dir.join(auth::random());
    let result = async {
        let listener = start(cfg, target, dir.clone()).await?;
        let code = auth::issue(&dir, &listener.gateway.auth.instance)?;
        let url = listener.info["url"].as_str().unwrap_or_default();
        show(app, listener.info.clone(), code, !running);
        if !args.no_open && (args.open || !app.global.json) {
            sys::open_local_browser(url);
        }
        sys::shutdown_signal().await;
        drop(listener);
        Ok(0)
    }
    .await;
    if let Some(s) = standalone {
        s.shutdown().await;
    }
    for f in ["epoch", "ticket"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let _ = std::fs::remove_dir(dir);
    result
}
fn show(app: &App, mut info: Value, code: String, temporary: bool) {
    let mut text = format!("{}\n{}", describe(&info), view::tf("web.code", &[("code", &code)]));
    if temporary {
        text.push('\n');
        text.push_str(&view::t("web.temporary"));
    }
    info["standalone"] = json!(temporary);
    info["code"] = json!(code);
    info["expires_in"] = json!(120);
    app.say(&info, &text);
}

#[cfg(test)]
mod browser_tests {
    use super::*;

    #[test]
    fn the_browser_is_embedded_and_only_named_assets_are_public() {
        for path in ["/", "/app.js", "/wire.js", "/app.css", "/mark.svg"] {
            let (_, bytes) = asset(path).unwrap();
            assert!(!bytes.is_empty());
        }
        let words: Value = serde_json::from_slice(asset("/words.json").unwrap().1).unwrap();
        for (k, v) in words["en"].as_object().unwrap() {
            assert!(!v.as_str().unwrap().is_empty() && !words["ko"][k].as_str().unwrap().is_empty());
        }
        assert_eq!(words["ko"]["send"], "프롬프트 전송");
        for path in ["/settings.json", "/../index.html", "/web-access/ticket", "/proc/self/environ"] {
            assert!(asset(path).is_none());
        }
    }
}
