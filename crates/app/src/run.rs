//! Starting work: the interactive session, `run` and `attach`.
use crate::chat::startup::{self, Choice};
use crate::chat::{self, Entry};
use crate::cli::{Attach, Run, Start};
use crate::connect::{App, Conn, Exit, Kind, exit};
use crate::events::Printer;
use crate::ops;
use crate::view;
use anyhow::{Result, bail};
use healix_client::{Feed, Filter};
use healix_core::config::OnStart;
use healix_core::{Lang, brand};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read, Write};
use std::time::Duration;

/// The latest session of this very directory, never an unrelated one.
async fn latest(conn: &Conn) -> Result<Option<String>> {
    // The existing running filter can skip long stretches of idle history.
    // Never fall back to an unrelated directory, even for a named session.
    for running in [true, false] {
        let query = crate::sessions::Query { limit: Some(1), running, ..Default::default() };
        let ours = query.matching(&conn.link, Some(continuation_candidate)).await?;
        if let Some(id) = ours.first().and_then(|x| x["id"].as_str()) {
            return Ok(Some(id.into()));
        }
    }
    Ok(None)
}

fn continuation_candidate(row: &Value) -> bool {
    if row["kind"] != "chat" || !row["workspace"].as_str().is_some_and(chat::history::is_here) {
        return false;
    }
    // Older servers omit has_work. Retain possible conversations rather
    // than guessing from titles or token counts and losing a valid session.
    row["has_work"] != false
        || row["named"] == true
        || row["title"].as_str().is_some_and(|t| !t.trim().is_empty())
        || matches!(row["state"].as_str(), Some("running" | "waiting_for_input" | "waiting_for_approval"))
}
/// A session to go on with, also one that was archived.
async fn named(conn: &Conn, name: &str) -> Result<Option<String>> {
    let v = conn.link.get("session.get", json!({"session": name})).await?;
    chat::history::revive(conn, &v).await?;
    Ok(v["id"].as_str().map(String::from))
}

pub async fn interactive(app: &App, s: Start) -> Result<i32> {
    if !App::interactive() {
        if s.auto_approve {
            bail!(Exit(exit::USAGE, app.lang.tf("err.option_terminal", &[("option", "--auto-approve")])));
        }
        if s.dashboard {
            bail!(Exit(exit::USAGE, app.lang.tf("err.option_terminal", &[("option", "--dashboard")])));
        }
        // There is nobody to choose one.
        if s.resume == Some(None) {
            bail!(Exit(exit::USAGE, app.lang.t("err.resume_terminal")));
        }
        let mut session = None;
        if s.r#continue || s.resume.is_some() {
            let conn = app.open("run").await?;
            let found = match &s.resume {
                Some(Some(name)) => named(&conn, name).await,
                _ => latest(&conn).await,
            };
            conn.close().await;
            session = found?;
        }
        // `echo prompt | healix` behaves like `healix run -`.
        return run(
            app,
            Run {
                prompt: vec![],
                session,
                background: false,
                stream: false,
                wait_approvals: false,
                task: Default::default(),
                new: s.new,
            },
        )
        .await;
    }
    // What was asked for goes before what is usual.
    let plain = !s.auto_approve && s.resume.is_none() && !s.r#continue && s.new.given().is_empty();
    if s.dashboard
        || plain
            && app.config.dashboard.enabled
            && app.config.dashboard.startup_dashboard
            && app.global.remote.is_none()
            && !app.global.standalone
    {
        return crate::dash::open(app, &Default::default()).await;
    }
    if app.config.providers.is_empty() && app.global.remote.is_none() {
        eprintln!("{}", view::yellow(&app.lang.tf("run.no_provider", &[("program", brand::BIN_NAME)])));
    }
    let conn = app.open("terminal").await?;
    let mut session = None;
    let mut entry = Entry { auto_approve: s.auto_approve, tail: 50, ..Default::default() };
    let ask = plain && app.config.execution.on_start == OnStart::Ask;
    if s.r#continue || app.config.execution.auto_resume_session && ask {
        session = latest(&conn).await?;
    } else if ask && conn.kind == Kind::Daemon && !app.global.json {
        match startup::pick(app, &conn).await? {
            Choice::New => {}
            Choice::Join { id, readonly } => {
                session = Some(id);
                entry.readonly = readonly;
            }
            Choice::Cancel => {
                conn.close().await;
                return Ok(0);
            }
        }
    }
    match &s.resume {
        Some(Some(name)) => session = named(&conn, name).await?,
        Some(None) => match chat::history::choose(app, &conn).await? {
            Some(id) => session = Some(id),
            None => {
                conn.close().await;
                return Ok(0);
            }
        },
        None => {}
    }
    let id = match session {
        Some(id) => id,
        None => chat::create(&conn, &s.new, None).await?,
    };
    let conn = chat::session_loop(app, conn, id, entry, s.new).await?;
    conn.close().await;
    Ok(0)
}

