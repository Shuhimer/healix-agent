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
    fn login(&self, code: &str, secure: bool) -> Result<auth::Granted, auth::Refused> {
        self.auth.login(code, secure)
    }
    fn session(&self, header: &str, key: &str, secure: bool) -> Option<CancellationToken> {
        self.auth.session(header, key, secure)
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
            let mut catalog = std::collections::BTreeMap::new();
            for &(usage, key) in crate::chat::command_guide() {
                if let Some(name) = usage.strip_prefix('/').and_then(|u| u.split([' ', ',']).next())
                    && let Some(label) = table.get(key)
                {
                    catalog.entry(name).or_insert(label.clone());
                }
            }
            let mut browser = table
                .into_iter()
                .filter_map(|(key, value)| Some((key.strip_prefix("browser.")?.to_owned(), value)))
                .collect::<std::collections::BTreeMap<_, _>>();
            browser.insert("terminalCommands".into(), json!(catalog).to_string());
            browser
        };
        let en = words(include_str!("../../../core/locales/en.toml"));
        let ko = words(include_str!("../../../core/locales/ko.toml"));
        json!({"en":en,"ko":ko}).to_string().into_bytes()
    });
    Some(match path {
        "/" => ("text/html; charset=utf-8", include_bytes!("../../../../web/index.html")),
        "/app.css" => ("text/css", include_bytes!("../../../../web/app.css")),
        "/completion.css" => ("text/css", include_bytes!("../../../../web/completion.css")),
        "/layout.css" => ("text/css", include_bytes!("../../../../web/layout.css")),
        "/login.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/login.js")),
        "/app.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/app.js")),
        "/settings.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/settings.js")),
        "/markdown.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/markdown.js")),
        "/feed.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/feed.js")),
        "/completion.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/completion.js")),
        "/layout.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/layout.js")),
        "/wire.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/wire.js")),
        "/text.js" => ("text/javascript; charset=utf-8", include_bytes!("../../../../web/text.js")),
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
    let (listener, info) = match start(app.config.web.clone(), Target::Here(server.clone()), dir.clone()).await {
        Ok(l) => {
            let gateway = Arc::downgrade(&l.gateway);
            let guests = move || gateway.upgrade().is_some_and(|g| g.auth.anybody());
            let _ = server.guests.set(Box::new(guests));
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
        // The sandbox closes the key given here as it closes one in the settings.
        let mut own = app.clone();
        Arc::make_mut(&mut own.config).web.given_key = cfg.tls_key.clone();
        let s = Server::start(own.runtime(None)?, Options { mode: Mode::Standalone, safe_mode: false }).await?;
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
        for path in [
            "/",
            "/app.js",
            "/login.js",
            "/feed.js",
            "/settings.js",
            "/completion.css",
            "/completion.js",
            "/layout.css",
            "/layout.js",
            "/wire.js",
            "/text.js",
            "/app.css",
            "/mark.svg",
        ] {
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

    /// Text of a model or a file becomes text nodes. The policy for content
    /// that is sent with the page would stop most of the rest, not all.
    #[test]
    fn no_script_of_the_browser_makes_markup_or_code_of_text() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
        let mut scripts = 0;
        for f in std::fs::read_dir(dir).unwrap() {
            let name = f.unwrap().file_name().into_string().unwrap();
            if !name.ends_with(".js") {
                continue;
            }
            scripts += 1;
            let (_, bytes) = asset(&format!("/{name}")).expect("every script is served and looked at");
            let text = String::from_utf8_lossy(bytes).to_lowercase();
            // This is how a comment names a type.
            let text = text.replace("import('./proto')", "");
            for bad in [
                "innerhtml",
                "outerhtml",
                "insertadjacenthtml",
                "sethtml",
                "document.write",
                "createcontextualfragment",
                "domparser",
                "srcdoc",
                "eval(",
                "new function",
                "javascript:",
                "import(",
            ] {
                assert!(!text.contains(bad), "{name} has {bad}");
            }
        }
        assert!(scripts >= 3);
        let page = String::from_utf8_lossy(asset("/").unwrap().1);
        assert_eq!(page.matches("<script").count(), 1);
        assert!(page.contains(r#"<script type="module" src="/app.js"></script>"#));
    }

    #[test]
    fn the_browser_marks_the_same_characters_as_the_terminal() {
        use healix_core::text::{unseen, visible};
        let js = std::str::from_utf8(asset("/text.js").unwrap().1).unwrap();
        let set = js.split_once("  /[").unwrap().1.split_once("]/gu").unwrap().0;
        let one = |s: &str| {
            let hex = s.strip_prefix(r"\u{").and_then(|s| s.strip_suffix('}')).expect(s);
            u32::from_str_radix(hex, 16).unwrap()
        };
        // Each is `\u{a}` or `\u{a}-\u{b}`.
        let mut ranges = vec![];
        let mut rest = set;
        while !rest.is_empty() {
            let (a, after) = rest.split_at(rest.find('}').unwrap() + 1);
            let (b, after) = match after.strip_prefix('-') {
                Some(r) => r.split_at(r.find('}').unwrap() + 1),
                None => (a, after),
            };
            ranges.push(one(a)..=one(b));
            rest = after;
        }
        for c in '\0'..=char::MAX {
            let marked = ranges.iter().any(|r| r.contains(&(c as u32)));
            let s = c.to_string();
            if unseen(&s).is_some() {
                assert!(marked, "{c:?}");
            }
            assert_eq!(marked, visible(&s) == format!("\\u{{{:x}}}", c as u32), "{c:?}");
        }
    }
}
