//! Visits of sessions: how one is entered, why it was left, and what of it is
//! left for the next one.
use super::screen::RawMode;
use super::{Proposed, copy, history, models, place, rewind, run, statusline};
use crate::cli::NewSession;
use crate::connect::{App, Conn, Kind};
use crate::markdown::Markdown;
use crate::ops;
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use healix_tui::editor::Text;
use serde_json::{Value, json};
use std::collections::HashMap;

/// How a session is entered.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub readonly: bool,
    pub follow: bool,
    pub takeover: bool,
    pub tail: u64,
    pub since: Option<String>,
    /// Opened from the dashboard, which then does the switching.
    pub dashboard: bool,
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
    /// A request was refused with a question to the person.
    Sure(&'static str, healix_client::proto::RpcError),
    /// The list of earlier sessions.
    History,
    /// The list of models.
    Model,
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

/// Unsent text per session, kept while switching.
pub type Drafts = HashMap<String, Draft>;

#[derive(Default)]
pub struct Draft {
    pub(super) text: Text,
    pub(super) pictures: copy::Pictures,
    /// Set if the person only looked away for a moment.
    pub(super) back: Option<Back>,
}
/// What the terminal already shows of a session.
pub(super) struct Back {
    pub(super) seq: i64,
    pub(super) streamed: String,
    pub(super) partial: String,
    pub(super) md: Markdown,
    pub(super) proposed: Proposed,
    pub(super) steps_hidden: bool,
}

impl Outcome {
    /// Whether it is dealt with quickly and the same conversation goes on.
    pub(super) fn is_aside(&self) -> bool {
        matches!(
            self,
            Self::Edit(_)
                | Self::Model
                | Self::Login
                | Self::Copy(_)
                | Self::StatusLine(_)
                | Self::Past
                | Self::Rewind
                | Self::Sure(..)
        )
    }
}

/// What is done between two visits of the same session. False if the outcome
/// means something else.
pub async fn aside(app: &App, conn: &Conn, session: &str, what: &Outcome, drafts: &mut Drafts) -> bool {
    match what {
        Outcome::Model => models::choose(app, conn, session).await,
        Outcome::Login => models::login(app, conn, session).await,
        Outcome::Copy(answer) => copy::choose_part(app, conn, answer).await,
        Outcome::StatusLine(what) => statusline::change(app, what),
        Outcome::Edit(Edit::Prompt) => {
            // Under the whole id, which `session` need not be.
            let Some(d) = drafts.values_mut().find(|d| d.back.is_some()) else { return true };
            match crate::pick::wait(|| ops::edit(&d.text.text)) {
                Ok(Some(t)) => (d.text.text, d.text.typed) = (t.trim_end().into(), Default::default()),
                Ok(None) => {}
                Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
            }
        }
        Outcome::Edit(what) => edit(app, conn, session, what).await,
        Outcome::Past => {
            let Some((id, d)) = drafts.iter_mut().find(|d| d.1.back.is_some()) else { return true };
            match past(app, id) {
                Ok(Some(t)) => d.text = t,
                Ok(None) => {}
                Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
            }
        }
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
        println!("{}", dim(&app.lang.t("chat.past_none")));
        return Ok(None);
    }
    let mut items: Vec<crate::pick::Item> =
        texts.iter().map(|t| crate::pick::Item::new(view::clean(&t.text).replace(['\n', '\t'], " "), "")).collect();
    let (title, keys) = (app.lang.t("chat.past"), app.lang.t("chat.past_keys"));
    Ok(match crate::pick::wait(|| crate::pick::choose(&title, &keys, &mut items))? {
        crate::pick::Picked::These(i) => i.first().map(|i| texts[*i].clone()),
        _ => None,
    })
}

/// Parameters of a new session in the current directory.
pub async fn create(conn: &Conn, new: &NewSession, name: Option<String>) -> Result<String> {
    let mut p = ops::new_session(new, !matches!(conn.kind, Kind::Remote(_)))?;
    p["name"] = json!(name);
    let v = conn.link.act("session.create", p).await?;
    Ok(v["id"].as_str().unwrap_or_default().into())
}

/// An empty session for the same place and with the same model.
async fn again(conn: &Conn, session: &str, new: &NewSession) -> Result<String> {
    let old = conn.link.get("session.get", json!({"session": session})).await?;
    let mut p = ops::new_session(new, !matches!(conn.kind, Kind::Remote(_)))?;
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

/// Open the editor between two visits of a session.
pub async fn edit(app: &App, conn: &Conn, session: &str, what: &Edit) {
    let r = match what {
        Edit::Summary => ops::edit_summary(&conn.link, session).await,
        Edit::Memory(id) => ops::edit_memory(&conn.link, id).await,
        Edit::Prompt => return,
    };
    match r {
        Ok(v) => println!("{}", dim(&app.lang.t(if v.is_null() { "chat.unchanged" } else { "chat.saved" }))),
        Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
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
        let outcome = run(app, &conn, &session, &entry, &mut drafts).await?;
        drop(raw.take());
        entry = Entry::default();
        if aside(app, &conn, &session, &outcome, &mut drafts).await {
            // What is typed until the conversation is back belongs to it. The
            // terminal would act on some keys itself, such as Ctrl+V.
            raw = RawMode::enter().ok();
            continue;
        }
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
                println!("{}", dim(&app.lang.tf(key, &[("session", &name(&v)), ("command", &cmd)])));
                return Ok(conn);
            }
            Outcome::Ended(m) => {
                eprintln!("{}", yellow(&view::clean(&m)));
                return Ok(conn);
            }
            Outcome::Update => match crate::update::from_chat(app, &conn.kind, &session).await {
                Ok(true) => return Ok(conn),
                Ok(false) => {}
                Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
            },
            Outcome::New(name) => match create(&conn, &new, name).await {
                Ok(id) => session = id,
                Err(e) => eprintln!("{}", red(&view::error(&e))),
            },
            Outcome::Clear => match again(&conn, &session, &new).await {
                Ok(id) => {
                    session = id;
                    println!("\x1b[2J\x1b[H{}", dim(&app.lang.t("chat.new_after_clear")));
                }
                Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
            },
            // Done above.
            Outcome::Edit(_)
            | Outcome::Model
            | Outcome::Login
            | Outcome::Copy(_)
            | Outcome::StatusLine(_)
            | Outcome::Past
            | Outcome::Rewind
            | Outcome::Sure(..) => {}
            Outcome::History => match history::choose(app, &conn).await {
                Ok(Some(id)) => session = id,
                Ok(None) => {}
                Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
            },
            Outcome::Next | Outcome::Previous => {
                let v = conn.link.get("session.list", json!({})).await?;
                let ids: Vec<&str> = v.as_array().into_iter().flatten().filter_map(|s| s["id"].as_str()).collect();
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
                if let Some(h) = host.filter(|h| *h != place(&conn.kind)) {
                    match open_host(app, h).await {
                        Ok(c) => std::mem::replace(&mut conn, c).close().await,
                        Err(e) => {
                            eprintln!("{}", red(&view::clean(&view::error(&e))));
                            continue;
                        }
                    }
                }
                match conn.link.get("session.get", json!({"session": name})).await {
                    Ok(v) => session = v["id"].as_str().unwrap_or("").into(),
                    Err(e) => eprintln!("{}", red(&view::clean(&e.text(view::screen())))),
                }
            }
            Outcome::Connect(host) => match open_host(app, &host).await {
                Ok(c) => match pick(app, &c, None).await {
                    Ok(id) => {
                        session = id;
                        std::mem::replace(&mut conn, c).close().await;
                    }
                    Err(e) => {
                        eprintln!("{}", red(&view::clean(&view::error(&e))));
                        c.close().await;
                    }
                },
                Err(e) => eprintln!("{}", red(&view::clean(&view::error(&e)))),
            },
            Outcome::Dashboard | Outcome::Switcher => {
                crate::dash::open(app, &Default::default()).await?;
            }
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
    let v = conn.link.get("session.list", json!({})).await?;
    let all = v.as_array().cloned().unwrap_or_default();
    match &all[..] {
        [] => anyhow::bail!(view::t("err.no_sessions_yet")),
        [one] => Ok(one["id"].as_str().unwrap_or_default().into()),
        _ => anyhow::bail!(view::tf("err.say_which_session", &[("list", &view::sessions(&v))])),
    }
}
