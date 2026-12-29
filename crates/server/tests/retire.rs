//! A daemon makes room for a newer version only if nothing is in progress, and
//! nothing begins between that decision and its end.
mod common;
use common::*;
use healix_client::client::Identity;
use healix_client::transport::Memory;
use healix_client::{Client, Link, LinkOptions, Role};
use healix_core::{brand, fmt_time, now};
use healix_platform::ipc::Peer;
use healix_platform::sys;
use healix_server::{Mode, Options, Server, Started};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

const PROGRAM: &str = "/opt/healix";

/// A program of the account that the daemon runs as.
fn peer() -> Peer {
    Peer { uid: sys::uid_of(&sys::username()), pid: cfg!(windows).then(std::process::id) }
}
async fn from(s: &Arc<Server>, peer: Peer, role: Role) -> Arc<Link> {
    let weak = Arc::downgrade(s);
    let c = Arc::new(Memory(Box::new(move || {
        let (a, b) = tokio::io::duplex(64 * 1024);
        if let Some(s) = weak.upgrade() {
            tokio::spawn(s.serve(Box::new(b), peer.clone()));
        }
        Box::new(a)
    })));
    Link::connect(c, LinkOptions::new(Identity::new("update", role))).await.unwrap()
}
async fn detached(h: &Host) -> Arc<Server> {
    let s = h.start(Mode::Daemon).await;
    started(&s, true);
    s
}
fn started(s: &Server, detached: bool) {
    assert!(s.started.set(Started { program: PROGRAM.into(), detached }).is_ok());
}
fn newer() -> Value {
    json!({"version": "99.0.0", "program": PROGRAM, "service": false})
}
/// Asks as a newer program does. Empty if the daemon ends.
async fn ask(l: &Link, p: Value) -> Vec<String> {
    let v = l.act("daemon.retire", p).await.unwrap();
    let why: Vec<String> = serde_json::from_value(v["because"].clone()).unwrap_or_default();
    assert_eq!(v["stopping"] == true, why.is_empty(), "{v}");
    why
}
/// It says why it stays, and goes on as if nobody had asked.
async fn stays(s: &Arc<Server>, l: &Link, what: &str) {
    let why = ask(l, newer()).await;
    assert!(why.iter().any(|w| w == what), "{what}: {why:?}");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!s.stop.is_cancelled() && !s.rt.gate.is_closed(), "{what}");
}
/// What was there is over. Something may still be letting go of it.
async fn ends(s: &Arc<Server>, l: &Link) {
    let mut why = vec![];
    for _ in 0..100 {
        why = ask(l, newer()).await;
        if why.is_empty() {
            tokio::time::timeout(Duration::from_secs(5), s.stop.cancelled()).await.expect("it ends");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it never ended: {why:?}");
}

#[tokio::test]
async fn an_idle_daemon_ends_and_takes_nothing_after_that() {
    let h = Host::new(json!([{"when": "", "text": "done"}]), |_| {});
    let s = detached(&h).await;
    let l = from(&s, peer(), Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "name": "kept"})).await);
    let t = act(&l, "task.submit", json!({"session": ses, "prompt": "hello"})).await;
    until(&l, &id(&t), &["completed"]).await;
    assert!(l.hello().capabilities.iter().any(|c| c == "daemon.retire"));
    ends(&s, &l).await;
    // Neither from the one that asked nor from anybody else.
    assert!(l.act_now("task.submit", json!({"session": ses, "prompt": "too late"})).await.is_err());
    let (a, b) = tokio::io::duplex(1024);
    tokio::spawn(s.clone().serve(Box::new(b), peer()));
    assert!(Client::start(Box::new(a), &Identity::new("late", Role::Operator), Duration::from_secs(5)).await.is_err());
    assert_eq!(s.rt.db.count("SELECT count(*) FROM agent_tasks", []).unwrap(), 1);
    assert_eq!(s.rt.db.count("SELECT count(*) FROM audit WHERE action='daemon.retire'", []).unwrap(), 1);
    s.shutdown().await;
    drop(s);
    // The next one has what the first one had, and nothing to repair.
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "next", Role::Operator).await;
    assert_eq!(get(&l, "session.get", json!({"session": "kept"})).await["id"], ses);
    assert_eq!(s.rt.db.count("SELECT count(*) FROM agent_tasks WHERE recovery IS NOT NULL", []).unwrap(), 0);
    s.shutdown().await;
}