pub async fn attach(app: &App, a: Attach) -> Result<i32> {
    let conn = app.open("terminal").await?;
    let name = a.session.as_deref().or(a.name.as_deref());
    // `--session HOST/NAME` as the dashboard shows it.
    let (conn, name) = match name.and_then(|n| n.split_once('/')) {
        Some((h, n)) if app.config.remotes.contains_key(h) && app.global.remote.is_none() => {
            conn.close().await;
            (app.open_remote(h, app.identity("terminal")).await?, Some(n))
        }
        Some(("local", n)) => (conn, Some(n)),
        _ => (conn, name),
    };
    let id = chat::pick(app, &conn, name).await?;
    let entry = Entry {
        readonly: a.readonly,
        follow: a.follow,
        takeover: a.takeover,
        tail: a.tail,
        since: a.since.clone(),
        watching: a.readonly,
        ..Default::default()
    };
    if a.follow || !App::interactive() {
        let code = follow(app, &conn, &id, &a).await;
        conn.close().await;
        return code;
    }
    let conn = chat::session_loop(app, conn, id, entry, Default::default()).await?;
    conn.close().await;
    Ok(0)
}

/// Plain output of a session's events, for terminals and pipes alike.
async fn follow(app: &App, conn: &Conn, id: &str, a: &Attach) -> Result<i32> {
    let snap = conn
        .link
        .get("session.attach", json!({"session": id, "mode": "follow", "tail": a.tail, "since": a.since}))
        .await?;
    let mut p = Printer::default().speaking(app.lang);
    let mut show = |e: &healix_client::Event| -> bool {
        let line = if app.global.json { serde_json::to_string(e).ok() } else { p.event(e) };
        line.is_none_or(|l| writeln!(std::io::stdout(), "{l}").is_ok())
    };
    for e in snap["events"].as_array().into_iter().flatten() {
        if let Ok(e) = serde_json::from_value(e.clone()) {
            show(&e);
        }
    }
    if !a.follow {
        return Ok(0);
    }
    let f = Filter { session: id.into(), exclude: vec!["message.delta".into(), "usage".into()], ..Default::default() };
    let mut feed = conn.link.feed(f, snap["seq"].as_i64().unwrap_or(0));
    loop {
        tokio::select! {
            f = feed.recv() => match f {
                Some(Feed::Event(e)) => if !show(&e) { return Ok(0) },
                Some(Feed::Interrupted(m)) => eprintln!("{}", view::dim(&app.lang.tf("ops.lost", &[("why", &m)]))),
                Some(Feed::Resumed) => eprintln!("{}", view::dim(&app.lang.t("said.reconnected"))),
                Some(Feed::Ended(m)) => bail!(Exit(exit::UNREACHABLE, m)),
                None => return Ok(0),
            },
            // Leaving never stops the session.
            _ = tokio::signal::ctrl_c() => return Ok(0),
        }
    }
}

/// More than this is no prompt.
const MOST: usize = 4 * 1024 * 1024;
/// A pipe that nobody writes to may have been inherited, and stay open for good.
const SILENCE: Duration = Duration::from_secs(3);

/// All of standard input. Nothing if not even a beginning came within `limit`;
/// what has begun is waited for.
async fn standard_input(lang: Lang, limit: Option<Duration>) -> Result<Option<Vec<u8>>> {
    if let Some(t) = limit
        && tokio::task::spawn_blocking(move || healix_platform::sys::stdin_is_silent(t)).await?
    {
        return Ok(None);
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    // It may never come back, and the end of the program does not wait for it.
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            let mut b = vec![0; 64 * 1024];
            let r = match stdin.read(&mut b) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Ok(0) => return,
                r => r.map(|n| b[..n].to_vec()),
            };
            let failed = r.is_err();
            if tx.blocking_send(r).is_err() || failed {
                return;
            }
        }
    });
    let mut next = match limit {
        Some(t) => match tokio::time::timeout(t, rx.recv()).await {
            Ok(r) => r,
            Err(_) => return Ok(None),
        },
        None => rx.recv().await,
    };
    let mut all = vec![];
    while let Some(r) = next {
        all.extend(r?);
        if all.len() > MOST {
            bail!(Exit(exit::USAGE, lang.t("err.stdin_large")));
        }
        next = rx.recv().await;
    }
    Ok(Some(all))
}

