//! State of the interface. Keys change it and may ask for effects; nothing in
//! here waits for a host.
mod grants;
use crate::editor::Editor;
use crate::keys::{self, Action, Hit, Keys};
use crate::model::*;
use crate::prefs::{Prefs, Store};
use crate::rows::{self, Filter, Line, Query, View};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
pub(crate) use grants::QUOTE;
use healix_core::{Lang, text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    All,
    Favorites,
    Group(String),
    Host(String),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Nav,
    Main,
    Details,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Interactive,
    ReadOnly,
    Follow,
    /// Take control from whoever has it.
    Takeover,
    /// As it was watched the last time. The person came from another session.
    Before,
}

/// A change of one resource, bound to its identity when it was requested.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub target: Ref,
    pub method: &'static str,
    pub params: Value,
    pub done: String,
}

/// Work for the event loop.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Call(Call),
    /// Read something for the details panel, a dialog or a text window.
    Fetch {
        target: Ref,
        method: &'static str,
        params: Value,
        purpose: Purpose,
    },
    Attach {
        target: Ref,
        mode: Mode,
    },
    Connect(String),
    Disconnect(String),
    /// Ask every connected host for its full state again.
    Resync,
    Reconnect(String),
    AddRemote(Value),
    EnableHost(String, bool),
    RemoveHost(String),
    Copy(String),
    Export(String),
    Quit,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    Details,
    Approval,
    Grants,
    Text(String),
    Older,
}

pub struct Field {
    pub key: &'static str,
    pub value: Editor,
    pub hint: String,
    /// Fixed choices, changed with Left and Right.
    pub choices: Vec<String>,
}
impl Field {
    fn text(key: &'static str, value: &str, hint: &str) -> Self {
        let mut e = Editor::default();
        e.set(value);
        Self { key, value: e, hint: hint.into(), choices: vec![] }
    }
    fn choice(key: &'static str, value: &str, choices: &[&str]) -> Self {
        Self { choices: choices.iter().map(|s| s.to_string()).collect(), ..Self::text(key, value, "") }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormKind {
    Session,
    Task,
    Remote,
    Rename,
    Fork,
    Handoff,
    Priority,
    Resolve,
    Monitor,
}

/// How much of a text was on the screen, from its beginning.
#[derive(Default)]
pub struct Read {
    width: usize,
    rows: usize,
    all: bool,
}
impl Read {
    /// These rows of `count` are shown now. Another width breaks the lines
    /// anew, so what was read of them has no number any more: false.
    pub fn shown(&mut self, width: usize, from: usize, height: usize, count: usize) -> bool {
        let same = self.width == width || self.rows == 0 || self.all;
        self.width = width;
        if !same {
            self.rows = 0;
        } else if from <= self.rows {
            self.rows = self.rows.max(from + height);
            self.all |= height > 0 && self.rows >= count;
        }
        same
    }
    pub fn all(&self) -> bool {
        self.all
    }
}

pub enum Modal {
    Help {
        scroll: u16,
    },
    /// Choose an action, a session or a filter.
    Choose {
        title: String,
        input: Editor,
        all: Vec<(String, Pick)>,
        index: usize,
    },
    Form {
        kind: FormKind,
        target: Ref,
        title: String,
        fields: Vec<Field>,
        index: usize,
        error: String,
    },
    Confirm {
        title: String,
        lines: Vec<String>,
        call: Effect,
        server: String,
        word: Option<String>,
        input: Editor,
        yes: bool,
        scroll: u16,
        /// A yes counts only after all of it was on the screen.
        read: Option<Read>,
    },
    Review {
        target: Ref,
        detail: Value,
        choice: usize,
        word: Option<String>,
        input: Editor,
        closed: Option<String>,
        scroll: u16,
        /// It is approved only after all of it was on the screen.
        read: Read,
    },
    /// The session is controlled by someone else.
    Controlled {
        target: Ref,
        by: String,
        choice: usize,
    },
    Text {
        title: String,
        body: String,
        scroll: u16,
        reload: Option<Effect>,
        loaded: Instant,
    },
}
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Grant(Box<grants::Choice>),
    Back,
    Action(Action),
    Session(Ref),
    Filter(String),
    Host(FormKind, String),
}

pub struct Toast {
    pub text: String,
    pub bad: bool,
    pub at: Instant,
}

/// Line of the navigation tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Nav {
    All,
    Favorites,
    Favorite(Ref),
    Group(String),
    Host(usize),
    Session(usize, String),
}

pub struct Ui {
    pub lang: Lang,
    pub keys: Keys,
    pub hosts: Vec<Host>,
    pub view: View,
    pub scope: Scope,
    pub focus: Focus,
    pub prefs: Prefs,
    pub store: Store,
    /// Text of the filter line and whether it is being edited.
    pub filter: Editor,
    pub filtering: bool,
    pub filter_error: String,
    query: Filter,
    pub lines: Vec<Line>,
    pub index: usize,
    pub offset: usize,
    pub page: usize,
    pub nav_index: usize,
    pub nav_open: HashSet<String>,
    pub collapsed: HashSet<(String, String)>,
    pub modal: Option<Modal>,
    /// When a Korean letter opened it.
    opened: Option<Instant>,
    pub toasts: VecDeque<Toast>,
    pub detail: Option<(Ref, Value)>,
    detail_asked: Option<(Ref, Instant)>,
    pub details_scroll: u16,
    /// The events view stands still.
    pub paused: bool,
    pub follow: bool,
    pub readonly: bool,
    pub offline: bool,
    pub ascii: bool,
    pub color: bool,
    pub theme: healix_core::config::Theme,
    pub show_finished: bool,
    pub size: (u16, u16),
    stale: bool,
    built: Instant,
    remember_selection: bool,
    drafts: HashMap<String, String>,
}

/// Shown notices stay this long.
const TOAST: Duration = Duration::from_secs(6);
/// An input method gives a Korean letter away with the next key, so whoever
/// pressed that has not seen what the letter opened. It does not count this long.
const PAUSE: Duration = Duration::from_millis(500);

impl Ui {
    pub fn new(lang: Lang, keys: Keys, store: Store) -> Self {
        let prefs = store.prefs();
        Self {
            lang,
            keys,
            hosts: vec![],
            view: prefs.view.unwrap_or(View::Overview),
            scope: Scope::All,
            focus: Focus::Main,
            prefs,
            store,
            filter: Editor::default(),
            filtering: false,
            filter_error: String::new(),
            query: Filter::default(),
            lines: vec![],
            index: 0,
            offset: 0,
            page: 10,
            nav_index: 0,
            nav_open: HashSet::new(),
            collapsed: HashSet::new(),
            modal: None,
            opened: None,
            toasts: VecDeque::new(),
            detail: None,
            detail_asked: None,
            details_scroll: 0,
            paused: false,
            follow: true,
            readonly: false,
            offline: false,
            ascii: false,
            color: true,
            theme: Default::default(),
            show_finished: false,
            size: (100, 30),
            stale: true,
            built: Instant::now(),
            remember_selection: true,
            drafts: HashMap::new(),
        }
    }
    pub fn configure(&mut self, d: &healix_core::config::DashboardConfig) {
        self.remember_selection = d.remember_selection;
        self.ascii = d.ascii;
        if !d.remember_layout {
            let keep = std::mem::take(&mut self.prefs);
            self.prefs =
                Prefs { favorites: keep.favorites, recent: keep.recent, selected: keep.selected, ..Prefs::default() };
        }
        if !d.remember_selection {
            self.prefs.selected.clear();
        }
    }

    pub fn t(&self, key: &str) -> String {
        self.lang.t(key)
    }
    pub fn toast(&mut self, text: impl Into<String>, bad: bool) {
        self.toasts.push_back(Toast { text: clean(&text.into()), bad, at: Instant::now() });
        while self.toasts.len() > 3 {
            self.toasts.pop_front();
        }
    }
    /// Whether anything on the screen changes by itself within the next second.
    pub fn ticking(&mut self) -> bool {
        let n = self.toasts.len();
        self.toasts.retain(|t| t.at.elapsed() < TOAST);
        n > 0 || self.hosts.iter().any(|h| h.count(Kind::Task, |t| str(t, "state") == "running") > 0)
    }

    // ---- hosts ----

