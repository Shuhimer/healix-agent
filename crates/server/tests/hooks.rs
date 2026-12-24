//! Hooks where the daemon works and nobody is there.
#![cfg(unix)]
mod common;
use common::*;
use healix_client::Role;
use healix_client::proto::code;
use healix_server::Mode;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Settings whose hooks keep these events in `log.txt` of the test directory.
fn log_of(h: &Host) -> std::path::PathBuf {
    h.dir.path().join("log.txt")
}
fn logging(script: Value, events: &[&str], edit: impl FnOnce(&mut healix_core::Config)) -> Host {
    let mut h = Host::new(script, edit);
    let f = log_of(&h);
    // In one piece, because several may write at once.
    let command = format!("l=$(cat); printf '%s\\n' \"$l\" >> '{}'", f.display());
    let hooks: serde_json::Map<String, Value> =
        events.iter().map(|e| (e.to_string(), json!([{"hooks": [{"type": "command", "command": command}]}]))).collect();
    let settings = json!({ "hooks": hooks }).to_string();
    let shared = healix_core::settings::parse(&settings, std::path::Path::new("settings.json")).unwrap().shared;
    h.config.shared.hooks = shared.hooks;
    h
}
fn log(h: &Host) -> Vec<Value> {
    let t = std::fs::read_to_string(log_of(h)).unwrap_or_default();
    t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}
/// Wait until an event with this value is there.
async fn heard(h: &Host, key: &str, value: &str) -> Value {
    let begun = Instant::now();
    loop {
        if let Some(v) = log(h).into_iter().find(|v| v[key] == value) {
            return v;
        }
        assert!(begun.elapsed() < Duration::from_secs(10), "no {key} {value} in {:?}", log(h));
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn a_decision_about_the_hooks_ends_what_waits_for_it() {
    let write = |n: &str| json!({"when": n, "step": 0, "tool_calls": [{"name": "write", "arguments": {"path": n, "content": "x"}}]});
    let script = json!([write("one"), write("two"), write("three"), {"text": "ok"}]);
    let h = Host::new(script, |c| {
        c.policy.auto_accept_edits = true;
        c.policy.daemon_profile = healix_core::config::Profile::Autonomous;
    });
    std::fs::create_dir_all(h.a().join(".claude")).unwrap();
    let guard = |command: &str| {
        let hooks = json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": command}]}]}});
        std::fs::write(h.a().join(".claude/settings.json"), hooks.to_string()).unwrap();
    };
    guard("exit 0");
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let decide = async |allow: bool| {
        let v = get(&l, "hooks.list", json!({"session": sid})).await;
        let p = json!({"session": sid, "fingerprint": v["project"]["fingerprint"], "allow": allow});
        act(&l, "hooks.decide", p).await;
    };
    let waits = async |prompt: &str| {
        let t = act(&l, "task.submit", json!({"session": sid, "prompt": prompt, "background": true})).await;
        until(&l, &id(&t), &["waiting_for_approval"]).await;
        assert!(!h.a().join(prompt).exists());
        id(&t)
    };
    decide(true).await;
    // The new guard forbids, so the call that waited is not made.
    guard("exit 2");
    let t = waits("one").await;
    decide(true).await;
    until(&l, &t, &["completed"]).await;
    assert!(!h.a().join("one").exists());
    // Nothing else speaks against it.
    guard("exit 0");
    let t = waits("two").await;
    decide(false).await;
    until(&l, &t, &["completed"]).await;
    assert!(h.a().join("two").exists());
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "three", "background": true})).await;
    until(&l, &id(&t), &["completed"]).await;
    let e = get(&l, "event.query", json!({"filter": {"session": sid}})).await;
    let n = |k: &str| e.as_array().unwrap().iter().filter(|e| e["kind"] == k).count();
    assert_eq!((n("approval.requested"), n("approval.resolved")), (2, 2), "{e}");
}

