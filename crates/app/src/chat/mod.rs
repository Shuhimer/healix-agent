//! Interactive client of one session.

mod choice;
mod context;
pub(crate) mod copy;
mod grants;
pub mod history;
mod menu;
pub mod models;
pub mod plan;
mod rewind;
pub(crate) mod screen;
pub mod statusline;
mod steps;

use crate::cli::{NewSession, Op, Slash};
use crate::connect::{App, Conn, Kind};
use crate::events::Printer;
use crate::markdown::Markdown;
use crate::ops::{self, Out};
use crate::view::{self, bold, cyan, dim, green, red, yellow};
use anyhow::Result;
use choice::{Choice, Reply};
use clap::Parser;
use crossterm::event::{Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use healix_client::{Feed, Filter, Link, LinkState};
use healix_core::config::{RemoteConfig, WhileBusy};
use healix_core::text;
use healix_platform::clipboard::{Content, Problem, Put};
use healix_tui::editor::{Action, Attached, Editor, Text};
use menu::{Item, Menu};
use screen::{Live, RawMode, Screen};
use serde_json::{Value, json};
use statusline::StatusLine;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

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
    text: Text,
    pictures: copy::Pictures,
    /// Set if the person only looked away for a moment.
    back: Option<Back>,
}
/// What the terminal already shows of a session.
struct Back {
    seq: i64,
    streamed: String,
    partial: String,
    md: Markdown,
    proposed: Proposed,
    steps_hidden: bool,
}
/// A pasted text longer than this is shown as one word.
const PASTE: (usize, usize) = (8, 1000);
/// How long a pasted path is looked at. After that it is text.
const LOOK: Duration = Duration::from_millis(300);

enum Msg {
    Print(String),
    End(Outcome),
    /// Candidates for the word being completed.
    /// For the word: what Tab found, and what fits while typing.
    Complete(String, Vec<Item>),
    Menu(String, Vec<Item>),
    Refresh(Value),
    /// Names of the commands that people wrote themselves.
    Commands(Vec<(String, String, String)>),
    /// What the clipboard has for this word in the input.
    Clipboard(String, Result<Content, Problem>),
    Copied(String, Result<Put, Problem>),
    /// The prompt that such a command stands for.
    Send(String, copy::Given),
    /// An answer to an approval or question did not arrive.
    Unsent,
    /// A command started with `!` has ended.
    Ran,
    /// The program of the status line has ended.
    Bar(Result<String, String>),
    /// How the running task stands after the connection was lost.
    Task(Value),
    /// The branch that is checked out, for the status line.
    Branch(Option<String>),
}

const HELP: &[(&str, &str)] = &[
    ("/help", "chat.help.help"),
    ("/status", "chat.help.status"),
    ("/model [NAME]", "chat.help.model"),
    ("/clear", "chat.help.clear"),
    ("/resume, /history", "chat.help.resume"),
    ("/compact [FOCUS]", "chat.help.compact"),
    ("/diff", "chat.help.diff"),
    ("/undo", "chat.help.undo"),
    ("/redo", "chat.help.redo"),
    ("/rewind", "chat.help.rewind"),
    ("/plan [TEXT]", "chat.help.plan"),
    ("/permissions [LEVEL]", "chat.help.permissions"),
    ("/login", "chat.help.login"),
    ("/statusline", "chat.help.statusline"),
    ("/init", "chat.help.init"),
    ("/review [WHAT]", "chat.help.review"),
    ("/export [FILE]", "chat.help.export"),
    ("/copy [N]", "chat.help.copy"),
    ("/usage", "chat.help.usage"),
    ("!COMMAND", "chat.help.shell"),
    ("/sessions", "chat.help.sessions"),
    ("/session", "chat.help.session"),
    ("/new [NAME]", "chat.help.new"),
    ("/switch [HOST/]SESSION", "chat.help.switch"),
    ("/attach [HOST/]SESSION", "chat.help.switch"),
    ("/rename NAME or TITLE", "chat.help.rename"),
    ("/fork [NAME]", "chat.help.fork"),
    ("/handoff [TEXT]", "chat.help.handoff"),
    ("/now PROMPT", "chat.help.now"),
    ("/queue PROMPT", "chat.help.queue"),
    ("/branch PROMPT", "chat.help.branch"),
    ("/side PROMPT", "chat.help.side"),
    ("/background PROMPT", "chat.help.background"),
    ("/tasks", "chat.help.tasks"),
    ("/steps", "chat.help.steps"),
    ("/foreground [TASK]", "chat.help.foreground"),
    ("/cancel", "chat.help.cancel"),
    ("/pause", "chat.help.pause"),
    ("/jobs", "chat.help.jobs"),
    ("/logs TASK", "chat.help.logs"),
    ("/clients", "chat.help.clients"),
    ("/control", "chat.help.control"),
    ("/release-control", "chat.help.release"),
    ("/workspace", "chat.help.workspace"),
    ("/context", "chat.help.context"),
    ("/compact show|edit", "chat.help.compact_edit"),
    ("/commands", "chat.help.commands"),
    ("/mcp", "chat.help.mcp"),
    ("/mcp approve|deny NAME", "chat.help.mcp_decide"),
    ("/hooks", "chat.help.hooks"),
    ("/hooks allow|forbid", "chat.help.hooks_decide"),
    ("/a2a", "chat.help.a2a"),
    ("/update", "chat.help.update"),
    ("/approvals", "chat.help.approvals"),
    ("/grants", "chat.help.grants"),
    ("/grants add COMMAND", "chat.help.grants_add"),
    ("/grants withdraw ID", "chat.help.grants_withdraw"),
    ("/monitor …", "chat.help.monitor"),
    ("/schedule …", "chat.help.schedule"),
    ("/incidents", "chat.help.incidents"),
    ("/report KIND", "chat.help.report"),
    ("/tools", "chat.help.tools"),
    ("/skills", "chat.help.skills"),
    ("/agents", "chat.help.agents"),
    ("/memory", "chat.help.files"),
    ("/memory allow|deny FILE", "chat.help.files_decide"),
    ("/memory TEXT", "chat.help.memory"),
    ("/memory add TEXT", "chat.help.memory_add"),
    ("/memory edit|delete ID", "chat.help.memory_edit"),
    ("/remotes", "chat.help.remotes"),
    ("/connect REMOTE", "chat.help.connect"),
    ("/disconnect", "chat.help.disconnect"),
    ("/config", "chat.help.config"),
    ("/doctor", "chat.help.doctor"),
    ("/dashboard", "chat.help.dashboard"),
    ("/detach", "chat.help.detach"),
    ("/exit", "chat.help.exit"),
];

struct Chat<'a> {
    app: &'a App,
    link: Arc<Link>,
    kind: Kind,
    id: String,
    info: Value,
    mode: String,
    follow: bool,
    from_dashboard: bool,
    /// The running task of this session.
    running: Option<(String, Instant)>,
    seen: Printer,
    /// The latest event that was shown.
    seq: i64,
    /// Whether the last line that was printed is empty.
    blank: bool,
    /// The latest thing printed was a result of one line.
    small: bool,
    /// Long texts that stand as a word in the input.
    pastes: Vec<(String, String)>,
    pictures: copy::Pictures,
    /// The keys are listed below the input.
    keys_shown: bool,
    /// Text of the current answer that was already shown.
    streamed: String,
    /// Incomplete last line of it.
    partial: String,
    md: Markdown,
    approvals: VecDeque<Value>,
    question: Option<Value>,
    /// What was being typed when a question or approval interrupted.
    stash: Option<Text>,
    editor: Editor,
    chord: bool,
    asking_switch: bool,
    last_interrupt: Option<Instant>,
    last_esc: Option<Instant>,
    last_clear: Option<Instant>,
    /// Escape in an empty input, which the next one makes going back.
    last_back: Option<Instant>,
    /// The approval that this terminal has decided about.
    decided: Option<String>,
    link_state: LinkState,
    tx: mpsc::UnboundedSender<Msg>,
    finished: Vec<String>,
    /// Name, description and what to write after it.
    commands: Vec<(String, String, String)>,
    menu: Option<Menu>,
    /// The open approval or question as a list.
    choice: Option<Choice>,
    /// What can be approved in advance: the open list, the one that was put
    /// off, and the request that is to hold for longer.
    list: Value,
    put_off: Value,
    longer: Option<Value>,
    offer: Option<grants::Offer>,
    /// The line that was sent last, as far as it was typed.
    by_hand: String,
    /// Where keys without a pause began, and how many they are.
    burst: Option<(usize, usize)>,
    last_key: Option<Instant>,
    /// The same, unless it was Enter.
    last_text: Option<Instant>,
    /// Escape closed the list for this word.
    quiet: bool,
    /// Commands started with `!` that still run.
    shells: usize,
    /// Servers of the project as they were shown, by name.
    proposed: Proposed,
    bar: StatusLine,
    steps: steps::Steps,
}

/// Name and fingerprint. An answer counts for what the person has seen.
type Proposed = Arc<std::sync::Mutex<HashMap<String, Value>>>;
/// Its key for the hooks of the project; no server can have this name.
const HOOKS: &str = "/hooks";
/// Before the name of a file, which could be that of a server.
const FILE: &str = "file ";

/// Files outside the project that the person sees now. Returns the new ones.
fn remember(seen: &Proposed, files: &Value) -> Vec<Value> {
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    let mut new = |f: &&Value| {
        let key = format!("{FILE}{}", f["path"].as_str().unwrap_or(""));
        seen.insert(key, f["fingerprint"].clone()).as_ref() != Some(&f["fingerprint"])
    };
    files.as_array().into_iter().flatten().filter(|f| !f["fingerprint"].is_null()).filter(|f| new(f)).cloned().collect()
}

/// Where a session is, for people: `local/backend`.
pub fn place(kind: &Kind) -> String {
    match kind {
        Kind::Daemon => "local".into(),
        Kind::Standalone => "standalone".into(),
        Kind::Remote(r) => r.clone(),
    }
}
fn environment(app: &App, kind: &Kind) -> Option<String> {
    let e = match kind {
        Kind::Remote(r) => app.config.remotes.get(r).map(|r: &RemoteConfig| r.environment.clone()).unwrap_or_default(),
        _ => app.config.dashboard.local_environment.clone(),
    };
    (!e.is_empty() && e != "local").then(|| e.to_uppercase())
}

