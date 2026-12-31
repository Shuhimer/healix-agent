//! Visits of sessions: how one is entered, why it was left, and what of it is
//! left for the next one.
use super::screen::RawMode;
use super::transcript::{Transcript, say, warn};
use super::{Chat, Proposed, copy, history, models, place, rewind, run, statusline};
use crate::cli::NewSession;
use crate::connect::{App, Conn, Kind};
use crate::markdown::Markdown;
use crate::ops;
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use healix_tui::app::Mode;
use healix_tui::editor::Text;
use serde_json::{Value, json};
use std::collections::HashMap;

/// How a session is entered.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// Open a review exactly once after attaching to a newly created session.
    pub auto_approve: bool,
    pub readonly: bool,
    pub follow: bool,
    pub takeover: bool,
    pub tail: u64,
    pub since: Option<String>,
    /// Opened from the dashboard, which then does the switching.
    pub dashboard: bool,
    /// `--readonly` of the command line. It holds for every session that is
    /// entered from there, until the person asks for control in it.
    pub watching: bool,
    /// Control was asked for, and the answer had not come.
    pub asked: bool,
}

/// How a session was watched when it was left.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Watched {
    pub(super) readonly: bool,
    pub(super) follow: bool,
    pub(super) asked: bool,
}

/// Why the interface of a session ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Detached,
    /// The interface should close altogether.
    Exit,
    /// `SESSION` on this host or `HOST/SESSION`.
    Switch(String),
    Next,
    Previous,
    New(Option<String>),
    Connect(String),
    /// Open an editor, which needs the terminal, and come back.
    Edit(Edit),
    /// Leave this conversation as it is and start an empty one like it.
    Clear,
    /// Choose one of the earlier prompts.
    Past,
    /// Go back to one of the prompts of this conversation.
    Rewind,
    UndoFile(String),
    /// A request was refused with a question to the person.
    Sure(&'static str, healix_client::proto::RpcError),
    /// The list of earlier sessions.
    History,
    /// The list of models.
    Model,
    Effort,
    /// Set up another service.
    Login,
    /// Choose what of this answer to copy.
    Copy(String),
    /// Choose what stands under the input.
    StatusLine(String),
    Dashboard,
    Switcher,
    /// Install the new version and come back to this session.
    Update,
    /// The session or the connection is gone.
    Ended(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// What the model remembers of the shortened part of this session.
    Summary,
    Memory(String),
    /// What is being typed.
    Prompt,
}

/// What a terminal keeps while its person goes from one place to another:
/// unsent text per session, and all that it shows.
#[derive(Default)]
pub struct Drafts {
    of: HashMap<String, Draft>,
    pub(super) shown: Transcript,
    pub(super) title: Option<bool>,
}
impl Drafts {
    pub fn new() -> Self {
        Self::default()
    }
}
impl std::ops::Deref for Drafts {
    type Target = HashMap<String, Draft>;
    fn deref(&self) -> &Self::Target {
        &self.of
    }
}
impl std::ops::DerefMut for Drafts {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.of
    }
}

#[derive(Default)]
pub struct Draft {
    /// The next prompt.
    text: Text,
    /// What was being written over it, and for which request: the answer to a
    /// question. It is never taken for the prompt, nor the prompt for it.
    over: Option<(String, Text)>,
    pub(super) pictures: copy::Pictures,
    returns: super::delivery::Returns,
    /// Set until the terminal shows something else.
    pub(super) back: Option<Back>,
    /// Kept for as long as the program runs.
    pub(super) watched: Option<Watched>,
}
impl Draft {
    /// What the cursor was in.
    fn current(&mut self) -> &mut Text {
        self.over.as_mut().map_or(&mut self.text, |o| &mut o.1)
    }
}
/// What the terminal already shows of a session.
pub(super) struct Back {
    pub(super) seq: i64,
    pub(super) streamed: String,
    pub(super) partial: String,
    pub(super) md: Markdown,
    pub(super) proposed: Proposed,
    pub(super) steps_hidden: bool,
    /// With what was written and cleared, which no file has.
    pub(super) history: Vec<Text>,
    pub(super) history_loaded: bool,
}

