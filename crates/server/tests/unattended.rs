//! What has to hold while nobody watches the daemon.
mod common;
use common::*;
use healix_client::Role;
use healix_client::proto::code;
use healix_core::config::{ChannelConfig, ChannelKind};
use healix_server::{Mode, Options};
use healix_storage::Db;
use serde_json::json;
use std::time::Duration;

/// The same file, for looking at it and for changing its times.
fn db(h: &Host) -> Db {
    Db::open(&h.paths().database()).unwrap()
}
async fn soon<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn in_safe_mode_people_are_told_and_nothing_starts() {
    let h = Host::new(json!([]), |c| {
        let (kind, language) = (ChannelKind::Console, None);
        let ch = ChannelConfig { kind, min_severity: "P1".into(), enabled: true, language };
        c.notifications.channels.insert("log".into(), ch);
    });
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let check = json!({"type": "command", "command": ["no-such-program-hx"]});
    act(&l, "monitor.create", json!({"spec": {"name": "m", "check": check, "interval_secs": 3600}})).await;
    s.shutdown().await;
    let db = db(&h);
    db.exec("UPDATE monitors SET state='{}'", []).unwrap();
    // One that was waiting when the daemon crashed.
    db.exec("INSERT INTO notifications(id,channel,severity,title,body,dedup_key,next_attempt,created_at) VALUES('n','log','P0','waits','','','2000','2000')", []).unwrap();
    let _s = h.start_in(Options { mode: Mode::Daemon, safe_mode: true }).await;
    soon("both were delivered", || {
        (db.count("SELECT count(*) FROM notifications WHERE status='delivered' AND severity IN ('P0','P1')", [])
            .unwrap()
            == 2)
            .then_some(())
    })
    .await;
    let said = db.row("SELECT * FROM notifications WHERE dedup_key='safe_mode'", []).unwrap().unwrap();
    assert!(said["title"].as_str().unwrap().contains("monitoring is off"), "{said}");
    assert_eq!(
        db.count("SELECT count(*) FROM monitors WHERE json_extract(state,'$.runs') IS NOT NULL", []).unwrap(),
        0
    );
}

#[tokio::test]
async fn asking_for_the_health_does_not_read_the_whole_database_each_time() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let mut v = json!(null);
    for _ in 0..500 {
        v = get(&l, "daemon.health", json!({})).await;
        if v["database_checked_at"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((&v["ok"], &v["database"]), (&json!(true), &json!([])), "{v}");
    let at = v["database_checked_at"].clone();
    assert!(at.is_string(), "{v}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(get(&l, "daemon.health", json!({})).await["database_checked_at"], at);
}

#[tokio::test]
async fn opening_a_session_reads_only_what_is_new() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let say = |t: &str| s.rt.sessions.append(&sid, &healix_providers::Message::user(t)).unwrap();
    let look = async || {
        let v = get(&l, "session.attach", json!({"session": sid, "mode": "interactive"})).await;
        (v["pictures"].as_i64().unwrap(), v["conversation_length"].as_i64().unwrap())
    };
    assert_eq!(look().await, (0, 0));
    let first = say("see [Image #3]");
    say("and");
    assert_eq!(look().await, (3, 2));
    // It would fail to read this one again.
    s.rt.db.exec("UPDATE messages SET body='damaged' WHERE seq=?1", [first]).unwrap();
    assert_eq!(look().await, (3, 2));
    let last = say("then [Image #5]");
    assert_eq!(look().await, (5, 3));
    // A number stays taken when a person goes back.
    s.rt.db.exec("UPDATE messages SET rewound='2020' WHERE seq=?1", [last]).unwrap();
    assert_eq!(look().await, (5, 2));
    // Work that waits has numbers too.
    let p = json!({"session": sid, "prompt": "[Image #9]", "not_before": "2999-01-01T00:00:00Z"});
    act(&l, "task.submit", p).await;
    assert_eq!(look().await, (9, 2));
}

#[tokio::test]
async fn a_large_conversation_can_be_exported() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let n = 9;
    for i in 0..n {
        let text = format!("{i} {}", "말".repeat(700_000));
        s.rt.sessions.append(&sid, &healix_providers::Message::user(&text)).unwrap();
    }
    for i in 0..3 {
        s.rt.db.exec(
            "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,started_at) VALUES(?1,?2,?1,'exec','R0',0,'{}','ok',?3)",
            [&i.to_string(), &sid, &healix_core::now()],
        ).unwrap();
    }
    // At once, as an older client asks: an answer that says what to do, and
    // the connection stays.
    let c = l.live().unwrap();
    for (method, p) in [("session.export", json!({"session": sid})), ("session.history", json!({"session": sid}))] {
        let e = c.call(method, p).await.unwrap_err();
        assert_eq!((e.code, e.data["reason"].as_str()), (code::FAILED, Some("too_large")), "{e}");
    }
    assert!(!c.is_closed());
    let v = l.export(&sid).await.unwrap();
    let messages = v["messages"].as_array().unwrap();
    assert_eq!((messages.len(), v["tool_executions"].as_array().unwrap().len()), (n, 3));
    for (i, m) in messages.iter().enumerate() {
        let text = m.to_string();
        assert!(text.len() > 2_100_000 && text.contains(&format!("\"{i} 말")), "{i}");
    }
    assert_eq!((v["session"]["id"].as_str(), v["format"].as_i64()), (Some(sid.as_str()), Some(1)));
    assert!(v["next"].is_null());
    // A short one is the same either way.
    let short = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    assert_eq!(l.export(&short).await.unwrap(), get(&l, "session.export", json!({"session": short})).await);
}

