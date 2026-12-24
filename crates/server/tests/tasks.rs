//! Task queueing, approvals, questions, limits and crash recovery.
mod common;
use common::*;
use healix_client::Role;
use healix_core::config::{CommandRule, Profile};
use healix_server::{Mode, Server};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn sleep_risk(risk: &str) -> CommandRule {
    let program = if cfg!(windows) { "ping" } else { "sleep" };
    CommandRule { program: program.into(), args: vec![], any_args: true, risk: risk.into() }
}

#[tokio::test]
async fn approvals_are_bound_to_the_reviewed_operation() {
    let h = Host::new(
        json!([
            {"when": "deploy", "step": 0, "tool_calls": [call("write", json!({"path": "f.txt", "content": "v1"}))]},
            {"when": "deploy", "step": 1, "text": "result: {{last}}"}
        ]),
        |_| {},
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a(), "name": "ops"})).await);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "deploy", "background": true})).await;
    until(&l, &id(&t), &["waiting_for_approval"]).await;
    let snap = get(&l, "daemon.snapshot", json!({})).await;
    assert_eq!(snap["sessions"][0]["state"], "waiting_for_approval");
    let a = &snap["approvals"][0];
    assert_eq!((a["session_name"].as_str(), a["tool"].as_str()), (Some("ops"), Some("write")));
    assert_eq!(a["context"]["workspace"], h.a().to_str().unwrap());
    let o = link(&s, "o", Role::Observer).await;
    let yes = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
    assert!(o.act("approval.resolve", yes.clone()).await.is_err());
    let mut wrong = yes.clone();
    wrong["fingerprint"] = json!("0000");
    assert!(l.act("approval.resolve", wrong).await.is_err());
    assert!(!h.a().join("f.txt").exists());
    let r = act(&l, "approval.resolve", yes.clone()).await;
    assert_eq!(r["status"], "approved");
    assert!(l.act("approval.resolve", yes).await.is_err(), "decided once");
    until(&l, &id(&t), &["completed"]).await;
    assert_eq!(std::fs::read_to_string(h.a().join("f.txt")).unwrap(), "v1");
}

#[tokio::test]
async fn questions_cancel_pause_and_resume() {
    let h = Host::new(
        json!([
            {"when": "ask", "step": 0, "tool_calls": [call("ask_user", json!({"question": "어느 쪽?", "options": ["a", "b"]}))]},
            {"when": "ask", "step": 1, "text": "{{last}}"},
            {"when": "long", "step": 0, "tool_calls": [call("exec", sleeper(1))]},
            {"when": "long", "step": 1, "tool_calls": [call("exec", sleeper(30))]},
            {"when": "steps", "step": 0, "tool_calls": [call("exec", sleeper(1))]},
            {"when": "steps", "step": 1, "text": "all steps"}
        ]),
        |c| c.policy.commands.push(sleep_risk("R0")),
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "ask"})).await;
    until(&l, &id(&t), &["waiting_for_input"]).await;
    let q = get(&l, "session.attach", json!({"session": sid, "mode": "interactive"})).await["question"].clone();
    assert_eq!(q["question"], "어느 쪽?");
    act(&l, "question.answer", json!({"session": sid, "question": q["id"], "text": "비"})).await;
    assert!(until(&l, &id(&t), &["completed"]).await["result"].as_str().unwrap().contains("비"));

    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "steps"})).await;
    until(&l, &id(&t), &["running"]).await;
    act(&l, "task.pause", json!({"id": id(&t)})).await;
    until(&l, &id(&t), &["paused"]).await;
    act(&l, "task.resume", json!({"id": id(&t)})).await;
    assert_eq!(until(&l, &id(&t), &["completed"]).await["result"], "all steps");
    assert!(l.act("task.resume", json!({"id": id(&t)})).await.is_err());

    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "long"})).await;
    tokio::time::sleep(Duration::from_millis(1600)).await;
    act(&l, "session.interrupt", json!({"session": sid})).await;
    let t = until(&l, &id(&t), &["cancelled"]).await;
    assert!(t["error"].as_str().unwrap().contains("cancelled by"));
    let r = act(&l, "task.retry", json!({"id": id(&t)})).await;
    act(&l, "task.cancel", json!({"id": id(&r)})).await;
}