/// Decides what of a visit is left for the next one, wherever that was begun.
///
/// `same`: the terminal still shows this conversation and it goes on, so nothing
/// is shown or taken from somebody again. Otherwise the next one starts afresh.
/// Texts wait in their sessions, and each is watched as it was the last time.
pub fn leave(entry: &mut Entry, drafts: &mut Drafts, same: bool) {
    if same {
        (entry.takeover, entry.tail, entry.since) = (false, 0, None);
        return;
    }
    let (dashboard, watching) = (entry.dashboard, entry.watching);
    *entry = Entry { dashboard, watching, readonly: watching, ..Default::default() };
    for d in drafts.values_mut() {
        d.back = None;
        if d.text.text.is_empty() && d.over.is_none() {
            d.pictures = Default::default();
        }
    }
}

/// A person opens a session in the dashboard. `mode` is what they chose there.
pub fn enter(entry: &mut Entry, drafts: &mut Drafts, session: &str, mode: Mode) {
    leave(entry, drafts, false);
    entry.takeover = mode == Mode::Takeover;
    let d = drafts.entry(session.into()).or_default();
    // With `--readonly`, opening it is no request for control.
    let has = d.watched.is_some_and(|w| w.asked || !w.readonly && !w.follow);
    let readonly = match mode {
        Mode::Before => return,
        Mode::ReadOnly => true,
        Mode::Interactive => entry.watching && !has,
        Mode::Follow | Mode::Takeover => false,
    };
    d.watched = Some(Watched { readonly, follow: mode == Mode::Follow, asked: false });
}

/// Whether the person only watched a session the last time.
pub fn watched(drafts: &Drafts, session: &str) -> bool {
    drafts.get(session).and_then(|d| d.watched).is_some_and(|w| w.readonly && !w.asked)
}

/// Visit a session until it is left for something that is not done beside it.
/// `raw` was held until now, so that no key was lost.
pub async fn visit(
    app: &App,
    conn: &Conn,
    session: &str,
    entry: &mut Entry,
    drafts: &mut Drafts,
    mut raw: Option<RawMode>,
) -> Result<Outcome> {
    loop {
        if let Some(w) = drafts.get(session).and_then(|d| d.watched) {
            (entry.readonly, entry.follow, entry.asked) = (w.readonly, w.follow, w.asked);
        }
        let outcome = run(app, conn, session, entry, drafts).await;
        entry.auto_approve = false;
        drop(raw.take());
        let outcome = outcome?;
        if !aside(app, conn, session, &outcome, drafts).await {
            return Ok(outcome);
        }
        leave(entry, drafts, true);
        // What is typed until the conversation is back belongs to it. The
        // terminal would act on some keys itself, such as Ctrl+V.
        raw = RawMode::enter().ok();
    }
}

impl Chat<'_> {
    /// The request that covers the input.
    fn covered_by(&self) -> String {
        let open = self.approvals.front().or(self.question.as_ref());
        open.and_then(|o| o["id"].as_str()).unwrap_or("").into()
    }
    /// All that is being written, each for its place.
    pub(super) fn put_down(&mut self) -> Draft {
        // The name of a session to go to is of no use later.
        let typed = self.asking_switch.take().unwrap_or_else(|| self.editor.take());
        let whole = |c: &Self, mut t: Text| {
            t.change(if t.text.trim().is_empty() { String::new() } else { c.unpaste(&t.text) });
            t
        };
        let typed = whole(self, typed);
        let (text, over) = match self.stash.take() {
            Some(t) => (whole(self, t), Some((self.covered_by(), typed))),
            None => (typed, None),
        };
        Draft {
            text,
            over,
            returns: std::mem::take(&mut self.returns),
            pictures: std::mem::take(&mut self.pictures),
            ..Default::default()
        }
    }
    /// The same again. What is open by now decides where it goes.
    pub(super) fn pick_up(&mut self, d: Draft) {
        self.pictures = d.pictures;
        self.returns = d.returns;
        self.write(d.text);
        if self.question.is_some() || !self.approvals.is_empty() && self.mode == "interactive" {
            self.stash();
        }
        let Some((id, t)) = d.over.filter(|o| !o.1.text.is_empty()) else { return };
        if self.stash.is_some() && id == self.covered_by() {
            self.write(t);
        } else {
            // Nobody waits for it any more.
            self.editor.remember(t);
        }
    }
    fn write(&mut self, t: Text) {
        if t.text.is_empty() {
        } else if t.typed == Default::default() {
            self.paste(&t.text);
            self.editor.with = t.with;
        } else {
            self.editor.put(t);
        }
    }
}