/// How often the command of a test has run, whatever the shell writes.
fn runs(h: &Host) -> usize {
    std::fs::read(h.a().join("count.txt")).unwrap_or_default().iter().filter(|b| **b == b'r').count()
}
const COUNT: &str = "echo ran >> count.txt";

#[tokio::test(flavor = "multi_thread")]
async fn a_change_whose_end_is_unknown_is_not_done_again() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let p = json!({"session": sid, "command": format!("{COUNT}; sleep 30"), "request_id": request_id()});
    let (link1, p1) = (l.clone(), p.clone());
    let first = tokio::spawn(async move { link1.live().unwrap().call("session.shell", p1).await });
    soon("the command runs", || (runs(&h) == 1).then_some(())).await;
    crash(&h, s).await;
    let _ = first.await;
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    for _ in 0..2 {
        let e = l.get("session.shell", p.clone()).await.unwrap_err();
        assert_eq!((e.code, e.data["reason"].as_str()), (code::FAILED, Some("unknown_outcome")), "{e}");
        assert_eq!(runs(&h), 1);
    }
    // Another request is another command.
    act(&l, "session.shell", json!({"session": sid, "command": COUNT})).await;
    assert_eq!(runs(&h), 2);
}

#[tokio::test]
async fn what_can_be_repeated_safely_is_and_leaves_nothing_twice() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let db = &s.rt.db;
    let new = json!({"cwd": h.a(), "name": "one"});
    for (method, mut p) in [
        ("session.create", new.clone()),
        ("task.submit", json!({"new_session": {"cwd": h.a(), "name": "two"}, "prompt": "x", "background": true})),
    ] {
        p["request_id"] = json!(request_id());
        let sessions = db.count("SELECT count(*) FROM sessions", []).unwrap();
        let first = l.get(method, p.clone()).await.unwrap();
        // The daemon died before it had stored the answer.
        assert_eq!(db.exec("DELETE FROM client_requests WHERE request_id=?1", [p["request_id"].as_str()]).unwrap(), 1);
        let again = l.get(method, p).await.unwrap();
        assert_eq!((&first["id"], &first["session"]), (&again["id"], &again["session"]), "{method}");
        assert_eq!(db.count("SELECT count(*) FROM sessions", []).unwrap(), sessions + 1, "{method}");
    }
    // Any words may be a request id, but not become a path.
    let mut p = json!({"cwd": h.a(), "request_id": "../../../etc/x"});
    let one = id(&l.get("session.create", p.clone()).await.unwrap());
    assert!(one.strip_prefix("ses_").unwrap().chars().all(|c| c.is_ascii_hexdigit()), "{one}");
    p["request_id"] = json!("../../../etc/y");
    assert_ne!(one, id(&l.get("session.create", p).await.unwrap()));
}

#[tokio::test]
async fn an_answer_that_cannot_be_kept_still_arrives() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let db = &s.rt.db;
    let refuse = |when: &str| {
        for (name, what) in [("a", "INSERT"), ("b", "UPDATE")] {
            db.exec(&format!("DROP TRIGGER IF EXISTS full_{name}"), []).unwrap();
            db.exec(
                &format!(
                    "CREATE TRIGGER full_{name} BEFORE {what} ON client_requests WHEN {when}
                     BEGIN SELECT RAISE(ABORT, 'disk is full'); END"
                ),
                [],
            )
            .unwrap();
        }
    };
    // Its answer cannot be stored any more: it is told all the same.
    refuse("json_type(NEW.response,'$.started') IS NULL");
    let mut p = json!({"session": sid, "command": COUNT, "request_id": request_id()});
    let v = l.get("session.shell", p.clone()).await.unwrap();
    assert_eq!((v["ok"].as_bool(), runs(&h)), (Some(true), 1));
    let e = l.get("session.shell", p.clone()).await.unwrap_err();
    assert_eq!((e.data["reason"].as_str(), runs(&h)), (Some("unknown_outcome"), 1), "{e}");
    // Not even the beginning can be stored: then it does not begin.
    refuse("1");
    p["request_id"] = json!(request_id());
    let e = l.get("session.shell", p).await.unwrap_err();
    assert!(e.message.contains("full") && runs(&h) == 1, "{e}");
    // What can be repeated needs no record, so a full disk stops no stopping.
    act(&l, "session.stop", json!({"session": sid})).await;
    act(&l, "policy.pause", json!({})).await;
}