#[tokio::test]
async fn order_dependencies_deadlines_and_slots() {
    let h = Host::new(
        json!([{"when": "fail", "error": "auth"}, {"when": "slow", "delay_ms": 400, "text": "slow done"}, {"when": "", "text": "ok"}]),
        |c| {
            c.limits.max_running_tasks = 2;
            c.limits.reserved_tasks = 1;
        },
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let mut ids = vec![];
    for i in 0..4 {
        ids.push(id(&act(&l, "session.create", json!({"cwd": h.a(), "name": format!("s{i}")})).await));
    }
    let bg = |s: &str, p: &str| json!({"session": s, "prompt": p, "background": true});
    let first = act(&l, "task.submit", bg("s0", "slow 1")).await;
    let second = act(&l, "task.submit", bg("s1", "slow 2")).await;
    until(&l, &id(&first), &["running"]).await;
    assert_eq!(get(&l, "task.get", json!({"id": id(&second)})).await["state"], "queued", "one slot is reserved");
    // Interactive work uses the reserved slot at once.
    let now = act(&l, "task.submit", json!({"session": "s2", "prompt": "slow 3"})).await;
    until(&l, &id(&now), &["running"]).await;
    let mut p = bg("s3", "after");
    p["depends_on"] = json!([id(&second)]);
    let after = act(&l, "task.submit", p).await;
    assert_eq!(after["state"], "waiting_for_dependency");
    let done = until(&l, &id(&after), &["completed"]).await;
    let second = get(&l, "task.get", json!({"id": id(&second)})).await;
    assert!(done["started_at"].as_str() >= second["finished_at"].as_str());

    let bad = act(&l, "task.submit", bg("s0", "fail")).await;
    let mut p = bg("s1", "never");
    p["depends_on"] = json!([id(&bad)]);
    let never = act(&l, "task.submit", p).await;
    assert!(until(&l, &id(&never), &["failed"]).await["error"].as_str().unwrap().contains("depends"));
    let mut p = bg("s1", "late");
    p["deadline"] = json!("2020-01-01T00:00:00Z");
    let late = act(&l, "task.submit", p).await;
    until(&l, &id(&late), &["failed"]).await;
    let mut p = bg("s1", "slow limit");
    p["timeout_secs"] = json!(0);
    let limit = act(&l, "task.submit", p).await;
    assert!(until(&l, &id(&limit), &["failed"]).await["error"].as_str().unwrap().contains("time limit"));
    let mut p = bg("s1", "tomorrow");
    p["not_before"] = json!("2999-01-01T09:00:00+09:00");
    assert_eq!(act(&l, "task.submit", p).await["state"], "scheduled");
}

#[tokio::test]
async fn graceful_restart_continues_background_work() {
    let h = Host::new(
        json!([
            {"when": "job", "step": 0, "tool_calls": [call("exec", sleeper(2))]},
            {"when": "job", "step": 1, "text": "finished after restart"}
        ]),
        |c| c.policy.commands.push(sleep_risk("R0")),
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a(), "name": "work"})).await);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "job", "background": true})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    s.shutdown().await;
    drop((l, s));
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "b", Role::Operator).await;
    let t = until(&l, &id(&t), &["completed"]).await;
    assert_eq!((t["result"].as_str(), t["attempt"].as_i64()), (Some("finished after restart"), Some(2)));
    let hist = get(&l, "session.history", json!({"session": "work"})).await.to_string();
    assert_eq!(hist.matches("\"job\"").count(), 1, "the prompt is not sent twice");
}

/// Copy of the database as a killed process would leave it.
async fn crash(h: &Host, s: std::sync::Arc<healix_server::Server>) {
    let image = h.dir.path().join("image.db");
    s.rt.db.backup(&image).unwrap();
    s.shutdown().await;
    drop(s);
    let db = h.paths().database();
    for ext in ["", "-wal", "-shm"] {
        // Windows refuses while the old server still has the file open, and a
        // log left behind would tell the new one what happened after the crash.
        let f = format!("{}{ext}", db.display());
        for _ in 0..200 {
            let _ = std::fs::remove_file(&f);
            if !std::path::Path::new(&f).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!std::path::Path::new(&f).exists(), "{f} is still in use");
    }
    std::fs::copy(image, db).unwrap();
}