    pub fn host(&self, name: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.name() == name)
    }
    /// Bring the list in line with the configuration, keeping known data.
    pub fn set_profiles(&mut self, all: Vec<Profile>) {
        let mut old: HashMap<String, Host> = self.hosts.drain(..).map(|h| (h.name().to_string(), h)).collect();
        for p in all {
            let h = match old.remove(&p.name) {
                Some(mut h) if h.profile.endpoint == p.endpoint => {
                    h.profile = p;
                    h
                }
                _ => Host::new(p),
            };
            self.hosts.push(h);
        }
        self.stale = true;
    }

    /// Apply news. Returns whether the picture changed.
    pub fn update(&mut self, host: &str, u: Update) -> bool {
        // Decisions elsewhere close a review that is open here.
        if let (Update::Event(e), Some(Modal::Review { target, closed, .. })) = (&u, &mut self.modal)
            && matches!(e.kind.as_str(), "approval.resolved" | "approval.invalidated")
            && target.host == host
            && e.payload["id"] == target.id.as_str()
        {
            let status = self.lang.word("dash.state", str(&e.payload, "status"));
            *closed = Some(if e.kind == "approval.invalidated" {
                self.lang.t("browser.approvalLost")
            } else {
                format!("{status} ({})", clean(str(&e.payload, "decided_by")))
            });
        }
        let gone = matches!(&u, Update::State(s) if !s.is_live());
        if self.needs_reset(host)
            && (gone
                || matches!(&u,Update::Event(e) if e.kind=="grants.changed")
                || matches!(&u,Update::Snapshot(h,_) if self.host(host).is_some_and(|old| old.server!=h.server_id || old.hello.instance_id!=h.instance_id || old.hello.role!=h.role)))
        {
            self.modal = None;
            self.toast(self.t("dash.grant_refresh"), true);
        }
        let events_only = matches!(&u, Update::Event(e) if e.kind.starts_with("message.") || e.kind == "usage");
        if let Update::Event(e) = &u
            && let Some((r, _)) = &self.detail
            && r.host == host
            && (e.task.as_deref() == Some(&r.id) || e.payload["id"] == r.id.as_str())
        {
            self.detail_asked = None;
        }
        let Some(h) = self.hosts.iter_mut().find(|h| h.name() == host) else { return false };
        h.apply(u);
        let server = h.server.clone();
        if gone
            && let Some(Modal::Review { target, closed, .. }) = &mut self.modal
            && target.host == host
        {
            *closed = Some(self.lang.t("dash.review_lost"));
        }
        // Dialogs about a daemon that was replaced no longer apply.
        if let Some(Modal::Confirm { server: s, .. }) = &self.modal
            && !s.is_empty()
            && !server.is_empty()
            && self.modal_host() == Some(host)
            && *s != server
        {
            self.modal = None;
            let m = self.t("dash.replaced");
            self.toast(m, true);
        }
        if !events_only || self.view == View::Events {
            self.stale = true;
        }
        true
    }
    fn modal_host(&self) -> Option<&str> {
        match &self.modal {
            Some(Modal::Confirm { call: Effect::Call(c), .. }) => Some(&c.target.host),
            _ => None,
        }
    }

    // ---- rows ----

    fn in_scope(scope: &Scope, favorites: &[Ref], h: &Host) -> bool {
        match scope {
            Scope::All => true,
            Scope::Favorites => favorites.iter().any(|f| f.host == h.name() && f.server == h.server),
            Scope::Group(g) => h.profile.groups.contains(g),
            Scope::Host(n) => h.name() == n,
        }
    }

    /// Recompute rows if something changed, keeping the selection on the same
    /// resource. Limited in rate, because sorting thousands of rows costs time.
    pub fn refresh(&mut self, now: bool) {
        if !self.stale
            || (!now && self.built.elapsed() < Duration::from_millis(100))
            || (self.paused && self.view == View::Events && !now)
        {
            return;
        }
        let selected = self.selection().or_else(|| self.prefs.selected.get(&self.view).cloned());
        let scope = self.scope.clone();
        let fav = self.prefs.favorites.clone();
        let keep = |h: &Host| Self::in_scope(&scope, &fav, h);
        let q = Query {
            view: self.view,
            filter: &self.query,
            scope: &keep,
            sort: self.prefs.sort.get(&self.view).copied(),
            tree: self.prefs.tree,
            collapsed: &self.collapsed,
            show_finished: self.show_finished,
        };
        self.lines = rows::build(&self.hosts, &q);
        if self.view == View::Events && self.follow {
            self.index = self.lines.len().saturating_sub(1);
        } else if let Some(i) =
            selected.and_then(|r| self.lines.iter().position(|l| self.refer(l).as_ref() == Some(&r)))
        {
            self.index = i;
        }
        self.index = self.index.min(self.lines.len().saturating_sub(1));
        self.stale = false;
        self.built = Instant::now();
    }
    pub fn is_stale(&self) -> bool {
        self.stale
    }
    pub fn invalidate(&mut self) {
        self.stale = true;
        self.refresh(true);
    }

    pub fn refer(&self, l: &Line) -> Option<Ref> {
        let h = self.hosts.get(l.host)?;
        Some(h.refer(l.kind, &l.id))
    }
    pub fn selection(&self) -> Option<Ref> {
        self.refer(self.lines.get(self.index)?)
    }
    pub fn item(&self, r: &Ref) -> Value {
        let Some(i) = self.hosts.iter().position(|h| h.name() == r.host && h.server == r.server) else {
            return Value::Null;
        };
        rows::item(&self.hosts, &Line { host: i, kind: r.kind, id: r.id.clone(), depth: 0, heading: false })
    }
    /// What an action applies to: a dialog-free session or item.
    fn current(&self) -> Option<Ref> {
        if self.focus == Focus::Nav {
            return match self.nav().get(self.nav_index)? {
                Nav::Host(i) => self.hosts.get(*i).map(|h| h.refer(Kind::Host, h.name())),
                Nav::Session(i, id) => self.hosts.get(*i).map(|h| h.refer(Kind::Session, id)),
                Nav::Favorite(r) => Some(r.clone()),
                _ => None,
            };
        }
        self.selection()
    }
    /// The session that a resource belongs to.
    fn session_of(&self, r: &Ref) -> Option<Ref> {
        let v = self.item(r);
        let mut id: String = match r.kind {
            Kind::Session => r.id.clone(),
            Kind::Task | Kind::Approval | Kind::Event => str(&v, "session").into(),
            Kind::Agent => str(&v, "parent").into(),
            Kind::Incident | Kind::Monitor | Kind::Schedule => {
                [str(&v, "session"), str(&v, "owner_session")].into_iter().find(|s| !s.is_empty())?.into()
            }
            _ => return None,
        };
        let h = self.host(&r.host)?;
        // A task, approval or event can name a nested agent's private
        // session. Follow only this host's parents to a visible session.
        let mut visited = HashSet::new();
        while h.get(Kind::Session, &id).is_none() {
            if id.is_empty() || !visited.insert(id.clone()) {
                return None;
            }
            let (_, agent) = h.all(Kind::Agent).find(|(_, a)| a["session"] == id.as_str())?;
            id = str(agent, "parent").into();
        }
        Some(Ref { kind: Kind::Session, id, ..r.clone() })
    }

    pub fn nav(&self) -> Vec<Nav> {
        let mut v = vec![Nav::All];
        if !self.prefs.favorites.is_empty() {
            v.push(Nav::Favorites);
            v.extend(self.prefs.favorites.iter().cloned().map(Nav::Favorite));
        }
        let mut groups: Vec<&String> = self.hosts.iter().flat_map(|h| &h.profile.groups).collect();
        groups.sort();
        groups.dedup();
        v.extend(groups.into_iter().cloned().map(Nav::Group));
        for (i, h) in self.hosts.iter().enumerate() {
            v.push(Nav::Host(i));
            if self.nav_open.contains(h.name()) {
                v.extend(
                    h.all(Kind::Session)
                        .filter(|(_, s)| str(s, "state") != "archived")
                        .map(|(id, _)| Nav::Session(i, id.clone())),
                );
            }
        }
        v
    }

    // ---- lazily loaded details ----

    /// Ask for more about the selected item, once it stays selected.
    pub fn wanted_detail(&mut self) -> Option<Effect> {
        if !self.prefs.details || self.modal.is_some() || self.offline {
            return None;
        }
        let r = self.selection()?;
        let (method, params) = match r.kind {
            Kind::Task => ("task.get", json!({"id": r.id})),
            Kind::Incident => ("incident.get", json!({"id": r.id})),
            Kind::Monitor => ("monitor.get", json!({"id": r.id})),
            Kind::Approval => ("approval.get", json!({"id": r.id})),
            _ => return None,
        };
        if !self.host(&r.host)?.live() {
            return None;
        }
        match &self.detail_asked {
            Some((a, t)) if *a == r => {
                if t.elapsed() < Duration::from_millis(150) || self.detail.as_ref().is_some_and(|d| d.0 == r) {
                    return None;
                }
            }
            _ => {
                self.detail_asked = Some((r, Instant::now()));
                return None;
            }
        }
        self.detail = Some((r.clone(), Value::Null));
        Some(Effect::Fetch { target: r, method, params, purpose: Purpose::Details })
    }

    pub fn fetched(&mut self, target: &Ref, purpose: Purpose, r: Result<Value, String>) {
        match (purpose, r) {
            (Purpose::Details, Ok(v)) => {
                if self.selection().as_ref() == Some(target) {
                    self.detail = Some((target.clone(), v));
                }
            }
            (Purpose::Details, Err(_)) => {}
            (Purpose::Grants, Ok(v)) => self.grants(target, &v),
            (Purpose::Approval, Ok(v)) => {
                // Dangerous or production changes ask for the host's name.
                let danger = str(&v, "risk") >= "R4" || self.host(&target.host).is_some_and(Host::production);
                self.modal = Some(Modal::Review {
                    target: target.clone(),
                    word: danger.then(|| target.host.clone()),
                    closed: (str(&v, "status") != "pending").then(|| self.lang.word("dash.state", str(&v, "status"))),
                    detail: v,
                    choice: 0,
                    input: Editor::default(),
                    scroll: 0,
                    read: Read::default(),
                });
            }
            (Purpose::Text(title), Ok(v)) => {
                let body = readable(&v);
                let (old, reload) = match self.modal.take() {
                    Some(Modal::Text { title: t, scroll, body, reload, .. }) if t == title => {
                        (Some((scroll, body.lines().count())), reload)
                    }
                    _ => (None, None),
                };
                let n = body.lines().count();
                // Stay at the end if that is where the reader was.
                let height = usize::from(self.size.1.saturating_sub(8));
                let scroll = match old {
                    Some((s, len)) if usize::from(s) + height < len => s,
                    _ => n.saturating_sub(height).min(usize::from(u16::MAX)) as u16,
                };
                self.modal = Some(Modal::Text { title, body, scroll, reload, loaded: Instant::now() });
            }
            (Purpose::Older, Ok(v)) => {
                if let Some(h) = self.hosts.iter_mut().find(|h| h.name() == target.host && h.server == target.server) {
                    let first = h.first().unwrap_or(i64::MAX);
                    let mut old: Vec<healix_client::Event> = v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| serde_json::from_value(e.clone()).ok())
                        .collect();
                    old.retain(|e| {
                        e.seq < first && !matches!(e.kind.as_str(), "usage" | "message.delta" | "tool.output")
                    });
                    let n = old.len();
                    h.older(old);
                    self.follow = false;
                    self.invalidate();
                    self.toast(format!("+{n}"), false);
                }
            }
            (_, Err(m)) => self.toast(m, true),
        }
    }

    /// Text windows about something that is still changing are read again.
    pub fn reload_text(&mut self) -> Option<Effect> {
        match &mut self.modal {
            Some(Modal::Text { reload: Some(e), loaded, .. }) if loaded.elapsed() > Duration::from_millis(1500) => {
                *loaded = Instant::now();
                Some(e.clone())
            }
            _ => None,
        }
    }

    pub fn attached(&mut self, r: &Ref) {
        self.prefs.recent.retain(|x| x != r);
        self.prefs.recent.insert(0, r.clone());
        self.prefs.recent.truncate(30);
    }
    /// Sessions in the order in which they are offered for switching.
    pub fn sessions(&self) -> Vec<Ref> {
        let mut v: Vec<Ref> = vec![];
        let known = |r: &Ref| {
            r.kind == Kind::Session
                && self.host(&r.host).is_some_and(|h| h.server == r.server && h.get(Kind::Session, &r.id).is_some())
        };
        for r in self.prefs.favorites.iter().chain(&self.prefs.recent) {
            if known(r) && !v.contains(r) {
                v.push(r.clone());
            }
        }
        let first = rows::distinct(&self.hosts, |h| h.fresh != Fresh::Unknown);
        for (h, _) in self.hosts.iter().zip(first).filter(|x| x.1) {
            for (id, s) in h.all(Kind::Session) {
                let r = h.refer(Kind::Session, id);
                if str(s, "state") != "archived" && !v.contains(&r) {
                    v.push(r);
                }
            }
        }
        v
    }
    pub fn label(&self, r: &Ref) -> String {
        match r.kind {
            Kind::Host => r.host.clone(),
            _ => {
                let v = self.item(r);
                let t = rows::title(r.kind, &v);
                format!("{}/{}", r.host, if t.is_empty() { rows::short(&r.id) } else { t })
            }
        }
    }

    // ---- input ----

    pub fn paste(&mut self, s: &str) {
        let one = |s: &str| s.replace(['\n', '\r'], " ");
        match &mut self.modal {
            Some(Modal::Form { fields, index, .. }) => {
                if let Some(f) = fields.get_mut(*index).filter(|f| f.choices.is_empty()) {
                    f.value.insert(&if matches!(f.key, "prompt" | "note") { s.to_string() } else { one(s) });
                }
            }
            Some(Modal::Choose { input, .. }) => input.insert(&one(s)),
            None if self.filtering => {
                self.filter.insert(&one(s));
                self.set_filter();
            }
            // Confirmations must be typed, and pasted text never triggers keys.
            _ => {}
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Vec<Effect> {
        if let Some(m) = &self.modal {
            let early = self.opened.is_some_and(|t| t.elapsed() < PAUSE);
            let asks = matches!(m, Modal::Confirm { .. });
            if early && k.code != KeyCode::Esc && (asks || k.code == KeyCode::Enter) {
                return vec![];
            }
            return self.modal_key(k);
        }
        if self.filtering {
            match k.code {
                KeyCode::Enter => self.filtering = false,
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.set("");
                    self.set_filter();
                }
                KeyCode::Up | KeyCode::Down => self.step(if k.code == KeyCode::Up { -1 } else { 1 }),
                _ => {
                    if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                        self.filter.set("");
                        self.filtering = false;
                    } else {
                        self.filter.key(k);
                    }
                    self.set_filter();
                }
            }
            return vec![];
        }
        match self.keys.hit(k) {
            Hit::Action(a) => {
                let effects = self.act(a);
                let korean = matches!(k.code, KeyCode::Char(c) if keys::latin(c).is_some());
                self.opened = (korean && self.modal.is_some()).then(Instant::now);
                effects
            }
            Hit::Pending | Hit::None => vec![],
        }
    }

    fn set_filter(&mut self) {
        match Filter::parse(&self.filter.buf) {
            Ok(f) => {
                self.query = f;
                self.filter_error.clear();
            }
            Err(e) => self.filter_error = e,
        }
        if self.filter.buf.is_empty() {
            self.prefs.filters.remove(&self.view);
        } else {
            self.prefs.filters.insert(self.view, self.filter.buf.clone());
        }
        self.index = 0;
        self.lines.clear();
        self.invalidate();
    }

    pub fn go(&mut self, v: View) {
        if let Some(r) = self.selection() {
            self.prefs.selected.insert(self.view, r);
        }
        self.view = v;
        self.prefs.view = Some(v);
        self.lines.clear();
        self.index = 0;
        self.offset = 0;
        self.details_scroll = 0;
        self.follow = true;
        self.paused = false;
        self.filter.set(&self.prefs.filters.get(&v).cloned().unwrap_or_default());
        self.query = Filter::parse(&self.filter.buf).unwrap_or_default();
        self.focus = Focus::Main;
        self.invalidate();
    }
    /// Show one resource, whatever the filters were.
    pub fn show(&mut self, view: View, r: Ref) {
        self.prefs.filters.remove(&view);
        self.scope = Scope::All;
        self.prefs.selected.insert(view, r);
        self.go(view);
    }

    fn step(&mut self, by: isize) {
        match self.focus {
            Focus::Main => {
                let max = self.lines.len().saturating_sub(1);
                self.index = self.index.saturating_add_signed(by).min(max);
                if self.view == View::Events {
                    self.follow = self.index == max;
                }
                self.details_scroll = 0;
            }
            Focus::Nav => {
                self.nav_index = self.nav_index.saturating_add_signed(by).min(self.nav().len().saturating_sub(1))
            }
            Focus::Details => {
                self.details_scroll = self.details_scroll.saturating_add_signed(by.clamp(-1000, 1000) as i16)
            }
        }
    }

    /// Why an action cannot be used now, if so.
    pub fn refusal(&self, a: Action) -> Option<String> {
        use Action::*;
        let mutating = matches!(
            a,
            NewSession
                | SubmitTask
                | Pause
                | Stop
                | Restart
                | Rename
                | Fork
                | Handoff
                | Archive
                | Restore
                | Delete
                | Retry
                | Priority
                | Acknowledge
                | Resolve
                | RunNow
                | Enable
                | Disable
                | NewMonitor
        );
        let pausing_events = a == Pause && self.view == View::Events;
        if !mutating || pausing_events {
            return None;
        }
        if self.readonly {
            return Some(self.t("dash.readonly_refusal"));
        }
        let r = self.current();
        // Host settings are ours to change, connected or not.
        if matches!(a, Enable | Disable) && r.as_ref().is_some_and(|r| r.kind == Kind::Host) {
            return None;
        }
        if matches!(a, NewSession | SubmitTask | NewMonitor) {
            return (!self.hosts.iter().any(Host::live)).then(|| self.t("dash.no_live_host"));
        }
        let r = r?;
        let h = self.host(&r.host)?;
        if !h.live() {
            return Some(self.lang.tf("dash.not_connected", &[("host", &r.host)]));
        }
        if h.hello.role == healix_client::Role::Observer {
            return Some(self.lang.tf("dash.observer", &[("host", &r.host)]));
        }
        None
    }

    pub fn act(&mut self, a: Action) -> Vec<Effect> {
        use Action::*;
        if let Some(m) = self.refusal(a) {
            self.toast(m, true);
            return vec![];
        }
        let page = self.page.max(1) as isize;
        let mut out = vec![];
        match a {
            Up => self.step(-1),
            Down => self.step(1),
            PageUp => self.step(-page),
            PageDown => self.step(page),
            First => self.step(isize::MIN / 2),
            Last => self.step(isize::MAX / 2),
            Left | Right => self.sideways(a == Right),
            NextPanel | PreviousPanel => {
                let mut order = vec![Focus::Main];
                if self.prefs.details && self.size.0 >= 60 {
                    order.push(Focus::Details);
                }
                if self.prefs.nav {
                    order.push(Focus::Nav);
                }
                let i = order.iter().position(|f| *f == self.focus).unwrap_or(0);
                let n = order.len();
                self.focus = order[(i + if a == NextPanel { 1 } else { n - 1 }) % n];
            }
            Details => {
                self.prefs.details = !self.prefs.details;
                if self.focus == Focus::Details {
                    self.focus = Focus::Main;
                }
            }
            Navigation => {
                self.prefs.nav = !self.prefs.nav;
                self.focus = if self.prefs.nav { Focus::Nav } else { Focus::Main };
            }
            ActivityPanel => self.prefs.activity = !self.prefs.activity,
            Grow | Shrink => {
                let by: i16 = if a == Grow { 2 } else { -2 };
                let p = &mut self.prefs;
                match self.focus {
                    Focus::Nav => p.nav_width = p.nav_width.saturating_add_signed(by).clamp(16, 60),
                    Focus::Details => p.details_width = p.details_width.saturating_add_signed(by).clamp(24, 100),
                    Focus::Main => p.activity_height = p.activity_height.saturating_add_signed(by / 2).clamp(3, 20),
                }
            }
            Overview => self.go(View::Overview),
            Hosts => self.go(View::Hosts),
            Sessions => self.go(View::Sessions),
            Tasks => self.go(View::Tasks),
            Monitors => self.go(View::Monitors),
            Incidents => self.go(View::Incidents),
            Approvals => self.go(View::Approvals),
            Grants => {
                if let Some(target) = self.current()
                    && self.host(&target.host).is_some_and(Host::live)
                {
                    return vec![Effect::Fetch {
                        target,
                        method: "grant.list",
                        params: json!({}),
                        purpose: Purpose::Grants,
                    }];
                }
            }
            Events => self.go(View::Events),
            Resources => self.go(View::Resources),
            Agents => self.go(View::Agents),
            Search => {
                self.filtering = true;
                self.focus = Focus::Main;
            }
            Back => {
                if self.focus != Focus::Main {
                    self.focus = Focus::Main;
                } else if !self.filter.buf.is_empty() {
                    self.filter.set("");
                    self.set_filter();
                } else if self.scope != Scope::All {
                    self.scope = Scope::All;
                    self.invalidate();
                }
            }
            Palette => {
                let all = Action::ALL
                    .iter()
                    .filter(|a| {
                        !matches!(
                            a,
                            Up | Down | Left | Right | PageUp | PageDown | First | Last | Back | Palette | Open
                        ) && self.relevant(**a)
                    })
                    .map(|a| {
                        (
                            format!("{:<14} {}", self.keys.name(*a), self.t(&format!("dash.action.{}", a.id()))),
                            Pick::Action(*a),
                        )
                    })
                    .collect();
                self.modal =
                    Some(Modal::Choose { title: self.t("dash.palette"), input: Editor::default(), all, index: 0 });
            }
            Filters => {
                let mut all: Vec<(String, Pick)> = [
                    "",
                    "status:running",
                    "status:waiting",
                    "status:failed",
                    "approval:yes",
                    "severity:P0,P1",
                    "env:production",
                    "transport:local",
                    "transport:ssh",
                    "transport:kubernetes",
                    "since:1h",
                ]
                .iter()
                .map(|f| {
                    (if f.is_empty() { self.t("dash.no_filter") } else { f.to_string() }, Pick::Filter(f.to_string()))
                })
                .collect();
                let k = if self.show_finished { "dash.hide_finished" } else { "dash.show_finished" };
                all.push((self.t(k), Pick::Filter("*finished".into())));
                self.modal =
                    Some(Modal::Choose { title: self.t("dash.filters"), input: Editor::default(), all, index: 0 });
            }
            Sort | SortReverse => {
                let n = rows::columns(self.view).len();
                let next = match (self.prefs.sort.get(&self.view).copied(), a) {
                    (Some((c, d)), SortReverse) => Some((c, !d)),
                    (None, SortReverse) => Some((0, true)),
                    (None, _) => Some((0, false)),
                    (Some((c, _)), _) if c + 1 < n => Some((c + 1, false)),
                    _ => None,
                };
                match next {
                    Some(s) => drop(self.prefs.sort.insert(self.view, s)),
                    None => drop(self.prefs.sort.remove(&self.view)),
                }
                self.invalidate();
            }
            Tree => {
                self.prefs.tree = !self.prefs.tree;
                if self.view != View::Sessions {
                    self.go(View::Sessions);
                }
                self.invalidate();
            }
            Refresh => {
                self.detail_asked = None;
                self.detail = None;
                self.invalidate();
                out.push(Effect::Resync);
            }
            Help => self.modal = Some(Modal::Help { scroll: 0 }),
            Quit => out.push(Effect::Quit),
            Open => out.extend(self.open()),
            Switcher => {
                let all = self
                    .sessions()
                    .into_iter()
                    .map(|r| {
                        let state = self.lang.word("dash.state", str(&self.item(&r), "state"));
                        (format!("{}  {state}", self.label(&r)), Pick::Session(r))
                    })
                    .collect();
                self.modal =
                    Some(Modal::Choose { title: self.t("dash.switcher"), input: Editor::default(), all, index: 0 });
            }
            NextSession | PreviousSession => {
                let all = self.sessions();
                if let Some(r) = if a == NextSession { all.first() } else { all.get(1).or(all.first()) } {
                    out.push(Effect::Attach { target: r.clone(), mode: Mode::Interactive });
                }
            }
            Attach | AttachReadonly | AttachFollow => {
                let mode = match a {
                    AttachReadonly => Mode::ReadOnly,
                    AttachFollow => Mode::Follow,
                    _ => Mode::Interactive,
                };
                out.extend(self.current().and_then(|r| self.session_of(&r)).and_then(|r| self.attach(r, mode)));
            }
            CopyReference => {
                if let Some(r) = self.current() {
                    let label = self.label(&r);
                    out.push(Effect::Copy(if r.kind == Kind::Host { label } else { format!("{}/{}", r.host, r.id) }));
                }
            }
            Favorite => {
                if let Some(r) = self.current().filter(|r| matches!(r.kind, Kind::Host | Kind::Session)) {
                    let had = self.prefs.favorites.iter().position(|f| *f == r);
                    match had {
                        Some(i) => drop(self.prefs.favorites.remove(i)),
                        None => self.prefs.favorites.push(r.clone()),
                    }
                    let k = if had.is_some() { "dash.unfavorite" } else { "dash.favorite" };
                    let m = format!("{} {}", self.t(k), self.label(&r));
                    self.toast(m, false);
                }
            }
            Export => out.push(Effect::Export(self.export())),
            Older => {
                for h in self.hosts.iter().filter(|h| h.live() && Self::in_scope(&self.scope, &self.prefs.favorites, h))
                {
                    // Without one, the latest there are.
                    let before = h.first();
                    out.push(Effect::Fetch {
                        target: h.refer(Kind::Host, h.name()),
                        method: "event.query",
                        params: json!({"before": before, "limit": 500}),
                        purpose: Purpose::Older,
                    });
                }
            }
            AddRemote => {
                let fields = vec![
                    Field::text("name", "", ""),
                    Field::choice("transport", "ssh", &["ssh", "kubernetes"]),
                    Field::text("target", "", &self.t("dash.hint.target")),
                    Field::text("namespace", "", "kubernetes"),
                    Field::text("container", "", "kubernetes"),
                    Field::choice("environment", "", &["", "development", "staging", "production"]),
                    Field::text("description", "", ""),
                ];
                let nowhere = Ref { host: String::new(), server: String::new(), kind: Kind::Host, id: String::new() };
                self.form(FormKind::Remote, nowhere, fields);
            }
            Pause if self.view == View::Events => {
                self.paused = !self.paused;
                if !self.paused {
                    self.follow = true;
                    self.invalidate();
                }
            }
            NewSession | SubmitTask | NewMonitor => {
                let kind = match a {
                    NewSession => FormKind::Session,
                    SubmitTask => FormKind::Task,
                    _ => FormKind::Monitor,
                };
                let scoped = match (&self.scope, self.current()) {
                    (_, Some(r)) => Some(r.host),
                    (Scope::Host(h), _) => Some(h.clone()),
                    _ => None,
                };
                let live: Vec<String> = self.hosts.iter().filter(|h| h.live()).map(|h| h.name().to_string()).collect();
                match scoped.filter(|h| live.contains(h)).or_else(|| (live.len() == 1).then(|| live[0].clone())) {
                    Some(h) => self.start_form(kind, &h),
                    // Never guess where something should run.
                    None => {
                        let all = live.into_iter().map(|h| (h.clone(), Pick::Host(kind, h))).collect();
                        self.modal = Some(Modal::Choose {
                            title: self.t("dash.choose_host"),
                            input: Editor::default(),
                            all,
                            index: 0,
                        });
                    }
                }
            }
            _ => {
                let Some(r) = self.current() else {
                    let m = self.t("dash.nothing_selected");
                    self.toast(m, true);
                    return vec![];
                };
                out.extend(self.on(a, r));
            }
        }
        out
    }

    /// Actions on one resource.
    fn on(&mut self, a: Action, r: Ref) -> Option<Effect> {
        use Action::*;
        let v = self.item(&r);
        let label = self.label(&r);
        let call = |method: &'static str, params: Value| Call {
            target: r.clone(),
            method,
            params,
            done: format!("{label}: {method}"),
        };
        let id = json!({"id": r.id});
        let session = json!({"session": r.id});
        let state = str(&v, "state").to_string();
        match (a, r.kind) {
            (Pause, Kind::Session) => {
                Some(Effect::Call(call(if state == "paused" { "session.resume" } else { "session.pause" }, session)))
            }
            (Pause | Retry, Kind::Task) if v["can_resume"] == true && v["limit_kind"].is_string() => {
                let params = json!({"id": r.id, "reviewed_attempt":v["attempt"]});
                self.confirm("dash.continue_task", &r, Effect::Call(call("task.resume", params)), false)
            }
            (Pause, Kind::Task) => {
                Some(Effect::Call(call(if state == "paused" { "task.resume" } else { "task.pause" }, id)))
            }
            (Pause, Kind::Monitor) => self.on(if v["enabled"] == false { Enable } else { Disable }, r),
            (Stop, Kind::Session) => {
                self.confirm("dash.action.stop", &r, Effect::Call(call("session.stop", session)), false)
            }
            (Restart, Kind::Session) => {
                self.confirm("dash.action.restart", &r, Effect::Call(call("session.restart", session)), false)
            }
            (Archive, Kind::Session) => {
                self.confirm("dash.action.archive", &r, Effect::Call(call("session.archive", session)), false)
            }
            (Restore, Kind::Session) => Some(Effect::Call(call("session.restore", session))),
            (Delete, Kind::Session) => self.confirm(
                "dash.action.delete",
                &r,
                Effect::Call(call("session.delete", json!({"session": r.id, "confirm": r.id}))),
                true,
            ),
            (Stop, Kind::Task) => self.confirm("dash.action.stop", &r, Effect::Call(call("task.cancel", id)), false),
            (Stop, Kind::Agent) => self.confirm("dash.action.stop", &r, Effect::Call(call("agent.cancel", id)), false),
            (Retry, Kind::Task) => self.confirm("dash.action.retry", &r, Effect::Call(call("task.retry", id)), false),
            (Priority, Kind::Task | Kind::Session) => {
                let now = str(&v, "priority").to_string();
                self.form(
                    FormKind::Priority,
                    r,
                    vec![Field::choice(
                        "priority",
                        if now.is_empty() { "normal" } else { &now },
                        &["critical", "high", "normal", "low", "background"],
                    )],
                );
                None
            }
            (Rename, Kind::Session) => {
                let name = str(&v, "name").to_string();
                self.form(
                    FormKind::Rename,
                    r,
                    vec![Field::text("name", &name, ""), Field::text("description", str(&v, "description"), "")],
                );
                None
            }
            (Fork, Kind::Session) => {
                self.form(FormKind::Fork, r, vec![Field::text("name", "", "")]);
                None
            }
            (Handoff, Kind::Session) => {
                let h = self.t("dash.hint.handoff");
                self.form(FormKind::Handoff, r, vec![Field::text("name", "", ""), Field::text("prompt", "", &h)]);
                None
            }
            (Logs, Kind::Task) => Some(self.window(&r, "task.logs", id, !finished(&state))),
            (Logs, Kind::Monitor) => {
                Some(self.window(&r, "monitor.logs", json!({"id": r.id, "limit": 200}), v["enabled"] != false))
            }
            (Logs, Kind::Session) => {
                Some(self.window(&r, "session.history", json!({"session": r.id, "limit": 200}), false))
            }
            (Logs, Kind::Host) => Some(self.window(&r, "daemon.logs", json!({"limit": 500}), true)),
            (Test, Kind::Host) => Some(self.window(&r, "daemon.health", json!({}), false)),
            (Acknowledge, Kind::Incident) => Some(Effect::Call(call("incident.acknowledge", id))),
            (Resolve, Kind::Incident) => {
                self.form(
                    FormKind::Resolve,
                    r,
                    vec![
                        Field::text("cause", "", ""),
                        Field::text("note", "", ""),
                        Field::choice("false_positive", "no", &["no", "yes"]),
                    ],
                );
                None
            }
            (Open | Review, Kind::Approval) => Some(Effect::Fetch {
                target: r.clone(),
                method: "approval.get",
                params: id,
                purpose: Purpose::Approval,
            }),
            (RunNow, Kind::Monitor) => Some(Effect::Call(call("monitor.run", id))),
            (RunNow, Kind::Schedule) => Some(Effect::Call(call("schedule.run", id))),
            (Enable, Kind::Monitor) => Some(Effect::Call(call("monitor.enable", id))),
            (Enable, Kind::Schedule) => Some(Effect::Call(call("schedule.enable", id))),
            (Disable, Kind::Monitor) => {
                self.confirm("dash.action.disable", &r, Effect::Call(call("monitor.disable", id)), false)
            }
            (Disable, Kind::Schedule) => {
                self.confirm("dash.action.disable", &r, Effect::Call(call("schedule.disable", id)), false)
            }
            (Delete, Kind::Monitor) => {
                self.confirm("dash.action.delete", &r, Effect::Call(call("monitor.remove", id)), true)
            }
            (Delete, Kind::Schedule) => {
                self.confirm("dash.action.delete", &r, Effect::Call(call("schedule.remove", id)), true)
            }
            (Enable, Kind::Host) => Some(Effect::EnableHost(r.host, true)),
            (Disable, Kind::Host) => {
                self.confirm("dash.action.disable", &r.clone(), Effect::EnableHost(r.host, false), false)
            }
            (RemoveHost, Kind::Host) => {
                self.confirm("dash.action.remove_host", &r.clone(), Effect::RemoveHost(r.host), true)
            }
            (Reconnect, _) => Some(Effect::Reconnect(r.host)),
            (Disconnect, _) => Some(Effect::Disconnect(r.host)),
            (Test, _) => self.on(Test, Ref { kind: Kind::Host, id: r.host.clone(), ..r }),
            _ => {
                let m = self.lang.tf(
                    "dash.not_for",
                    &[
                        ("action", &self.t(&format!("dash.action.{}", a.id()))),
                        ("kind", &self.t(&format!("dash.kind.{}", kind_id(r.kind)))),
                    ],
                );
                self.toast(m, true);
                None
            }
        }
    }
    /// Whether the palette offers an action for the current selection.
    fn relevant(&self, a: Action) -> bool {
        use Action::*;
        let kind = self.current().map(|r| r.kind);
        let k = |list: &[Kind]| kind.is_some_and(|k| list.contains(&k));
        match a {
            Rename | Fork | Handoff | Archive | Restore | Restart => k(&[Kind::Session]),
            Delete => k(&[Kind::Session, Kind::Monitor, Kind::Schedule]),
            Retry => k(&[Kind::Task]),
            Priority => k(&[Kind::Task, Kind::Session]),
            Stop => k(&[Kind::Task, Kind::Session, Kind::Agent]),
            Acknowledge | Resolve => k(&[Kind::Incident]),
            Grants => kind.is_some(),
            Review => k(&[Kind::Approval]),
            RunNow => k(&[Kind::Monitor, Kind::Schedule]),
            Enable | Disable => k(&[Kind::Monitor, Kind::Schedule, Kind::Host]),
            RemoveHost => k(&[Kind::Host]),
            Reconnect | Disconnect | Test => kind.is_some(),
            Attach | AttachReadonly | AttachFollow => self.current().is_some_and(|r| self.session_of(&r).is_some()),
            Older | Export => self.view == View::Events,
            _ => true,
        }
    }

    fn window(&mut self, r: &Ref, method: &'static str, params: Value, live: bool) -> Effect {
        let title = format!("{} — {}", self.label(r), method.split_once('.').map_or(method, |m| m.1));
        let e = Effect::Fetch { target: r.clone(), method, params, purpose: Purpose::Text(title.clone()) };
        self.modal = Some(Modal::Text {
            title,
            body: "…".into(),
            scroll: 0,
            reload: live.then(|| e.clone()),
            loaded: Instant::now(),
        });
        e
    }

    fn open(&mut self) -> Option<Effect> {
        if self.focus == Focus::Nav {
            let n = self.nav().get(self.nav_index)?.clone();
            let scope = match n {
                Nav::All => Scope::All,
                Nav::Favorites => Scope::Favorites,
                Nav::Group(g) => Scope::Group(g),
                Nav::Host(i) => Scope::Host(self.hosts.get(i)?.name().into()),
                Nav::Session(i, id) => {
                    let r = self.hosts.get(i)?.refer(Kind::Session, &id);
                    return self.attach(r, Mode::Interactive);
                }
                Nav::Favorite(r) if r.kind == Kind::Host => Scope::Host(r.host),
                Nav::Favorite(r) => return self.attach(r, Mode::Interactive),
            };
            self.scope = scope;
            self.focus = Focus::Main;
            self.invalidate();
            return None;
        }
        let l = self.lines.get(self.index)?.clone();
        if l.heading {
            self.sideways(self.is_collapsed(&l));
            return None;
        }
        let r = self.refer(&l)?;
        match r.kind {
            Kind::Host => {
                let h = self.host(&r.host)?;
                if !h.live() {
                    return (!self.offline).then(|| Effect::Connect(r.host.clone()));
                }
                self.scope = Scope::Host(r.host);
                self.go(View::Sessions);
                None
            }
            Kind::Approval => self.on(Action::Review, r),
            Kind::Monitor | Kind::Schedule | Kind::Incident => {
                if self.view == View::Overview {
                    self.show(if r.kind == Kind::Incident { View::Incidents } else { View::Monitors }, r);
                } else {
                    self.prefs.details = true;
                    self.focus = Focus::Details;
                }
                None
            }
            _ => match self.session_of(&r) {
                Some(s) => self.attach(s, Mode::Interactive),
                None => {
                    self.prefs.details = true;
                    None
                }
            },
        }
    }

    pub fn attach(&mut self, r: Ref, mode: Mode) -> Option<Effect> {
        let Some(h) = self.host(&r.host).filter(|h| h.live()) else {
            let m = self.lang.tf("dash.not_connected", &[("host", &r.host)]);
            self.toast(m, true);
            return None;
        };
        if h.server != r.server {
            let m = self.t("dash.replaced");
            self.toast(m, true);
            return None;
        }
        let v = h.get(Kind::Session, &r.id)?;
        let mode = if mode == Mode::Interactive && (self.readonly || h.hello.role == healix_client::Role::Observer) {
            Mode::ReadOnly
        } else {
            mode
        };
        if let (Mode::Interactive, Some(by)) = (mode, v["controller"].as_str()) {
            self.modal = Some(Modal::Controlled { target: r, by: clean(by), choice: 0 });
            return None;
        }
        Some(Effect::Attach { target: r, mode })
    }

    fn is_collapsed(&self, l: &Line) -> bool {
        let host = self.hosts.get(l.host).map_or("", |h| h.name());
        self.collapsed.contains(&(host.to_string(), if l.kind == Kind::Host { String::new() } else { l.id.clone() }))
    }
    fn sideways(&mut self, right: bool) {
        match self.focus {
            Focus::Nav => {
                let n = self.nav();
                match n.get(self.nav_index) {
                    Some(Nav::Host(i)) => {
                        let name = self.hosts[*i].name().to_string();
                        if right {
                            self.nav_open.insert(name);
                        } else {
                            self.nav_open.remove(&name);
                        }
                    }
                    Some(Nav::Session(i, _)) if !right => {
                        let i = *i;
                        self.nav_index = n.iter().position(|x| *x == Nav::Host(i)).unwrap_or(0);
                    }
                    _ if right => self.focus = Focus::Main,
                    _ => {}
                }
            }
            Focus::Main if self.view == View::Sessions && self.prefs.tree => {
                let Some(l) = self.lines.get(self.index).cloned() else { return };
                let Some(h) = self.hosts.get(l.host) else { return };
                let key = (h.name().to_string(), if l.kind == Kind::Host { String::new() } else { l.id.clone() });
                if right {
                    self.collapsed.remove(&key);
                } else if matches!(l.kind, Kind::Host | Kind::Workspace | Kind::Session)
                    && !self.collapsed.contains(&key)
                {
                    self.collapsed.insert(key);
                } else if let Some(i) = self.lines[..self.index].iter().rposition(|p| p.depth < l.depth) {
                    self.index = i;
                }
                self.invalidate();
            }
            Focus::Main if !right && self.prefs.nav => self.focus = Focus::Nav,
            Focus::Main if right && self.prefs.details => self.focus = Focus::Details,
            Focus::Details if !right => self.focus = Focus::Main,
            _ => {}
        }
    }

    // ---- dialogs ----

    /// Ask before something that cannot simply be undone, naming the target.
    fn confirm(&mut self, title: &str, r: &Ref, call: Effect, typed: bool) -> Option<Effect> {
        let h = self.host(&r.host)?;
        let v = self.item(r);
        let production = h.production();
        let env = h.profile.environment.to_uppercase();
        let mut lines = vec![
            format!(
                "{}: {} ({}{})",
                self.t("dash.col.host"),
                r.host,
                h.hello.hostname,
                if env.is_empty() { String::new() } else { format!(", {env}") }
            ),
            format!("{}: {}", self.t("dash.daemon"), h.server),
            format!(
                "{}: {} ({})",
                self.t(&format!("dash.kind.{}", kind_id(r.kind))),
                self.label(r),
                rows::short(&r.id)
            ),
        ];
        let state = self.lang.word("dash.state", &rows::state(h, r.kind, &v));
        lines.push(format!("{}: {state}", self.t("dash.col.state")));
        if r.kind == Kind::Task
            && let Some(why) = self.lang.task_limit(str(&v, "limit_kind"))
        {
            lines.push(why);
        }
        if r.kind == Kind::Session {
            let n = h.count(Kind::Task, |t| t["session"] == r.id.as_str() && !finished(str(t, "state")));
            lines.push(format!("{}: {n}", self.t("dash.unfinished")));
        }
        let word = if production {
            Some(r.host.clone())
        } else {
            typed.then(|| self.label(r).rsplit('/').next().unwrap_or("").to_string())
        };
        let server = h.server.clone();
        self.modal = Some(Modal::Confirm {
            title: self.t(title),
            lines,
            call,
            server,
            word,
            input: Editor::default(),
            yes: false,
            scroll: 0,
            read: None,
        });
        None
    }

    fn form(&mut self, kind: FormKind, target: Ref, mut fields: Vec<Field>) {
        let draft = self.draft_key(kind, &target);
        if let (Some(d), Some(f)) = (self.drafts.get(&draft), fields.iter_mut().find(|f| f.key == "prompt")) {
            f.value.set(d);
        }
        let mut title = self.t(&format!("dash.form.{}", format!("{kind:?}").to_lowercase()));
        if !target.host.is_empty() {
            title = format!("{title} — {}", self.label(&target));
        }
        let index = fields.iter().position(|f| f.key == "prompt").unwrap_or(0);
        self.modal = Some(Modal::Form { kind, target, title, fields, index, error: String::new() });
    }
    fn draft_key(&self, kind: FormKind, r: &Ref) -> String {
        format!("{kind:?}/{}/{}/{}", r.host, r.server, r.id)
    }

    fn start_form(&mut self, kind: FormKind, host: &str) {
        let selected = self.current().filter(|r| r.host == host).and_then(|r| self.session_of(&r));
        let Some(h) = self.host(host) else { return };
        let cwd = selected
            .as_ref()
            .and_then(|r| h.get(Kind::Session, &r.id))
            .or_else(|| h.all(Kind::Session).last().map(|(_, s)| s))
            .map(|s| str(s, "workspace").to_string())
            .unwrap_or_default();
        let target = h.refer(Kind::Host, host);
        const LEVELS: [&str; 5] = ["", "read_only", "interactive", "supervised", "autonomous"];
        match kind {
            FormKind::Session => {
                let fields = vec![
                    Field::text("name", "", ""),
                    Field::text("cwd", &cwd, ""),
                    Field::choice(
                        "profile",
                        "coding",
                        &["coding", "operations", "monitoring", "investigation", "analysis", "reporting", "automation"],
                    ),
                    Field::text("model", "", &self.t("dash.hint.default")),
                    Field::choice("permission", "", &LEVELS),
                    Field::text("worktree", "", &self.t("dash.hint.worktree")),
                ];
                self.form(kind, target, fields);
            }
            FormKind::Task => {
                let name = selected
                    .as_ref()
                    .map(|r| self.label(r).split_once('/').map_or(String::new(), |x| x.1.to_string()))
                    .unwrap_or_default();
                let target = selected.unwrap_or(target);
                let fields = vec![
                    Field::text("prompt", "", &self.t("dash.hint.prompt")),
                    Field::text("session", &name, &self.t("dash.hint.session")),
                    Field::text("cwd", &cwd, &self.t("dash.hint.cwd")),
                    Field::text("model", "", &self.t("dash.hint.default")),
                    Field::choice("priority", "normal", &["critical", "high", "normal", "low", "background"]),
                    Field::choice("notify", "no", &["no", "yes"]),
                    Field::text("timeout", "", "30m"),
                ];
                self.form(kind, target, fields);
            }
            FormKind::Monitor => {
                let hint = self.t("dash.hint.monitor");
                self.form(kind, target, vec![Field::text("prompt", "", &hint)]);
            }
            _ => {}
        }
    }

    fn submit_form(&mut self) -> Vec<Effect> {
        let Some(Modal::Form { kind, target, fields, .. }) = &self.modal else { return vec![] };
        let (kind, target) = (*kind, target.clone());
        let get =
            |k: &str| fields.iter().find(|f| f.key == k).map(|f| f.value.buf.trim().to_string()).unwrap_or_default();
        let opt = |k: &str| Some(get(k)).filter(|s| !s.is_empty());
        let need = |k: &'static str| if get(k).is_empty() { Err(k) } else { Ok(get(k)) };
        let label = self.label(&target);
        let call = |method: &'static str, params: Value| {
            Effect::Call(Call { target: target.clone(), method, params, done: format!("{label}: {method}") })
        };
        let made = (|| -> Result<Vec<Effect>, &'static str> {
            Ok(vec![match kind {
                FormKind::Session => call(
                    "session.create",
                    json!({"name": opt("name"), "cwd": opt("cwd"), "profile": opt("profile"), "model": opt("model"), "permission": opt("permission"), "worktree": opt("worktree")}),
                ),
                FormKind::Task => {
                    let mut p = json!({"prompt": need("prompt")?, "model": opt("model"), "priority": get("priority"), "background": true, "notify": get("notify") == "yes"});
                    if let Some(t) = opt("timeout") {
                        p["timeout_secs"] = json!(seconds(&t).ok_or("timeout")?);
                    }
                    let name = get("session");
                    let same = target.kind == Kind::Session && label.split_once('/').is_some_and(|l| l.1 == name);
                    if same {
                        p["session"] = json!(target.id);
                    } else if !name.is_empty() {
                        p["session"] = json!(name);
                    } else {
                        p["new_session"] = json!({"cwd": opt("cwd")});
                    }
                    call("task.submit", p)
                }
                FormKind::Monitor => call(
                    "task.submit",
                    json!({"prompt": need("prompt")?, "background": true, "new_session": {"profile": "monitoring"}}),
                ),
                FormKind::Rename => call(
                    "session.update",
                    json!({"session": target.id, "name": need("name")?, "description": get("description")}),
                ),
                FormKind::Fork => call("session.fork", json!({"session": target.id, "name": opt("name")})),
                FormKind::Handoff => {
                    call("session.handoff", json!({"session": target.id, "name": opt("name"), "prompt": get("prompt")}))
                }
                FormKind::Priority if target.kind == Kind::Session => {
                    call("session.update", json!({"session": target.id, "priority": get("priority")}))
                }
                FormKind::Priority => call("task.priority", json!({"id": target.id, "priority": get("priority")})),
                FormKind::Resolve => call(
                    "incident.resolve",
                    json!({"id": target.id, "cause": opt("cause"), "note": opt("note"), "false_positive": get("false_positive") == "yes"}),
                ),
                FormKind::Remote => {
                    need("name")?;
                    need("target")?;
                    let mut v = json!({});
                    for f in fields {
                        v[f.key] = json!(f.value.buf.trim());
                    }
                    Effect::AddRemote(v)
                }
            }])
        })();
        match made {
            Ok(v) => {
                self.drafts.remove(&self.draft_key(kind, &target));
                self.modal = None;
                v
            }
            Err(field) => {
                let m = self.lang.tf("dash.form.missing", &[("field", &self.t(&format!("dash.field.{field}")))]);
                if let Some(Modal::Form { error, index, fields, .. }) = &mut self.modal {
                    *error = m;
                    *index = fields.iter().position(|f| f.key == field).unwrap_or(0);
                }
                vec![]
            }
        }
    }

    fn picks(&self) -> Vec<(String, Pick)> {
        let Some(Modal::Choose { input, all, .. }) = &self.modal else { return vec![] };
        let want = input.buf.to_lowercase();
        let mut v: Vec<(usize, usize, &(String, Pick))> = all
            .iter()
            .enumerate()
            .filter_map(|(i, x)| {
                let shown = rows::fuzzy(&want, &x.0.to_lowercase());
                // The word of the protocol finds it in every language.
                let state = || match &x.1 {
                    Pick::Session(r) => rows::fuzzy(&want, str(&self.item(r), "state")),
                    _ => None,
                };
                Some((shown.or_else(state)?, i, x))
            })
            .collect();
        v.sort_by_key(|x| (x.0, x.1));
        if want.is_empty() {
            v.sort_by_key(|x| x.1);
        }
        v.into_iter().map(|x| x.2.clone()).collect()
    }
    pub fn chosen(&self) -> Vec<String> {
        self.picks().into_iter().map(|p| p.0).collect()
    }

    fn modal_key(&mut self, k: KeyEvent) -> Vec<Effect> {
        // For commands. Text is taken as it was typed.
        let code = keys::code(&k);
        let cancel =
            code == KeyCode::Esc || (code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL));
        if cancel {
            // Prompts are not lost by closing the form.
            if let Some(Modal::Form { kind, target, fields, .. }) = &self.modal
                && let Some(f) = fields.iter().find(|f| f.key == "prompt" && !f.value.buf.trim().is_empty())
            {
                self.drafts.insert(self.draft_key(*kind, target), f.value.buf.clone());
            }
            self.modal = None;
            return vec![];
        }
        let picks = self.picks();
        let page = self.size.1.saturating_sub(8).max(1);
        let Some(m) = &mut self.modal else { return vec![] };
        let scrolled = |s: &mut u16| match code {
            KeyCode::Up | KeyCode::Char('k') => *s = s.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *s = s.saturating_add(1),
            KeyCode::PageUp => *s = s.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => *s = s.saturating_add(page),
            KeyCode::Home | KeyCode::Char('g') => *s = 0,
            KeyCode::End | KeyCode::Char('G') => *s = u16::MAX,
            _ => {}
        };
        match m {
            Modal::Help { scroll } => {
                if matches!(code, KeyCode::Char('q' | '?') | KeyCode::Enter) {
                    self.modal = None;
                } else {
                    scrolled(scroll);
                }
            }
            Modal::Text { scroll, .. } => {
                if matches!(code, KeyCode::Char('q') | KeyCode::Enter) {
                    self.modal = None;
                } else {
                    scrolled(scroll);
                }
            }
            Modal::Choose { input, index, .. } => match k.code {
                KeyCode::Up => *index = index.saturating_sub(1),
                KeyCode::Down => *index = (*index + 1).min(picks.len().saturating_sub(1)),
                KeyCode::Enter => {
                    let p = picks.into_iter().nth(*index);
                    self.modal = None;
                    return match p.map(|p| p.1) {
                        Some(Pick::Back) => vec![],
                        Some(Pick::Grant(choice)) => {
                            self.grant_choice(*choice);
                            vec![]
                        }
                        Some(Pick::Action(a)) => self.act(a),
                        Some(Pick::Session(r)) => self.attach(r, Mode::Interactive).into_iter().collect(),
                        Some(Pick::Filter(f)) if f == "*finished" => {
                            self.show_finished = !self.show_finished;
                            self.invalidate();
                            vec![]
                        }
                        Some(Pick::Filter(f)) => {
                            self.filter.set(&f);
                            self.set_filter();
                            vec![]
                        }
                        Some(Pick::Host(kind, h)) => {
                            self.scope = Scope::Host(h.clone());
                            self.invalidate();
                            self.start_form(kind, &h);
                            vec![]
                        }
                        None => vec![],
                    };
                }
                _ => {
                    input.key(k);
                    *index = 0;
                }
            },
            Modal::Controlled { target, choice, .. } => match k.code {
                KeyCode::Up | KeyCode::Left | KeyCode::BackTab => *choice = choice.saturating_sub(1),
                KeyCode::Down | KeyCode::Right | KeyCode::Tab => *choice = (*choice + 1).min(3),
                KeyCode::Enter => {
                    let mode = [Some(Mode::ReadOnly), Some(Mode::Follow), Some(Mode::Takeover), None][*choice];
                    let target = target.clone();
                    self.modal = None;
                    return mode.map(|mode| Effect::Attach { target, mode }).into_iter().collect();
                }
                _ => {}
            },
            Modal::Confirm { call, word, input, yes, scroll, read, .. } => match code {
                KeyCode::PageUp | KeyCode::PageDown => scrolled(scroll),
                KeyCode::Enter => {
                    // Nothing is decided by it, and the dialog says why.
                    let unread = read.as_ref().is_some_and(|r| !r.all());
                    if unread && (*yes || word.is_some() && !input.buf.is_empty()) {
                        return vec![];
                    }
                    let ok = match word {
                        Some(w) => input.buf.trim() == w,
                        None => *yes,
                    };
                    let call = call.clone();
                    self.modal = None;
                    if let Effect::Call(c) = &call
                        && c.method.starts_with("grant.")
                        && (self.readonly
                            || self.host(&c.target.host).is_none_or(|h| {
                                !h.live()
                                    || h.server != c.target.server
                                    || h.hello.role != healix_client::Role::Operator
                            }))
                    {
                        return vec![];
                    }
                    if ok {
                        return vec![call];
                    }
                    let m = self.t("dash.not_confirmed");
                    self.toast(m, false);
                }
                _ if word.is_some() => drop(input.key(k)),
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                    *yes = !*yes
                }
                KeyCode::Char('y') => *yes = true,
                KeyCode::Char('n') => *yes = false,
                _ => {}
            },
            Modal::Review { target, detail, choice, word, input, closed, scroll, read } => {
                let longer = for_this_work(detail);
                let n = if longer.is_some() { 4 } else { 3 };
                let typing = word.is_some() && approves(*choice);
                match k.code {
                    KeyCode::Tab | KeyCode::Right if !typing || k.code == KeyCode::Tab => *choice = (*choice + 1) % n,
                    KeyCode::BackTab | KeyCode::Left if !typing || k.code == KeyCode::BackTab => {
                        *choice = (*choice + n - 1) % n
                    }
                    KeyCode::Enter => {
                        let decision = match *choice {
                            1 | 3 if self.readonly || closed.is_some() => None,
                            // The dialog says why.
                            1 | 3 if !read.all() => return vec![],
                            1 | 3 if word.as_ref().is_some_and(|w| input.buf.trim() != w) => {
                                let m = self.t("dash.not_confirmed");
                                self.toast(m, true);
                                return vec![];
                            }
                            1 | 3 => Some("approve"),
                            2 if closed.is_none() && !self.readonly => Some("deny"),
                            _ => None,
                        };
                        let grant = longer.filter(|_| *choice == 3);
                        let e = decision.map(|d| {
                            Effect::Call(Call {
                                target: target.clone(),
                                method: "approval.resolve",
                                params: json!({"id": target.id, "fingerprint": detail["fingerprint"], "decision": d, "grant": grant}),
                                done: format!("{}: {d}", target.host),
                            })
                        });
                        self.modal = None;
                        return e.into_iter().collect();
                    }
                    KeyCode::PageUp | KeyCode::PageDown => scrolled(scroll),
                    _ if typing => drop(input.key(k)),
                    _ => scrolled(scroll),
                }
            }
            Modal::Form { fields, index, .. } => {
                let n = fields.len();
                let send = k.code == KeyCode::Char('s') && k.modifiers.contains(KeyModifiers::CONTROL);
                let f = &mut fields[*index];
                match k.code {
                    _ if send => return self.submit_form(),
                    KeyCode::Tab | KeyCode::Down => *index = (*index + 1) % n,
                    KeyCode::BackTab | KeyCode::Up => *index = (*index + n - 1) % n,
                    KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if !f.choices.is_empty() => {
                        let i = f.choices.iter().position(|c| *c == f.value.buf).unwrap_or(0);
                        let m = f.choices.len();
                        let j = if k.code == KeyCode::Left { i + m - 1 } else { i + 1 } % m;
                        f.value.set(&f.choices[j].clone());
                    }
                    KeyCode::Enter if !k.modifiers.contains(KeyModifiers::ALT) => return self.submit_form(),
                    _ if f.choices.is_empty() => drop(f.value.key(k)),
                    _ => {}
                }
            }
        }
        vec![]
    }

    fn export(&self) -> String {
        let mut s = String::new();
        for l in &self.lines {
            let v = rows::item(&self.hosts, l);
            let mut v = healix_core::redact::redact_json(&v);
            v["host"] = json!(self.hosts[l.host].name());
            s.push_str(&v.to_string());
            s.push('\n');
        }
        s
    }

    /// Counts for the status line.
    pub fn totals(&self) -> Totals {
        let mut t = Totals { hosts: self.hosts.iter().filter(|h| h.profile.enabled).count(), ..Default::default() };
        t.live = self.hosts.iter().filter(|h| h.live()).count();
        let first = rows::distinct(&self.hosts, Host::live);
        for (h, _) in self.hosts.iter().zip(first).filter(|x| x.1) {
            t.sessions += h.count(Kind::Session, |s| str(s, "state") != "archived");
            t.running += h.count(Kind::Task, |v| str(v, "state") == "running");
            t.queued +=
                h.count(Kind::Task, |v| matches!(str(v, "state"), "queued" | "scheduled" | "waiting_for_dependency"));
            t.agents += h.count(Kind::Agent, |v| str(v, "state") == "running");
            t.approvals += h.count(Kind::Approval, |_| true);
            t.monitors += h.count(Kind::Monitor, |v| v["enabled"] != false);
            t.firing += h.count(Kind::Monitor, |v| matches!(str(v, "health"), "firing" | "error" | "no_data"));
            t.tokens += rows::today_tokens(h);
            for (_, i) in h.all(Kind::Incident).filter(|(_, i)| open_severity(i)) {
                let n = str(i, "severity").trim_start_matches('P').parse::<usize>().unwrap_or(4).min(4);
                t.incidents[n] += 1;
            }
        }
        t
    }
}
fn open_severity(v: &Value) -> bool {
    rows::open_incident(v)
}

