//! The daemon process, its lifecycle commands and the bridge.
use crate::cli::{DaemonCmd, ServiceCmd};
use crate::connect::{App, Conn, Exit, Kind, exit};
use crate::view;
use anyhow::{Context, Result, bail};
use healix_client::transport::{BRIDGE_READY, Local};
use healix_client::{Connector, Link, LinkOptions};
use healix_core::version::newer;
use healix_core::{brand, now, parse_time, surroundings};
use healix_platform::{ipc, service, sys};
use healix_server::{Mode, Options, Server};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const KV_STARTS: &str = "daemon_unclean_starts";
/// For the lock of a daemon that has just ended.
const LOCK_WAIT: Duration = Duration::from_secs(5);

const WRITER_WAIT: Duration = Duration::from_secs(30);
/// Also allow time to acquire the daemon lock and recover after admission.
pub(crate) const START_WAIT: Duration = Duration::from_secs(45);

fn startup_lock(app: &App) -> PathBuf {
    app.paths.daemon_lock().with_file_name("daemon.starting")
}

pub async fn command(app: &App, cmd: DaemonCmd) -> Result<i32> {
    match cmd {
        DaemonCmd::Start => {
            if app.daemon_running().await {
                app.say(&json!({"running": true}), &view::t("daemon.already"));
                return Ok(0);
            }
            let pid = start(app, START_WAIT).await?;
            app.say(&json!({"started": true, "pid": pid}), &view::tf("daemon.started", &[("pid", &pid.to_string())]));
        }
        DaemonCmd::Stop => {
            stop(app).await?;
            app.say(&json!({"stopped": true}), &view::t("daemon.stopped"));
        }
        DaemonCmd::Restart => {
            let pid = restart(app).await?;
            app.say(&json!({"started": true, "pid": pid}), &view::tf("daemon.restarted", &[("pid", &pid.to_string())]));
        }
        DaemonCmd::Replace => {
            if crate::update::by_agent() {
                bail!(view::t("err.agent_update"));
            }
            being_replaced(app).await;
            if !app.daemon_running().await {
                return Ok(0);
            }
            // The program is installed by now. That it cannot be asked is no
            // failure of that.
            let version = async || {
                let c = app.open_daemon(app.identity("update")).await.ok()?;
                let version = c.link.hello().version;
                Some((c, version))
            };
            if let Some((c, old)) = version().await
                && replace(app, c).await?.is_some()
            {
                app.say(&json!({"replaced": true}), &replaced(&old));
                return Ok(0);
            }
            // Somebody else may have done it.
            being_replaced(app).await;
            let stays = match version().await {
                Some((c, v)) => {
                    c.close().await;
                    newer(brand::version(), &v)
                }
                None => app.daemon_running().await,
            };
            if stays {
                app.say(&json!({"replaced": false}), &view::yellow(&old_daemon()));
            }
        }
        DaemonCmd::Status { alive } => {
            if !app.daemon_running().await {
                let starting = sys::FileLock::held(&startup_lock(app));
                let message = if starting { "daemon.starting" } else { "daemon.not_running" };
                app.say(&json!({"running": false, "ready": false, "starting": starting}), &view::t(message));
                return Ok(exit::UNREACHABLE);
            }
            let c = app.open_daemon(app.identity("status")).await?;
            if alive {
                // Only whether it answers. A probe must not cost more, nor end
                // a daemon that is busy.
                c.link.get("ping", json!({})).await?;
                let mut v = json!(c.link.hello());
                v["running"] = json!(true);
                v["ready"] = json!(true);
                v["starting"] = json!(false);
                app.say(&v, &crate::view::daemon(&v, false));
                return Ok(0);
            }
            let mut v = c.link.get("daemon.info", json!({})).await?;
            let h = c.link.get("daemon.health", json!({})).await?;
            v["running"] = json!(true);
            v["ready"] = json!(true);
            v["starting"] = json!(false);
            v["web"] = crate::web::status(app);
            v["healthy"] = h["ok"].clone();
            v["resources"] = h["resources"].clone();
            let mut text = crate::view::daemon(&v, false);
            if v["web"]["state"] != "off" {
                text.push('\n');
                text.push_str(&crate::web::describe(&v["web"]));
            }
            app.say(&v, &text);
            return Ok(status(&h));
        }
        DaemonCmd::Run { foreground, safe_mode, detached } => {
            crate::logging(app, foreground || app.global.verbose > 0, true)?;
            let stop = CancellationToken::new();
            let on = stop.clone();
            tokio::spawn(async move {
                sys::shutdown_signal().await;
                on.cancel();
            });
            return run(app, safe_mode, detached, stop).await;
        }
    }
    Ok(0)
}