#[tokio::test]
async fn after_a_crash_reads_resume_and_changes_wait_for_a_person() {
    let script = json!([
        {"when": "read", "step": 0, "tool_calls": [call("exec", sleeper(3))]},
        {"when": "read", "step": 1, "text": "read again"},
        {"when": "change", "step": 0, "tool_calls": [call("exec", sleeper(3))]},
        {"when": "change", "step": 1, "text": "{{last}}"}
    ]);
    for (risk, prompt, state) in [("R0", "read", "completed"), ("R2", "change", "interrupted")] {
        let h = Host::new(script.clone(), |c| {
            c.policy.commands.push(sleep_risk(risk));
            c.policy.profile = Profile::Autonomous;
        });
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "a", Role::Operator).await;
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        let t = act(&l, "task.submit", json!({"session": sid, "prompt": prompt, "background": true})).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        crash(&h, s).await;
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "b", Role::Operator).await;
        let t = until(&l, &id(&t), &[state]).await;
        if state == "interrupted" {
            assert_eq!(t["recovery"], "requires_verification");
            // The operator has looked; the model learns that the effect is unknown.
            act(&l, "task.resume", json!({"id": id(&t)})).await;
            let t = until(&l, &id(&t), &["completed"]).await;
            assert!(t["result"].as_str().unwrap().starts_with("INTERRUPTED"), "{t}");
        }
    }
}

