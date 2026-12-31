//! Interactive client of one session.

mod activity;
mod auto;
mod choice;
mod complete;
mod context;
pub(crate) mod copy;
mod delivery;
mod events;
mod grants;
mod guide;
pub mod history;
pub(crate) mod input_history;
pub(crate) mod list;
mod menu;
pub mod models;
pub mod plan;
mod rewind;
pub(crate) mod screen;
mod settle;
mod slash;
pub mod startup;
pub mod statusline;
mod steps;
mod terminal;
pub(crate) mod transcript;
mod visit;

use crate::cli::Slash;
use crate::connect::{App, Conn, Kind};
use crate::events::Printer;
use crate::markdown::Markdown;
use crate::ops;
use crate::view::{self, bold, cyan, dim, green, red, yellow};
use anyhow::Result;
use choice::{Choice, Reply};
use clap::Parser;
use complete::dropped;
use crossterm::event::{Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use healix_client::{Feed, Filter, Link, LinkState};
use healix_core::config::{OnResize, RemoteConfig, WhileBusy};
use healix_core::text;
use healix_platform::clipboard::{Content, Problem, Put};
use healix_tui::editor::{Action, Attached, Editor, Text};
use menu::{Item, Menu};
use screen::{Live, Over, RawMode, Screen};
use serde_json::{Value, json};
use settle::Settle;
use statusline::StatusLine;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use transcript::{Source, Transcript};
use visit::{Back, Watched};
pub use visit::{Drafts, Edit, Entry, Outcome, clear, create, enter, leave, pick, session_loop, visit, watched};

/// The same usage strings and locale keys for every client.
pub(crate) fn command_guide() -> &'static [(&'static str, &'static str)] {
    slash::HELP
}

/// A pasted text longer than this is shown as one word.
const PASTE: (usize, usize) = (8, 1000);

enum Msg {
    Process(u64, String, Value),
    CommandError(String),
    ActivityLog(String, Value),
    Snapshot(u64, Value),
    HistoryWarning,
    Rule(String),
    Print(String),
    /// Something that is laid out for the width, such as a table.
    Show(Source),
    End(Outcome),
    /// Candidates for the word being completed.
    /// For the word: what Tab found, and what fits while typing.
    Complete(String, Vec<Item>),
    Menu(String, Vec<Item>),
    Refresh(Value),
    /// The daemon answered a request for control, perhaps with a refusal.
    Control(Option<String>),
    /// Names of the commands that people wrote themselves.
    Commands(Vec<(String, String, String)>),
    /// What the clipboard has for this word in the input.
    Clipboard(String, Result<Content, Problem>),
    Copied(String, Result<Put, Problem>),
    /// The prompt that such a command stands for.
    Send(String, copy::Given, String),
    /// An answer to an approval or question did not arrive.
    Unsent,
    /// The request was already closed when we checked after a disconnect or interrupt.
    ClosedApproval(Value),
    InterruptFailed(String),
    /// A command started with `!` has ended.
    Ran,
    /// The program of the status line has ended.
    Bar(Result<String, String>),
    /// How the running task stands after the connection was lost.
    Task(Value),
    /// The branch that is checked out, for the status line.
    Branch(Option<String>),
}