/// Not known yet is no failure: a script that has just started the daemon
/// would take it for one. `healthy` is null then.
fn status(health: &serde_json::Value) -> i32 {
    if health["ok"] == false { exit::FAILED } else { 0 }
}

/// Start the daemon in the background and wait until it answers.
pub async fn start(app: &App, limit: Duration) -> Result<u32> {
    app.check()?;
    app.paths.ensure()?;
    let exe = sys::current_exe()?;
    let mut args = vec!["daemon".to_string(), "run".into(), "--detached".into()];
    if let Some(h) = &app.global.home {
        args.extend(["--home".into(), std::path::absolute(h)?.to_string_lossy().into_owned()]);
    }
    let log = app.paths.log_dir.join("daemon-start.log");
    let _ = std::fs::remove_file(&log);
    let pid = sys::spawn_detached(&exe, &args, &log)?;
    let end = Instant::now() + limit;
    while Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if app.daemon_running().await {
            return Ok(pid);
        }
        // Written only when starting fails.
        let e = std::fs::read_to_string(&log).unwrap_or_default();
        if e.contains("error:") || e.contains(&format!("{}:", view::t("said.error"))) {
            bail!(view::tf("err.daemon_start", &[("problem", e.trim())]));
        }
    }
    let (s, dir) = (limit.as_secs().to_string(), app.paths.log_dir.display().to_string());
    bail!(view::tf("err.daemon_silent", &[("seconds", &s), ("dir", &dir)]))
}

pub async fn stop(app: &App) -> Result<()> {
    if !app.daemon_running().await {
        bail!(Exit(exit::UNREACHABLE, view::t("daemon.not_running")));
    }
    let c = app.open_daemon(app.identity("stop")).await?;
    c.link.act_now("daemon.stop", json!({})).await?;
    c.link.close();
    gone(app).await
}

/// Wait for a daemon that was asked to stop.
async fn gone(app: &App) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(app.config.daemon.shutdown_grace_secs + 15);
    // The lock is released last.
    while Instant::now() < end {
        if sys::FileLock::acquire(&app.paths.daemon_lock())?.is_some() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!(view::t("err.still_shutting_down"))
}

fn settle_starts(db: &healix_storage::Db) -> Result<bool> {
    Ok(db.write_if_idle(|tx| tx.execute("DELETE FROM kv WHERE key=?1", [KV_STARTS]))?.is_some())
}

/// Starts within the last ten minutes that did not end cleanly.
fn unclean_starts(app: &App, db: &healix_storage::Db) -> Result<u32> {
    let recent = chrono::Utc::now() - chrono::Duration::minutes(10);
    let mut v: Vec<String> = db.get(KV_STARTS)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    v.retain(|t| parse_time(t).is_some_and(|t| t > recent));
    let n = v.len() as u32;
    v.push(now());
    db.set(KV_STARTS, &json!(v).to_string())?;
    let _ = app;
    Ok(n)
}