/// What is done between two visits of the same session. False if the outcome
/// means something else.
async fn aside(app: &App, conn: &Conn, session: &str, what: &Outcome, drafts: &mut Drafts) -> bool {
    match what {
        Outcome::Effort => models::effort(app, conn, session).await,
        Outcome::Model => models::choose(app, conn, session).await,
        Outcome::Login => models::login(app, conn, session).await,
        Outcome::Copy(answer) => copy::choose_part(app, conn, answer).await,
        Outcome::StatusLine(what) => statusline::change(app, what),
        Outcome::Edit(Edit::Prompt) => {
            // Under the whole id, which `session` need not be.
            let Some(d) = drafts.values_mut().find(|d| d.back.is_some()) else { return true };
            let text = d.current();
            match crate::pick::wait(|| ops::edit(&text.text)) {
                Ok(Some(t)) => (text.text, text.typed) = (t.trim_end().into(), Default::default()),
                Ok(None) => {}
                Err(e) => warn(red(&view::clean(&view::error(&e)))),
            }
        }
        Outcome::Edit(what) => edit(app, conn, session, what).await,
        Outcome::Past => {
            let Some((id, d)) = drafts.iter_mut().find(|d| d.1.back.is_some()) else { return true };
            match past(app, id) {
                Ok(Some(t)) => *d.current() = t,
                Ok(None) => {}
                Err(e) => warn(red(&view::clean(&view::error(&e)))),
            }
        }
        Outcome::UndoFile(path) => rewind::one_file(app, conn, session, path).await,
        Outcome::Sure(method, e) => rewind::again(app, conn, session, method, e).await,
        Outcome::Rewind => {
            if let Some(t) = rewind::back(app, conn, session).await
                && let Some((id, d)) = drafts.iter_mut().find(|d| d.1.back.is_some())
            {
                d.text = copy::entered(app, id, t);
            }
        }
        _ => return false,
    }
    true
}

/// Let the person look for an earlier prompt.
fn past(app: &App, session: &str) -> Result<Option<Text>> {
    let mut texts: Vec<Text> = vec![];
    for t in copy::history(app, session).into_iter().rev() {
        if texts.len() < 1000 && texts.iter().all(|o| o.text != t.text) {
            texts.push(t);
        }
    }
    if texts.is_empty() {
        say(dim(&app.lang.t("chat.past_none")));
        return Ok(None);
    }
    let mut items: Vec<crate::pick::Item> =
        texts.iter().map(|t| crate::pick::Item::new(view::clean(&t.text).replace(['\n', '\t'], " "), "")).collect();
    let (title, keys) = (app.lang.t("chat.past"), app.lang.t("chat.past_keys"));
    Ok(match crate::pick::wait(|| crate::pick::choose("", &title, &keys, &mut items))? {
        crate::pick::Picked::These(i) => i.first().map(|i| texts[*i].clone()),
        _ => None,
    })
}

/// Parameters of a new session in the current directory.
pub async fn create(conn: &Conn, new: &NewSession, name: Option<String>) -> Result<String> {
    let mut p = ops::new_session(new, !matches!(conn.kind, Kind::Remote(_)), &conn.link)?;
    p["name"] = json!(name);
    let v = conn.link.act("session.create", p).await?;
    Ok(v["id"].as_str().unwrap_or_default().into())
}