#[derive(Default, Debug, PartialEq)]
pub struct Totals {
    pub hosts: usize,
    pub live: usize,
    pub sessions: usize,
    pub running: usize,
    pub queued: usize,
    pub agents: usize,
    pub approvals: usize,
    pub monitors: usize,
    pub firing: usize,
    pub incidents: [usize; 5],
    pub tokens: f64,
}

pub fn kind_id(k: Kind) -> String {
    format!("{k:?}").to_lowercase()
}
fn seconds(s: &str) -> Option<u64> {
    let (n, u) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    Some(
        n.parse::<u64>().ok()?
            * match u.trim() {
                "" | "s" => 1,
                "m" => 60,
                "h" => 3600,
                "d" => 86400,
                _ => return None,
            },
    )
}

/// Any answer as text for a window, without control sequences.
fn readable(v: &Value) -> String {
    let safe = |s: &str| {
        text::strip_ansi(s)
            .chars()
            .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
            .collect::<String>()
            .replace('\t', "    ")
    };
    if let Some(s) = v["text"].as_str() {
        return safe(s);
    }
    if let Some(l) = v["lines"].as_array() {
        return safe(&l.iter().map(|x| x.as_str().unwrap_or("")).collect::<Vec<_>>().join("\n"));
    }
    let Some(list) = v["events"].as_array().or(v.as_array()) else {
        return safe(&serde_json::to_string_pretty(v).unwrap_or_default());
    };
    let one = |x: &Value| {
        let x = if x["message"].is_object() { &x["message"] } else { x };
        let body =
            ["text", "content", "message", "summary", "detail"].iter().map(|k| str(x, k)).find(|s| !s.is_empty());
        match body {
            Some(b) => {
                let who =
                    [str(x, "role"), str(x, "kind"), str(x, "name")].into_iter().find(|s| !s.is_empty()).unwrap_or("");
                [str(x, "at"), who, b].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ")
            }
            None => match serde_json::from_value::<healix_client::Event>(x.clone()) {
                Ok(e) => format!("{}  {}  {}", e.at, e.kind, summary(&e)),
                Err(_) => x.to_string(),
            },
        }
    };
    safe(&list.iter().map(one).collect::<Vec<_>>().join("\n"))
}
fn summary(e: &healix_client::Event) -> String {
    let p = &e.payload;
    ["chunk", "text", "summary", "preview", "error", "title", "state"]
        .iter()
        .map(|k| str(p, k))
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .trim_end()
        .to_string()
}

/// Whether this choice under a request lets it run.
pub fn approves(choice: usize) -> bool {
    matches!(choice, 1 | 3)
}

/// The terms to approve the same for the rest of the work, if that is possible.
/// Everything else about approval in advance is chosen in the conversation.
pub fn for_this_work(a: &Value) -> Option<Value> {
    let c = &a["context"];
    let ours = c["grantable"] == true && c["caller"]["attended"] == true;
    let reach = if c["caller"]["subagent"] == true { "subagents" } else { "session" };
    ours.then(|| json!({"covers": "exact", "until": "work", "reach": reach}))
}
