//! Dashboard over all configured daemons. It only shows and requests; every
//! session, task and decision belongs to the daemon that owns it.
pub mod app;
pub mod clip;
pub mod draw;
pub mod editor;
pub mod input;
pub mod keys;
pub mod model;
pub mod prefs;
pub mod rows;
pub mod sync;

use anyhow::Result;
use app::{Effect, Mode, Purpose, Ui};
use async_trait::async_trait;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, Event as Term, KeyEventKind};
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use crossterm::{cursor, execute};
use healix_client::client::Identity;
use healix_client::{Connector, Hello, Link, LinkOptions};
use healix_core::Lang;
use healix_core::config::DashboardConfig;
use healix_platform::clipboard::{Problem, Put};
use model::{Host, Kind, Profile, Ref, Update};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use rows::View;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::stdout;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// A host and the way to it.
pub struct HostSpec {
    pub profile: Profile,
    pub connector: Arc<dyn Connector>,
    /// Daemon identity seen earlier; empty accepts the first one.
    pub server_id: String,
}

/// How an attached session was left.
#[derive(Debug, Clone, PartialEq)]
pub enum End {
    Back,
    Quit,
    /// `SESSION` on the same host or `HOST/SESSION`.
    Switch(String),
    Switcher,
    Next,
    Previous,
    New(Option<String>),
    Ended(String),
}

/// What the dashboard needs from the program around it.
#[async_trait]
pub trait Shell: Send + Sync {
    /// Configured hosts, read anew each time.
    fn hosts(&self) -> Result<Vec<HostSpec>>;
    fn identity(&self) -> Identity;
    /// A daemon was reached and verified.
    fn connected(&self, host: &str, hello: &Hello);
    /// Use one session in the terminal, over the connection that exists.
    async fn attach(&self, host: &str, link: &Arc<Link>, session: &str, mode: Mode) -> End;
    fn add_remote(&self, fields: &Value) -> Result<String>;
    fn enable(&self, host: &str, on: bool) -> Result<()>;
    fn remove(&self, host: &str) -> Result<()>;
}

pub struct Options {
    pub config: DashboardConfig,
    pub lang: Lang,
    pub view: Option<View>,
    pub scope: Option<app::Scope>,
    pub readonly: bool,
    pub offline: bool,
    pub refresh: Duration,
    pub color: bool,
    pub theme: healix_core::config::Theme,
    pub store: prefs::Store,
    pub export_dir: std::path::PathBuf,
    /// Variables that programs for the clipboard do not get.
    pub scrub: Vec<String>,
}

struct Slot {
    link: Arc<Link>,
    stop: CancellationToken,
    resync: Arc<Notify>,
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.stop.cancel();
        self.link.close();
    }
}

enum Msg {
    Done { target: Ref, method: &'static str, text: String, result: Result<Value, String> },
    Fetched { target: Ref, purpose: Purpose, result: Result<Value, String> },
    Copied(String, Result<Put, Problem>),
}

type Tty = Terminal<CrosstermBackend<std::io::Stdout>>;

/// The full-screen terminal, given back when dropped or on a panic.
struct Screen;
impl Screen {
    fn enter() -> Result<Self> {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            let old = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |i| {
                leave();
                old(i);
            }));
        });
        enable_raw_mode()?;
        execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        Ok(Self)
    }
}
fn leave() {
    let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen, cursor::Show);
    let _ = disable_raw_mode();
}
impl Drop for Screen {
    fn drop(&mut self) {
        leave();
    }
}

struct Loop<'a> {
    shell: &'a dyn Shell,
    ui: Ui,
    opts: Options,
    slots: HashMap<String, Slot>,
    limit: Arc<Semaphore>,
    updates: mpsc::Sender<(String, Update)>,
    msgs: mpsc::UnboundedSender<Msg>,
}

/// Shortest time between two pictures caused by news.
const FRAME: Duration = Duration::from_millis(60);