/// An empty session for the same place and with the same model.
async fn again(conn: &Conn, session: &str, new: &NewSession) -> Result<String> {
    let old = conn.link.get("session.get", json!({"session": session})).await?;
    let mut p = ops::new_session(new, !matches!(conn.kind, Kind::Remote(_)), &conn.link)?;
    if old["effort"].is_string() {
        p["effort"] = old["effort"].clone();
    }
    for k in ["model", "profile", "permission"] {
        p[k] = old[k].clone();
    }
    // An older daemon does not know the word, and says nothing of it.
    if old["planning"] == true {
        (p["permission"], p["planning"]) = (old["permission_after"].clone(), json!(true));
    }
    // A directory; `workspace` would be the name of a configured one.
    p["cwd"] = old["workspace"].clone();
    for k in ["workspace", "worktree"] {
        p.as_object_mut().map(|p| p.remove(k));
    }
    let v = conn.link.act("session.create", p).await?;
    Ok(v["id"].as_str().unwrap_or_default().into())
}

/// The same after `/clear`, which shows nothing of what was before.
pub async fn clear(app: &App, conn: &Conn, session: &str, new: &NewSession, drafts: &mut Drafts) -> Result<String> {
    let id = again(conn, session, new).await?;
    // Also not after the width has changed.
    drafts.shown.clear();
    print!("\x1b[2J\x1b[H");
    say(dim(&app.lang.t("chat.new_after_clear")));
    Ok(id)
}

/// Open the editor between two visits of a session.
pub async fn edit(app: &App, conn: &Conn, session: &str, what: &Edit) {
    let r = match what {
        Edit::Summary => ops::edit_summary(&conn.link, session).await,
        Edit::Memory(id) => ops::edit_memory(&conn.link, id).await,
        Edit::Prompt => return,
    };
    match r {
        Ok(v) => say(dim(&app.lang.t(if v.is_null() { "chat.unchanged" } else { "chat.saved" }))),
        Err(e) => warn(red(&view::clean(&view::error(&e)))),
    }
}