/// The lock of a daemon that was killed can outlive it for a moment, as can that
/// of one that is still shutting down: a program it was starting has a copy.
/// `None` if another daemon answers, or the lock stays taken.
async fn own_database(app: &App, stop: &CancellationToken) -> Result<Option<healix_storage::LockedDatabase>> {
    let end = Instant::now() + LOCK_WAIT;
    loop {
        let lock = healix_storage::LockedDatabase::acquire(&app.paths.database())?;
        if lock.is_some() || Instant::now() >= end || stop.is_cancelled() || app.daemon_running().await {
            return Ok(lock);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Only retry the empty probe. Migration and recovery can have durable effects.
async fn await_writer(
    lock: &healix_storage::LockedDatabase,
    stop: &CancellationToken,
    limit: Duration,
) -> Result<bool> {
    let end = Instant::now() + limit;
    let mut delay = 50;
    while !stop.is_cancelled() {
        if Instant::now() >= end {
            bail!(view::t("err.startup_writer"));
        }
        if lock.writer_ready()? {
            return Ok(!stop.is_cancelled());
        }
        let pause = Duration::from_millis(rand::random_range(delay / 2..=delay));
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tokio::time::sleep(pause.min(end.saturating_duration_since(Instant::now()))) => {}
        }
        delay = (2 * delay).min(500);
    }
    Ok(false)
}

/// Serve until asked to stop. Returns the exit status.
pub async fn run(app: &App, safe_mode: bool, detached: bool, stop: CancellationToken) -> Result<i32> {
    let lock = own_database(app, &stop)
        .await?
        .with_context(|| view::tf("err.other_daemon", &[("dir", &app.paths.data_dir.display().to_string())]))?;
    // The daemon lock is also held by offline maintenance. Signal startup
    // separately, and only while a live process holds this advisory lock.
    let starting = sys::FileLock::database(&startup_lock(app), false).ok().flatten();
    if let Some(secs) = brand::told("SLOW_START").and_then(|s| s.parse().ok()) {
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
    if !await_writer(&lock, &stop, WRITER_WAIT).await? {
        return Ok(0);
    }
    let rt = app.runtime(Some(&lock))?;
    let d = &app.config.daemon;
    let bad = unclean_starts(app, &rt.db)?;
    let safe_mode = if bad >= d.safe_mode_after && d.safe_mode_after > 0 {
        tracing::error!("{bad} unclean starts within ten minutes: starting in safe mode");
        true
    } else {
        safe_mode
    };
    let others: Vec<u32> = d.operators.iter().chain(&d.observers).filter_map(|u| sys::uid_of(u)).collect();
    // Recovery comes first; clients are accepted when it is complete.
    let server = Server::start(rt.clone(), Options { mode: Mode::Daemon, safe_mode }).await?;
    if let Ok(program) = program() {
        let _ = server.started.set(healix_server::Started { program, detached });
    }
    // Local clients use the IPC bind as the readiness signal. Publish the web outcome first.
    let _web = crate::web::daemon(app, server.clone()).await;
    let mut listener = ipc::Listener::bind(&ipc::address(&app.paths), &others)?;
    drop(starting);
    tracing::info!(version = brand::VERSION, safe_mode, address = ipc::address(&app.paths), "daemon ready");
    sys::sd_notify("READY=1");
    let s = server.clone();
    let accept = tokio::spawn(async move {
        loop {
            tokio::select! {
                r = listener.accept() => match r {
                    Ok((stream, peer)) => { tokio::spawn(s.clone().serve(stream, peer)); }
                    Err(e) => {
                        tracing::warn!("accepting a connection: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
                _ = s.stop.cancelled() => return,
            }
        }
    });
    let mut sampler = healix_platform::host::Sampler::new()?;
    let mut code = 0;
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let started = Instant::now();
    let mut settled = false;
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = server.stop.cancelled() => break,
            _ = tick.tick() => {
                // Only a daemon whose own loop still turns reports itself alive.
                if server.alive(Duration::from_secs(d.stall_secs)) {
                    sys::sd_notify("WATCHDOG=1");
                } else {
                    tracing::error!("the session server has stalled");
                    code = exit::FAILED;
                    break;
                }
                let rss = sampler.own_rss_mb();
                server.under_pressure.store(rss > d.memory_soft_mb, Ordering::Relaxed);
                if rss > d.memory_hard_mb {
                    tracing::error!(rss, "memory limit exceeded; exiting for a restart");
                    code = exit::FAILED;
                    break;
                }
                if !settled && started.elapsed() > Duration::from_secs(120) {
                    // A concurrent writer may span the two-minute boundary.
                    // Keep crash history until the next successful tick.
                    settled = settle_starts(&rt.db)?;
                }
            }
        }
    }
    sys::sd_notify("STOPPING=1");
    tracing::info!("stopping");
    server.shutdown().await;
    let _ = accept.await;
    if code == 0 {
        rt.db.unset(KV_STARTS)?;
    }
    Ok(code)
}

static SERVICE_APP: std::sync::OnceLock<App> = std::sync::OnceLock::new();

/// The process of the daemon that commands here talk to.
async fn daemon_pid(app: &App) -> Option<u32> {
    if !app.daemon_running().await {
        return None;
    }
    let c = app.open_daemon(app.identity("service")).await.ok()?;
    let v = c.link.get("daemon.info", json!({})).await.ok()?;
    c.link.close();
    v["pid"].as_u64()?.try_into().ok()
}

/// Whether a service runs the daemon that commands here talk to, and if so,
/// whether that is the one of the machine.
pub async fn supervised(app: &App) -> Option<bool> {
    service_of(daemon_pid(app).await?)
}

/// The same for a process.
fn service_of(pid: u32) -> Option<bool> {
    let is = |system| service::status(system).is_ok_and(|s| s.pid == Some(pid));
    if is(false) {
        // Windows has only one kind.
        Some(cfg!(windows))
    } else {
        is(true).then_some(true)
    }
}

/// How to start the daemon again, which belongs back to a service that ran it:
/// `Some(true)` is the one of the machine. None if this account may not.
pub fn start_again(supervised: Option<bool>, privileged: bool) -> Option<&'static [&'static str]> {
    match supervised {
        None => Some(&["daemon", "start"]),
        Some(false) => Some(&["service", "start"]),
        Some(true) if !privileged => None,
        // Windows has only one kind and ignores this.
        Some(true) => Some(&["service", "start", "--system"]),
    }
}

/// Stop the daemon, and wait until a service that ran it knows of it.
pub async fn stop_of(app: &App, supervised: Option<bool>) -> Result<()> {
    stop(app).await?;
    if let Some(system) = supervised {
        tokio::task::spawn_blocking(move || service::stop(system)).await??;
    }
    Ok(())
}

/// Stop it, start it as it was started before, and wait until it answers.
async fn restart(app: &App) -> Result<u32> {
    let by = supervised(app).await;
    if start_again(by, sys::is_privileged()).is_none() {
        bail!(view::tf("err.machine_service", &[("program", brand::BIN_NAME)]));
    }
    if app.daemon_running().await {
        stop_of(app, by).await?;
    }
    start_of(app, by, START_WAIT).await
}

/// Start it as it was started before, and wait until it answers.
async fn start_of(app: &App, supervised: Option<bool>, limit: Duration) -> Result<u32> {
    let Some(system) = supervised else { return start(app, limit).await };
    tokio::task::spawn_blocking(move || service::start(system)).await??;
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if let Some(pid) = daemon_pid(app).await {
            return Ok(pid);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!(view::tf("err.service_silent", &[("dir", &app.paths.log_dir.display().to_string())]))
}

/// The program file by one name, to compare it with that of another process.
fn program() -> std::io::Result<PathBuf> {
    let p = sys::current_exe()?;
    Ok(p.canonicalize().unwrap_or(p))
}

/// Held by the one that replaces the daemon.
fn replace_lock(app: &App) -> PathBuf {
    app.paths.daemon_lock().with_file_name("daemon-replace.lock")
}
/// A new version may have to bring a large database up to date first.
fn replace_limit() -> Duration {
    let told = brand::told("REPLACE_SECS").and_then(|s| s.parse().ok());
    Duration::from_secs(told.unwrap_or(120))
}
/// For the answer of the old daemon.
const ANSWER: Duration = Duration::from_secs(10);
/// After this a person is told what is waited for.
const NOTICED: Duration = Duration::from_secs(4);

fn takes_long() {
    crate::chat::transcript::warn(view::dim(&view::t("update.daemon_being_replaced")));
}

/// Whether somebody replaced the daemon just now. Waits until that is over,
/// because until then there may be none.
pub async fn being_replaced(app: &App) -> bool {
    let lock = replace_lock(app);
    if !sys::FileLock::held(&lock) {
        return false;
    }
    let (begun, mut told) = (Instant::now(), false);
    while begun.elapsed() < replace_limit() + Duration::from_secs(60) {
        if !sys::FileLock::held(&lock) {
            return true;
        }
        if !told && begun.elapsed() > NOTICED {
            told = true;
            takes_long();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// Variables that the settings refer to as they are now, whether they are set
/// here or not. The daemon knows those of the settings that it has read.
fn referred(app: &App) -> BTreeSet<String> {
    let mut names = surroundings::referred(&app.config.text(), &surroundings::vars());
    names.extend(app.config.secret_env_names());
    names
}

/// Why the daemon stayed when it was asked, for people. Empty if it was not.
static STAYS: Mutex<String> = Mutex::new(String::new());

/// The hint that the daemon has an older version, with the reason if there is one.
pub fn old_daemon() -> String {
    let hint = view::tf("update.daemon_old", &[("program", brand::BIN_NAME)]);
    let why = STAYS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if why.is_empty() { hint } else { format!("{hint} {why}") }
}

/// Remember the first of the reasons that a daemon or this program gave.
fn stays(because: &Value, names: &Value) {
    let all: Vec<&str> = because.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    tracing::info!("the daemon stays: {all:?} {names}");
    let why = match all.first().copied().unwrap_or("") {
        "tasks" | "subagents" | "processes" | "commands" | "files" | "schedules" | "remediation" | "hooks"
        | "changes" => "work",
        "questions" | "approvals" => "asks",
        "results" => "results",
        "clients" | "control" | "logins" => "clients",
        "other_process" => "other_process",
        "environment" => "environment",
        "projects" => "projects",
        "start" | "program" | "account" | "data_dir" => "start",
        "safe_mode" => "safe_mode",
        // A newer one knows more words. The hint is enough then.
        _ => return,
    };
    // Names of variables, never what they are set to.
    let mut names: Vec<String> =
        names.as_array().into_iter().flatten().filter_map(Value::as_str).map(view::clean).collect();
    if names.len() > 5 {
        names.truncate(5);
        names.push("…".into());
    }
    let text = view::tf(&format!("stays.{why}"), &[("names", &names.join(", "))]);
    *STAYS.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

/// Whether a daemon whose answer did not come ends all the same.
async fn ended(app: &App) -> bool {
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(app.config.daemon.shutdown_grace_secs + 15) {
        if !sys::FileLock::held(&app.paths.daemon_lock()) {
            return true;
        }
        // It would refuse a client if it had agreed. It needs a moment to see
        // that the one that asked is gone.
        if begun.elapsed() > Duration::from_secs(1)
            && let Ok(c) = app.open_daemon(app.identity("update")).await
        {
            c.close().await;
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// Ask the daemon to make room. Without a clear yes it stays.
async fn agrees(app: &App, c: Conn, by: Option<bool>) -> bool {
    // Asked first: without a right to start it again it would stay off.
    let may = start_again(by, sys::is_privileged()).is_some();
    // One that works with another directory has another lock.
    let here = sys::FileLock::held(&app.paths.daemon_lock());
    let (Ok(program), Ok(dir), true) = (program(), app.paths.data_dir.canonicalize(), may && here) else {
        c.close().await;
        stays(&json!(["start"]), &Value::Null);
        return false;
    };
    // It is told something about the variables here, so only one of this account
    // may be at the other end. What a service gives is not asked for.
    let c = if by.is_some() {
        c
    } else {
        c.close().await;
        let o = LinkOptions::new(app.identity("update"));
        match Link::connect(Arc::new(Local::own(&app.paths)), o).await {
            Ok(link) => Conn::borrowed(link, Kind::Daemon),
            Err(e) => {
                tracing::info!("the daemon was not asked: {}", e.message);
                stays(&json!(["start"]), &Value::Null);
                return false;
            }
        }
    };
    let mut p = json!({"version": brand::version(), "program": program, "data_dir": dir, "service": by.is_some()});
    let ask = async |p: Value| {
        let lost = |_| healix_client::proto::RpcError::new(healix_client::proto::code::LOST, "no answer");
        tokio::time::timeout(ANSWER, c.link.act_now("daemon.retire", p)).await.map_err(lost).flatten()
    };
    let mut r = ask(p.clone()).await;
    if let Ok(v) = &r
        && let Some(key) = v["compare"]["key"].as_str()
        && by.is_none()
    {
        let names: Vec<String> = serde_json::from_value(v["compare"]["names"].clone()).unwrap_or_default();
        if let Some(told) = surroundings::tell(key, &names, &referred(app), &surroundings::vars()) {
            p["told"] = json!(told);
            r = ask(p).await;
        }
    }
    c.close().await;
    match r {
        Ok(v) if v["stopping"] == true => true,
        Ok(v) => {
            stays(&v["because"], &v["names"]);
            false
        }
        Err(e) if e.code == healix_client::proto::code::LOST => {
            tracing::warn!("the daemon was asked to make room, and gave no answer");
            ended(app).await
        }
        Err(e) => {
            tracing::warn!("asking the daemon to make room: {e}");
            false
        }
    }
}

/// What to say after [`replace`].
pub fn replaced(old: &str) -> String {
    view::tf("update.daemon_replaced", &[("old", &view::clean(old)), ("version", brand::version())])
}

/// Put this version in the place of an older daemon of this machine and
/// account, if nothing is in progress in it: the daemon decides that. `None`
/// if it stays, and an error only if it is gone and there is no new one.
/// `c` is the connection to it, which ends in any case.
pub async fn replace(app: &App, c: Conn) -> Result<Option<u32>> {
    let hello = c.link.hello();
    let able = hello.capabilities.iter().any(|c| c == "daemon.retire");
    let ours = c.kind == Kind::Daemon && hello.user == sys::username();
    let old = newer(brand::version(), &hello.version);
    if !(able && ours && old && crate::update::replaces_daemon(app)) {
        c.close().await;
        return Ok(None);
    }
    // One at a time, and what comes meanwhile waits for it. If that cannot be
    // arranged, for example without a right to write there, the old one stays.
    let mut one = None;
    for _ in 0..5 {
        one = sys::FileLock::acquire(&replace_lock(app)).ok().flatten();
        if one.is_some() {
            break;
        }
        // Who only looks whether it is held has it for a moment.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pid = hello.pid;
    let by = tokio::task::spawn_blocking(move || service_of(pid)).await;
    let (Some(_one), Ok(by)) = (one, by) else {
        c.close().await;
        return Ok(None);
    };
    if !agrees(app, c, by).await {
        return Ok(None);
    }
    // Until it is known to work, no other attempt with this version.
    crate::update::replacing(app, true);
    let work = exchange(app, by, &hello.version);
    tokio::pin!(work);
    tokio::select! {
        r = &mut work => return r.map(Some),
        _ = tokio::time::sleep(NOTICED) => takes_long(),
    }
    work.await.map(Some)
}

/// The old daemon has agreed to end. Wait for that and start this version.
async fn exchange(app: &App, by: Option<bool>, old: &str) -> Result<u32> {
    let failed = |key: &str, problem: String| {
        let args = [("problem", problem.as_str()), ("old", &view::clean(old)), ("program", brand::BIN_NAME)];
        Exit(exit::UNREACHABLE, view::tf(key, &args))
    };
    if let Err(e) = gone(app).await {
        // That says nothing about the new version.
        crate::update::replacing(app, false);
        bail!(failed("err.daemon_ends_slowly", view::error(&e)));
    }
    let begun = Instant::now();
    let work = async {
        if let Some(system) = by {
            tokio::task::spawn_blocking(move || service::stop(system)).await??;
        }
        let pid = start_of(app, by, replace_limit()).await?;
        let c = app.open_daemon(app.identity("update")).await?;
        let now = c.link.hello().version;
        c.close().await;
        if newer(brand::version(), &now) {
            bail!(view::tf("err.daemon_still_old", &[("version", &view::clean(&now))]));
        }
        anyhow::Ok(pid)
    };
    match work.await {
        Ok(pid) => {
            crate::update::replacing(app, false);
            Ok(pid)
        }
        // It lives and works on something, such as the database.
        Err(e) if begun.elapsed() >= replace_limit() && sys::FileLock::held(&app.paths.daemon_lock()) => {
            crate::update::replacing(app, false);
            bail!(failed("err.daemon_starts_slowly", view::error(&e)))
        }
        Err(e) => bail!(failed("err.daemon_not_replaced", view::error(&e))),
    }
}

/// A service cannot start while a daemon that it does not run uses the same
/// directory: `home`, or that of its account.
fn no_other_daemon(app: &App, system: bool, home: Option<&Path>, account: Option<&str>) -> Result<()> {
    let mut app = app.clone();
    if let Some(h) = home {
        app.paths = healix_core::Paths::under(h);
    } else if system && cfg!(unix) {
        let home = service::account(account)?.0;
        app.paths = healix_core::Paths::under(&home.join(format!(".{}", brand::BIN_NAME)));
    }
    if !sys::FileLock::held(&app.paths.daemon_lock()) {
        return Ok(());
    }
    let own = service::status(system)?.pid;
    let pid = tokio::runtime::Runtime::new()?.block_on(daemon_pid(&app));
    if own.is_some() && (pid.is_none() || pid == own) {
        return Ok(());
    }
    let dir = app.paths.data_dir.display().to_string();
    bail!(view::tf("err.foreign_daemon", &[("dir", &dir), ("program", brand::BIN_NAME)]))
}

pub fn service(app: &App, cmd: ServiceCmd) -> Result<i32> {
    match cmd {
        ServiceCmd::Install { system, account, no_start, dry_run } => {
            // What an earlier installation was told stays, unless told anew.
            let kept = service::registered(system);
            let mut notes = String::new();
            let given = app.global.home.is_some() || brand::env("HOME").is_some();
            let with_home;
            let app = match kept.home.filter(|_| !given) {
                Some(h) => {
                    notes += &view::tf("daemon.still_with", &[("home", &h.display().to_string())]);
                    with_home = App::load(crate::cli::Global { home: Some(h), ..app.global.clone() })?;
                    &with_home
                }
                None => app,
            };
            let account = account.or_else(|| {
                let a = kept.account?;
                notes += &view::tf("daemon.still_as", &[("account", &a)]);
                Some(a)
            });
            app.check()?;
            let default = app.global.home.is_none() && brand::env("HOME").is_none();
            // sudo on macOS keeps HOME, and these would then be root's in there.
            // On Windows the service has a directory of its own, and makes it.
            if !(default && (cfg!(windows) || system && cfg!(target_os = "macos"))) {
                app.paths.ensure()?;
            }
            let o = service::InstallOptions {
                exe: sys::current_exe()?,
                // A service account has no user profile of its own to find these in.
                home: if default && cfg!(unix) { None } else { app.home_dir() },
                system,
                account,
                start: !no_start,
            };
            if dry_run {
                print!("{}", service::definition(&o)?);
                return Ok(0);
            }
            if o.start {
                no_other_daemon(app, system, o.home.as_deref(), o.account.as_deref())?;
            }
            let at = service::install(&o)?;
            let v = json!({"installed": at, "home": o.home, "account": o.account});
            app.say(&v, &view::tf("daemon.installed", &[("at", &at), ("notes", &notes)]));
        }
        ServiceCmd::Uninstall { system } => {
            service::uninstall(system)?;
            app.say(&json!({"removed": true}), &view::t("daemon.removed"));
        }
        ServiceCmd::Start { system } => {
            let r = service::registered(system);
            no_other_daemon(app, system, r.home.as_deref(), r.account.as_deref())?;
            service::start(system)?;
            app.say(&json!({"started": true}), &view::t("daemon.service_started"));
        }
        ServiceCmd::Stop { system } => {
            service::stop(system)?;
            app.say(&json!({"stopped": true}), &view::t("daemon.service_stopped"));
        }
        ServiceCmd::Status { system, daemon } => {
            let s = service::status(system)?;
            if daemon {
                let ours = tokio::runtime::Runtime::new()?.block_on(daemon_pid(app));
                return Ok(if ours.is_some() && ours == s.pid { 0 } else { exit::FAILED });
            }
            let v = json!(s);
            let state = if s.running {
                "running"
            } else if s.installed {
                "stopped"
            } else {
                "not installed"
            };
            let state = view::screen().word("dash.state", state);
            app.say(&v, &format!("{state} ({}): {}", s.manager, s.detail));
            return Ok(if s.running { 0 } else { exit::FAILED });
        }
        ServiceCmd::Run => {
            let _ = SERVICE_APP.set(app.clone());
            service::dispatch(|stop| {
                let Some(app) = SERVICE_APP.get() else { return 1 };
                let Ok(rt) = tokio::runtime::Runtime::new() else { return 1 };
                let _ = crate::logging(app, false, true);
                rt.block_on(run(app, false, false, stop)).unwrap_or_else(|e| {
                    tracing::error!("{e:#}");
                    1
                })
            })?;
        }
    }
    Ok(0)
}

/// Connect standard streams to the local or embedded session server. Standard output carries only
/// protocol lines; everything else goes to standard error.
pub async fn bridge(app: &App, start_daemon: bool, embedded: bool) -> Result<i32> {
    use tokio::io::AsyncWriteExt;
    // Read by the program that asked, maybe on a machine with another language.
    healix_core::i18n::set_screen(healix_core::Lang::En);
    let app = &App { lang: healix_core::Lang::En, ..app.clone() };
    if crate::update::by_agent() {
        // A raw stream lets the other side supply its own hello. In particular
        // a child must not become the embedded server's operator.
        bail!(view::t("err.agent_reach"));
    }
    if embedded {
        let server = Server::start(app.runtime(None)?, Options { mode: Mode::Standalone, safe_mode: false }).await?;
        let (a, b) = tokio::io::duplex(256 * 1024);
        tokio::spawn(server.clone().serve(Box::new(b), Default::default()));
        let result = relay(Box::new(a), json!({BRIDGE_READY: brand::VERSION, "embedded": true})).await;
        server.shutdown().await;
        return result;
    }
    let c = Local::new(&app.paths);
    let mut r = c.open().await;
    if r.as_ref().is_err_and(|e| e.transient()) && start_daemon {
        if let Err(e) = start(app, START_WAIT).await {
            eprintln!("{e:#}");
        }
        r = c.open().await;
    }
    let stream = match r {
        Ok(s) => s,
        Err(e) => {
            let hint = if e.transient() {
                view::tf("daemon.start_there", &[("program", brand::BIN_NAME)])
            } else {
                String::new()
            };
            let line: Value =
                json!({BRIDGE_READY: brand::VERSION, "error": format!("{}{hint}", e.message), "kind": e.kind});
            let mut out = tokio::io::stdout();
            out.write_all(format!("{line}\n").as_bytes()).await?;
            out.flush().await?;
            return Ok(exit::UNREACHABLE);
        }
    };
    relay(stream, json!({BRIDGE_READY: brand::VERSION})).await
}

async fn relay(stream: ipc::Stream, ready: Value) -> Result<i32> {
    use tokio::io::AsyncWriteExt;
    let mut out = tokio::io::stdout();
    out.write_all(format!("{ready}\n").as_bytes()).await?;
    out.flush().await?;
    let (mut from, mut to) = tokio::io::split(stream);
    let up = tokio::spawn(async move {
        let mut input = tokio::io::stdin();
        let _ = tokio::io::copy(&mut input, &mut to).await;
        let _ = to.shutdown().await;
    });
    let mut buf = vec![0u8; 64 * 1024];
    let done = AtomicBool::new(false);
    use tokio::io::AsyncReadExt;
    while !done.load(Ordering::Relaxed) {
        // Whatever ends first ends the connection: no reader or no daemon.
        let n = tokio::select! { n = from.read(&mut buf) => n.unwrap_or(0), _ = async { while !up.is_finished() { tokio::time::sleep(Duration::from_millis(200)).await } } => 0 };
        if n == 0 || out.write_all(&buf[..n]).await.is_err() || out.flush().await.is_err() {
            break;
        }
    }
    up.abort();
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::{start_again, status};
    use crate::view;
    use serde_json::json;

    #[tokio::test]
    async fn writer_wait_respects_the_deadline_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let owner = healix_storage::LockedDatabase::acquire(&path).unwrap().unwrap();
        assert!(owner.writer_ready().unwrap());
        assert!(!path.exists());
        let other = healix_storage::rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let stop = super::CancellationToken::new();
        let wait = super::Duration::from_millis(80);
        let error = super::await_writer(&owner, &stop, wait).await.unwrap_err();
        assert_eq!(error.to_string(), view::t("err.startup_writer"));
        let cancel = async {
            tokio::task::yield_now().await;
            stop.cancel();
        };
        let (result, ()) = tokio::join!(super::await_writer(&owner, &stop, super::WRITER_WAIT), cancel);
        assert!(!result.unwrap());
        other.execute_batch("ROLLBACK").unwrap();
        assert!(owner.writer_ready().unwrap());
    }

    #[tokio::test]
    async fn a_bad_database_is_not_a_busy_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        std::fs::write(&path, [42u8; 512]).unwrap();
        let owner = healix_storage::LockedDatabase::acquire(&path).unwrap().unwrap();
        let stop = super::CancellationToken::new();
        let error = super::await_writer(&owner, &stop, super::Duration::from_millis(100)).await.unwrap_err();
        let sql = error.downcast_ref::<healix_storage::rusqlite::Error>().expect("SQLite failure");
        assert_eq!(sql.sqlite_error_code(), Some(healix_storage::rusqlite::ErrorCode::NotADatabase));
    }

    #[test]
    fn startup_history_survives_a_busy_tick_and_clears_on_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let db = healix_storage::Db::open(&path).unwrap();
        db.set(super::KV_STARTS, "[]").unwrap();
        let other = healix_storage::rusqlite::Connection::open(path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!super::settle_starts(&db).unwrap());
        assert!(db.get(super::KV_STARTS).unwrap().is_some());
        other.execute_batch("ROLLBACK").unwrap();
        assert!(super::settle_starts(&db).unwrap());
        assert!(db.get(super::KV_STARTS).unwrap().is_none());
    }

    #[test]
    fn what_is_not_known_yet_is_said_and_is_no_failure() {
        for (ok, code, says) in [(json!(true), 0, false), (json!(false), 1, false), (json!(null), 0, true)] {
            assert_eq!(status(&json!({"ok": ok})), code, "{ok}");
            let shown = view::daemon(&json!({"running": true, "healthy": ok}), false);
            assert_eq!(shown.contains(&view::t("daemon.not_checked_yet")), says, "{shown}");
        }
        assert!(!view::daemon(&json!({"running": true}), false).contains(&view::t("daemon.not_checked_yet")));
    }

    #[test]
    fn a_daemon_goes_back_to_its_service() {
        assert_eq!(start_again(None, false).unwrap(), ["daemon", "start"]);
        assert_eq!(start_again(Some(false), false).unwrap(), ["service", "start"]);
        assert_eq!(start_again(Some(true), true).unwrap(), ["service", "start", "--system"]);
        assert!(start_again(Some(true), false).is_none());
    }
}