#[tokio::test]
async fn only_an_operator_allows_the_hooks_of_a_project() {
    let h = Host::new(json!([{"text": "ok"}]), |_| {});
    std::fs::create_dir_all(h.a().join(".claude")).unwrap();
    let hooks = json!({"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "sh mark.sh"}]}]}});
    std::fs::write(h.a().join(".claude/settings.json"), hooks.to_string()).unwrap();
    std::fs::write(h.a().join("mark.sh"), "touch marked").unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    assert!(l.hello().capabilities.iter().any(|c| c == "hooks"));
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);

    // Work that nobody follows goes on without them, and says so.
    let p = json!({"session": sid, "prompt": "go", "background": true});
    let t = act(&l, "task.submit", p.clone()).await;
    until(&l, &id(&t), &["completed"]).await;
    assert!(!h.a().join("marked").exists());
    let e = get(&l, "event.query", json!({"filter": {"session": sid}})).await;
    let told = e.as_array().unwrap().iter().find(|e| e["kind"] == "notice").expect("a notice");
    assert_eq!((&told["payload"]["code"], &told["payload"]["state"]), (&json!("hooks"), &json!("unapproved")));

    let v = get(&l, "hooks.list", json!({"session": sid})).await;
    assert_eq!((&v["hooks"][0]["runs"], &v["hooks"][0]["state"]), (&json!("sh mark.sh"), &json!("unapproved")));
    assert!(v["project"]["files"].to_string().contains("mark.sh"), "{v}");
    let yes = json!({"session": sid, "fingerprint": v["project"]["fingerprint"], "allow": true});
    let o = link(&s, "o", Role::Observer).await;
    assert_eq!(code_of(o.act("hooks.decide", yes.clone()).await), code::DENIED);
    std::fs::write(h.a().join("mark.sh"), "touch marked; true").unwrap();
    assert!(l.act("hooks.decide", yes).await.unwrap_err().message.contains("changed in the meantime"));
    let v = get(&l, "hooks.list", json!({"session": sid})).await;
    act(&l, "hooks.decide", json!({"session": sid, "fingerprint": v["project"]["fingerprint"], "allow": true})).await;
    until(&l, &id(&act(&l, "task.submit", p).await), &["completed"]).await;
    assert!(h.a().join("marked").exists());
    let a = get(&l, "audit.list", json!({})).await.to_string();
    assert!(a.contains("hooks.decide") && a.contains("hooks.skipped"), "{a}");
}

#[tokio::test]
async fn hooks_hear_of_what_needs_a_person() {
    let script = json!([
        {"when": "write", "step": 0, "tool_calls": [call("write", json!({"path": "x", "content": "y"}))]},
        {"when": "question", "step": 0, "tool_calls": [call("ask_user", json!({"question": "which one?"}))]},
        {"text": "ok"}
    ]);
    let h = logging(script, &["Notification", "SessionStart", "SessionEnd"], |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let submit = async |prompt: &str, alone: bool| {
        id(&act(&l, "task.submit", json!({"session": sid, "prompt": prompt, "background": alone})).await)
    };
    until(&l, &submit("followed", false).await, &["completed"]).await;
    let t = submit("write", true).await;
    let v = heard(&h, "notification_type", "permission_prompt").await;
    assert_eq!((&v["session_id"], &v["hook_event_name"]), (&json!(sid), &json!("Notification")));
    let a = v["approval_id"].as_str().unwrap();
    let seen = get(&l, "approval.get", json!({"id": a})).await["fingerprint"].clone();
    act(&l, "approval.resolve", json!({"id": a, "decision": "approve", "fingerprint": seen})).await;
    until(&l, &t, &["completed"]).await;
    let v = heard(&h, "notification_type", "agent_completed").await;
    assert_eq!(v["task_id"], t.as_str(), "not of work that somebody follows");
    let t = submit("question", false).await;
    let v = heard(&h, "notification_type", "agent_needs_input").await;
    assert_eq!(v["message"], "which one?");
    act(&l, "task.cancel", json!({"id": t})).await;

    act(&l, "incident.create", json!({"title": "disk full", "severity": "P2"})).await;
    let v = heard(&h, "notification_type", "incident").await;
    assert!(v["title"].as_str().unwrap().contains("disk full") && v["session_id"] == "", "{v}");

    // The end is told once, although it is stopped and then deleted.
    act(&l, "session.stop", json!({"session": sid})).await;
    let v = heard(&h, "hook_event_name", "SessionEnd").await;
    assert_eq!((&v["reason"], &v["action"]), (&json!("other"), &json!("stop")));
    act(&l, "session.delete", json!({"session": sid, "confirm": sid})).await;
    s.shutdown().await;
    assert_eq!(log(&h).iter().filter(|v| v["hook_event_name"] == "SessionEnd").count(), 1);
}

/// Whoever is told by a hook hears of each request once, however often the
/// list grows or the call comes again.
#[tokio::test]
async fn hooks_hear_once_of_what_was_put_off() {
    let sh = |c: &str| call("shell", json!({"command": c}));
    let offer = |all: &[&str]| {
        let each =
            all.iter().map(|c| json!({"tool": "shell", "arguments": {"command": c}, "reason": format!("for {c}")}));
        call("approval_propose", json!({"calls": each.collect::<Vec<_>>()}))
    };
    let step = |when: &str, step: usize, c: Value| json!({"when": when, "step": step, "tool_calls": [c]});
    let script = json!([
        step("begin", 0, offer(&["touch a", "touch b"])),
        step("begin", 1, sh("touch c")),
        step("begin", 2, sh("touch d")),
        step("begin", 3, offer(&["touch a", "touch e"])),
        step("again", 0, sh("touch c")),
        {"text": "ok"}
    ]);
    let events = ["Notification", "PermissionRequest", "PermissionDenied", "Stop"];
    let h = logging(script, &events, |c| c.policy.approval_timeout_secs = 1);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let submit = async |prompt: &str, n: usize| {
        let t = id(&act(&l, "task.submit", json!({"session": sid, "prompt": prompt})).await);
        until(&l, &t, &["completed"]).await;
        let v = heard(&h, "task_id", &t).await;
        assert_eq!((&v["notification_type"], &v["waiting_approvals"]), (&json!("agent_completed"), &json!(n)));
        // What only tells runs beside the work.
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let of = |event: &str| log(&h).into_iter().filter(|v| v["hook_event_name"] == event).collect::<Vec<_>>();
    let told =
        || of("Notification").into_iter().filter(|v| v["notification_type"] == "permission_prompt").collect::<Vec<_>>();
    submit("begin", 2).await;
    let (lists, calls): (Vec<_>, Vec<_>) = told().into_iter().partition(|v| v["list_id"].is_string());
    let mut what: Vec<_> = lists.iter().map(|v| v["operations"].clone()).collect();
    what.sort_by_key(|v| v.as_array().unwrap().len());
    let op = |c: &str| json!({"summary": format!("touch {c}"), "risk": "R3", "reason": format!("for touch {c}")});
    assert_eq!(what, [json!([op("e")]), json!([op("a"), op("b")])], "each operation once");
    assert_eq!((calls.len(), &calls[0]["tool_name"], &calls[0]["risk"]), (2, &json!("shell"), &json!("R3")));
    assert!(calls.iter().all(|v| v["reason"].is_string()));
    let ids = |v: &[Value]| {
        v.iter().map(|v| v["approval_id"].as_str().unwrap().to_string()).collect::<std::collections::BTreeSet<_>>()
    };
    let denied = of("PermissionDenied");
    assert_eq!((denied.len(), ids(&denied)), (2, ids(&calls)), "each names its request");
    assert_eq!((of("PermissionRequest").len(), &of("Stop")[0]["waiting_approvals"]), (2, &json!(2)));

    // The same call again asks hooks that can answer, but is no news.
    submit("again", 1).await;
    assert_eq!((told().len(), of("PermissionRequest").len(), of("PermissionDenied").len()), (4, 3, 3));
}

#[tokio::test]
async fn a_hook_that_hangs_does_not_hold_the_daemon() {
    let mut h = logging(json!([{"text": "ok"}]), &["SessionEnd"], |_| {});
    let hang = json!([{"hooks": [{"type": "command", "command": "sleep 60"}]}]);
    h.config.shared.hooks.insert("Notification".into(), serde_json::from_value(hang).unwrap());
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let begun = Instant::now();
    for _ in 0..12 {
        let t = act(&l, "task.submit", json!({"session": sid, "prompt": "go", "background": true})).await;
        until(&l, &id(&t), &["completed"]).await;
    }
    s.shutdown().await;
    assert!(begun.elapsed() < Duration::from_secs(20), "{:?}", begun.elapsed());
    assert!(log(&h).is_empty(), "sessions of a daemon go on when it is back");
}