/// Move between sessions, hosts and the dashboard until the person leaves.
pub async fn session_loop(
    app: &App,
    mut conn: Conn,
    mut session: String,
    mut entry: Entry,
    new: NewSession,
) -> Result<Conn> {
    let mut drafts = Drafts::new();
    let mut raw = None;
    loop {
        let outcome = visit(app, &conn, &session, &mut entry, &mut drafts, raw.take()).await?;
        let (host, before) = (place(&conn.kind), session.clone());
        // Whether another conversation was shown meanwhile.
        let mut covered = false;
        let name = |v: &Value| format!("{}/{}", place(&conn.kind), view::cell(&v["name"]));
        match outcome {
            Outcome::Detached | Outcome::Exit => {
                let v = conn.link.get("session.get", json!({"session": session})).await.unwrap_or_default();
                let key = match (&conn.kind, v["state"] == "running") {
                    (Kind::Standalone, _) => "chat.left_standalone",
                    (_, true) => "chat.left_running",
                    _ => "chat.left",
                };
                let remote = match &conn.kind {
                    Kind::Remote(r) => format!(" --remote {r}"),
                    _ => String::new(),
                };
                let cmd = format!(
                    "{} attach{remote} {}",
                    healix_core::brand::BIN_NAME,
                    if v["named"] == true { view::cell(&v["name"]) } else { view::short(&v["id"]) }
                );
                say(dim(&app.lang.tf(key, &[("session", &name(&v)), ("command", &cmd)])));
                return Ok(conn);
            }
            Outcome::Ended(m) => {
                warn(yellow(&view::clean(&m)));
                return Ok(conn);
            }
            Outcome::Update => {
                match crate::update::from_chat(app, &conn.kind, &session, watched(&drafts, &session)).await {
                    Ok(true) => return Ok(conn),
                    Ok(false) => {}
                    Err(e) => warn(red(&view::clean(&view::error(&e)))),
                }
            }
            Outcome::New(name) => match create(&conn, &new, name).await {
                Ok(id) => session = id,
                Err(e) => warn(red(&view::error(&e))),
            },
            Outcome::Clear => match clear(app, &conn, &session, &new, &mut drafts).await {
                Ok(id) => session = id,
                Err(e) => warn(red(&view::clean(&view::error(&e)))),
            },
            // Done beside the visit.
            Outcome::Edit(_)
            | Outcome::Effort
            | Outcome::Model
            | Outcome::Login
            | Outcome::Copy(_)
            | Outcome::StatusLine(_)
            | Outcome::Past
            | Outcome::Rewind
            | Outcome::UndoFile(_)
            | Outcome::Sure(..) => {}
            Outcome::History => match history::choose(app, &conn).await {
                Ok(Some(id)) => session = id,
                Ok(None) => {}
                Err(e) => warn(red(&view::clean(&view::error(&e)))),
            },
            Outcome::Next | Outcome::Previous => {
                let v = crate::sessions::Query::default().list(&conn.link).await?;
                let ids: Vec<&str> = v.iter().filter_map(|s| s["id"].as_str()).collect();
                let i = ids.iter().position(|i| *i == session).unwrap_or(0);
                let n = ids.len().max(1);
                let j = if outcome == Outcome::Next { (i + 1) % n } else { (i + n - 1) % n };
                if let Some(s) = ids.get(j) {
                    session = s.to_string();
                }
            }
            Outcome::Switch(to) => {
                let (host, name) = match to.split_once('/') {
                    Some((h, s)) if h == "local" || app.config.remotes.contains_key(h) => (Some(h), s),
                    _ => (None, to.as_str()),
                };
                let there = match host.filter(|h| *h != place(&conn.kind)) {
                    Some(h) => open_host(app, h).await.map(Some),
                    None => Ok(None),
                };
                match there {
                    Err(e) => warn(red(&view::clean(&view::error(&e)))),
                    Ok(there) => {
                        let at = there.as_ref().unwrap_or(&conn);
                        let found = at.link.get("session.get", json!({"session": name})).await;
                        match &found {
                            Ok(v) => session = v["id"].as_str().unwrap_or("").into(),
                            Err(e) => warn(red(&view::clean(&e.text(view::screen())))),
                        }
                        // Without the session this one is not left either.
                        if let Some(c) = there {
                            let c = if found.is_ok() { std::mem::replace(&mut conn, c) } else { c };
                            c.close().await;
                        }
                    }
                }
            }
            Outcome::Connect(host) => match open_host(app, &host).await {
                Ok(c) => match pick(app, &c, None).await {
                    Ok(id) => {
                        session = id;
                        std::mem::replace(&mut conn, c).close().await;
                    }
                    Err(e) => {
                        warn(red(&view::clean(&view::error(&e))));
                        c.close().await;
                    }
                },
                Err(e) => warn(red(&view::clean(&view::error(&e)))),
            },
            Outcome::Dashboard | Outcome::Switcher => {
                match crate::dash::look(app, &Default::default(), entry.watching, &mut drafts).await {
                    Ok(visited) => covered = visited,
                    Err(e) => warn(red(&view::clean(&view::error(&e)))),
                }
            }
        }
        let same = !covered && host == place(&conn.kind) && before == session;
        leave(&mut entry, &mut drafts, same);
        if same {
            raw = RawMode::enter().ok();
        }
    }
}

async fn open_host(app: &App, host: &str) -> Result<Conn> {
    if host == "local" {
        app.open_daemon(app.identity("terminal")).await
    } else {
        app.open_remote(host, app.identity("terminal")).await
    }
}

/// The session meant by an optional name. Never guesses between several.
pub async fn pick(app: &App, conn: &Conn, name: Option<&str>) -> Result<String> {
    let default = match &conn.kind {
        Kind::Remote(r) => app.config.remotes.get(r).map(|r| r.default_session.clone()).filter(|s| !s.is_empty()),
        _ => None,
    };
    if let Some(n) = name.or(default.as_deref()) {
        let v = conn.link.get("session.get", json!({"session": n})).await?;
        return Ok(v["id"].as_str().unwrap_or_default().into());
    }
    let v = Value::Array(crate::sessions::Query::default().list(&conn.link).await?);
    match v.as_array().map(Vec::as_slice).unwrap_or_default() {
        [] => anyhow::bail!(view::t("err.no_sessions_yet")),
        [one] => Ok(one["id"].as_str().unwrap_or_default().into()),
        _ => anyhow::bail!(view::tf("err.say_which_session", &[("list", &view::sessions(&v))])),
    }
}