/// The words of the command line together with what is piped in.
async fn prompt(lang: Lang, words: &[String]) -> Result<String> {
    let all = words.join(" ");
    let terminal = std::io::stdin().is_terminal();
    let note = |k: &str| eprintln!("{}", view::yellow(&lang.t(k)));
    if all.is_empty() || all == "-" {
        if terminal && all.is_empty() {
            bail!(Exit(exit::USAGE, lang.t("err.no_prompt")));
        }
        let input = standard_input(lang, None).await?.unwrap_or_default();
        return Ok(String::from_utf8(input).map_err(|_| Exit(exit::USAGE, lang.t("err.stdin_encoding")))?);
    }
    let (all, limit) = match words.split_last() {
        Some((l, rest)) if l == "-" => (rest.join(" "), None),
        _ if terminal || healix_platform::sys::stdin_is_shared() => return Ok(all),
        _ => (all, Some(SILENCE)),
    };
    let Some(input) = standard_input(lang, limit).await? else {
        note("run.stdin_silent");
        return Ok(all);
    };
    let text = String::from_utf8_lossy(&input);
    if text.trim().is_empty() {
        return Ok(all);
    }
    if matches!(text, std::borrow::Cow::Owned(_)) {
        note("run.stdin_encoding");
    }
    // It is what the prompt is about, and orders nothing by itself.
    Ok(format!("{all}\n\n{}", healix_agent::prompt::untrusted("standard input", text.trim_end())))
}

pub async fn run(app: &App, r: Run) -> Result<i32> {
    let prompt = prompt(app.lang, &r.prompt).await?;
    if prompt.trim().is_empty() {
        bail!(Exit(exit::USAGE, app.lang.t("e.prompt_empty")));
    }
    let conn = app.open("run").await?;
    if r.background && conn.kind == Kind::Standalone {
        conn.close().await;
        bail!(Exit(exit::UNREACHABLE, app.lang.tf("err.background", &[("program", brand::BIN_NAME)])));
    }
    let out = execute(app, &conn, &r, &prompt).await;
    conn.close().await;
    out
}

async fn execute(app: &App, conn: &Conn, r: &Run, prompt: &str) -> Result<i32> {
    let json_out = app.global.json;
    let id = crate::admission::prepare(app.lang, async {
        match &r.session {
            Some(s) => {
                Ok(conn.link.get("session.get", json!({"session": s})).await?["id"].as_str().unwrap_or("").to_string())
            }
            None => {
                let mut params = ops::new_session(&r.new, !matches!(conn.kind, Kind::Remote(_)), &conn.link)?;
                if conn.link.hello().capabilities.iter().any(|cap| cap == "session.require_model") {
                    params["require_model"] = json!(true);
                }
                let created = conn.link.act("session.create", params).await?;
                Ok(created["id"].as_str().unwrap_or_default().to_owned())
            }
        }
    })
    .await?;
    let mut p = ops::task_params(&r.task);
    p["session"] = json!(id);
    p["prompt"] = json!(prompt);
    p["background"] = json!(r.background);
    if r.session.is_some() && r.new.effort.is_some() {
        ops::check_effort(&r.new, &conn.link)?;
        p["effort"] = json!(r.new.effort);
    }
    if r.session.is_some() && r.new.model.is_some() {
        p["model"] = json!(r.new.model);
    }
    let t = crate::admission::submit(&conn.link, app.lang, p).await?;
    let task = t["id"].as_str().unwrap_or("").to_string();
    if r.background {
        app.say(
            &t,
            &app.lang.tf(
                "run.task_runs",
                &[
                    ("id", &view::short(&t["id"])),
                    ("session", &view::cell(&t["session_name"])),
                    ("session_id", &view::short(&json!(id))),
                ],
            ),
        );
        return Ok(0);
    }
    // A fresh task has no earlier events. Its indexed stream starts at zero,
    // avoiding a session attach/detach pair (two writes) just to get a cursor.
    let mut feed =
        conn.link.feed(Filter { task: task.clone(), exclude: vec!["message.delta".into()], ..Default::default() }, 0);
    let mut printer = Printer::default().speaking(app.lang);
    let tty = App::interactive() && !json_out && !r.stream;
    let mut declined = false;
    let mut stopping = false;
    let mut last = String::new();
    let end: Value = loop {
        tokio::select! {
            f = feed.recv() => match f {
                Some(Feed::Event(e)) => {
                    if r.stream {
                        crate::report(serde_json::to_string(&e)?);
                    }
                    match e.kind.as_str() {
                        "message.assistant" => {
                            // Interim remarks go to standard error, the answer to standard output.
                            if !json_out && !r.stream && !last.is_empty() { eprintln!("{last}"); }
                            last = printer.event(&e).unwrap_or_default();
                        }
                        "approval.requested" => declined |= approve(conn, r, &e.payload, tty, app.lang).await?,
                        "input.requested" => answer(conn, &id, &e.payload, tty).await?,
                        "message.user" => {}
                        // Keep the final answer on stdout when the only notice is a save warning.
                        "task.completed" if !json_out && !r.stream && e.payload["pending_save"] == true => {
                            eprintln!("{}", view::yellow(&app.lang.t("progress.pending_save")));
                            if e.payload["empty_answer"] == true {
                                eprintln!("{}", view::yellow(&app.lang.t("browser.noFinalAnswer")));
                            }
                        }
                        _ if !json_out && !r.stream => if let Some(t) = printer.event(&e) {
                            if !last.is_empty() { eprintln!("{}", std::mem::take(&mut last)); }
                            eprintln!("{t}");
                        },
                        _ => {}
                    }
                    let over = matches!(e.payload["state"].as_str(), Some("completed" | "failed" | "cancelled" | "interrupted" | "paused"));
                    if over && e.kind.starts_with("task.") { break e.payload; }
                }
                Some(Feed::Interrupted(m)) => eprintln!("{}", view::dim(&app.lang.tf("ops.lost", &[("why", &m)]))),
                Some(Feed::Resumed) => {}
                Some(Feed::Ended(m)) => bail!(Exit(exit::UNREACHABLE, m)),
                None => bail!(Exit(exit::UNREACHABLE, app.lang.t("err.closed"))),
            },
            _ = healix_platform::sys::shutdown_signal() => {
                if stopping { return Ok(exit::INTERRUPTED); }
                stopping = true;
                eprintln!("{}", view::yellow(&app.lang.t("chat.cancelling")));
                let _ = conn.link.act("task.cancel", json!({"id": task})).await;
            }
        }
    };
    let end = if r.stream && !json_out { end } else { conn.link.complete_result(end).await? };
    let result = view::clean(end["result"].as_str().unwrap_or(""));
    if json_out {
        let mut summary = json!({"session": id, "task": task, "state": end["state"], "result": result, "result_truncated": end["result_truncated"], "error": end["error"],
            "limit_kind":end["limit_kind"], "can_resume":end["can_resume"], "attempt":end["attempt"],
            "unfinished_steps": end["unfinished_steps"], "open_approvals": end["open_approvals"],
            "declined": declined, "steps": end["steps"], "input_tokens": end["input_tokens"], "output_tokens": end["output_tokens"]});
        if end["empty_answer"] == true {
            summary["empty_answer"] = json!(true);
        }
        if end["pending_save"] == true {
            summary["pending_save"] = json!(true);
        }
        if r.stream {
            // This CLI summary has no event sequence and is never replayed.
            summary["kind"] = json!("run.result");
            crate::report(summary);
        } else {
            crate::report(serde_json::to_string_pretty(&summary)?);
        }
    } else if !r.stream && end["state"] == "completed" {
        crate::report(if std::io::stdout().is_terminal() { crate::markdown::markdown(&result, 0) } else { result });
    }
    if !json_out
        && !r.stream
        && let Some(left) = app.lang.left_over(&end)
    {
        eprintln!("{}", view::yellow(&left));
    }
    Ok(match ops::task_exit(&end) {
        0 if declined => exit::DECLINED,
        c => c,
    })
}