/// Attach to a session and interact with it until the person leaves.
pub async fn run(app: &App, conn: &Conn, session: &str, entry: &Entry, drafts: &mut Drafts) -> Result<Outcome> {
    let mode = if entry.follow {
        "follow"
    } else if entry.readonly {
        "read_only"
    } else {
        "interactive"
    };
    let snap = conn
        .link
        .get(
            "session.attach",
            json!({"session": session, "mode": mode, "takeover": entry.takeover, "or_readonly": true, "without_steps": true,
                "tail": if entry.tail == 0 { 200 } else { entry.tail }, "since": entry.since}),
        )
        .await?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let id = snap["session"]["id"].as_str().unwrap_or_default().to_string();
    let history = copy::history(app, &id);
    let mut c = Chat {
        app,
        link: conn.link.clone(),
        kind: conn.kind.clone(),
        info: snap["session"].clone(),
        mode: snap["mode"].as_str().unwrap_or("read_only").into(),
        follow: entry.follow,
        from_dashboard: entry.dashboard,
        running: None,
        seen: Printer::live(columns()).speaking(app.lang),
        seq: snap["seq"].as_i64().unwrap_or(0),
        blank: false,
        small: false,
        pastes: vec![],
        pictures: Default::default(),
        keys_shown: false,
        streamed: String::new(),
        partial: String::new(),
        md: Markdown::new(columns()),
        approvals: snap["approvals"].as_array().cloned().unwrap_or_default().into(),
        question: (!snap["question"].is_null()).then(|| snap["question"].clone()),
        stash: None,
        editor: Editor::with_history(history.clone()),
        chord: false,
        asking_switch: false,
        last_interrupt: None,
        last_esc: None,
        last_clear: None,
        last_back: None,
        decided: None,
        link_state: conn.link.state(),
        tx,
        finished: vec![],
        commands: vec![],
        menu: None,
        choice: None,
        list: Value::Null,
        put_off: Value::Null,
        longer: None,
        offer: None,
        by_hand: String::new(),
        burst: None,
        last_key: None,
        last_text: None,
        quiet: false,
        shells: 0,
        proposed: Default::default(),
        bar: StatusLine::new(app),
        steps: Default::default(),
        id: id.clone(),
    };
    c.steps.set(&snap["steps"]);
    // The events of the snapshot do not tell of steps.
    c.seen.steps = snap["steps"].is_object();
    let mut shown = -1;
    if let Some(d) = drafts.remove(&id) {
        c.pictures = d.pictures;
        if !d.text.text.is_empty() {
            if d.text.typed == Default::default() {
                c.paste(&d.text.text);
                c.editor.with = d.text.with;
            } else {
                c.editor.put(d.text);
            }
        }
        if let Some(b) = d.back {
            shown = b.seq;
            (c.streamed, c.partial, c.md, c.proposed) = (b.streamed, b.partial, b.md, b.proposed);
            c.steps.hidden = b.steps_hidden;
        }
    }
    c.pictures.begin(&snap["pictures"], &history);
    c.set_list(&snap["approval_list"]);
    if shown < 0 {
        c.banner(&snap);
    }
    c.look_around();
    for e in snap["events"].as_array().into_iter().flatten() {
        if let Ok(e) = serde_json::from_value(e.clone()) {
            c.replay(&e, shown);
        }
    }
    c.show_open_plan(&snap["events"]);
    if snap["tasks"].as_array().is_none_or(|t| t.iter().all(|t| !t["finished_at"].is_null())) {
        c.seen.calls.clear();
    }
    if let Some(t) =
        snap["tasks"].as_array().and_then(|t| t.iter().find(|t| t["finished_at"].is_null() && t["state"] != "queued"))
    {
        c.running = Some((t["id"].as_str().unwrap_or("").into(), Instant::now()));
    }
    if !c.approvals.is_empty() && c.mode == "interactive" {
        c.stash();
    }
    let mut feed = c.link.feed(Filter { session: id.clone(), ..Default::default() }, snap["seq"].as_i64().unwrap_or(0));
    let mut state = c.link.watch_state();
    let _raw = RawMode::enter()?;
    let mut keys = healix_tui::input::Input::default();
    let mut screen = Screen::default();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut version = crate::update::found();
    let mut quit = std::pin::pin!(healix_platform::sys::shutdown_signal());
    let outcome = loop {
        c.offer_choice();
        c.offer_grants();
        c.notice();
        let status = c.status();
        let label = c.label();
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let width = usize::from(w.max(20)) - 1;
        if c.seen.width != width {
            c.seen.width = width;
            c.md.width = width;
        }
        let partial = c.above(width, h.into());
        let placeholder = c.t("chat.placeholder");
        let free = c.mode == "interactive" && c.question.is_none() && c.approvals.is_empty() && !c.asking_switch;
        let below = match (&c.choice, &c.menu) {
            (_, None) if c.choosing() && c.offer.is_some() => {
                c.offer.as_ref().map(|o| o.text(app.lang, width, h.into()))
            }
            (Some(l), None) if c.choosing() => {
                let keys = match l {
                    l if l.is_plan() => "chat.plan.keys",
                    l if l.is_approval() => "chat.choice.keys",
                    _ => "chat.choice.answer_keys",
                };
                Some(l.text(&c.t(keys), width))
            }
            (_, Some(m)) => Some(m.text(&c.t("chat.menu"), width, h.into())),
            _ if c.keys_shown => Some(c.keys_text(width)),
            _ => Some(c.footer(width)),
        };
        let below = below.unwrap_or_default();
        let steps = |room| c.steps.rows(room, app.lang);
        let bar = !c.choosing() && c.menu.is_none() && !c.keys_shown;
        screen.draw(
            &std::mem::take(&mut c.finished).join("\n"),
            Some(&Live {
                partial: &partial,
                steps: c.steps_shown().then_some(&steps),
                status: &status,
                label: &label,
                input: &c.editor.buf,
                pos: c.editor.pos,
                below: &below,
                keep_last: bar,
                placeholder: if free { &placeholder } else { "" },
                framed: !(c.choosing() && c.menu.is_none()),
            }),
        )?;
        let asked = Instant::now();
        tokio::select! {
            k = keys.next() => match k {
                Some(Ok(Term::Key(k))) if k.kind != KeyEventKind::Release => {
                    // Whether the key was there before anybody waited for it.
                    let (waited, from) = (asked.elapsed() < Duration::from_millis(1), c.editor.pos);
                    c.keys_shown = k.code == KeyCode::Char('?') && c.editor.buf.is_empty() && !c.choosing()
                        && !c.keys_shown;
                    if c.keys_shown {
                    } else if k.code == KeyCode::Char('l') && k.modifiers.contains(KeyModifiers::CONTROL) {
                        screen.clear()?;
                    } else if let Some(o) = c.key(k) {
                        break o;
                    }
                    c.hurry(k, waited, from);
                    c.tidy();
                    c.last_key = Some(Instant::now());
                    c.last_text = c.last_key.filter(|_| k.code != KeyCode::Enter);
                }
                Some(Ok(Term::Paste(s))) => {
                    c.pictures.send = false;
                    if c.choosing() && (!c.approvals.is_empty() || c.offer.is_some()) {
                        c.keep(&s);
                    } else {
                        c.paste(&s);
                    }
                    c.menu = None;
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => break Outcome::Ended(e.to_string()),
                None => break Outcome::Detached,
            },
            f = feed.recv() => {
                match f {
                    Some(Feed::Event(e)) => {
                        c.seq = c.seq.max(e.seq);
                        c.event(&e);
                        // Draw a burst once.
                        while let Ok(Feed::Event(e)) = feed.try_recv() {
                            c.seq = c.seq.max(e.seq);
                            c.event(&e);
                            if c.finished.len() > 200 { break; }
                        }
                    }
                    Some(Feed::Interrupted(_)) => {}
                    Some(Feed::Resumed) => c.look_again(),
                    Some(Feed::Ended(m)) => break Outcome::Ended(m),
                    None => break Outcome::Ended(view::t("chat.connection_closed")),
                }
                if c.info["state"] == "deleted" {
                    break Outcome::Ended(view::t("chat.session_deleted"));
                }
            }
            m = rx.recv() => match m {
                Some(Msg::Print(t)) => {
                    if t.contains('\n') {
                        c.gap();
                    }
                    c.print(t);
                }
                Some(Msg::End(o)) => break o,
                Some(Msg::Complete(word, v)) => c.offer(word, v),
                // An answer for what was typed before is of no use any more.
                Some(Msg::Menu(word, v)) => if word == c.editor.word() && !c.quiet { c.menu = Menu::new(word, v) },
                Some(Msg::Refresh(v)) => c.info = v,
                Some(Msg::Commands(v)) => c.commands = v,
                Some(Msg::Clipboard(word, r)) => {
                    c.clipboard_read(word, r);
                    if c.is_ready() && let Some(o) = c.key(KeyEvent::from(KeyCode::Enter)) {
                        break o;
                    }
                }
                Some(Msg::Copied(what, r)) => {
                    healix_tui::clip::finish(&r);
                    let m = healix_tui::clip::told(app.lang, &r, &what);
                    c.print(if r.is_ok() { dim(&m) } else { yellow(&m) });
                }
                Some(Msg::Send(p, given)) => {
                    c.give(given);
                    c.by_hand.clear();
                    c.send(&p, app.config.execution.while_busy == WhileBusy::Join);
                }
                Some(Msg::Unsent) => {
                    if let Some(l) = &mut c.choice { l.sent = false }
                    if let Some(o) = &mut c.offer { o.sent = false }
                }
                Some(Msg::Branch(b)) => c.branch_read(b),
                Some(Msg::Bar(r)) => c.program_ended(r),
                Some(Msg::Task(t)) => c.task_is(t),
                Some(Msg::Ran) => c.shells = c.shells.saturating_sub(1),
                None => break Outcome::Detached,
            },
            _ = state.changed() => {
                let s = state.borrow_and_update().clone();
                if s.is_live() != c.link_state.is_live() {
                    let m = if s.is_live() { green(&app.lang.t("chat.reconnected")) } else { yellow(&app.lang.t("chat.connection_lost")) };
                    c.print(m);
                    for n in c.link.take_notices() { c.print(yellow(&n)); }
                }
                c.link_state = s;
            }
            Ok(()) = version.changed() => {
                version.mark_unchanged();
                if let Some(v) = crate::update::news() {
                    c.print(yellow(&app.lang.tf("update.in_chat", &[("version", &v)])));
                }
            }
            () = tokio::time::sleep_until(c.bar.due().unwrap_or_else(Instant::now).into()), if c.bar.due().is_some() => {
                c.run_program();
            }
            _ = tick.tick(), if c.running.is_some() || !c.link_state.is_live() => {}
            // The terminal was closed or the program was asked to end.
            _ = &mut quit => break Outcome::Exit,
        }
    };
    screen.draw(&std::mem::take(&mut c.finished).join("\n"), None)?;
    c.bar.stop().await;
    c.stop_reading();
    let mut text = c.stash.take().unwrap_or_else(|| c.editor.take());
    let whole = if text.text.trim().is_empty() { String::new() } else { c.unpaste(&text.text) };
    if whole != text.text {
        (text.text, text.typed) = (whole, Default::default());
    }
    let back = outcome.is_aside().then(|| Back {
        seq: c.seq,
        streamed: std::mem::take(&mut c.streamed),
        partial: std::mem::take(&mut c.partial),
        md: std::mem::take(&mut c.md),
        proposed: c.proposed.clone(),
        steps_hidden: c.steps.hidden,
    });
    if !text.text.is_empty() || back.is_some() {
        drafts.insert(id.clone(), Draft { text, pictures: c.pictures, back });
    }
    if !matches!(outcome, Outcome::Ended(_)) {
        let _ =
            tokio::time::timeout(Duration::from_secs(2), c.link.get("session.detach", json!({"session": id}))).await;
    }
    Ok(outcome)
}

impl Outcome {
    /// Whether it is dealt with quickly and the same conversation goes on.
    fn is_aside(&self) -> bool {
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

/// Columns for text of this terminal.
fn columns() -> usize {
    view::width() - 1
}

impl Chat<'_> {
    /// An empty line before a new block, but never two.
    fn gap(&mut self) {
        if !self.blank {
            self.print(String::new());
        }
    }
    /// What stands above the input: a request, calls that run, unfinished text.
    fn above(&self, width: usize, height: usize) -> String {
        if let Some(a) = self.approvals.front() {
            let (what, about) = crate::show::request(a, width, self.app.lang);
            let about: Vec<&str> = about.lines().collect();
            let rows = screen::wrap(&what, width);
            let room = height.saturating_sub(about.len() + 9).max(3);
            let mut out = vec![String::new()];
            if rows.len() > room {
                out.extend(rows.iter().take(room - 1).cloned());
                let more = format!("… +{} · {}", rows.len() + 1 - room, self.t("chat.expand_hint"));
                out.push(format!("\u{1b}[0m{}", yellow(&more)));
            } else {
                out.extend(rows);
            }
            out.extend(about.iter().map(|l| l.to_string()));
            return if view::color() { out.join("\n") } else { text::strip_ansi(&out.join("\n")) };
        }
        let mut out = vec![];
        if !self.partial.is_empty() {
            out.push(self.md.unfinished(&self.partial));
        }
        let calls = &self.seen.calls;
        if !calls.is_empty() {
            if !self.blank || !out.is_empty() {
                out.push(String::new());
            }
            let room = if height < 20 { 1 } else { 3 };
            out.extend(calls.iter().take(room).map(|c| c.live(width)));
            if calls.len() > room {
                out.push(dim(&format!("  … +{}", calls.len() - room)));
            }
        }
        out.join("\n")
    }
    fn keys_text(&self, width: usize) -> String {
        const KEYS: [&str; 15] = [
            "slash", "newline", "esc", "mode", "expand", "steps", "past", "history", "editor", "picture", "shell",
            "cancel", "leave", "chord", "redraw",
        ];
        let rows: Vec<String> = KEYS.iter().map(|k| self.t(&format!("chat.key.{k}"))).collect();
        let rows: Vec<(&str, &str)> = rows.iter().map(|r| r.split_once('|').unwrap_or((r, ""))).collect();
        let wide = rows.iter().map(|r| text::width(r.0)).max().unwrap_or(0);
        let line = |r: &(&str, &str)| {
            if width < wide + 20 {
                return dim(&text::fit(&format!("  {}: {}", r.0, r.1), width));
            }
            format!("  {}  {}", cyan(&text::pad(r.0, wide)), dim(&text::fit(r.1, width - wide - 4)))
        };
        rows.iter().map(line).collect::<Vec<_>>().join("\n")
    }
    /// Put text at the cursor; a long one stands there as a word.
    fn paste(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        // Terminals paste the path of a file that is dropped on them.
        if !matches!(self.kind, Kind::Remote(_))
            && self.question.is_none()
            && !self.editor.buf.starts_with(['/', '!'])
            && let Some(m) = dropped(&s, healix_agent::image::is_image)
        {
            let apart = self.editor.buf[..self.editor.pos].chars().next_back().is_some_and(|c| !c.is_whitespace());
            return self.editor.insert(&format!("{}{m}", if apart { " " } else { "" }));
        }
        let lines = s.lines().count();
        if lines <= PASTE.0 && s.len() <= PASTE.1 {
            return self.editor.insert(&s);
        }
        let word = format!("[Pasted text #{} +{lines} lines]", self.pastes.len() + 1);
        self.editor.insert(&word);
        self.pastes.push((word, s));
    }
    /// The text as it was pasted.
    fn unpaste(&self, s: &str) -> String {
        self.pastes.iter().fold(s.to_string(), |s, (word, all)| s.replace(word.as_str(), all))
    }

    fn t(&self, key: &str) -> String {
        self.app.lang.t(key)
    }
    fn print(&mut self, s: String) {
        self.blank = s.is_empty() || s.ends_with('\n');
        self.small = false;
        self.finished.push(s);
    }

    fn banner(&mut self, snap: &Value) {
        let s = snap["session"].clone();
        let h = self.link.hello();
        let env =
            environment(self.app, &self.kind).map(|e| format!("  {}", red(&format!("[{e}]")))).unwrap_or_default();
        self.print(format!(
            "{} {}  {}/{}{env}",
            bold(healix_core::brand::DISPLAY_NAME),
            dim(&view::versions(
                self.app.lang,
                matches!(self.kind, Kind::Remote(_)),
                healix_core::brand::VERSION,
                &h.version
            )),
            cyan(&place(&self.kind)),
            bold(&view::cell(&s["name"])),
        ));
        if s["title"].as_str().is_some_and(|t| !t.is_empty() && s["title"] != s["name"]) {
            self.print(view::cell(&s["title"]));
        }
        let mut about = vec![view::cell(&s["model"]), self.workspace()];
        // On another computer it matters where and as whom.
        if matches!(self.kind, Kind::Remote(_)) {
            about.push(format!("{}@{}", view::clean(&h.user), view::clean(&h.hostname)));
        }
        self.print(dim(&about.join(" · ")));
        if matches!(self.kind, Kind::Daemon) && crate::update::newer(healix_core::brand::VERSION, &h.version) {
            let n = self.app.lang.tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)]);
            self.print(yellow(&n));
        }
        if self.mode != "interactive" {
            let who = snap["controller"].as_str().map(|c| format!(" — {}", view::clean(c))).unwrap_or_default();
            self.print(yellow(&format!(
                "{}{who}",
                self.t(if self.follow { "chat.following" } else { "chat.read_only" })
            )));
        }
        self.print(dim(&self.t("chat.hint")));
    }
    /// The directory of the session, short if it is under home.
    fn workspace(&self) -> String {
        let w = view::cell(&self.info["workspace"]);
        if matches!(self.kind, Kind::Remote(_)) {
            return w;
        }
        let home = healix_core::settings::expand_home("~").to_string_lossy().into_owned();
        match w.strip_prefix(&home) {
            Some(r) if home.len() > 1 && (r.is_empty() || r.starts_with(['/', '\\'])) => format!("~{r}"),
            _ => w,
        }
    }

    /// Fetch what is good to know but nothing to wait for.
    fn look_around(&self) {
        let (link, tx, me) = (self.link.clone(), self.tx.clone(), json!({"session": self.id}));
        if self.can("commands") {
            let (link, tx, me) = (link.clone(), tx.clone(), me.clone());
            tokio::spawn(async move {
                let v = link.get("command.list", me).await.unwrap_or_default();
                let names = v["commands"].as_array().into_iter().flatten();
                let _ = tx.send(Msg::Commands(
                    names
                        .map(view::command)
                        .map(|c| (view::cell(&c["name"]), view::cell(&c["description"]), view::cell(&c["hint"])))
                        .collect(),
                ));
            });
        }
        if self.can("hooks") && self.mode == "interactive" {
            let (link, me, tx, l) = (link.clone(), me.clone(), tx.clone(), self.app.lang);
            tokio::spawn(async move {
                let v = link.get("hooks.list", me).await.unwrap_or_default();
                if let Some(state @ ("unapproved" | "changed")) = v["project"]["state"].as_str() {
                    let guard = if v["project"]["guard"] == true { l.t("hooks.guard") } else { String::new() };
                    let text = format!("{} {guard}", l.t(&format!("hooks.chat.{state}")));
                    let _ = tx.send(Msg::Print(yellow(text.trim())));
                }
            });
        }
        if self.can("instructions") && self.mode == "interactive" {
            let (link, tx, me) = (link.clone(), tx.clone(), me.clone());
            let (seen, lang) = (self.proposed.clone(), self.app.lang);
            tokio::spawn(async move {
                let v = link.get("instruction.list", me).await.unwrap_or_default();
                let new = remember(&seen, &v);
                for f in new.iter().filter(|f| f["why"] == "outside") {
                    let cell = |k: &str| view::cell(&f[k]);
                    // Without another file, a link itself leads outside.
                    let from = cell(if f["from"].is_null() { "path" } else { "from" });
                    let of = [("from", &*from), ("path", &*cell("path")), ("target", &*cell("target"))];
                    let _ = tx.send(Msg::Print(yellow(&lang.tf("files.waiting", &of))));
                }
            });
        }
        if self.can("mcp") && self.mode == "interactive" {
            let (seen, lang) = (self.proposed.clone(), self.app.lang);
            tokio::spawn(async move {
                let v = link.get("mcp.list", me).await.unwrap_or_default();
                for s in v.as_array().into_iter().flatten().filter(|s| s["state"] == "unapproved") {
                    let name = s["server"].as_str().unwrap_or("").to_string();
                    let t = lang.tf(
                        "chat.mcp_waiting",
                        &[("name", &view::cell(&s["server"])), ("target", &view::cell(&s["target"]))],
                    );
                    let old = seen.lock().unwrap_or_else(|e| e.into_inner()).insert(name, s["fingerprint"].clone());
                    if old.as_ref() != Some(&s["fingerprint"]) {
                        let _ = tx.send(Msg::Print(yellow(&t)));
                    }
                }
            });
        }
    }

    fn status(&self) -> String {
        if self.chord {
            return yellow(&self.t("chat.chord"));
        }
        if !self.link_state.is_live() {
            let why = match &self.link_state {
                LinkState::Reconnecting { attempt, reason, .. } => format!("{attempt}: {}", text::fit(reason, 60)),
                LinkState::Failed { reason, .. } => text::fit(reason, 60),
                _ => String::new(),
            };
            return yellow(&format!("{} {why}", self.t("chat.reconnecting")));
        }
        if self.is_reading() {
            return dim(&self.t("clip.reading"));
        }
        let i = &self.info;
        // The list says what the keys do.
        if self.choosing() {
            return String::new();
        }
        if let Some((_, since)) = &self.running {
            const SPIN: [&str; 4] = ["◐", "◓", "◑", "◒"];
            let frame = (since.elapsed().as_millis() / 250 % 4) as usize;
            let state = i["state"].as_str().unwrap_or("");
            let doing = match i["activity"].as_str() {
                _ if state.starts_with("waiting") => state,
                _ if !self.streamed.is_empty() => "writing",
                Some(a) if !a.is_empty() => a,
                _ => "running",
            };
            let key = format!("chat.doing.{doing}");
            // An activity that this version does not know has no text.
            let name = Some(self.t(&key)).filter(|t| *t != key).unwrap_or_else(|| view::clean(doing).replace('_', " "));
            let mut out = cyan(&format!("{} {name}…", SPIN[frame]));
            let took = view::secs(since.elapsed().as_secs() as i64);
            out.push_str(&dim(&if self.mode == "interactive" {
                format!(" ({took} · {})", self.t("chat.interrupt_hint"))
            } else {
                format!(" ({took})")
            }));
            return out;
        }
        if self.clearing() {
            dim(&self.t("chat.esc_clears"))
        } else if self.going_back() {
            dim(&self.t("chat.esc_rewinds"))
        } else {
            String::new()
        }
    }
    fn going_back(&self) -> bool {
        self.last_back.is_some_and(|t| t.elapsed() < Duration::from_secs(2))
    }
    /// Escape was pressed once and would clear the input.
    fn clearing(&self) -> bool {
        !self.editor.buf.is_empty() && self.last_clear.is_some_and(|t| t.elapsed() < Duration::from_secs(2))
    }

    fn label(&self) -> String {
        if self.asking_switch {
            return yellow(&self.t("chat.switch_to"));
        }
        if self.mode != "interactive" {
            return dim("(ro) ");
        }
        if !self.approvals.is_empty() {
            return yellow(&self.t("chat.approve_prompt"));
        }
        if self.question.is_some() {
            return yellow(&self.t("chat.answer_prompt"));
        }
        match environment(self.app, &self.kind) {
            Some(e) if e == "PRODUCTION" => format!("{} {} ", red(&place(&self.kind)), cyan("›")),
            _ => format!("{} ", cyan("›")),
        }
    }

    // ---- events ----

    /// Print what an event tells, apart from what came before.
    fn show(&mut self, e: &healix_client::Event) {
        let was_small = self.small;
        let Some(t) = self.seen.event(e) else { return };
        let result = matches!(e.kind.as_str(), "tool.completed" | "tool.failed");
        let block = result || matches!(e.kind.as_str(), "message.user" | "message.assistant" | "input.requested");
        // Short results in a row stay together.
        if block && !(result && was_small && self.seen.small) {
            self.gap();
        }
        self.print(t);
        self.small = result && self.seen.small;
    }

    fn replay(&mut self, e: &healix_client::Event, shown: i64) {
        match e.kind.as_str() {
            // These are shown again from the current state if still open.
            "approval.requested" | "grants.proposed" | "usage" | "message.delta" => {}
            k if k.starts_with("client.") => {}
            // It is already there, but calls that began then may still run.
            _ if e.seq <= shown => {
                self.seen.event(e);
            }
            "message.assistant" | "context.rewound" => self.event(e),
            _ => self.show(e),
        }
    }

    /// The end of the work may have been told while nobody was connected, and
    /// not be stored. Everything stored comes by itself, and gets a moment to.
    fn look_again(&self) {
        let Some((id, _)) = self.running.clone() else { return };
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Ok(t) = link.get("task.get", json!({"id": id})).await {
                let _ = tx.send(Msg::Task(t));
            }
        });
    }
    fn task_is(&mut self, t: Value) {
        let kind = match t["state"].as_str() {
            Some("completed") => "task.completed",
            Some("failed" | "interrupted") => "task.failed",
            Some("cancelled") => "task.progress",
            _ => return,
        };
        if self.running.as_ref().is_some_and(|(id, _)| t["id"] == id.as_str()) {
            let (at, session) = (healix_core::now(), self.id.clone());
            self.event(&healix_client::Event { seq: 0, at, kind: kind.into(), session, task: None, payload: t, v: 1 });
        }
    }

    fn event(&mut self, e: &healix_client::Event) {
        let p = &e.payload;
        let id = p["id"].as_str().unwrap_or("");
        match e.kind.as_str() {
            "message.delta" => {
                let t = view::clean(p["text"].as_str().unwrap_or(""));
                if self.streamed.is_empty() && !t.is_empty() {
                    self.gap();
                }
                self.streamed.push_str(&t);
                self.partial.push_str(&t);
                while let Some(i) = self.partial.find('\n') {
                    let l: String = self.partial.drain(..=i).collect();
                    if let Some(l) = self.md.line(l.trim_end_matches('\n')) {
                        self.print(l);
                    }
                }
                return;
            }
            "message.assistant" => {
                let full = view::clean(p["text"].as_str().unwrap_or(""));
                // Anything lost during a reconnect is completed from the full text.
                let rest = match full.strip_prefix(self.streamed.as_str()) {
                    Some(r) => format!("{}{r}", self.partial),
                    None if self.streamed.starts_with(full.as_str()) => self.partial.clone(),
                    None => full,
                };
                if self.streamed.is_empty() {
                    self.gap();
                }
                self.partial.clear();
                for l in rest.lines() {
                    if let Some(l) = self.md.line(l) {
                        self.print(l);
                    }
                }
                if let Some(l) = self.md.finish() {
                    self.print(l);
                }
                self.md = Markdown::new(self.seen.width);
                self.streamed.clear();
                return;
            }
            "message.reset" => {
                self.partial.clear();
                self.streamed.clear();
                self.md = Markdown::new(self.seen.width);
            }
            "context.rewound" => {
                let t = rewind::told(self.app, p);
                self.gap();
                self.print(t);
                if p["conversation"] == true {
                    // Not known before the next request.
                    self.info["context_tokens"] = Value::Null;
                }
                return;
            }
            "steps.changed" => self.steps.set(p),
            "usage" => {
                self.info["context_tokens"] = p["context_tokens"].clone();
                self.info["context_window"] = p["context_window"].clone();
            }
            "tool.started" => {
                self.info["activity"] = p["activity"].clone();
                self.info["tool"] = p["tool"].clone();
            }
            "tool.completed" | "tool.failed" => {
                self.info["activity"] = json!("waiting_for_model");
                self.info["tool"] = json!("");
            }
            "message.user" => self.others_wrote(p["text"].as_str().unwrap_or("")),
            "grants.proposed" => return self.set_list(p),
            "grants.answered" if self.list["id"] == p["id"] => self.list = Value::Null,
            "approval.requested" => {
                self.off_list(&p["id"]);
                if self.approvals.iter().all(|a| a["id"] != p["id"]) {
                    self.approvals.push_back(p.clone());
                    if self.approvals.len() == 1 && self.mode == "interactive" {
                        self.stash();
                    }
                }
                return;
            }
            "approval.resolved" => {
                self.off_list(&p["id"]);
                let first = self.approvals.front().is_some_and(|a| a["id"] == p["id"]);
                self.approvals.retain(|a| a["id"] != p["id"]);
                if first {
                    self.unstash();
                    if !self.approvals.is_empty() && self.mode == "interactive" {
                        self.stash();
                    }
                }
                // The person who just decided knows; the call follows.
                let mine = self.decided.as_deref() == p["id"].as_str();
                if p["status"] == "approved" || p["status"] == "settled" {
                    if !mine {
                        let what = view::cell(&p["context"]["summary"]);
                        let who = view::cell(&p["decided_by"]);
                        let t = self.app.lang.tf("chat.approved_by", &[("who", &who), ("what", &what)]);
                        self.print(dim(&t));
                    }
                    return;
                }
            }
            "input.requested" => {
                self.question = Some(p.clone());
                self.stash();
            }
            "input.resolved" => {
                self.question = None;
                self.unstash();
            }
            "client.control" => {
                let mine = p["client"] == self.link.client_id();
                if mine {
                    self.mode = "interactive".into();
                } else if !p["controller"].is_null() && self.mode == "interactive" {
                    self.mode = "read_only".into();
                    let m = self.t("chat.lost_control");
                    self.print(yellow(&m));
                }
            }
            k if k.starts_with("session.") => {
                if p["id"] == self.id.as_str() {
                    let (u, w) = (self.info["context_tokens"].clone(), self.info["context_window"].clone());
                    self.info = p.clone();
                    if self.info["context_tokens"].is_null() {
                        self.info["context_tokens"] = u;
                        self.info["context_window"] = w;
                    }
                }
            }
            k if k.starts_with("task.") => {
                let active =
                    matches!(p["state"].as_str(), Some("running" | "waiting_for_input" | "waiting_for_approval"));
                match (&self.running, active) {
                    (None, true) => self.running = Some((id.into(), Instant::now())),
                    (Some((r, _)), false) if r == id => {
                        self.running = None;
                        self.question = None;
                        if !self.partial.is_empty() {
                            let l = std::mem::take(&mut self.partial);
                            let l = self.md.line(&l);
                            l.into_iter().for_each(|l| self.print(l));
                        }
                        let l = self.md.finish();
                        l.into_iter().for_each(|l| self.print(l));
                        self.md = Markdown::new(self.seen.width);
                        for t in self.seen.abandon() {
                            self.gap();
                            self.print(t);
                        }
                        self.streamed.clear();
                        self.end_steps(p["state"] == "completed");
                        self.unstash();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        self.show(e);
    }

    /// Everything about the open request, or the latest shortened result, then
    /// the one before.
    fn expand(&mut self) {
        let t = match self.approvals.front() {
            Some(a) => {
                Some(format!("{}\n{}", yellow(&self.t("chat.approval_required")), view::approval(a, self.app.lang)))
            }
            None => self.seen.full.pop(),
        };
        let t = t.unwrap_or_else(|| dim(&self.t("chat.expand_none")));
        self.gap();
        self.print(t);
    }
    /// Set typed text aside, so that it is never taken for an answer.
    fn stash(&mut self) {
        self.menu = None;
        if self.stash.is_none() {
            self.stash = Some(self.editor.take());
        }
    }
    fn unstash(&mut self) {
        if let Some(s) = self.stash.take() {
            self.editor.put(s);
        }
    }

    // ---- input ----

    fn key(&mut self, k: KeyEvent) -> Option<Outcome> {
        let back = self.going_back();
        self.last_back = None;
        self.pictures.send = false;
        if self.chord {
            self.chord = false;
            return match k.code {
                KeyCode::Char('d') => self.leave(Outcome::Detached),
                KeyCode::Char('n') => self.leave(Outcome::Next),
                KeyCode::Char('p') => self.leave(Outcome::Previous),
                KeyCode::Char('c') => self.leave(Outcome::New(None)),
                KeyCode::Char('o') => self.leave(Outcome::Dashboard),
                KeyCode::Char('s') if self.from_dashboard => self.leave(Outcome::Switcher),
                KeyCode::Char('s') => {
                    self.asking_switch = true;
                    self.stash();
                    self.op(Slash::try_parse_from(["session", "list"]).ok()?.op);
                    None
                }
                _ => None,
            };
        }
        if k.code == KeyCode::Char('b') && k.modifiers == KeyModifiers::CONTROL {
            self.chord = true;
            return None;
        }
        if self.asking_switch && k.code == KeyCode::Esc {
            self.asking_switch = false;
            self.unstash();
            return None;
        }
        if k.code == KeyCode::BackTab || k.code == KeyCode::Tab && k.modifiers.contains(KeyModifiers::SHIFT) {
            self.next_mode();
            return None;
        }
        if k.modifiers == KeyModifiers::CONTROL && !self.asking_switch {
            match k.code {
                KeyCode::Char('o') => {
                    self.expand();
                    return None;
                }
                KeyCode::Char('t') => {
                    self.toggle_steps();
                    return None;
                }
                // They put a text into the input, which a request has emptied.
                KeyCode::Char('r') if self.approvals.is_empty() => return Some(Outcome::Past),
                KeyCode::Char('g') if self.approvals.is_empty() => return Some(Outcome::Edit(Edit::Prompt)),
                _ => {}
            }
        }
        if copy::is_key(&k) && !self.asking_switch {
            self.read_clipboard();
            return None;
        }
        if self.choosing() && self.choose(k) {
            return None;
        }
        // What the clipboard has belongs to this prompt. It comes soon.
        let newline = KeyModifiers::ALT | KeyModifiers::SHIFT;
        if k.code == KeyCode::Enter && !k.modifiers.intersects(newline) && self.is_incomplete() {
            self.pictures.send = true;
            return None;
        }
        // What was typed stays, a list is closed first.
        if k.code == KeyCode::Esc && self.menu.is_none() {
            if self.busy() && self.last_esc.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                self.last_esc = Some(Instant::now());
                self.stop_turn();
            } else if !self.busy() && !self.editor.buf.is_empty() {
                // Not by impatient repeating of what stopped the work.
                let recent = self.last_esc.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                if self.clearing() {
                    self.stop_reading();
                    let s = self.editor.take();
                    // The arrow brings it back.
                    self.editor.remember(s);
                    self.last_clear = None;
                } else if !recent {
                    self.last_clear = Some(Instant::now());
                }
            } else if self.may_rewind() && self.last_esc.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                if back {
                    return Some(Outcome::Rewind);
                }
                self.last_back = Some(Instant::now());
            }
            return None;
        }
        let plain = !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        if let Some(m) = &mut self.menu {
            let ctrl = k.modifiers == KeyModifiers::CONTROL;
            match k.code {
                KeyCode::Up if plain => {
                    m.step(false);
                    return None;
                }
                KeyCode::Down if plain => {
                    m.step(true);
                    return None;
                }
                KeyCode::Char('p') if ctrl => {
                    m.step(false);
                    return None;
                }
                KeyCode::Char('n') if ctrl => {
                    m.step(true);
                    return None;
                }
                KeyCode::Tab => {
                    self.take();
                    return None;
                }
                KeyCode::Esc => {
                    self.quiet = true;
                    self.menu = None;
                    return None;
                }
                // The whole name was typed: send it as it is.
                KeyCode::Enter if plain && m.word == m.current().insert.trim_end() => {}
                KeyCode::Enter if plain && !self.take() => return None,
                _ => {}
            }
        }
        if self.delete_word(k) {
            return None;
        }
        let action = self.editor.key(k);
        match k.code {
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete => self.suggest(),
            KeyCode::Tab => {}
            _ => self.menu = None,
        }
        match action {
            Action::None | Action::Clear => None,
            Action::Complete => {
                self.complete();
                None
            }
            Action::Eof => self.leave(Outcome::Detached),
            Action::Interrupt => self.interrupt(),
            Action::Submit(s) => self.submit(s),
        }
    }

    /// Nothing runs or waits for an answer, and this terminal has control.
    fn may_rewind(&self) -> bool {
        let open = self.asking_switch || self.question.is_some() || !self.approvals.is_empty();
        self.mode == "interactive" && !self.busy() && !open && self.can("rewind")
    }

    /// Leaving a daemon never stops work. A standalone process takes its work
    /// with it, so that needs to be said twice.
    fn leave(&mut self, o: Outcome) -> Option<Outcome> {
        if self.kind == Kind::Standalone && self.running.is_some() {
            if self.last_interrupt.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
                return Some(o);
            }
            self.last_interrupt = Some(Instant::now());
            let m = self.t("chat.standalone_leave");
            self.print(yellow(&m));
            return None;
        }
        Some(o)
    }

    // ---- choosing ----

    /// Bring the list in line with what is open.
    fn offer_choice(&mut self) {
        let approval = self.approvals.front();
        let open = approval.or(self.question.as_ref()).filter(|_| self.mode == "interactive");
        let Some(open) = open else {
            self.choice = None;
            return;
        };
        if self.choice.as_ref().is_none_or(|c| open["id"] != c.id.as_str()) {
            self.choice = match approval {
                Some(a) => Some(Choice::approval(a, |k| self.app.lang.t(k))),
                None => plan::choice(open, self.typing(), |k| self.app.lang.t(k)).or_else(|| Choice::question(open)),
            };
        }
    }
    /// The list is shown and takes the keys, unless something is being typed.
    fn choosing(&self) -> bool {
        (self.choice.is_some() || self.offer.is_some()) && !self.asking_switch && self.editor.buf.is_empty()
    }
    /// Text that was on its way when an approval appeared.
    fn keep(&mut self, s: &str) {
        self.stash.get_or_insert_default().push(s);
    }
    /// Whether the list took the key.
    fn choose(&mut self, k: KeyEvent) -> bool {
        if self.offer.is_some() {
            return self.choose_grants(k);
        }
        let Some(c) = &mut self.choice else { return false };
        let (approval, plan) = (c.is_approval(), c.is_plan());
        let command = k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let meant = c.meant(self.last_key);
        match k.code {
            _ if command => return false,
            KeyCode::Esc if approval => return self.reply(Reply::Deny),
            KeyCode::Esc if plan => return self.reply(Reply::Plan("no")),
            KeyCode::Char(ch) if plan && meant && ch.is_ascii_digit() => c.letter(ch),
            KeyCode::Up => c.step(false),
            KeyCode::Down | KeyCode::Tab => c.step(true),
            KeyCode::Enter if meant => {
                let r = c.rows[c.at].1.clone();
                return self.reply(r);
            }
            KeyCode::Enter => {}
            // Commands work meanwhile; any other text answers a question.
            KeyCode::Char('/') if meant => return false,
            KeyCode::Char(ch) if approval && meant => c.letter(ch),
            KeyCode::Char(ch) if approval => self.keep(&ch.to_string()),
            KeyCode::Backspace if approval && !meant => {
                if let Some(s) = &mut self.stash {
                    s.pop();
                }
            }
            _ => return approval,
        }
        true
    }
    fn reply(&mut self, r: Reply) -> bool {
        if r == Reply::Longer {
            self.longer = self.approvals.front().map(|a| a["id"].clone());
            return true;
        }
        let Some(c) = self.choice.as_mut().filter(|c| !c.sent) else { return true };
        c.sent = true;
        let (method, p) = match (&r, self.approvals.front(), &self.question) {
            (Reply::Answer(text), _, Some(q)) => {
                let p = json!({"session": self.id, "question": q["id"], "text": text});
                let line = format!("  {} {}", cyan("›"), view::clean(text));
                self.print(line);
                ("question.answer", p)
            }
            (Reply::Plan(a), _, Some(q)) => ("plan.answer", plan::answer(&self.id, q, a, "")),
            // Bound to the request that was shown.
            (_, Some(a), _) => {
                self.decided = a["id"].as_str().map(String::from);
                let decision = if r == Reply::Deny { "deny" } else { "approve" };
                let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": decision,
                    "remember": r == Reply::Always});
                ("approval.resolve", p)
            }
            _ => return true,
        };
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            if let Err(e) = link.act(method, p).await {
                let _ = tx.send(Msg::Print(red(&view::clean(&e.text(view::screen())))));
                let _ = tx.send(Msg::Unsent);
            }
        });
        true
    }

    /// Ask, accept edits, plan, and from the start.
    fn next_mode(&mut self) {
        if self.mode != "interactive" {
            let m = self.t("chat.need_control");
            self.print(yellow(&m));
            return;
        }
        let edits = self.info["accept_edits"] == true;
        let asks = self.info["permission"] == "interactive" && !edits && self.can("accept_edits");
        if self.can("plan") && !asks && !self.plans() && self.info["permission"] != "read_only" {
            return self.call_mode(json!({"session": self.id, "planning": true}));
        }
        let (permission, edits) = match self.info["permission"].as_str() {
            Some("interactive") if !edits && self.can("accept_edits") => ("interactive", true),
            Some("read_only") => ("interactive", false),
            _ => ("read_only", false),
        };
        self.set_mode(permission, edits);
    }
    fn set_mode(&self, permission: &str, edits: bool) {
        self.call_mode(json!({"session": self.id, "permission": permission, "accept_edits": edits}));
    }
    fn call_mode(&self, p: Value) {
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            let _ = tx.send(match link.act("session.update", p).await {
                Ok(v) => Msg::Refresh(v),
                Err(e) => Msg::Print(red(&view::clean(&e.text(view::screen())))),
            });
        });
    }

    /// Whether something runs that this terminal may stop.
    fn busy(&self) -> bool {
        (self.running.is_some() || self.shells > 0) && self.mode == "interactive"
    }
    fn stop_turn(&mut self) {
        let m = self.t("chat.cancelling");
        self.print(yellow(&m));
        self.call("session.interrupt", json!({"session": self.id}), |_| None);
    }

    fn interrupt(&mut self) -> Option<Outcome> {
        if self.asking_switch {
            self.asking_switch = false;
            self.unstash();
            return None;
        }
        if !self.editor.buf.is_empty() {
            self.editor.take();
            return None;
        }
        if self.busy() {
            self.stop_turn();
            return None;
        }
        if self.last_interrupt.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return Some(Outcome::Detached);
        }
        self.last_interrupt = Some(Instant::now());
        let m = self.t("chat.press_again");
        self.print(dim(&m));
        None
    }

    /// Send a change and print the answer or the error when it arrives.
    fn call(&self, method: &'static str, p: Value, show: impl Fn(Value) -> Option<String> + Send + 'static) {
        let (link, tx, lang) = (self.link.clone(), self.tx.clone(), self.app.lang);
        tokio::spawn(async move {
            // A change that never left is not repeated behind the person's back.
            let m = match link.act(method, p).await {
                Ok(v) => show(v),
                Err(e) if rewind::asks(&e) => {
                    let _ = tx.send(Msg::End(Outcome::Sure(method, e)));
                    None
                }
                Err(e) => Some(red(&copy::why(lang, &e))),
            };
            if let Some(m) = m {
                let _ = tx.send(Msg::Print(m));
            }
        });
    }
    fn query(&self, method: &'static str, p: Value, show: impl Fn(Value) -> String + Send + 'static) {
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            let m = match link.get(method, p).await {
                Ok(v) => show(v),
                Err(e) => red(&view::clean(&e.text(view::screen()))),
            };
            let _ = tx.send(Msg::Print(m));
        });
    }

    fn op(&self, op: Op) {
        let (link, tx, local) = (self.link.clone(), self.tx.clone(), !matches!(self.kind, Kind::Remote(_)));
        let (place, lang) = (json!({"session": self.id}), self.app.lang);
        tokio::spawn(async move {
            let write = |s: &str| {
                let _ = tx.send(Msg::Print(s.into()));
            };
            let out = Out { json: false, confirm: None, write: &write, place, lang };
            if let Err(e) = ops::exec(&link, op, local, &out).await {
                write(&red(&view::clean(&view::error(&e))));
            }
        });
    }

    fn submit(&mut self, s: String) -> Option<Outcome> {
        let s = self.unpaste(s.trim());
        let sent = std::mem::take(&mut self.editor.sent);
        (self.by_hand, self.burst) = (sent.by_hand(), None);
        let with = sent.with;
        if self.asking_switch {
            self.asking_switch = false;
            self.unstash();
            return self.leave(Outcome::Switch(s));
        }
        if !self.may_send(&s, &with) {
            self.put_back(&s, with);
            return None;
        }
        // `/etc/hosts is wrong` is a prompt, `/model openai/x` is not.
        let first = s.split_whitespace().next().unwrap_or("");
        if first.strip_prefix('/').is_some_and(|w| !w.contains('/')) {
            self.save_history(&s, &with);
            return self.slash(&s[1..]);
        }
        if self.mode != "interactive" {
            let m = self.t("chat.need_control");
            self.print(yellow(&m));
            self.put_back(&s, with);
            return None;
        }
        if !self.approvals.is_empty() {
            // Decided with the list, which text cannot do.
            let m = self.t("chat.approve_help");
            self.print(yellow(&m));
            self.keep(&s);
            self.stash.get_or_insert_default().with.extend(with);
            return None;
        }
        if let Some(q) = self.question.clone() {
            if q["plan"].is_object() {
                self.change_plan(&q, &s);
                return None;
            }
            let picked =
                s.parse::<usize>().ok().and_then(|n| q["options"].get(n.checked_sub(1)?)).and_then(Value::as_str);
            let text = picked.map_or(s.clone(), String::from);
            self.print(format!("  {} {}", cyan("›"), text));
            self.call("question.answer", json!({"session": self.id, "question": q["id"], "text": text}), |_| None);
            return None;
        }
        self.save_history(&s, &with);
        if let Some(c) = s.strip_prefix('!').map(str::trim).filter(|c| !c.is_empty()) {
            if self.need("shell") {
                self.shell(c);
            }
            return None;
        }
        let join = self.app.config.execution.while_busy == WhileBusy::Join;
        self.send(&s, join);
        None
    }

    /// What cannot go now is in the input again.
    fn put_back(&mut self, s: &str, with: Vec<Attached>) {
        self.paste(s);
        self.editor.with = with;
    }

    /// Give a prompt to this session: to the running task, or after it.
    fn send(&self, prompt: &str, join: bool) {
        let mut p = json!({"session": self.id, "prompt": prompt});
        self.add_pictures(&mut p, prompt);
        self.add_typed(&mut p, prompt);
        // An older daemon does not know how to.
        let join = join && self.running.is_some() && self.can("tasks.join");
        if join {
            p["join"] = json!(true);
        }
        let note = self.t(if join { "chat.will_join" } else { "chat.was_queued" });
        let busy = self.running.is_some();
        self.call("task.submit", p, move |v| busy.then(|| dim(&format!("{note} ({})", view::short(&v["id"])))));
    }
    /// Run a command line at the session's place. Its output comes as an event.
    fn shell(&mut self, command: &str) {
        self.shells += 1;
        self.print(dim(&format!("! {command} …")));
        let (link, tx, p) = (self.link.clone(), self.tx.clone(), json!({"session": self.id, "command": command}));
        tokio::spawn(async move {
            if let Err(e) = link.act("session.shell", p).await {
                let _ = tx.send(Msg::Print(red(&view::clean(&e.text(view::screen())))));
            }
            let _ = tx.send(Msg::Ran);
        });
    }

    /// A prompt that somebody wrote as a command. False if the name is unknown.
    fn custom(&self, name: &str, args: &str) -> bool {
        if !self.can("commands") || self.mode != "interactive" {
            return false;
        }
        let (link, tx) = (self.link.clone(), self.tx.clone());
        let p = json!({"session": self.id, "name": name, "arguments": args});
        let unknown = self.app.lang.tf("chat.unknown_command", &[("command", name)]);
        let known = self.commands.iter().any(|c| c.0 == name);
        let given = self.given();
        tokio::spawn(async move {
            let _ = tx.send(match link.get("command.expand", p).await {
                Ok(v) => Msg::Send(copy::with_words(v["prompt"].as_str().unwrap_or(""), &given), given),
                Err(e) if known => Msg::Print(red(&view::clean(&e.text(view::screen())))),
                Err(_) => Msg::Print(yellow(&unknown)),
            });
        });
        true
    }

    /// Write the conversation to a new file on this machine.
    fn export(&self, file: &str) {
        let file = match file {
            "" => format!("{}-{}.md", healix_core::brand::BIN_NAME, chrono::Local::now().format("%Y%m%d-%H%M%S")),
            f => f.into(),
        };
        let (link, tx, me) = (self.link.clone(), self.tx.clone(), self.id.clone());
        tokio::spawn(async move {
            let work = async {
                let path = std::path::absolute(&file)?;
                let v = link.get("session.export", json!({"session": me})).await?;
                let mut o = std::fs::OpenOptions::new();
                // Never over something that is there.
                o.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
                let mut f = o.open(&path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
                std::io::Write::write_all(&mut f, ops::transcript(&v).as_bytes())?;
                anyhow::Ok(path)
            };
            let _ = tx.send(Msg::Print(match work.await {
                Ok(p) => dim(&format!("→ {}", p.display())),
                Err(e) => red(&view::clean(&view::error(&e))),
            }));
        });
    }

    /// Whether the server can do something, saying so if not.
    fn need(&mut self, what: &str) -> bool {
        let ok = self.can(what);
        if !ok {
            let n = self.app.lang.tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)]);
            self.print(yellow(&n));
        }
        ok
    }
    fn can(&self, what: &str) -> bool {
        self.link.hello().capabilities.iter().any(|c| c == what)
    }

    /// Run a prompt in another session and stay here: in a copy of this one
    /// or in an empty one for the same directory.
    fn elsewhere(&self, prompt: &str, copy: bool) {
        let (link, tx, hint) = (self.link.clone(), self.tx.clone(), self.t("chat.elsewhere"));
        let lang = self.app.lang;
        let me = self.id.clone();
        let mut p = json!({"prompt": prompt, "background": true});
        self.add_pictures(&mut p, prompt);
        self.add_typed(&mut p, prompt);
        tokio::spawn(async move {
            let work = async {
                let v = link.act("session.fork", json!({"session": me, "history": copy})).await?;
                p["session"] = v["id"].clone();
                link.act("task.submit", p).await?;
                Ok::<_, healix_client::RpcError>(v)
            };
            let _ = tx.send(Msg::Print(match work.await {
                Ok(v) => dim(&hint.replace("{session}", &view::short(&v["id"]))),
                Err(e) => red(&copy::why(lang, &e)),
            }));
        });
    }

    fn save_history(&mut self, s: &str, with: &[Attached]) {
        use std::io::Write;
        // Entered text may hold a secret; the file keeps what is left of it.
        self.done_with(s, with);
        let line = copy::to_line(&healix_core::redact::redact(s), &self.id, with);
        let mut o = std::fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        if let Ok(mut f) = o.open(self.app.paths.history()) {
            let _ = writeln!(f, "{line}");
        }
    }

    fn slash(&mut self, line: &str) -> Option<Outcome> {
        let (cmd, rest) = line.split_once(char::is_whitespace).map_or((line, ""), |(c, r)| (c, r.trim()));
        let me = self.id.clone();
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        match cmd {
            "help" | "?" => {
                let w = HELP.iter().map(|(c, _)| text::width(c)).max().unwrap_or(0);
                let or = format!(" {} ", self.t("said.or"));
                let t: Vec<String> = HELP
                    .iter()
                    .map(|(c, k)| format!("{}  {}", cyan(&text::pad(&c.replace(" or ", &or), w)), self.t(k)))
                    .collect();
                let keys = self.keys_text(self.seen.width);
                self.print(format!("{}\n\n{keys}", t.join("\n")));
            }
            "exit" | "quit" | "q" => return self.leave(Outcome::Exit),
            "detach" => return self.leave(Outcome::Detached),
            "dashboard" => return self.leave(Outcome::Dashboard),
            "disconnect" => return self.leave(Outcome::Exit),
            "connect" if !rest.is_empty() => return self.leave(Outcome::Connect(rest.into())),
            "switch" | "attach" if !rest.is_empty() => return self.leave(Outcome::Switch(rest.into())),
            "switch" | "attach" | "sessions" => return self.slash("session list"),
            "new" => return self.leave(Outcome::New(some(rest))),
            "clear" => return self.leave(Outcome::Clear),
            "session" if rest.is_empty() => self.query("session.get", json!({"session": me}), |v| view::session(&v)),
            "rename" => self.call("session.update", ops::rename(&me, rest), |v| {
                Some(dim(&format!("{} · {}", view::cell(&v["name"]), view::cell(&v["title"]))))
            }),
            "fork" => {
                let (link, tx) = (self.link.clone(), self.tx.clone());
                let p = json!({"session": me, "name": some(rest)});
                tokio::spawn(async move {
                    let _ = tx.send(match link.act("session.fork", p).await {
                        Ok(v) => Msg::End(Outcome::Switch(v["id"].as_str().unwrap_or("").into())),
                        Err(e) => Msg::Print(red(&view::clean(&e.text(view::screen())))),
                    });
                });
            }
            "queue" if !rest.is_empty() => self.send(rest, false),
            "now" if !rest.is_empty() => {
                // First in line, then the way is cleared.
                let mut p = json!({"session": me, "prompt": rest, "priority": "critical"});
                self.add_pictures(&mut p, rest);
                self.add_typed(&mut p, rest);
                let (link, tx, busy) = (self.link.clone(), self.tx.clone(), self.running.is_some());
                let lang = self.app.lang;
                tokio::spawn(async move {
                    let work = async {
                        link.act("task.submit", p).await?;
                        if busy {
                            link.act("session.interrupt", json!({"session": me})).await?;
                        }
                        Ok::<_, healix_client::RpcError>(())
                    };
                    if let Err(e) = work.await {
                        let _ = tx.send(Msg::Print(red(&copy::why(lang, &e))));
                    }
                });
            }
            "branch" if !rest.is_empty() => self.elsewhere(rest, true),
            "side" if !rest.is_empty() => self.elsewhere(rest, false),
            "handoff" => self.call("session.handoff", json!({"session": me, "prompt": rest}), |v| {
                Some(format!("→ {} ({})", view::cell(&v["session"]["name"]), view::short(&v["session"]["id"])))
            }),
            "background" | "bg" if !rest.is_empty() => {
                if self.kind == Kind::Standalone {
                    let m = self.t("chat.background_needs_daemon");
                    self.print(yellow(&m));
                }
                let lang = self.app.lang;
                let mut p = json!({"session": me, "prompt": rest, "background": true});
                self.add_pictures(&mut p, rest);
                self.add_typed(&mut p, rest);
                self.call("task.submit", p, move |v| {
                    let state = lang.word("dash.state", &view::cell(&v["state"]));
                    Some(dim(&format!("{} {state}", view::short(&v["id"]))))
                });
            }
            "foreground" | "fg" => {
                let id = some(rest).or_else(|| self.running.as_ref().map(|r| r.0.clone()));
                match id {
                    Some(id) => self.query("task.get", json!({"id": id}), |v| view::task(&v)),
                    None => self.print(dim(&self.t("chat.note.none"))),
                }
            }
            "tasks" if rest.is_empty() => self.query("task.list", json!({"limit": 30}), |v| view::tasks(&v)),
            "steps" if rest.is_empty() => self.print_steps(),
            "cancel" => match (rest, self.running.is_some()) {
                ("", _) => self.call("session.interrupt", json!({"session": me}), {
                    let none = self.t("chat.note.none");
                    move |v| v["task"].is_null().then(|| dim(&none))
                }),
                (id, _) => self.call("task.cancel", json!({"id": id}), |_| None),
            },
            "pause" if rest.is_empty() => self.call("session.pause", json!({"session": me}), |_| None),
            "history" => return self.leave(Outcome::History),
            "resume" if rest.is_empty() && !matches!(self.info["state"].as_str(), Some("paused" | "stopped")) => {
                return self.leave(Outcome::History);
            }
            "resume" if rest.is_empty() => {
                let lang = self.app.lang;
                let state = move |v: Value| Some(dim(&lang.word("dash.state", &view::cell(&v["state"]))));
                self.call("session.resume", json!({"session": me}), state)
            }
            "resume" => return self.leave(Outcome::Switch(rest.into())),
            "jobs" => return self.slash("process list"),
            "logs" if !rest.is_empty() => return self.slash(&format!("task logs {rest}")),
            "clients" => self.op(Op::Clients { session: Some(me) }),
            "control" => {
                let take = matches!(rest, "takeover" | "--takeover" | "force");
                let hint = self.t("chat.takeover_hint");
                let (link, tx) = (self.link.clone(), self.tx.clone());
                tokio::spawn(async move {
                    if let Err(e) = link.act("session.control", json!({"session": me, "takeover": take})).await {
                        let _ =
                            tx.send(Msg::Print(yellow(&format!("{} {hint}", view::clean(&e.text(view::screen()))))));
                    }
                });
            }
            "release-control" | "release" => {
                self.mode = "read_only".into();
                self.call("session.release", json!({"session": me}), |_| None);
            }
            "workspace" if rest.is_empty() => return self.slash(&format!("workspace status {me}")),
            "login" if matches!(self.kind, Kind::Remote(_)) => {
                let m = self.t("login.remote");
                self.print(yellow(&m));
            }
            "login" => {
                if self.need("providers.reload") {
                    return self.leave(Outcome::Login);
                }
            }
            "model" if rest.is_empty() && self.can("models") => return self.leave(Outcome::Model),
            "model" if rest.is_empty() => {
                let all: Vec<String> = self
                    .app
                    .config
                    .providers
                    .iter()
                    .flat_map(|(p, c)| c.models.iter().map(move |m| format!("{p}/{m}")))
                    .collect();
                self.print(format!("{}\n{}", bold(&view::cell(&self.info["model"])), dim(&all.join("\n"))));
            }
            "model" => self.update(json!({"session": me, "model": rest})),
            "plan" => self.plan(rest),
            "permissions" | "permission" if rest == "plan" => self.plan(""),
            "permissions" | "permission" if rest.is_empty() => {
                let t = format!("{} — {}", self.level(), self.t("chat.permissions"));
                self.print(t);
            }
            "permissions" | "permission" if matches!(rest, "accept_edits" | "accept-edits") => {
                if self.need("accept_edits") {
                    self.set_mode("interactive", true);
                }
            }
            "permissions" | "permission" => self.update(json!({"session": me, "permission": rest.replace('-', "_")})),
            "context" => {
                let (lang, cols) = (self.app.lang, crossterm::terminal::size().map_or(80, |s| usize::from(s.0)));
                self.query("session.context", json!({"session": me}), move |v| context::show(lang, cols, &v))
            }
            "compact" if rest == "show" => return self.slash(&format!("session summary {me}")),
            "compact" if rest == "edit" => {
                if self.running.is_none() {
                    return Some(Outcome::Edit(Edit::Summary));
                }
                let m = self.t("chat.busy");
                self.print(yellow(&m));
            }
            "compact" => {
                let nothing = self.t("chat.note.nothing_to_shorten");
                self.call("session.compact", json!({"session": me, "focus": rest}), move |v| {
                    (v["compacted"] != true).then(|| dim(&nothing))
                })
            }
            "grants" | "grant" if rest.is_empty() => self.grants(),
            "grants" => self.words("grant", &format!("grant {rest}")),
            "approvals" if rest.is_empty() => return self.slash("approval list"),
            "incidents" if rest.is_empty() => return self.slash("incident list"),
            "monitor" | "monitors" if rest.is_empty() => return self.slash("monitor list"),
            "schedule" | "schedules" if rest.is_empty() => return self.slash("schedule list"),
            "report" if rest.is_empty() => return self.slash("report list"),
            "agents" if rest.is_empty() => {
                if self.need("instructions") {
                    let lang = self.app.lang;
                    self.query("agent.definitions", json!({"session": me}), move |v| ops::definitions(lang, &v));
                }
            }
            "memory" if matches!(rest, "" | "files") => {
                if self.need("instructions") {
                    let (seen, lang) = (self.proposed.clone(), self.app.lang);
                    self.query("instruction.list", json!({"session": me}), move |v| {
                        remember(&seen, &v);
                        ops::files(lang, &v)
                    });
                }
            }
            "memory" => match rest.split_once(char::is_whitespace).map(|(c, r)| (c, r.trim())) {
                Some(("add", text)) => self.call("memory.save", json!({"session": me, "content": text}), |v| {
                    Some(dim(&format!("{} {}", view::cell(&v["id"]), view::cell(&v["title"]))))
                }),
                Some(("edit", id)) => return Some(Outcome::Edit(Edit::Memory(id.into()))),
                Some(("delete" | "search" | "show", _)) => self.words(cmd, line),
                Some((c @ ("allow" | "deny"), path)) => self.outside(c == "allow", path),
                _ => self.words(cmd, &format!("memory search {rest}")),
            },
            "undo" | "redo" | "diff" if rest.is_empty() => {
                if self.need("undo") {
                    let me = json!({"session": me});
                    let head = self.t(if cmd == "undo" { "chat.undone" } else { "chat.redone" });
                    let show = move |v: Value| Some(format!("{}\n{}", green(&head), ops::undone(&v)));
                    match cmd {
                        "undo" => self.call("session.undo", me, show),
                        "redo" => self.call("session.redo", me, show),
                        _ => self.query("session.changes", me, |v| ops::changes(&v, 400)),
                    }
                }
            }
            "rewind" if rest.is_empty() => {
                if self.may_rewind() {
                    return Some(Outcome::Rewind);
                }
                if self.need("rewind") {
                    let m = self.t(if self.mode == "interactive" { "chat.busy" } else { "chat.need_control" });
                    self.print(yellow(&m));
                }
            }
            "statusline" | "footer" => return Some(Outcome::StatusLine(rest.into())),
            "export" => self.export(rest),
            "copy" => self.copy_answer(rest),
            "update" => return self.leave(Outcome::Update),
            "a2a" if rest.is_empty() => {
                let t = crate::local::a2a_list(self.app).1;
                self.print(t);
            }
            "mcp" => self.mcp(rest, line),
            "hooks" => self.hooks(rest, line),
            "skills" => self.query("skill.list", json!({"session": me}), |v| {
                view::list(
                    &v["skills"],
                    &[
                        ("name", "NAME"),
                        ("version", "VERSION"),
                        ("enabled", "ON"),
                        ("max_risk", "RISK"),
                        ("source", "SOURCE"),
                        ("description", "DESCRIPTION"),
                    ],
                )
            }),
            "remotes" => {
                let t = crate::local::remotes(self.app);
                self.print(t);
            }
            "config" => {
                let t = serde_json::to_string_pretty(&self.app.effective()).unwrap_or_default();
                self.print(format!("{}\n{t}", dim(&self.app.paths.config_file().display().to_string())));
            }
            "doctor" => {
                let (app, tx) = (self.app.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let r = crate::doctor::check(&app, false).await;
                    let _ = tx.send(Msg::Print(crate::doctor::text(&r)));
                });
            }
            _ => self.words(cmd, line),
        }
        None
    }

    /// Whether a file outside the project may be read, as the person saw it.
    fn outside(&mut self, allow: bool, path: &str) {
        if !self.need("instructions") {
            return;
        }
        let seen = self.proposed.lock().unwrap_or_else(|e| e.into_inner()).get(&format!("{FILE}{path}")).cloned();
        let Some(fingerprint) = seen else {
            let m = self.t("files.look_first");
            return self.print(yellow(&m));
        };
        let done = self.t(if allow { "files.allowed" } else { "files.denied" });
        let p = json!({"session": self.id, "fingerprint": fingerprint, "allow": allow});
        self.call("instruction.decide", p, move |_| Some(dim(&done)));
    }

    fn mcp(&mut self, rest: &str, line: &str) {
        if !self.need("mcp") {
            return;
        }
        let me = json!({"session": self.id});
        match rest.split_once(char::is_whitespace).map_or((rest, ""), |(c, n)| (c, n.trim())) {
            ("", _) | ("list", "") => {
                let seen = self.proposed.clone();
                self.query("mcp.list", me, move |v| {
                    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
                    for s in v.as_array().into_iter().flatten().filter(|s| !s["fingerprint"].is_null()) {
                        seen.insert(s["server"].as_str().unwrap_or("").into(), s["fingerprint"].clone());
                    }
                    ops::mcp_list(&v)
                });
            }
            (c @ ("approve" | "deny"), name) if !name.is_empty() => {
                let seen = self.proposed.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned();
                let Some(fingerprint) = seen else {
                    let m = self.t("chat.mcp_look_first");
                    return self.print(yellow(&m));
                };
                let allow = c == "approve";
                let done = self.t(if allow { "chat.mcp_approved" } else { "chat.mcp_denied" });
                let p = json!({"session": self.id, "name": name, "fingerprint": fingerprint, "allow": allow});
                self.call("mcp.decide", p, move |_| Some(dim(&done)));
            }
            ("add" | "remove", _) => {
                let m = self.app.lang.tf("chat.mcp_outside", &[("program", healix_core::brand::BIN_NAME)]);
                self.print(yellow(&m));
            }
            _ => self.words("mcp", line),
        }
    }

    fn hooks(&mut self, rest: &str, line: &str) {
        if !self.need("hooks") {
            return;
        }
        let l = self.app.lang;
        match rest {
            "" | "list" => {
                let seen = self.proposed.clone();
                self.query("hooks.list", json!({"session": self.id}), move |v| {
                    seen.lock().unwrap_or_else(|e| e.into_inner()).insert(HOOKS.into(), v["project"].clone());
                    ops::hooks_list(l, &v)
                });
            }
            "allow" | "forbid" => {
                let seen = self.proposed.lock().unwrap_or_else(|e| e.into_inner()).get(HOOKS).cloned();
                let allow = rest == "allow";
                // A no needs no look.
                let Some(seen) = seen.or((!allow).then(|| json!({}))) else {
                    return self.print(yellow(&l.t("hooks.look_first")));
                };
                if seen.is_null() && allow {
                    return self.print(yellow(&l.t("hooks.none")));
                }
                let done = l.t(if allow { "hooks.allowed" } else { "hooks.refused" });
                let p = json!({"session": self.id, "fingerprint": seen["fingerprint"], "allow": allow});
                self.call("hooks.decide", p, move |_| Some(dim(&done)));
            }
            _ => self.words("hooks", line),
        }
    }

    /// A command as on the command line.
    fn words(&mut self, cmd: &str, line: &str) {
        let words =
            healix_agent::command::split_posix(line).ok().and_then(|(mut v, _)| (v.len() == 1).then(|| v.remove(0)));
        let words = words.unwrap_or_else(|| line.split_whitespace().map(String::from).collect());
        let parsed = crate::help::localized(<Slash as clap::CommandFactory>::command())
            .try_get_matches_from(words)
            .and_then(|mut m| <Slash as clap::FromArgMatches>::from_arg_matches_mut(&mut m));
        match parsed {
            Ok(s) => self.op(s.op),
            Err(e) => {
                let unknown =
                    Slash::try_parse_from([cmd]).is_err_and(|e| e.kind() == clap::error::ErrorKind::InvalidSubcommand);
                if unknown && self.custom(cmd, line[cmd.len()..].trim()) {
                    return;
                }
                let t = if unknown {
                    self.app.lang.tf("chat.unknown_command", &[("command", cmd)])
                } else {
                    crate::help::refusal(&e).unwrap_or_else(|| e.to_string())
                };
                self.print(yellow(t.trim_end()));
            }
        }
    }

    fn update(&self, p: Value) {
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            let _ = match link.act("session.update", p).await {
                Ok(v) => {
                    let _ = tx.send(Msg::Print(dim(&format!(
                        "{} · {}",
                        view::cell(&v["model"]),
                        view::cell(&v["permission"])
                    ))));
                    tx.send(Msg::Refresh(v))
                }
                Err(e) => tx.send(Msg::Print(red(&view::clean(&e.text(view::screen()))))),
            };
        });
    }

    // ---- completion ----

    /// All commands with what they do.
    fn all_commands(&self) -> Vec<Item> {
        let mut out: Vec<Item> = vec![];
        for (usage, key) in HELP.iter().filter(|h| h.0.starts_with('/')) {
            // `/resume, /history` are two names, `[X]` can be left out.
            let (names, rest) = usage.split_once(' ').filter(|u| !u.0.ends_with(',')).unwrap_or((usage, ""));
            for n in names.split(", ") {
                if !out.iter().any(|i| i.insert.trim_end() == n) {
                    // Leaving needs the whole name, or a second Enter.
                    let run = optional(rest) && !matches!(n, "/exit" | "/quit");
                    out.push(Item { insert: format!("{n} "), detail: self.t(key), run });
                }
            }
        }
        for (name, about, hint) in &self.commands {
            let insert = format!("/{name} ");
            if !out.iter().any(|i| i.insert == insert) {
                out.push(Item { insert, detail: about.clone(), run: optional(hint) });
            }
        }
        out
    }

    /// Show what fits the word before the cursor.
    fn suggest(&mut self) {
        let word = self.editor.word().to_string();
        if word.is_empty() {
            self.quiet = false;
        }
        if self.quiet || self.asking_switch {
            self.menu = None;
            return;
        }
        if word.len() == self.editor.pos && word.strip_prefix('/').is_some_and(|w| !w.contains('/')) {
            self.menu = Menu::new(word.clone(), menu::matching(self.all_commands(), &word));
        } else if let Some(part) = word.strip_prefix('@') {
            let outside = part.starts_with(['/', '~', '.']) && part.contains('/');
            if outside || !self.can("files") {
                if part.contains('/') || !part.is_empty() {
                    self.paths(word);
                }
                return;
            }
            let (link, tx) = (self.link.clone(), self.tx.clone());
            let p = json!({"session": self.id, "query": part.trim_start_matches('"')});
            tokio::spawn(async move {
                let v = link.get("file.find", p).await.unwrap_or_default();
                let files = v["files"].as_array().into_iter().flatten().filter_map(Value::as_str);
                let items = files.map(|f| Item { insert: mention(f), detail: String::new(), run: false }).collect();
                let _ = tx.send(Msg::Menu(word, items));
            });
        } else {
            self.menu = None;
        }
    }

    /// Put the chosen item in place of the word. Returns whether to send it.
    fn take(&mut self) -> bool {
        let Some(m) = self.menu.take() else { return false };
        let item = m.current().clone();
        self.editor.replace_word(&item.insert);
        // Inside a directory the search goes on.
        if item.insert.ends_with('/') {
            self.suggest();
        }
        item.run
    }

    /// Tab without a list.
    fn complete(&mut self) {
        let word = self.editor.word().to_string();
        let first = self.editor.buf.split_whitespace().next().unwrap_or("").to_string();
        if word.starts_with('/') && first == word || word.starts_with('@') {
            self.quiet = false;
            self.suggest();
        } else if self.asking_switch || matches!(first.as_str(), "/switch" | "/attach" | "/session" | "/resume") {
            let (link, tx) = (self.link.clone(), self.tx.clone());
            tokio::spawn(async move {
                let v = link.get("session.list", json!({})).await.unwrap_or_default();
                let all = v.as_array().into_iter().flatten().filter_map(|s| Some((s["name"].as_str()?, &s["title"])));
                let items = all
                    .filter(|(n, _)| n.starts_with(&word))
                    .map(|(n, t)| Item { insert: format!("{n} "), detail: view::cell(t), run: false })
                    .collect();
                let _ = tx.send(Msg::Complete(word, items));
            });
        } else if !word.is_empty() {
            self.paths(word);
        }
    }

    /// Paths as in a shell. Only for this computer.
    fn paths(&self, word: String) {
        if matches!(self.kind, Kind::Remote(_)) {
            return;
        }
        let root = std::path::PathBuf::from(self.info["workspace"].as_str().unwrap_or("."));
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let (at, path) = word.strip_prefix('@').map_or(("", word.as_str()), |w| ("@", w));
            let part = path.rsplit('/').next().unwrap_or("");
            let keep = &path[..path.len() - part.len()];
            let dir = root.join(healix_core::settings::expand_home(if keep.is_empty() { "." } else { keep }));
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .take(5000)
                .filter_map(|e| {
                    let n = e.file_name().into_string().ok().filter(|n| n.starts_with(part))?;
                    Some(format!("{at}{keep}{n}{}", if e.path().is_dir() { "/" } else { " " }))
                })
                .collect();
            v.sort();
            let items = v.into_iter().map(|insert| Item { insert, detail: String::new(), run: false }).collect();
            let _ = tx.send(if at.is_empty() { Msg::Complete(word, items) } else { Msg::Menu(word, items) });
        });
    }

    /// The answer to Tab: a single one is taken at once.
    fn offer(&mut self, word: String, items: Vec<Item>) {
        if word != self.editor.word() {
            return;
        }
        self.menu = Menu::new(word, items);
        if self.menu.as_ref().is_some_and(|m| m.items.len() == 1) {
            self.take();
        }
    }
}