#[tokio::test]
async fn sessions_delegate_within_their_permissions() {
    let h = Host::new(
        json!([
            {"when": "delegate", "step": 0, "tool_calls": [call("tool_search", json!({"query": "session_message"}))]},
            {"when": "delegate", "step": 1, "tool_calls": [call("session_message", json!({"session": "worker", "message": "do part 1"})), call("session_message", json!({"session": "strong", "message": "do part 2"}))]},
            {"when": "delegate", "step": 2, "text": "{{last}}"},
            {"when": "do part", "text": "part done"},
            {"when": "spawn", "step": 0, "tool_calls": [call("tool_search", json!({"query": "agent_spawn"}))]},
            {"when": "spawn", "step": 1, "tool_calls": [call("agent_spawn", json!({"task": "inspect db", "role": "database", "wait": true}))]},
            {"when": "spawn", "step": 2, "text": "spawned"},
            {"when": "inspect db", "step": 0, "delay_ms": 200, "tool_calls": [call("exec", sleeper(1))]},
            {"when": "inspect db", "step": 1, "text": "db ok"}
        ]),
        |c| {
            c.policy.profile = Profile::Autonomous;
            c.policy.commands.push(sleep_risk("R0"));
        },
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let mk = |n: &str, p: &str| json!({"cwd": h.a(), "name": n, "permission": p});
    for (n, p) in [("lead", "supervised"), ("worker", "read_only"), ("strong", "autonomous")] {
        act(&l, "session.create", mk(n, p)).await;
    }
    let t = act(&l, "task.submit", json!({"session": "lead", "prompt": "delegate"})).await;
    until(&l, &id(&t), &["waiting_for_approval"]).await;
    for _ in 0..2 {
        until(&l, &id(&t), &["waiting_for_approval", "completed"]).await;
        for a in get(&l, "approval.list", json!({})).await.as_array().unwrap() {
            act(&l, "approval.resolve", json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"}))
                .await;
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
    }
    let done = until(&l, &id(&t), &["completed"]).await;
    assert!(done["result"].as_str().unwrap().contains("more permissions"), "{done}");
    let child = done["children"][0].clone();
    assert_eq!(until(&l, &id(&child), &["completed"]).await["result"], "part done");

    let t = act(&l, "task.submit", json!({"session": "worker", "prompt": "spawn"})).await;
    let mut seen = false;
    for _ in 0..100 {
        let a = get(&l, "agent.list", json!({})).await;
        seen |= a[0]["state"] == "running" && a[0]["role"] == "database" && a[0]["tool"] == "exec";
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the running subagent and its tool are visible");
    until(&l, &id(&t), &["completed"]).await;
    let a = get(&l, "agent.list", json!({})).await;
    assert_eq!((a[0]["state"].as_str(), a[0]["result"].as_str()), (Some("completed"), Some("db ok")));
    assert_eq!(get(&l, "agent.get", json!({"id": a[0]["id"]})).await["tools"][0]["tool"], "exec");
}

#[tokio::test]
async fn text_joins_the_running_task_or_becomes_one() {
    let h = Host::new(
        json!([
            {"when": "also check", "text": "both done"},
            {"when": "long work", "step": 0, "tool_calls": [call("exec", sleeper(2))]},
            {"when": "long work", "step": 1, "text": "only the first"},
            {"when": "side question", "text": "side answer"},
            {"text": "plain"}
        ]),
        |c| c.policy.commands.push(sleep_risk("R1")),
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let first = id(&act(&l, "task.submit", json!({"session": sid, "prompt": "long work"})).await);
    until(&l, &first, &["running"]).await;
    wait_tool(&l, &sid).await;

    // Somebody who only watches cannot add anything.
    let o = link(&s, "o", Role::Observer).await;
    let add = json!({"session": sid, "prompt": "also check the disk", "join": true});
    assert!(o.act("task.submit", add.clone()).await.is_err());
    let added = id(&act(&l, "task.submit", add).await);
    let later = id(&act(&l, "task.submit", json!({"session": sid, "prompt": "afterwards"})).await);

    // A copy made now does not contain the unfinished step.
    let copy = act(&l, "session.fork", json!({"session": sid})).await;
    let side = json!({"session": copy["id"], "prompt": "side question", "background": true});
    let side = until(&l, &id(&act(&l, "task.submit", side).await), &["completed"]).await;
    assert_eq!(side["result"], "side answer");
    let v = get(&l, "session.export", json!({"session": copy["id"]})).await.to_string();
    assert!(v.contains("this conversation is a copy") && !v.contains("NOT EXECUTED"), "{v}");
    assert_eq!(get(&l, "task.get", json!({"id": first})).await["state"], "running", "nobody waited");

    let t = until(&l, &first, &["completed"]).await;
    assert_eq!(t["result"], "both done");
    let t = until(&l, &added, &["completed"]).await;
    assert_eq!(t["result"], format!("joined task {first}"));
    assert_eq!(until(&l, &later, &["completed"]).await["result"], "plain");
    let v = get(&l, "session.export", json!({"session": sid})).await;
    let users: Vec<&str> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["text"].as_str())
        .collect();
    assert_eq!(users, ["long work", "also check the disk", "afterwards"], "each exactly once, in order");

    // With nothing to join it is ordinary work.
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "alone", "join": true})).await;
    assert_eq!(until(&l, &id(&t), &["completed"]).await["result"], "plain");
}

/// Until a tool runs in the session.
async fn wait_tool(l: &healix_client::Link, session: &str) {
    for _ in 0..200 {
        let v = get(l, "event.query", json!({"session": session, "limit": 100})).await;
        if v.to_string().contains("tool.started") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("no tool was started");
}

#[tokio::test]
async fn summaries_have_a_focus_and_can_be_corrected() {
    let h = Host::new(
        json!([
            {"when": "with this in mind. Give it the most room and shorten the rest:\nonly the database", "text": "DATABASE SUMMARY"},
            {"when": "Compact this conversation", "text": "GENERAL SUMMARY"},
            {"text": "ok"}
        ]),
        |_| {},
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    for n in 0..5 {
        let p = json!({"session": sid, "prompt": format!("prompt {n}")});
        until(&l, &id(&act(&l, "task.submit", p).await), &["completed"]).await;
    }
    let of = json!({"session": sid});
    assert_eq!(get(&l, "session.summary", of.clone()).await["summary"], "");
    let v = act(&l, "session.compact", json!({"session": sid, "focus": "only the database"})).await;
    assert_eq!(v["compacted"], true);
    let v = get(&l, "session.summary", of.clone()).await["summary"].to_string();
    assert!(v.contains("DATABASE SUMMARY") && v.contains("prompt 0"), "{v}");

    let o = link(&s, "o", Role::Observer).await;
    let mine = json!({"session": sid, "text": "the port is 5433; password=hunter2hunter2"});
    assert!(o.act("session.summarize", mine.clone()).await.is_err());
    act(&l, "session.summarize", mine).await;
    let v = get(&l, "session.summary", of).await["summary"].to_string();
    assert!(v.contains("5433") && !v.contains("DATABASE") && !v.contains("hunter2hunter2"), "{v}");
    assert!(l.act("session.summarize", json!({"session": sid, "text": "word ".repeat(400_000)})).await.is_err());

    let m = act(&l, "memory.save", json!({"session": sid, "content": "the port is 5432"})).await;
    let short = m["id"].as_str().unwrap();
    let short = &short[short.len() - 8..];
    act(&l, "memory.update", json!({"id": short, "content": "the port is 5433"})).await;
    assert_eq!(get(&l, "memory.get", json!({"id": short})).await["content"], "the port is 5433");
    assert!(o.act("memory.update", json!({"id": short, "content": "x"})).await.is_err());
    assert_eq!(act(&l, "memory.delete", json!({"id": short})).await["deleted"], true);
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_see_prompts_before_the_model_does() {
    let hook = r#"grep -q forbidden && { echo no such thing >&2; exit 2; }; exit 0"#;
    let settings = json!({"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": hook}]}]}});
    let h = Host::new(json!([{"text": "ok"}]), |c| {
        c.shared =
            healix_core::settings::parse(&settings.to_string(), std::path::Path::new("settings.json")).unwrap().shared;
    });
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "a forbidden thing"})).await;
    let t = until(&l, &id(&t), &["failed"]).await;
    assert!(t["error"].as_str().unwrap().contains("no such thing"), "{t}");
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "fine"})).await;
    until(&l, &id(&t), &["completed"]).await;
    let v = get(&l, "session.export", json!({"session": sid})).await["messages"].to_string();
    assert!(v.contains("fine") && !v.contains("forbidden"), "{v}");
}