#[tokio::test]
async fn only_an_older_daemon_of_the_same_account_and_program_ends() {
    let h = Host::new(json!([]), |_| {});
    let s = detached(&h).await;
    let l = from(&s, peer(), Role::Operator).await;
    let with = |k: &str, v: Value| {
        let mut p = newer();
        p[k] = v;
        p
    };
    for v in
        [json!(brand::VERSION), json!("0.0.1"), json!(format!("{}-rc.1", brand::VERSION)), json!("new"), json!(null)]
    {
        assert_eq!(ask(&l, with("version", v.clone())).await, ["version"], "{v}");
    }
    for p in [json!("/tmp/other/healix"), json!(null)] {
        assert_eq!(ask(&l, with("program", p)).await, ["program"]);
    }
    let set = if cfg!(windows) { "SystemRoot" } else { "PATH" };
    assert_eq!(ask(&l, with("unset", json!(["HEALIX_TEST_NOT_SET", set]))).await, ["environment"]);

    // Who only watches cannot use it to stop the daemon, nor can another account,
    // a browser or a program that the agent has started.
    let watcher = from(&s, peer(), Role::Observer).await;
    assert_eq!(code_of(watcher.act("daemon.retire", newer()).await), healix_client::proto::code::DENIED);
    watcher.close();
    let guest = from(&s, Peer::default(), Role::Operator).await;
    assert_eq!(ask(&guest, newer()).await, ["account"]);
    guest.close();
    assert!(!s.stop.is_cancelled());
    ends(&s, &l).await;
    s.shutdown().await;
}

#[tokio::test]
async fn one_that_somebody_else_runs_or_limits_stays() {
    let h = Host::new(json!([]), |_| {});
    // In a terminal, in a container or under a supervisor that is not known.
    let s = h.start(Mode::Daemon).await;
    let l = from(&s, peer(), Role::Operator).await;
    stays(&s, &l, "start").await;
    started(&s, false);
    stays(&s, &l, "start").await;
    // The program that asks has found the service that runs it.
    let mut p = newer();
    p["service"] = json!(true);
    assert!(ask(&l, p).await.is_empty());
    s.shutdown().await;
    drop(s);

    let s = h.start_in(Options { mode: Mode::Daemon, safe_mode: true }).await;
    started(&s, true);
    let l = from(&s, peer(), Role::Operator).await;
    stays(&s, &l, "safe_mode").await;
    s.shutdown().await;
    drop(s);

    let s = h.start(Mode::Standalone).await;
    started(&s, true);
    let l = from(&s, peer(), Role::Operator).await;
    stays(&s, &l, "start").await;
    s.shutdown().await;
}