/// Whether a command does something without what may follow it.
fn optional(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('[') && rest.ends_with(']')
}

/// A file in a prompt. A name with spaces needs quotes to be read as one.
fn mention(f: &str) -> String {
    let end = if f.ends_with('/') { "" } else { " " };
    if f.contains(char::is_whitespace) { format!("@\"{f}\"{end}") } else { format!("@{f}{end}") }
}

/// The mention of an image if this is the path of one, as terminals write it:
/// plain, in quotes or with backslashes before special characters.
/// `look` says whether a file is an image.
fn dropped(s: &str, look: fn(&std::path::Path) -> bool) -> Option<String> {
    let s = s.trim();
    let bare = ['\'', '"'].iter().find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(s);
    let mut plain = String::new();
    let mut chars = bare.chars();
    while let Some(c) = chars.next() {
        plain.push(if c == '\\' { chars.next()? } else { c });
    }
    let fits = |p: &String| {
        p.len() < 4096
            && !healix_platform::sys::names_host(p)
            && std::path::Path::new(p).is_absolute()
            && !p.contains(['"', '\n'])
    };
    let paths: Vec<String> = [bare.into(), plain].into_iter().filter(fits).collect();
    if paths.is_empty() {
        return None;
    }
    // A thread of its own, as a drive that does not answer may hold it for good.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(paths.into_iter().find(|p| look(std::path::Path::new(p)))));
    rx.recv_timeout(LOOK).ok().flatten().map(|p| mention(&p))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasting_neither_contacts_a_host_nor_waits() {
        let here = if cfg!(windows) { r"C:\shot.png" } else { "/shot.png" };
        assert_eq!(dropped(here, |_| true), Some(mention(here)));
        assert_eq!(dropped(here, |_| false), None);
        for p in ["//host/share/a.png", r"\\host\share\a.png", r"'\\host\share\a.png'", r"\\\\host\\share\\a.png"] {
            assert_eq!(dropped(p, |_| true), None, "{p}");
        }
        let t = Instant::now();
        let dead = |_: &std::path::Path| {
            std::thread::sleep(Duration::from_secs(20));
            true
        };
        assert_eq!(dropped(here, dead), None);
        assert!(t.elapsed() < Duration::from_secs(10));
    }
}