#[tokio::test]
async fn pictures_come_with_a_prompt() {
    let slow = call("exec", sleeper(1));
    let h = Host::new(
        json!([
            {"when": "work", "step": 0, "tool_calls": [slow]},
            {"when": "broken", "step": 0, "error": "auth"},
            {"when": "", "text": "I see {{images}} of them."}
        ]),
        |c| c.policy.commands.push(sleep_risk("R0")),
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    assert!(l.hello().capabilities.iter().any(|c| c == "images"));
    let png = |width: u8| [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, width, 0, 0, 0, 9]].concat();
    let sent = |width: u8, n: u32| json!({"name": format!("[Image #{n}]"), "data": healix_platform::shell::base64(&png(width))});
    let new = async |name: &str| id(&act(&l, "session.create", json!({"cwd": h.a(), "name": name})).await);

    let a = new("a").await;
    let p = json!({"session": a, "prompt": "what is [Image #1]?", "images": [sent(8, 1)], "request_id": request_id()});
    let t = get(&l, "task.submit", p.clone()).await;
    assert_eq!(id(&get(&l, "task.submit", p).await), id(&t), "a repeated request is one task");
    assert_eq!(until(&l, &id(&t), &["completed"]).await["result"], "I see 1 of them.");
    let e = get(&l, "event.query", json!({"filter": {"session": a}})).await;
    let shown: Vec<&Value> = e.as_array().unwrap().iter().filter(|e| e["kind"] == "file.attached").collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(
        (&shown[0]["payload"]["path"], &shown[0]["payload"]["note"]),
        (&json!("[Image #1]"), &json!("image/png, 8x9"))
    );
    let export = get(&l, "session.export", json!({"session": a})).await;
    let bytes = healix_platform::shell::base64(&png(8));
    assert!(!e.to_string().contains(&bytes) && !export.to_string().contains(&bytes));

    // Nothing is started with something else than a picture.
    for bad in ["bm8gcGljdHVyZQ==", "?", ""] {
        let p = json!({"session": a, "prompt": "x", "images": [{"name": "n", "data": bad}]});
        assert!(l.act("task.submit", p).await.is_err(), "{bad}");
    }
    assert_eq!(get(&l, "task.list", json!({"session": a})).await.as_array().unwrap().len(), 1);

    // To the task that is running.
    let b = new("b").await;
    let t = act(&l, "task.submit", json!({"session": b, "prompt": "work"})).await;
    until(&l, &id(&t), &["running"]).await;
    let p = json!({"session": b, "prompt": "and these", "join": true, "images": [sent(1, 1), sent(2, 2)]});
    act(&l, "task.submit", p).await;
    assert_eq!(until(&l, &id(&t), &["completed"]).await["result"], "I see 2 of them.");

    // Once more after a failure, when nobody sends them again.
    let c = new("c").await;
    let t = act(&l, "task.submit", json!({"session": c, "prompt": "broken", "images": [sent(3, 1)]})).await;
    until(&l, &id(&t), &["failed"]).await;
    let t = act(&l, "task.retry", json!({"id": id(&t)})).await;
    assert_eq!(t["overrides"]["images"][0]["width"], 3, "{t}");
}