pub async fn run(shell: &dyn Shell, opts: Options) -> Result<()> {
    let (keys, problems) = keys::Keys::new(&opts.config.keys);
    let mut ui = Ui::new(opts.lang, keys, opts.store.clone());
    ui.configure(&opts.config);
    ui.readonly = opts.readonly;
    ui.offline = opts.offline;
    ui.color = opts.color;
    ui.theme = opts.theme;
    ui.ascii |= opts.config.ascii;
    if let Some(s) = &opts.scope {
        ui.scope = s.clone();
    }
    let view =
        opts.view.or(ui.prefs.view.filter(|_| opts.config.remember_layout)).or(View::parse(&opts.config.default_view));
    let (updates, mut news) = mpsc::channel(4096);
    let (msgs, mut answers) = mpsc::unbounded_channel();
    let limit = Arc::new(Semaphore::new(opts.config.max_connecting.max(1)));
    let mut l = Loop { shell, ui, opts, slots: HashMap::new(), limit, updates, msgs };
    l.load_hosts(true)?;
    for p in problems {
        l.ui.toast(p, true);
    }
    l.ui.go(view.unwrap_or(View::Overview));

    let mut screen = Screen::enter()?;
    let mut term: Tty = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut input = input::Input::default();
    let mut quit = std::pin::pin!(healix_platform::sys::shutdown_signal());
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next: Instant = Instant::now();
    let mut dirty = true;
    let mut saved = Instant::now();
    let mut seconds = 0u32;
    'main: loop {
        if dirty && Instant::now() >= next {
            l.ui.refresh(false);
            term.draw(|f| draw::draw(f, &mut l.ui))?;
            dirty = l.ui.is_stale();
            next = Instant::now() + FRAME;
        }
        let mut effects = vec![];
        tokio::select! {
            biased;
            k = input.next() => match k {
                Some(Ok(e)) => {
                    match e {
                        Term::Key(k) if k.kind != KeyEventKind::Release => effects = l.ui.key(k),
                        Term::Paste(s) => l.ui.paste(&s),
                        _ => {}
                    }
                    // Input is answered at once.
                    dirty = true;
                    next = Instant::now();
                }
                Some(Err(e)) => return Err(e.into()),
                None => break,
            },
            _ = &mut quit => break,
            m = answers.recv() => if let Some(m) = m {
                effects = l.answer(m);
                dirty = true;
            },
            u = news.recv() => if let Some((host, u)) = u {
                dirty |= l.news(&host, u);
                for _ in 0..1000 {
                    let Ok((host, u)) = news.try_recv() else { break };
                    dirty |= l.news(&host, u);
                }
            },
            _ = tokio::time::sleep_until(next.into()), if dirty => {}
            _ = tick.tick() => {
                seconds += 1;
                // Ages move slowly; a running task has a clock.
                dirty |= l.ui.ticking() || seconds.is_multiple_of(10);
                if saved.elapsed() > Duration::from_secs(60) {
                    l.save();
                    saved = Instant::now();
                }
            }
        }
        effects.extend(l.ui.reload_text());
        let mut todo: std::collections::VecDeque<Effect> = effects.into();
        while let Some(e) = todo.pop_front() {
            match e {
                Effect::Quit => break 'main,
                Effect::Attach { target, mode } => {
                    // The session gets the terminal to itself, and the news keep flowing.
                    drop(input);
                    drop(screen);
                    let done = l.attach(target, mode, &mut news).await;
                    screen = Screen::enter()?;
                    input = input::Input::default();
                    // Clearing would ask the terminal where the cursor is, and the
                    // answer would go to the new input stream.
                    term = Terminal::new(CrosstermBackend::new(stdout()))?;
                    l.ui.invalidate();
                    dirty = true;
                    next = Instant::now();
                    if done {
                        break 'main;
                    }
                }
                e => l.effect(e),
            }
        }
        if let Some(e) = l.ui.wanted_detail() {
            l.effect(e);
        }
    }
    l.save();
    drop(screen);
    Ok(())
}