#[tokio::test]
async fn work_of_every_kind_keeps_it() {
    let script = json!([
        {"when": "ask", "step": 0, "tool_calls": [call("ask_user", json!({"question": "which?", "options": ["a", "b"]}))]},
        {"when": "slow", "delay_ms": 1500, "text": "done"},
        {"when": "", "text": "done"}
    ]);
    let h = Host::new(script, |_| {});
    let s = detached(&h).await;
    let l = from(&s, peer(), Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let submit = async |p: &str| id(&act(&l, "task.submit", json!({"session": ses, "prompt": p})).await);

    let t = submit("slow").await;
    stays(&s, &l, "tasks").await;
    assert_eq!(until(&l, &t, &["completed"]).await["attempt"], 1, "it was not interrupted");

    let t = submit("ask").await;
    until(&l, &t, &["waiting_for_input"]).await;
    stays(&s, &l, "questions").await;
    act(&l, "task.cancel", json!({"id": t})).await;
    until(&l, &t, &["cancelled"]).await;

    act(&l, "session.pause", json!({"session": ses})).await;
    let t = submit("later").await;
    stays(&s, &l, "tasks").await;
    act(&l, "task.cancel", json!({"id": t})).await;
    act(&l, "session.resume", json!({"session": ses})).await;

    let info = s.rt.sessions.get(&ses).unwrap();
    let sleeper = sleeper(30);
    let argv: Vec<String> = std::iter::once(&sleeper["program"])
        .chain(sleeper["args"].as_array().unwrap())
        .map(|a| a.as_str().unwrap().into())
        .collect();
    let p = s.rt.procs.start(healix_platform::exec::ExecSpec::from_argv(&argv).unwrap(), "x", &info.id, 5).unwrap();
    stays(&s, &l, "processes").await;
    s.rt.procs.stop(&p.id).await.unwrap();

    // Another connection, and one that has just been lost with a session.
    let other = link(&s, "chat", Role::Operator).await;
    stays(&s, &l, "clients").await;
    get(&other, "session.attach", json!({"session": ses, "mode": "interactive"})).await;
    other.close();
    stays(&s, &l, "control").await;
    let back = link(&s, "chat", Role::Operator).await;
    get(&back, "session.attach", json!({"session": ses, "mode": "interactive"})).await;
    get(&back, "session.detach", json!({"session": ses})).await;
    back.close();

    let logged_in = Arc::new(AtomicBool::new(true));
    let now_in = logged_in.clone();
    assert!(s.guests.set(Box::new(move || now_in.load(SeqCst))).is_ok());
    stays(&s, &l, "logins").await;
    logged_in.store(false, SeqCst);

    // What only the database tells. Each is alone when it is asked for.
    let soon = fmt_time(chrono::Utc::now() + chrono::Duration::seconds(60));
    let day = fmt_time(chrono::Utc::now() + chrono::Duration::hours(24));
    let sql = |s: &str| s.replace("NOW", &now()).replace("SOON", &soon).replace("DAY", &day).replace("SES", &ses);
    for (what, there, gone) in [
        (
            "approvals",
            "INSERT INTO approvals(id,session_id,tool,args,risk,fingerprint,requested_at,expires_at) VALUES('apr_x','SES','exec','{}','R2','f','NOW','DAY')",
            "UPDATE approvals SET status='denied' WHERE id='apr_x'",
        ),
        (
            "remediation",
            "INSERT INTO remediation_runs VALUES('rem_x','a','r',NULL,'running','','NOW','NOW',NULL)",
            "UPDATE remediation_runs SET finished_at='NOW'",
        ),
        (
            "schedules",
            "INSERT INTO schedules(id,name,enabled,spec,next_run,created_at,updated_at) VALUES('sch_x','x',1,'{}','DAY','NOW','NOW');
             INSERT INTO schedule_runs(id,schedule_id,due_at,status,started_at) VALUES('run_x','sch_x','NOW','running','NOW')",
            "UPDATE schedule_runs SET status='completed'",
        ),
        (
            "other_process",
            "INSERT INTO locks VALUES('session:else','standalone:x','SOON')",
            "DELETE FROM locks WHERE owner='standalone:x'",
        ),
        ("files", "INSERT INTO undoing(session_id,by,at) VALUES('SES','x','NOW')", "DELETE FROM undoing"),
    ] {
        // Its session is held, so that nobody tidies up meanwhile.
        s.rt.db.tx(|c| Ok(c.execute_batch(&sql(there))?)).unwrap();
        let why = ask(&l, newer()).await;
        assert!(why.iter().any(|w| w == what), "{what}: {why:?}");
        assert!(!s.stop.is_cancelled());
        s.rt.db.tx(|c| Ok(c.execute_batch(&sql(gone))?)).unwrap();
    }
    // The schedule of tomorrow, an ended task of a standalone process and old
    // processes that no daemon has any more are no work.
    ends(&s, &l).await;
    s.shutdown().await;
}

/// Between two checks nothing is in progress. A stream would lose what comes
/// while there is no daemon.
#[tokio::test(flavor = "multi_thread")]
async fn a_monitor_keeps_it_only_while_it_looks() {
    let h = Host::new(json!([]), |_| {});
    let s = detached(&h).await;
    let l = from(&s, peer(), Role::Operator).await;
    let sleeper = sleeper(30);
    let command: Vec<Value> =
        std::iter::once(&sleeper["program"]).chain(sleeper["args"].as_array().unwrap()).cloned().collect();
    let add = async |name: &str, check: Value| {
        act(&l, "monitor.create", json!({"spec": {"name": name, "check": check, "interval_secs": 3600}})).await
    };
    add("stream", json!({"type": "stream", "command": command})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    stays(&s, &l, "changes").await;
    act(&l, "monitor.remove", json!({"id": "stream"})).await;
    add("file", json!({"type": "file", "path": h.a()})).await;
    ends(&s, &l).await;
    s.shutdown().await;
}

#[tokio::test]
async fn a_schedule_that_is_about_to_run_keeps_it() {
    let h = Host::new(json!([]), |_| {});
    let s = detached(&h).await;
    let l = from(&s, peer(), Role::Operator).await;
    let due = |secs| fmt_time(chrono::Utc::now() + chrono::Duration::seconds(secs));
    let set = |t: String| {
        let sql = "INSERT OR REPLACE INTO schedules(id,name,enabled,spec,next_run,created_at,updated_at) VALUES('sch_x','x',1,'{}',?1,?1,?1)";
        s.rt.db.exec(sql, [t]).unwrap()
    };
    set(due(8));
    stays(&s, &l, "schedules").await;
    set(due(600));
    ends(&s, &l).await;
    s.shutdown().await;
}

/// A client hands in work and leaves at once, while a newer program asks. The
/// work is done or was never taken: none is left behind by a daemon that ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_that_comes_at_the_same_moment_is_taken_or_refused() {
    let h = Host::new(json!([{"when": "", "delay_ms": 600, "text": "done"}]), |_| {});
    let (mut ended, mut stayed) = (0, 0);
    for n in 0..30u64 {
        let s = detached(&h).await;
        let l = from(&s, peer(), Role::Operator).await;
        let before = s.rt.db.count("SELECT count(*) FROM agent_tasks", []).unwrap();
        let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        let (s2, ses2) = (s.clone(), ses.clone());
        let hand_in = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(n % 10)).await;
            let (a, b) = tokio::io::duplex(64 * 1024);
            tokio::spawn(s2.clone().serve(Box::new(b), peer()));
            let who = Identity::new("quick", Role::Operator);
            let Ok(c) = Client::start(Box::new(a), &who, Duration::from_secs(5)).await else { return false };
            let p = json!({"session": ses2, "prompt": "x", "request_id": request_id()});
            // Gone before there is an answer, every other time.
            let limit = Duration::from_millis(if n % 2 == 0 { 1 } else { 5000 });
            let r = tokio::time::timeout(limit, c.call("task.submit", p)).await;
            c.close();
            matches!(r, Ok(Ok(_)))
        });
        tokio::time::sleep(Duration::from_millis(n % 7)).await;
        let why = ask(&l, newer()).await;
        let taken = hand_in.await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let tasks = s.rt.db.count("SELECT count(*) FROM agent_tasks", []).unwrap() - before;
        if why.is_empty() {
            ended += 1;
            assert!(!taken && tasks == 0, "work was taken by a daemon that ends");
        } else {
            stayed += 1;
            assert!(!s.stop.is_cancelled());
        }
        s.shutdown().await;
    }
    println!("ended {ended}, stayed {stayed}");
}