#[tokio::test]
async fn an_interruption_neither_loses_nor_repeats_a_picture() {
    // Whether the prompt joins another one, and what became of the picture.
    for (join, then, seen) in
        [(false, "", 2), (false, "lost", 2), (false, "compacted", 1), (true, "", 2), (true, "lost", 2)]
    {
        let h = Host::new(
            json!([
                {"when": "before", "text": "I see {{images}} of them."},
                {"when": "first", "step": 0, "tool_calls": [call("exec", sleeper(1))]},
                {"when": "job", "step": 0, "tool_calls": [call("exec", sleeper(4))]},
                {"when": "job", "step": 1, "text": "I see {{images}} of them."}
            ]),
            |c| c.policy.commands.push(sleep_risk("R0")),
        );
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "a", Role::Operator).await;
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a(), "name": "work"})).await);
        let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 8, 0, 0, 0, 9]].concat();
        let image = json!({"name": "[Image #1]", "data": healix_platform::shell::base64(&png)});
        let submit = async |prompt: &str, join: bool, images: Value| {
            let p = json!({"session": sid, "prompt": prompt, "background": true, "join": join, "images": images});
            id(&act(&l, "task.submit", p).await)
        };
        // The same picture was there before, which must not hide this one.
        until(&l, &submit("before", false, json!([image])).await, &["completed"]).await;
        let mut t = String::new();
        if join {
            t = submit("first", false, json!([])).await;
            until(&l, &t, &["running"]).await;
        }
        let with = submit("job", join, json!([image])).await;
        if !join {
            t = with;
        }
        let pictures = |s: &Arc<Server>| {
            let sql = "SELECT max(seq) AS last, count(*) AS n FROM messages WHERE body LIKE '%image/png%'";
            let r = s.rt.db.row(sql, []).unwrap().unwrap();
            (r["last"].as_i64(), r["n"].as_i64().unwrap())
        };
        let end = Instant::now() + Duration::from_secs(20);
        while pictures(&s).1 < 2 {
            assert!(Instant::now() < end, "{join} {then}: the picture never came");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        s.shutdown().await;
        // As if the program had ended right after the prompt was stored, or
        // as if the conversation had been shortened.
        let last = pictures(&s).0;
        let change = match then {
            "lost" => "DELETE FROM messages WHERE seq=?1",
            "compacted" => "UPDATE messages SET active=0 WHERE seq=?1",
            _ => "UPDATE messages SET active=1 WHERE seq=?1",
        };
        assert_eq!(s.rt.db.exec(change, [last]).unwrap(), 1);
        drop((l, s));
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "b", Role::Operator).await;
        let t = until(&l, &t, &["completed"]).await;
        assert_eq!(t["result"], format!("I see {seen} of them."), "{join} {then}");
        assert_eq!(pictures(&s).1, 2, "{join} {then}");
    }
}

#[tokio::test]
async fn numbers_of_pictures_are_known_to_whoever_comes_later() {
    let h = Host::new(json!([{"when": "", "text": "Yes."}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a(), "name": "work"})).await);
    let last =
        async || get(&l, "session.attach", json!({"session": sid, "mode": "interactive"})).await["pictures"].clone();
    assert_eq!(last().await, 0);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "see [Image #4] and [Image #2]"})).await;
    until(&l, &id(&t), &["completed"]).await;
    // Also after the person went back to before it.
    s.rt.db.exec("DELETE FROM messages", []).unwrap();
    assert_eq!(last().await, 4);
}