impl Loop<'_> {
    fn save(&mut self) {
        if let Some(r) = self.ui.selection() {
            let v = self.ui.view;
            self.ui.prefs.selected.insert(v, r);
        }
        self.opts.store.save_prefs(&self.ui.prefs);
        if !self.opts.offline {
            self.opts.store.save_cache(&self.ui.hosts);
        }
    }

    fn load_hosts(&mut self, first: bool) -> Result<()> {
        let mut specs = self.shell.hosts()?;
        if !self.opts.config.show_offline_hosts {
            specs.retain(|s| s.profile.enabled);
        }
        self.slots.retain(|n, _| specs.iter().any(|s| s.profile.name == *n && s.profile.enabled));
        self.ui.set_profiles(specs.iter().map(|s| s.profile.clone()).collect());
        if first {
            let cache = self.opts.store.cache();
            for h in &mut self.ui.hosts {
                if let Some(c) = cache.get(h.name()) {
                    prefs::restore(h, c);
                }
            }
        }
        if self.opts.offline {
            return Ok(());
        }
        for s in specs {
            if s.profile.enabled
                && (self.opts.config.auto_connect || s.profile.local || !first)
                && !self.slots.contains_key(&s.profile.name)
            {
                self.connect(s);
            }
        }
        Ok(())
    }

    fn connect(&mut self, s: HostSpec) {
        let mut o = LinkOptions::new(self.shell.identity());
        if self.opts.readonly {
            o.identity.role = healix_client::Role::Observer;
        }
        o.server_id = s.server_id;
        // A closed laptop or a restarted server should come back by itself.
        o.max_attempts = None;
        let link = Link::spawn(Arc::new(sync::Limited { inner: s.connector, slots: self.limit.clone() }), o);
        let slot = Slot { link: link.clone(), stop: CancellationToken::new(), resync: Arc::new(Notify::new()) };
        tokio::spawn(sync::run(
            s.profile.name.clone(),
            link,
            self.updates.clone(),
            self.opts.refresh,
            slot.resync.clone(),
            slot.stop.clone(),
        ));
        self.slots.insert(s.profile.name, slot);
    }

    fn news(&mut self, host: &str, u: Update) -> bool {
        // Late news from a connection that was given up says nothing.
        if !self.slots.contains_key(host) {
            return false;
        }
        if let Update::Snapshot(h, _) = &u {
            self.shell.connected(host, h);
        }
        self.ui.update(host, u)
    }

    /// The connection to exactly the daemon a resource belongs to.
    fn link(&self, r: &Ref) -> Result<Arc<Link>, String> {
        let lost = || self.ui.lang.tf("dash.not_connected", &[("host", &r.host)]);
        let l = self.slots.get(&r.host).ok_or_else(lost)?.link.clone();
        if !l.state().is_live() {
            return Err(lost());
        }
        if l.hello().server_id != r.server {
            return Err(self.ui.t("dash.replaced"));
        }
        Ok(l)
    }

    fn effect(&mut self, e: Effect) {
        match e {
            Effect::Call(c) => match self.link(&c.target) {
                Err(m) => self.ui.toast(m, true),
                Ok(link) => {
                    let tx = self.msgs.clone();
                    let lang = self.ui.lang;
                    tokio::spawn(async move {
                        // Not repeated on a later connection: by then the
                        // situation may be another one.
                        let result = link.act_now(c.method, c.params).await.map_err(|e| e.text(lang));
                        let _ = tx.send(Msg::Done { target: c.target, method: c.method, text: c.done, result });
                    });
                }
            },
            Effect::Fetch { target, method, params, purpose } => match self.link(&target) {
                Err(m) if purpose != Purpose::Details => self.ui.toast(m, true),
                Err(_) => {}
                Ok(link) => {
                    let tx = self.msgs.clone();
                    let lang = self.ui.lang;
                    tokio::spawn(async move {
                        let r = tokio::time::timeout(Duration::from_secs(30), link.get(method, params)).await;
                        let result = r.map_or_else(|_| Err(lang.t("dash.no_answer")), |r| r.map_err(|e| e.text(lang)));
                        let _ = tx.send(Msg::Fetched { target, purpose, result });
                    });
                }
            },
            Effect::Resync => self.slots.values().for_each(|s| s.resync.notify_one()),
            Effect::Connect(h) | Effect::Reconnect(h) => {
                if self.opts.offline {
                    let m = self.ui.t("dash.empty.offline");
                    return self.ui.toast(m, true);
                }
                if let Some(s) = self.slots.get(&h) {
                    return s.link.reconnect();
                }
                match self.shell.hosts() {
                    Ok(all) => {
                        if let Some(s) = all.into_iter().find(|s| s.profile.name == h) {
                            self.connect(s);
                        }
                    }
                    Err(e) => self.ui.toast(format!("{e:#}"), true),
                }
            }
            Effect::Disconnect(h) => {
                if self.slots.remove(&h).is_some() {
                    self.ui.update(&h, Update::State(healix_client::LinkState::Disconnected));
                }
            }
            Effect::AddRemote(v) => {
                let r = self.shell.add_remote(&v).and_then(|n| self.load_hosts(false).map(|()| n));
                match r {
                    Ok(n) => self.ui.toast(format!("+ {n}"), false),
                    Err(e) => self.ui.toast(format!("{e:#}"), true),
                }
            }
            Effect::EnableHost(h, on) => {
                let r = self.shell.enable(&h, on).and_then(|()| self.load_hosts(false));
                match r {
                    Ok(()) if !on => drop(self.ui.update(&h, Update::State(healix_client::LinkState::Disconnected))),
                    Ok(()) => {}
                    Err(e) => self.ui.toast(format!("{e:#}"), true),
                }
            }
            Effect::RemoveHost(h) => {
                let r = self.shell.remove(&h).and_then(|()| self.load_hosts(false));
                match r {
                    Ok(()) => self.ui.toast(format!("- {h}"), false),
                    Err(e) => self.ui.toast(format!("{e:#}"), true),
                }
            }
            Effect::Copy(s) => {
                let (tx, scrub) = (self.msgs.clone(), self.opts.scrub.clone());
                tokio::spawn(async move {
                    let r = healix_platform::clipboard::copy(&s, &scrub).await;
                    let _ = tx.send(Msg::Copied(s, r));
                });
            }
            Effect::Export(s) => {
                let f =
                    self.opts.export_dir.join(format!("events-{}.jsonl", healix_core::now().replace([':', '.'], "-")));
                match healix_core::paths::write_private(&f, s.as_bytes()) {
                    Ok(()) => self.ui.toast(f.display().to_string(), false),
                    Err(e) => self.ui.toast(format!("{}: {e}", f.display()), true),
                }
            }
            Effect::Attach { .. } | Effect::Quit => {}
        }
    }

    fn answer(&mut self, m: Msg) -> Vec<Effect> {
        match m {
            Msg::Copied(what, r) => {
                clip::finish(&r);
                self.ui.toast(clip::told(self.ui.lang, &r, &what), r.is_err());
            }
            Msg::Fetched { target, purpose, result } => self.ui.fetched(&target, purpose, result),
            Msg::Done { target, method, text, result } => match result {
                Err(e) => self.ui.toast(format!("{text}: {e}"), true),
                Ok(v) => {
                    let id = v["id"].as_str().or(v["session"]["id"].as_str()).unwrap_or_default().to_string();
                    match method {
                        "session.create" | "session.fork" | "session.handoff" if !id.is_empty() => {
                            self.ui.show(View::Sessions, Ref { kind: Kind::Session, id, ..target });
                        }
                        "task.submit" => {
                            let s =
                                format!("{} → {}/{}", rows::short(&id), target.host, model::str(&v, "session_name"));
                            self.ui.toast(s, false);
                            return vec![];
                        }
                        _ => {}
                    }
                    self.ui.toast(text, false);
                }
            },
        }
        vec![]
    }

    /// Hand the terminal to a session, and to the next one it leads to.
    /// Returns whether the whole program should end.
    async fn attach(&mut self, mut target: Ref, mut mode: Mode, news: &mut mpsc::Receiver<(String, Update)>) -> bool {
        loop {
            let link = match self.link(&target) {
                Ok(l) => l,
                Err(m) => {
                    self.ui.toast(m, true);
                    return false;
                }
            };
            self.ui.attached(&target);
            let label = self.ui.label(&target);
            let shell = self.shell;
            let end = {
                let (host, id) = (target.host.clone(), target.id.clone());
                let mut session = std::pin::pin!(shell.attach(&host, &link, &id, mode));
                loop {
                    tokio::select! {
                        e = &mut session => break e,
                        u = news.recv() => if let Some((h, u)) = u { self.news(&h, u); },
                    }
                }
            };
            mode = Mode::Before;
            self.ui.refresh(true);
            // An order that visiting does not change.
            let all: Vec<Ref> = self
                .ui
                .hosts
                .iter()
                .filter(|h| h.live())
                .flat_map(|h| h.all(Kind::Session).map(|(id, _)| h.refer(Kind::Session, id)))
                .collect();
            let at = all.iter().position(|r| *r == target).unwrap_or(0);
            let next = match end {
                End::Quit => return true,
                End::Back => {
                    let k = if self.ui.item(&target)["state"] == "running" {
                        "dash.detached_running"
                    } else {
                        "dash.detached"
                    };
                    let m = self.ui.lang.tf(k, &[("session", &label)]);
                    self.ui.toast(m, false);
                    return false;
                }
                End::Ended(m) => {
                    self.ui.toast(format!("{label}: {m}"), true);
                    return false;
                }
                End::Switcher => {
                    self.ui.act(keys::Action::Switcher);
                    return false;
                }
                End::Next => all.get((at + 1) % all.len().max(1)).cloned(),
                End::Previous => all.get((at + all.len().max(1) - 1) % all.len().max(1)).cloned(),
                End::New(name) => {
                    let cwd = self.ui.item(&target)["workspace"].clone();
                    match link.act("session.create", json!({"name": name, "cwd": cwd})).await {
                        Ok(v) => Some(Ref { id: model::str(&v, "id").into(), ..target.clone() }),
                        Err(e) => {
                            self.ui.toast(e.text(self.ui.lang), true);
                            None
                        }
                    }
                }
                End::Switch(s) => match self.find(&s, &target).await {
                    Ok(r) => Some(r),
                    Err(m) => {
                        self.ui.toast(m, true);
                        None
                    }
                },
            };
            match next {
                Some(r) => target = r,
                None => return false,
            }
        }
    }

    /// Resolve `HOST/SESSION` or a session on the host of `from`.
    async fn find(&self, s: &str, from: &Ref) -> Result<Ref, String> {
        let (host, name) = match s.split_once('/') {
            Some((h, n)) if self.ui.host(h).is_some() => (h, n),
            _ => (from.host.as_str(), s),
        };
        let h: &Host = self.ui.host(host).ok_or_else(|| s.to_string())?;
        let r = h.refer(Kind::Session, name);
        let v = self.link(&r)?.get("session.get", json!({"session": name})).await.map_err(|e| e.text(self.ui.lang))?;
        Ok(Ref { id: model::str(&v, "id").into(), ..r })
    }
}