struct Chat<'a> {
    app: &'a App,
    link: Arc<Link>,
    kind: Kind,
    id: String,
    info: Value,
    mode: String,
    auto_request: Option<auto::Action>,
    shortcut: Option<auto::Prepared>,
    scope_observed: Instant,
    follow: bool,
    /// Only watching, because the person wants it so.
    readonly: bool,
    /// Requests for control that are not answered yet.
    asking: usize,
    from_dashboard: bool,
    /// The running task of this session.
    running: Option<(String, Instant)>,
    seen: Printer,
    /// The latest event that was shown.
    seq: i64,
    summary_seq: i64,
    /// Whether the last line that was printed is empty.
    blank: bool,
    /// The latest thing printed was a result of one line.
    small: bool,
    /// Long texts that stand as a word in the input.
    pastes: Vec<(String, String)>,
    pictures: copy::Pictures,
    returns: delivery::Returns,
    /// The keys are listed below the input.
    keys_shown: bool,
    /// Text of the current answer that was already shown.
    streamed: String,
    /// Incomplete last line of it.
    partial: String,
    md: Markdown,
    approvals: VecDeque<Value>,
    /// No decisions while an interrupt for this task is still in flight.
    cancelling: Option<String>,
    question: Option<Value>,
    /// What was being typed when a question or approval interrupted.
    stash: Option<Text>,
    editor: Editor,
    history_loaded: bool,
    recall: Option<input_history::Recall>,
    chord: bool,
    /// Asking for the session to go to, and what was being typed before.
    asking_switch: Option<Text>,
    last_interrupt: Option<Instant>,
    last_esc: Option<Instant>,
    last_clear: Option<Instant>,
    /// Escape in an empty input, which the next one makes going back.
    last_back: Option<Instant>,
    /// The approval that this terminal has decided about.
    decided: Option<String>,
    link_state: LinkState,
    tx: mpsc::UnboundedSender<Msg>,
    /// Laid out and not on the terminal yet.
    finished: Vec<String>,
    /// All that the terminal shows.
    shown: Transcript,
    /// Draw all of it again, as the person asks for it.
    again: bool,
    /// Name, description and what to write after it.
    commands: Vec<(String, String, String)>,
    menu: Option<Menu>,
    recent_commands: Vec<&'static str>,
    /// The open approval or question as a list.
    choice: Option<Choice>,
    /// What can be approved in advance: the open list, the one that was put
    /// off, and the request that is to hold for longer.
    list: Value,
    dismissed_reason: Option<String>,
    put_off: Value,
    longer: Option<Value>,
    offer: Option<grants::Offer>,
    /// The line that was sent last, as far as it was typed.
    by_hand: String,
    proposed_rule: Option<String>,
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
    activity: activity::Activity,
    terminal: terminal::Terminal,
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
    let mode = if entry.asked {
        "interactive"
    } else if entry.follow {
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
    // Control that was asked for before a look aside, and is there now.
    let given = entry.asked && snap["mode"] == "interactive";
    let mut c = Chat {
        app,
        link: conn.link.clone(),
        kind: conn.kind.clone(),
        info: snap["session"].clone(),
        mode: snap["mode"].as_str().unwrap_or("read_only").into(),
        follow: entry.follow && !given,
        readonly: entry.readonly && !given,
        asking: 0,
        from_dashboard: entry.dashboard,
        running: None,
        seen: Printer::live(columns()).speaking(app.lang),
        seq: snap["seq"].as_i64().unwrap_or(0),
        summary_seq: snap["seq"].as_i64().unwrap_or(0),
        blank: false,
        small: false,
        pastes: vec![],
        pictures: Default::default(),
        returns: Default::default(),
        keys_shown: false,
        streamed: String::new(),
        partial: String::new(),
        md: Markdown::answer(columns()),
        cancelling: None,
        approvals: snap["approvals"].as_array().cloned().unwrap_or_default().into(),
        question: (!snap["question"].is_null()).then(|| snap["question"].clone()),
        stash: None,
        editor: Editor::default(),
        history_loaded: false,
        recall: None,
        chord: false,
        asking_switch: None,
        last_interrupt: None,
        last_esc: None,
        last_clear: None,
        last_back: None,
        decided: None,
        shortcut: None,
        scope_observed: Instant::now(),
        auto_request: entry.auto_approve.then_some(auto::Action::Review),
        link_state: conn.link.state(),
        tx,
        finished: vec![],
        shown: std::mem::take(&mut drafts.shown),
        again: false,
        commands: vec![],
        menu: None,
        recent_commands: Vec::new(),
        choice: None,
        list: Value::Null,
        dismissed_reason: None,
        put_off: Value::Null,
        longer: None,
        offer: None,
        by_hand: String::new(),
        proposed_rule: None,
        burst: None,
        last_key: None,
        last_text: None,
        quiet: false,
        shells: 0,
        proposed: Default::default(),
        bar: StatusLine::new(app),
        activity: Default::default(),
        terminal: terminal::Terminal::new(app, drafts.title),
        steps: Default::default(),
        id: id.clone(),
    };
    c.steps.set(&snap["steps"]);
    // The events of the snapshot do not tell of steps.
    c.seen.steps = snap["steps"].is_object();
    c.shown.off = app.config.ui.on_resize == OnResize::Keep;
    c.shown.hear();
    let mut shown = -1;
    let mut draft = drafts.remove(&id).unwrap_or_default();
    if let Some(b) = draft.back.take() {
        shown = b.seq;
        (c.streamed, c.partial, c.md, c.proposed) = (b.streamed, b.partial, b.md, b.proposed);
        c.steps.hidden = b.steps_hidden;
        c.history_loaded = b.history_loaded;
        c.editor = Editor::with_history(b.history);
    } else {
        c.shown.close();
    }
    c.recall = Some(input_history::Recall::start(app, &id, c.tx.clone(), !c.history_loaded));
    c.pick_up(draft);
    c.pictures.begin(&snap["pictures"], &[]);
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
    for a in snap["agents"].as_array().into_iter().flatten() {
        c.activity.agent(a, &id, &c.link.hello().server_id);
    }
    c.snapshot_activity();
    c.show_open_plan(&snap["events"]);
    if snap["tasks"].as_array().is_none_or(|t| t.iter().all(|t| !t["finished_at"].is_null())) {
        c.seen.calls.clear();
    }
    if let Some(t) =
        snap["tasks"].as_array().and_then(|t| t.iter().find(|t| t["finished_at"].is_null() && t["state"] != "queued"))
    {
        c.running = Some((t["id"].as_str().unwrap_or("").into(), Instant::now()));
    }
    let mut feed = c.link.feed(Filter { session: id.clone(), ..Default::default() }, snap["seq"].as_i64().unwrap_or(0));
    let mut state = c.link.watch_state();
    let mut raw = RawMode::enter()?;
    let mut keys = healix_tui::input::Input::default();
    c.terminal.start();
    let mut screen = Screen::default();
    let mut settle = Settle::new(size());
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut version = crate::update::found();
    let mut quit = std::pin::pin!(healix_platform::sys::shutdown_signal());
    let outcome = 'chat: loop {
        if let Some(action) = c.auto_request.take() {
            c.auto_action(&mut keys, action).await;
        }
        if c.shortcut.is_some()
            && (!c.may_review_auto() || c.info["accept_edits"] != true || c.info["auto_approve"].is_object())
        {
            c.shortcut = None;
        }
        c.offer_choice();
        c.offer_grants();
        c.title();
        c.notice();
        let size = size();
        let (w, h) = size;
        let width = screen::columns_for(w);
        let mut label = c.label();
        if text::width(&text::strip_ansi(&label)) + 2 > width {
            label = if c.approvals.is_empty() { format!("{} ", view::prompt()) } else { "! ".into() };
        }
        c.editor.indent = text::width(&text::strip_ansi(&label));
        c.set_width(width);
        c.editor.width = width;
        if c.activity.window.is_some() {
            if let Some(a) = c.arm() {
                a.hidden();
            }
            c.draw_activity(size)?;
        } else if settle.is_quiet(size, Instant::now()) {
            let (text, over) = c.output(w, std::mem::take(&mut settle.other));
            let status = c.status();
            let placeholder = c.t("chat.placeholder");
            let free =
                c.mode == "interactive" && c.question.is_none() && c.approvals.is_empty() && c.asking_switch.is_none();
            let below = match (&c.choice, &c.menu) {
                (_, None) if c.choosing() && c.offer.is_some() => {
                    c.offer.as_ref().map(|o| o.text(app.lang, width, h.into()))
                }
                (Some(l), None) if l.reason.is_some() => Some(dim(&c.t("chat.choice.reason_keys"))),
                (Some(l), None) if c.choosing() => {
                    let keys = match l {
                        l if l.is_plan() => "chat.plan.keys",
                        l if l.is_approval() => "chat.choice.keys",
                        _ => "chat.choice.answer_keys",
                    };
                    Some(l.visible(&c.t(keys), width, h.into()))
                }
                (_, Some(m)) => Some(m.text(&c.t("chat.menu"), width, h.into())),
                _ if c.keys_shown => Some(keys_text(app.lang, width)),
                _ => Some(c.footer(width)),
            };
            let below = below.unwrap_or_default();
            // Reserve the prompt and a row to prevent scrolling. Count the
            // actual wrapped choices before fitting the request above them.
            let room = usize::from(h).saturating_sub(2 + below.lines().count() + usize::from(!status.is_empty()));
            let partial = c.above(width, h.into(), room);
            let input = c.choice.as_ref().and_then(|l| l.reason.as_ref()).unwrap_or(&c.editor);
            let steps = |room| c.steps.rows(room, app.lang);
            let bar = !c.choosing() && c.menu.is_none() && !c.keys_shown;
            screen.paint(
                text.as_deref(),
                Some(&Live {
                    partial: &partial,
                    steps: c.steps_shown().then_some(&steps),
                    status: &status,
                    label: &label,
                    input: &input.buf,
                    pos: input.pos,
                    below: &below,
                    keep_last: bar,
                    placeholder: if free { &placeholder } else { "" },
                    framed: !(c.choosing() && c.menu.is_none()),
                }),
                size,
                over,
            )?;
            let seen = c.choosing() && c.menu.is_none();
            let fits = c.approvals.is_empty() || room >= 3 && width >= 9;
            if let Some(a) = c.arm().filter(|_| seen) {
                if fits {
                    a.drawn();
                } else {
                    a.hidden();
                }
            }
        } else if let Some(a) = c.arm() {
            a.hidden();
        }
        let asked = Instant::now();
        tokio::select! {
            k = keys.next() => match k {
                Some(Ok(Term::Key(k))) if k.kind != KeyEventKind::Release => {
                    if k.code == KeyCode::Char('z') && k.modifiers == KeyModifiers::CONTROL
                        && matches!(c.kind,Kind::Daemon) && healix_platform::sys::can_suspend()
                    {
                        // Do not carry a decision or temporary authority across a stop.
                        if c.choosing() || !c.approvals.is_empty() || c.question.is_some() || c.asking_switch.is_some() {
                            c.print(yellow(&c.t("chat.suspend_pending")));
                            continue;
                        }
                        if c.mode == "interactive" && c.can(auto::METHOD) {
                            let params = json!({"session":c.id,"action":"off"});
                            match c.link.act_now(auto::METHOD,params).await {
                                Ok(v) if v["auto_approve"].is_null() => c.refresh_session(&v,None),
                                _ => {c.print(yellow(&c.t("chat.suspend_pending")));continue;}
                            }
                        }
                        c.shortcut = None;
                        if let Some(w) = &mut c.activity.window { w.leave_terminal(); }
                        screen.draw("",None)?;
                        c.terminal.pause();
                        drop(keys);
                        drop(raw);
                        healix_platform::sys::suspend_job()?;
                        raw = RawMode::enter()?;
                        keys = healix_tui::input::Input::default();
                        c.terminal.start();
                        if let Some(w) = &mut c.activity.window { w.reenter()?; }
                        screen = Screen::default();
                        settle = Settle::new(self::size());
                        c.again = true;
                        c.look_again();
                        c.snapshot_activity();
                        continue;
                    }
                    if c.activity.window.is_some(){c.inspector_key(k);continue;}
                    if c.choosing() && c.offer.is_none()
                        && let Some(choice) = &mut c.choice
                        && choice.is_approval() && choice.reason.is_none()
                        && let Some(s) = keys.approval_text(k)
                    {
                        let text = choice.draft(&s, true);
                        c.keep(&text);
                        continue;
                    }
                    // Whether the key was there before anybody waited for it.
                    let (waited, from) = (asked.elapsed() < Duration::from_millis(1), c.editor.pos);
                    c.keys_shown = k.code == KeyCode::Char('?') && c.editor.buf.is_empty() && !c.choosing()
                        && !c.keys_shown;
                    if c.keys_shown {
                    } else if k.code == KeyCode::Char('l') && k.modifiers.contains(KeyModifiers::CONTROL) {
                        c.again = true;
                    } else if let Some(o) = c.key(k) {
                        break o;
                    }
                    c.hurry(k, waited, from);
                    c.tidy();
                    c.last_key = Some(Instant::now());
                    c.last_text = c.last_key.filter(|_| k.code != KeyCode::Enter);
                }
                Some(Ok(Term::Paste(s))) => {
                    if c.activity.window.is_some(){continue;}
                    c.pictures.send = false;
                    if let Some(reason) = c.choice.as_mut().and_then(|l| l.reason.as_mut()) {
                        reason.insert(&s.replace(char::is_control, " "));
                    } else if c.choosing() && (!c.approvals.is_empty() || c.offer.is_some()) {
                        let text = if let Some(o) = &mut c.offer {
                            o.draft(&s)
                        } else if let Some(choice) = &mut c.choice {
                            choice.draft(&s, true)
                        } else { s };
                        c.keep(&text);
                    } else {
                        c.paste(&s);
                    }
                    c.menu = None;
                }
                Some(Ok(Term::FocusGained)) => c.terminal.focus(true),
                Some(Ok(Term::FocusLost)) => c.terminal.focus(false),
                Some(Ok(Term::Resize(..))) => settle.changed(Instant::now()),
                Some(Ok(_)) => {}
                Some(Err(e)) => break Outcome::Ended(e.to_string()),
                None => break Outcome::Detached,
            },
            Some(failed) = c.returns.rx.recv() => c.restore_prompt(failed),
            f = feed.recv() => {
                match f {
                    Some(Feed::Event(e)) => {
                        c.seq = c.seq.max(e.seq);
                        c.event(&e);
                        // Draw a burst once.
                        while let Ok(next) = feed.try_recv() {
                            let e=match next{
                                Feed::Event(e)=>e,
                                Feed::Resumed=>{c.look_again();c.snapshot_activity();break;}
                                Feed::Interrupted(_)=>{c.activity.interrupted();break;}
                                Feed::Ended(m)=>break 'chat Outcome::Ended(m),
                            };
                            c.seq = c.seq.max(e.seq);
                            c.event(&e);
                            if c.finished.len() > 200 { break; }
                        }
                    }
                    Some(Feed::Interrupted(_)) => c.activity.interrupted(),
                    Some(Feed::Resumed) => {c.look_again();c.snapshot_activity();},
                    Some(Feed::Ended(m)) => break Outcome::Ended(m),
                    None => break Outcome::Ended(view::t("chat.connection_closed")),
                }
                if c.info["state"] == "deleted" {
                    break Outcome::Ended(view::t("chat.session_deleted"));
                }
            }
            m = rx.recv() => match m {
                Some(Msg::Process(g,k,v))=>c.background_result(g,k,v),
                Some(Msg::CommandError(message)) => {
                    if let Some(w) = &mut c.activity.window {
                        w.command_error = Some(message.clone());
                    }
                    c.print(red(&message));
                }
                Some(Msg::ActivityLog(id,v))=>c.show_log(id,v),
                Some(Msg::Snapshot(g,v))=>c.snapshot(g,v),
                Some(Msg::Control(refusal)) => {
                    // After `/release-control` the answer is of no use any more.
                    if refusal.is_none() && c.asking > 0 {
                        c.mode = "interactive".into();
                        (c.readonly, c.follow) = (false, false);
                    }
                    c.asking = c.asking.saturating_sub(1);
                    refusal.into_iter().for_each(|t| c.print(yellow(&t)));
                }
                Some(Msg::Print(t)) => {
                    if t.contains('\n') {
                        c.gap();
                    }
                    c.print(t);
                }
                Some(Msg::Show(s)) => {
                    if s.at(c.seen.width).contains('\n') {
                        c.gap();
                    }
                    c.print(s);
                }
                Some(Msg::End(o)) => break o,
                Some(Msg::Complete(word, v)) => c.offer(word, v),
                // An answer for what was typed before is of no use any more.
                Some(Msg::Menu(word, v)) => if word == c.editor.word() && !c.quiet { c.menu = Menu::new(word, v) },
                Some(Msg::HistoryWarning) => c.print(yellow(&c.t("chat.history_write"))),
                Some(Msg::Refresh(v)) => c.refresh_session(&v, None),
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
                Some(Msg::Send(p, given, original)) => {
                    c.give(given);
                    c.by_hand.clear();
                    c.send(&p, app.config.execution.while_busy == WhileBusy::Join, original);
                }
                Some(Msg::Rule(rule)) => {
                    let message = c.app.lang.tf("chat.rule_offer", &[("rule", &rule)]);
                    c.print(yellow(&message));
                    c.proposed_rule = Some(rule);
                }
                Some(Msg::ClosedApproval(id)) => c.close_approval(&id),
                Some(Msg::InterruptFailed(task)) => {
                    if c.cancelling.as_ref() == Some(&task) {
                        c.cancelling = None;
                        c.look_again();
                    }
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
                if !s.is_live(){ c.activity.interrupted(); } else if !c.link_state.is_live(){ c.snapshot_activity(); }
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
            // Only the main screen consumes the resize deadline. An expired
            // timer behind the inspector would keep waking this loop.
            () = tokio::time::sleep_until(settle.due().unwrap_or_else(Instant::now).into()),
                if c.activity.window.is_none() && settle.due().is_some() => {}
            _ = tick.tick(), if c.activity.window.is_some() || c.running.is_some()
                || c.activity.active_children() > 0 || !c.link_state.is_live()
                || c.shortcut.as_ref().is_some_and(|p| !p.expired()) || c.info["auto_approve"]["minutes"].as_u64().unwrap_or(0) > 0 => {}
            // The terminal was closed or the program was asked to end.
            _ = &mut quit => break Outcome::Exit,
        }
    };
    c.activity.window = None;
    let size = size();
    let (text, over) = c.output(size.0, settle.other);
    screen.paint(text.as_deref(), None, size, over)?;
    drafts.shown = std::mem::take(&mut c.shown);
    drafts.title = Some(c.terminal.title);
    c.bar.stop().await;
    c.stop_reading();
    c.load_history();
    if let Some(recall) = c.recall.take() {
        recall.finish().await;
    }
    let mut draft = c.put_down();
    if !matches!(outcome, Outcome::Ended(_)) {
        let mut history = c.editor.take_history();
        if !c.pastes.is_empty() {
            for t in &mut history {
                t.change(c.unpaste(&t.text));
            }
        }
        draft.back = Some(Back {
            seq: c.seq,
            streamed: std::mem::take(&mut c.streamed),
            partial: std::mem::take(&mut c.partial),
            md: std::mem::take(&mut c.md),
            proposed: c.proposed.clone(),
            steps_hidden: c.steps.hidden,
            history,
            history_loaded: c.history_loaded,
        });
    }
    draft.watched = Some(Watched { readonly: c.readonly, follow: c.follow, asked: c.asking > 0 });
    drafts.insert(id.clone(), draft);
    if !matches!(outcome, Outcome::Ended(_)) {
        let _ =
            tokio::time::timeout(Duration::from_secs(2), c.link.get("session.detach", json!({"session": id}))).await;
    }
    Ok(outcome)
}

/// Columns for text of this terminal.
fn columns() -> usize {
    screen::columns_for(size().0)
}
fn size() -> (u16, u16) {
    crossterm::terminal::size().unwrap_or((80, 24))
}

fn keys_text(lang: healix_core::Lang, width: usize) -> String {
    const KEYS: [&str; 17] = [
        "slash",
        "newline",
        "esc",
        "mode",
        "expand",
        "steps",
        "past",
        "history",
        "editor",
        "picture",
        "shell",
        "cancel",
        "leave",
        "chord",
        "revoke",
        "shift_enter",
        "redraw",
    ];
    let rows: Vec<String> = KEYS.iter().map(|k| lang.t(&format!("chat.key.{k}"))).collect();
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

impl Chat<'_> {
    /// An empty line before a new block, but never two.
    fn gap(&mut self) {
        if !self.blank {
            self.print(String::new());
        }
    }
    /// What stands above the input: a request, calls that run, unfinished text.
    fn above(&self, width: usize, height: usize, request_room: usize) -> String {
        if let Some(a) = self.approvals.front() {
            let (what, about) = crate::show::request(a, width, self.app.lang);
            // Metadata starts with the risk. Never let long paths or
            // explanations push the command and its risk off the screen.
            let about = screen::wrap(&about, width);
            let rows = screen::wrap(&what, width);
            let mut out = vec![];
            let budget = request_room.max(3);
            if budget > 6 {
                out.push(String::new());
            }
            let left = budget - out.len();
            let details = about.len().min(left.saturating_sub(3).max(1));
            let room = left - details;
            if room < 3 {
                out.extend(rows.into_iter().take(room));
            } else if rows.len() > room {
                out.extend(rows.iter().take(room - 1).cloned());
                let more = format!("… +{} · {}", rows.len() + 1 - room, self.t("chat.expand_hint"));
                out.push(yellow(&text::fit(&more, width)));
            } else {
                out.extend(rows);
            }
            out.extend(about.into_iter().take(details));
            return if view::color() { out.join("\n") } else { text::strip_ansi(&out.join("\n")) };
        }
        let mut out = vec![];
        if !self.partial.is_empty() {
            // The full line remains in the stream for scrollback. Bound
            // repeated work on a growing, unbroken line to the live area.
            let visible = width.saturating_mul(height).saturating_mul(4).max(1024);
            if self.partial.len() > visible {
                let start = self.partial.ceil_char_boundary(self.partial.len() - visible);
                out.push(format!("{}{}", view::symbol("…", "..."), &self.partial[start..]));
            } else {
                out.push(self.md.unfinished(&self.partial));
            }
        }
        let room =
            if height < 20 || self.app.config.ui.density == healix_core::config::Density::Compact { 1 } else { 5 };
        out.extend(self.activity.live(self.app.lang, room, width));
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
    fn print(&mut self, s: impl Into<Source>) {
        let s = s.into();
        let t = s.at(self.seen.width);
        self.shown.push(s, &t);
        self.put(t);
    }
    /// What stands in the transcript already.
    fn put(&mut self, t: String) {
        self.blank = t.is_empty() || t.ends_with('\n');
        self.small = false;
        self.finished.push(t);
    }
    /// A whole line of the answer that is being written.
    fn answer_line(&mut self, l: &str) {
        self.shown.line(&self.md, l);
        if let Some(t) = self.md.line(l) {
            self.put(t);
        }
    }
    fn answer_ends(&mut self) {
        self.shown.end(&self.md);
        if let Some(t) = self.md.finish() {
            self.put(t);
        }
        self.md = Markdown::answer(self.seen.width);
    }
    fn set_width(&mut self, width: usize) {
        (self.seen.width, self.md.width) = (width, width);
    }
    /// What goes above the live area of a terminal with so many columns, and
    /// over what of it. `moved`: it had another number meanwhile.
    fn output(&mut self, cols: u16, moved: bool) -> (Option<String>, Over) {
        let new = std::mem::take(&mut self.finished);
        let before = self.shown.cols.replace(cols);
        let again = std::mem::take(&mut self.again);
        if !self.shown.off && (again || moved || before.is_some_and(|b| b != cols)) {
            let width = screen::columns_for(cols);
            self.set_width(width);
            return (self.shown.at(width, cols.into(), self.app.lang), Over::All);
        }
        ((!new.is_empty()).then(|| new.join("\n")), if again { Over::Screen } else { Over::Live })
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
        match self.kind {
            Kind::Daemon => about.push(self.t("chat.local_daemon")),
            Kind::Standalone => about.push(self.t("chat.standalone_mode")),
            Kind::Remote(_) => {}
        }
        // On another computer it matters where and as whom.
        if matches!(self.kind, Kind::Remote(_)) {
            about.push(format!("{}@{}", view::clean(&h.user), view::clean(&h.hostname)));
        }
        self.print(dim(&about.join(" · ")));
        if matches!(self.kind, Kind::Daemon) && healix_core::version::newer(healix_core::brand::version(), &h.version) {
            self.print(yellow(&crate::daemon::old_daemon()));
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
            let ui = &self.app.config.ui;
            if ui.screen_reader {
                return name;
            }
            let marker = if ui.reduce_motion || !self.approvals.is_empty() || self.question.is_some() {
                view::symbol("▸", ">")
            } else if ui.ascii {
                ["-", "/", "|", "\\"][frame]
            } else {
                SPIN[frame]
            };
            let mut out = cyan(&format!("{marker} {name}{}", view::symbol("…", "...")));
            let took = view::secs(since.elapsed().as_secs() as i64);
            out.push_str(&dim(&if self.mode == "interactive" {
                format!(" ({took} · {})", self.t("chat.interrupt_hint"))
            } else {
                format!(" ({took})")
            }));
            if self.activity.has_live_details() {
                out.push_str(&dim(&format!(" · {}", self.t("chat.details_hint"))));
            }
            let counts = self.app.lang.attempt_counts(i);
            if !counts.is_empty() {
                out.push_str(&dim(&format!(" · {counts}")));
            }
            return out;
        }
        if self.clearing() {
            dim(&self.t("chat.esc_clears"))
        } else if self.going_back() {
            dim(&self.t("chat.esc_rewinds"))
        } else if self.activity.has_live_details() {
            dim(&self.t("chat.details_hint"))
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
        let scope = &self.info["auto_approve"];
        if scope.is_object() {
            return format!("{} {}", yellow(&self.auto_badge(scope)), self.input_label());
        }
        if let Some(p) = &self.shortcut {
            return format!(
                "{} {}",
                yellow(&self.t(if p.expired() { "auto.expired" } else { "auto.ready" })),
                self.input_label()
            );
        }
        self.input_label()
    }

    fn input_label(&self) -> String {
        if self.choice.as_ref().is_some_and(|c| c.reason.is_some()) {
            return format!("{} ", bold(&self.t("chat.choice.reason")));
        }
        if self.asking_switch.is_some() {
            return yellow(&self.t("chat.switch_to"));
        }
        if self.mode != "interactive" {
            return dim("(ro) ");
        }
        if !self.approvals.is_empty() {
            return bold(&format!("{} {}", view::symbol("▌", "!"), self.t("chat.approve_prompt")));
        }
        if self.question.is_some() {
            return yellow(&self.t("chat.answer_prompt"));
        }
        match environment(self.app, &self.kind) {
            Some(e) if e == "PRODUCTION" => format!("{} {} ", red(&place(&self.kind)), view::prompt()),
            _ => format!("{} ", view::prompt()),
        }
    }

    // ---- events ----

    /// Everything about the open request, or the latest shortened result, then
    /// the one before.
    fn expand(&mut self) {
        let t = match self.approvals.front() {
            Some(a) => {
                Some(format!("{}\n{}", yellow(&self.t("chat.approval_required")), view::approval(a, self.app.lang)))
            }
            None => self.seen.expand(),
        };
        let t = t.unwrap_or_else(|| dim(&self.t("chat.expand_none")));
        self.gap();
        self.print(t);
    }
    /// Set typed text aside, so that it is never taken for an answer.
    fn stash(&mut self) {
        self.menu = None;
        if self.stash.is_none() {
            self.stash = Some(match &mut self.asking_switch {
                Some(t) => std::mem::take(t),
                None => self.editor.take(),
            });
        }
    }
    fn unstash(&mut self) {
        let Some(s) = self.stash.take() else { return };
        let place = self.asking_switch.as_mut();
        // An answer that nobody waits for any more is not lost.
        let old = place.map_or_else(|| self.editor.take(), std::mem::take);
        if !old.text.trim().is_empty() {
            self.editor.remember(old);
        }
        match &mut self.asking_switch {
            Some(t) => *t = s,
            None => self.editor.put(s),
        }
    }
    /// The question for a session is over, and the input is what it was.
    fn no_switch(&mut self) {
        if let Some(t) = self.asking_switch.take() {
            self.editor.put(t);
        }
    }
    /// Texts that wait for the input.
    fn waiting(&mut self) -> impl Iterator<Item = &mut Text> {
        self.stash.iter_mut().chain(&mut self.asking_switch)
    }
    /// Empty the input. The arrow brings the text back.
    fn clear_input(&mut self) {
        self.stop_reading();
        let s = self.editor.take();
        self.editor.remember(s);
        self.last_clear = None;
    }

    // ---- input ----

    fn key(&mut self, k: KeyEvent) -> Option<Outcome> {
        let back = self.going_back();
        self.last_back = None;
        self.pictures.send = false;
        if self.chord {
            self.chord = false;
            return match healix_tui::keys::code(&k) {
                KeyCode::Char('d') => self.leave(Outcome::Detached),
                // Revocation remains available while a question covers the input.
                KeyCode::Char('r') if self.can(auto::METHOD) => {
                    self.auto_request = Some(auto::Action::Off);
                    None
                }
                KeyCode::Char('n') => self.leave(Outcome::Next),
                KeyCode::Char('p') => self.leave(Outcome::Previous),
                KeyCode::Char('c') => self.leave(Outcome::New(None)),
                KeyCode::Char('o') => self.leave(Outcome::Dashboard),
                KeyCode::Char('s') if self.from_dashboard => self.leave(Outcome::Switcher),
                KeyCode::Char('s') => {
                    self.menu = None;
                    self.asking_switch = Some(self.editor.take());
                    self.op(Slash::try_parse_from(["session", "list"]).ok()?.op);
                    None
                }
                _ => None,
            };
        }
        if let KeyCode::F(n) = k.code
            && k.modifiers.is_empty()
            && self.asking_switch.is_none()
            && self.approvals.is_empty()
            && self.question.is_none()
            && self.offer.is_none()
            && let Some(action) = self.app.config.ui.shortcuts.get(&format!("F{n}"))
        {
            // Never expand configured text into a prompt or arbitrary command.
            return match action.as_str() {
                "activity" => {
                    self.inspect(0, "");
                    None
                }
                "steps" => {
                    self.toggle_steps();
                    None
                }
                "history" => Some(Outcome::Past),
                "status" => self.slash("status"),
                "context" => self.slash("context"),
                "help" => self.slash("help"),
                _ => None,
            };
        }
        if k.code == KeyCode::Char('b') && k.modifiers == KeyModifiers::CONTROL {
            self.chord = true;
            return None;
        }
        if self.asking_switch.is_some() && k.code == KeyCode::Esc {
            self.no_switch();
            return None;
        }
        if k.code == KeyCode::BackTab || k.code == KeyCode::Tab && k.modifiers.contains(KeyModifiers::SHIFT) {
            self.next_mode();
            return None;
        }
        if k.modifiers == KeyModifiers::CONTROL && self.asking_switch.is_none() {
            match k.code {
                KeyCode::Char('o') => {
                    if self.approvals.is_empty() {
                        self.inspect(0, "");
                    } else {
                        self.expand();
                    }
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
        if let Some(choice) = self.choice.as_mut()
            && let Some(reason) = &mut choice.reason
        {
            if !choice.sent {
                match k.code {
                    KeyCode::Esc => choice.reason = None,
                    KeyCode::Enter => {
                        self.reply(Reply::Explain);
                    }
                    _ => {
                        if matches!(reason.key(k), Action::Interrupt | Action::Eof) {
                            choice.reason = None;
                        }
                    }
                }
            }
            return None;
        }
        if copy::is_key(&k) && self.asking_switch.is_none() {
            self.load_history();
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
                    self.clear_input();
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
        if matches!(k.code, KeyCode::Up | KeyCode::Down) {
            self.load_history();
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
        let open = self.asking_switch.is_some() || self.question.is_some() || !self.approvals.is_empty();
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
        if let Some(c) = &self.choice
            && c.reason.is_some()
            && !c.sent
            && open.is_none_or(|a| a["id"] != c.id.as_str())
        {
            self.dismissed_reason = Some(c.id.clone());
        }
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
        (self.choice.is_some() || self.offer.is_some()) && self.asking_switch.is_none() && self.editor.buf.is_empty()
    }
    /// Text that was on its way when an approval appeared.
    fn keep(&mut self, s: &str) {
        self.stash.get_or_insert_default().push(s);
    }
    /// Of the list that asks for a decision, if there is one.
    fn arm(&mut self) -> Option<&mut choice::Arm> {
        match (&mut self.offer, &mut self.choice) {
            (Some(o), _) => Some(&mut o.arm),
            (None, Some(c)) => Some(c.arm()),
            _ => None,
        }
    }
    /// Whether the list took the key.
    fn choose(&mut self, k: KeyEvent) -> bool {
        if self.cancelling.is_some() && !self.approvals.is_empty() {
            if let KeyCode::Char(ch) = k.code
                && k.modifiers.is_empty()
            {
                self.keep(&ch.to_string());
            }
            return true;
        }
        if self.offer.is_some() {
            return self.choose_grants(k);
        }
        let Some(c) = &mut self.choice else { return false };
        use choice::Input;
        let (approval, plan) = (c.is_approval(), c.is_plan());
        let command = k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let meant = c.meant(self.last_key);
        match k.code {
            _ if command => return false,
            KeyCode::Esc if approval => return self.reply(Reply::Deny),
            KeyCode::Esc if plan => return self.reply(Reply::Plan("no")),
            KeyCode::Char(ch) if plan && meant && ch.is_ascii_digit() => {
                c.letter(ch);
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Tab => {
                if c.input != Input::Draft {
                    c.input = Input::Fresh;
                    c.step(k.code != KeyCode::Up);
                }
            }
            KeyCode::Enter if matches!(c.input, Input::Draft | Input::Pasted | Input::Saved) => {
                c.input = Input::Saved;
                self.print(dim(&self.t("chat.choice.saved")));
            }
            KeyCode::Enter if meant => {
                let r = c.rows[c.at].1.clone();
                return self.reply(r);
            }
            KeyCode::Enter => {}
            // Commands work meanwhile; any other text answers a question.
            KeyCode::Char('/') if meant && matches!(c.input, Input::Fresh | Input::Saved) => return false,
            KeyCode::Char(ch) if approval => {
                let previous = c.at;
                if meant && matches!(c.input, Input::Fresh | Input::Saved | Input::Pasted) && c.letter(ch) {
                    let reply = &c.rows[c.at].1;
                    if *reply == Reply::Explain && !ch.is_ascii_digit() {
                        c.input = Input::Fresh;
                        return self.reply(Reply::Explain);
                    }
                    if c.input != Input::Pasted || matches!(reply, Reply::Deny | Reply::DenyStop) {
                        c.input = Input::Shortcut(ch, previous);
                        return true;
                    }
                    c.at = previous;
                }
                let text = c.draft(&ch.to_string(), false);
                self.keep(&text);
            }
            KeyCode::Backspace if approval => {
                if let Input::Shortcut(_, previous) = c.input {
                    c.at = previous;
                } else if matches!(c.input, Input::Draft | Input::Pasted)
                    && let Some(s) = &mut self.stash
                {
                    s.pop();
                }
                c.input = Input::Draft;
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
        let mut reason = None;
        if r == Reply::Explain {
            let Some(editor) = &c.reason else {
                c.reason = Some(Editor::default());
                return true;
            };
            let text = editor.buf.trim();
            if text.is_empty() || text.chars().count() > 512 || text.contains(char::is_control) {
                self.print(yellow(&self.t("e.invalid_denial_reason")));
                return true;
            }
            reason = Some(healix_core::redact::redact(text));
        }
        c.sent = true;
        let (method, p) = match (&r, self.approvals.front(), &self.question) {
            (Reply::Answer(text), _, Some(q)) => {
                let p = json!({"session": self.id, "question": q["id"], "text": text});
                let line = format!("  {} {}", view::prompt(), view::clean(text));
                self.print(line);
                ("question.answer", p)
            }
            (Reply::Plan(a), _, Some(q)) => ("plan.answer", plan::answer(&self.id, q, a, "")),
            // Bound to the request that was shown.
            (_, Some(a), _) => {
                self.decided = a["id"].as_str().map(String::from);
                let decision = match r {
                    Reply::Approve | Reply::Always => "approve",
                    Reply::Deny => "deny",
                    Reply::DenyStop => "deny_stop",
                    Reply::Explain => "deny_explain",
                    _ => return true,
                };
                let mut p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": decision,
                    "remember": r == Reply::Always,
                    "suggest_rule": r==Reply::Approve && self.mode=="interactive" && !matches!(self.kind,Kind::Remote(_))});
                if matches!(r, Reply::DenyStop | Reply::Explain) {
                    p["expected_task"] = a["context"]["caller"]["task"].clone();
                    p["reason"] = json!(reason);
                }
                ("approval.resolve", p)
            }
            _ => return true,
        };
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            let direct = p["suggest_rule"] == true;
            match link.act(method, p).await {
                Ok(answer) if direct => {
                    if let Some(rule) = answer["suggestion"].as_str()
                        && healix_agent::policy::known_suggestion(rule)
                    {
                        let _ = tx.send(Msg::Rule(rule.to_owned()));
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = tx.send(Msg::Print(red(&view::clean(&e.text(view::screen())))));
                    let _ = tx.send(Msg::Unsent);
                }
            }
        });
        true
    }

    /// Ask, accept edits, temporary auto-approval, plan, then ask again.
    fn next_mode(&mut self) {
        if self.mode != "interactive" {
            let m = self.t("chat.need_control");
            self.print(yellow(&m));
            return;
        }
        if self.info["auto_approve"].is_object() && self.can(auto::METHOD) {
            self.menu = None;
            self.auto_request = Some(if self.can("plan") && self.may_review_auto() {
                auto::Action::OffThenPlan
            } else {
                auto::Action::Off
            });
            return;
        }
        let edits = self.info["accept_edits"] == true;
        let asks = self.info["permission"] == "interactive" && !edits && self.can("accept_edits");
        if self.can("plan") && !asks && !self.plans() && self.info["permission"] != "read_only" {
            if edits && self.can(auto::METHOD) && self.may_review_auto() {
                self.menu = None;
                self.auto_request = Some(auto::Action::Cycle);
                return;
            }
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
        if self.cancelling.is_some() {
            return;
        }
        let m = self.t("chat.cancelling");
        self.print(yellow(&m));
        let Some((task, _)) = self.running.clone().filter(|_| !self.approvals.is_empty()) else {
            return self.call("session.interrupt", json!({"session": self.id}), |_| None);
        };
        self.cancelling = Some(task.clone());
        let (link, tx, lang) = (self.link.clone(), self.tx.clone(), self.app.lang);
        let p = json!({"session": self.id, "expected_task": task});
        tokio::spawn(async move {
            if let Err(e) = link.act("session.interrupt", p).await {
                let _ = tx.send(Msg::Print(red(&copy::why(lang, &e))));
                let _ = tx.send(Msg::InterruptFailed(task));
            }
        });
    }

    fn interrupt(&mut self) -> Option<Outcome> {
        if self.asking_switch.is_some() {
            self.no_switch();
            return None;
        }
        if !self.editor.buf.is_empty() {
            self.clear_input();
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
    /// `show` is asked again when the width changes, so it only shows.
    fn query(&self, method: &'static str, p: Value, show: impl Fn(&Value, usize) -> String + Send + Sync + 'static) {
        self.query_and(method, p, |_| {}, show);
    }
    /// The same, where the answer is also taken note of, once.
    fn query_and(
        &self,
        method: &'static str,
        p: Value,
        note: impl FnOnce(&Value) + Send + 'static,
        show: impl Fn(&Value, usize) -> String + Send + Sync + 'static,
    ) {
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            let _ = tx.send(match link.get(method, p).await {
                Ok(v) => {
                    note(&v);
                    Msg::Show(Source::laid(v.to_string().len(), move |w| show(&v, w)))
                }
                Err(e) => Msg::Print(red(&view::clean(&e.text(view::screen())))),
            });
        });
    }

    fn submit(&mut self, s: String) -> Option<Outcome> {
        let s = self.unpaste(s.trim());
        let sent = std::mem::take(&mut self.editor.sent);
        (self.by_hand, self.burst) = (sent.by_hand(), None);
        let with = sent.with;
        let pending = self.proposed_rule.take();
        if s.split_whitespace().next() == Some("/allow-rule") {
            let saved = pending.as_deref().is_some_and(|rule| {
                if matches!(self.kind, Kind::Remote(_))
                    || self.mode != "interactive"
                    || !with.is_empty()
                    || self.by_hand.trim() != s
                    || s != format!("/allow-rule {rule}")
                {
                    return false;
                }
                self.app
                    .edit_config(|doc| {
                        if doc["permissions"].is_null() {
                            doc["permissions"] = json!({});
                        }
                        let Some(permissions) = doc["permissions"].as_object_mut() else {
                            anyhow::bail!("permissions")
                        };
                        let Some(allow) = permissions.entry("allow").or_insert_with(|| json!([])).as_array_mut() else {
                            anyhow::bail!("permissions.allow")
                        };
                        if !allow.iter().any(|a| a == rule) {
                            allow.push(json!(rule));
                        }
                        Ok(())
                    })
                    .is_ok()
            });
            let message = self.t(if saved { "chat.rule_saved" } else { "chat.rule_skipped" });
            self.print(yellow(&message));
            return None;
        }
        if self.asking_switch.is_some() {
            self.no_switch();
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
            // Only keep public, argument-free command names in this chat.
            // Never use the saved input history to suggest actions.
            if !matches!(first, "/undo" | "/review")
                && let Some(name) = guide::COMMON.iter().copied().find(|name| *name == first)
            {
                self.recent_commands.retain(|other| *other != name);
                self.recent_commands.insert(0, name);
                self.recent_commands.truncate(4);
            }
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
            self.print(format!("  {} {}", view::prompt(), text));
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
        self.send(&s, join, s.clone());
        None
    }

    /// What cannot go now is in the input again.
    fn put_back(&mut self, s: &str, with: Vec<Attached>) {
        self.paste(s);
        self.editor.with = with;
    }

    /// Give a prompt to this session: to the running task, or after it.
    fn send(&self, prompt: &str, join: bool, original: String) {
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
        if busy {
            let excerpt =
                text::fit(&view::clean(&healix_core::redact::redact(original.trim())).replace(['\n', '\r'], " "), 80);
            let _ = self.tx.send(Msg::Print(dim(&format!("{} · {excerpt}", self.t("activity.sending")))));
        }
        let (link, tx, delivery) = (self.link.clone(), self.tx.clone(), self.submission(original));
        tokio::spawn(async move {
            if let Some(v) = delivery.deliver(&link, p).await
                && busy
            {
                let _ = tx.send(Msg::Print(dim(&format!("{note} ({})", view::short(&v["id"])))));
            }
        });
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
        let mut unknown = self.app.lang.tf("chat.unknown_command", &[("command", name)]);
        if let Some(hint) = slash::suggest(name) {
            unknown += &format!(" · {} /{hint}", self.t("activity.try"));
        }
        let known = self.commands.iter().any(|c| c.0 == name);
        let given = self.given();
        let original = format!("/{name} {args}").trim_end().to_owned();
        tokio::spawn(async move {
            let _ = tx.send(match link.get("command.expand", p).await {
                Ok(v) => Msg::Send(copy::with_words(v["prompt"].as_str().unwrap_or(""), &given), given, original),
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
                let v = link.export(&me).await?;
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
        let delivery = self.submission(format!("/{} {prompt}", if copy { "branch" } else { "side" }));
        let me = self.id.clone();
        let mut p = json!({"prompt": prompt, "background": true});
        self.add_pictures(&mut p, prompt);
        self.add_typed(&mut p, prompt);
        tokio::spawn(async move {
            let v = match link.act_now("session.fork", json!({"session": me, "history": copy})).await {
                Ok(v) => v,
                Err(e) => return delivery.failed(e.into()),
            };
            p["session"] = v["id"].clone();
            if delivery.deliver(&link, p).await.is_some() {
                let _ = tx.send(Msg::Print(dim(&hint.replace("{session}", &view::short(&v["id"])))));
            }
        });
    }

    fn load_history(&mut self) {
        if self.history_loaded {
            return;
        }
        self.history_loaded = true;
        let prior = self.recall.as_mut().map(input_history::Recall::load).unwrap_or_default();
        self.pictures.begin(&Value::Null, &prior);
        let local = self.editor.take_history();
        for item in prior.into_iter().chain(local) {
            self.editor.remember(item);
        }
    }

    fn save_history(&mut self, s: &str, with: &[Attached]) {
        self.done_with(s, with);
        if !self.recall.as_ref().is_some_and(|r| r.enqueue(s, with)) {
            self.print(yellow(&self.t("chat.history_write")));
        }
    }
}