/// Returns whether the action was declined.
async fn approve(conn: &Conn, r: &Run, a: &Value, tty: bool, lang: healix_core::Lang) -> Result<bool> {
    if !tty && r.wait_approvals {
        eprintln!("{}", lang.tf("run.waiting_approval", &[("id", &view::short(&a["id"]))]));
        return Ok(false);
    }
    let mut yes = false;
    if tty {
        let (what, about) = crate::show::request(a, 0, lang);
        eprintln!("{what}\n{about}\n");
        yes = question(&format!("{} [y/N]", lang.t("approval.ask_exact")))
            .await
            .is_some_and(|s| matches!(s.to_lowercase().as_str(), "y" | "yes" | "예" | "네"));
    } else {
        eprintln!("{}", view::yellow(&lang.tf("run.declined", &[("action", &view::cell(&a["context"]["summary"]))])));
    }
    let mut p =
        json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": if yes { "approve" } else { "deny" }});
    if !tty {
        // So that the model does not take it for the decision of a person.
        p["nobody"] = json!(true);
    }
    if let Err(e) = conn.link.act("approval.resolve", p).await {
        eprintln!("{}", view::clean(&e.text(lang)));
    }
    Ok(!yes)
}

async fn answer(conn: &Conn, session: &str, q: &Value, tty: bool) -> Result<()> {
    // A plan is the result here; nobody follows what would come after it.
    let text =
        if tty && !q["plan"].is_object() { question(&format!("{} >", view::cell(&q["question"]))).await } else { None };
    let _ = conn.link.act("question.answer", json!({"session": session, "question": q["id"], "text": text})).await;
    Ok(())
}

async fn question(q: &str) -> Option<String> {
    eprint!("{q} ");
    let r = tokio::task::spawn_blocking(|| {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).ok().filter(|n| *n > 0).map(|_| s.trim().to_string())
    });
    r.await.ok().flatten().filter(|s| !s.is_empty())
}
