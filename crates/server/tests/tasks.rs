//! Task queueing, approvals, questions, limits and crash recovery.
mod common;
use common::*;
use healix_client::proto::code;
use healix_client::{Filter, Role};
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
    let compact = get(&l, "daemon.snapshot", json!({"task_summaries":true})).await;
    for key in ["id", "session", "session_name", "state", "priority", "attempt"] {
        assert_eq!(compact["tasks"][0][key], snap["tasks"][0][key], "{key}");
    }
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

#[tokio::test(flavor = "multi_thread")]
async fn restarts_and_pauses_use_up_neither_recoveries_nor_retries() {
    let mut script: Vec<Value> =
        (0..5).map(|n| json!({"when": "job", "step": n, "tool_calls": [call("exec", sleeper(30))]})).collect();
    script.push(json!({"when": "job", "step": 5, "error": "auth", "error_times": 1}));
    script.push(json!({"when": "job", "step": 5, "text": "done"}));
    let h = Host::new(json!(script), |c| c.policy.commands.push(sleep_risk("R0")));
    let mut s = h.start(Mode::Daemon).await;
    let mut l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let p = json!({"session": sid, "prompt": "job", "background": true, "max_attempts": 2});
    let t = id(&act(&l, "task.submit", p).await);
    for n in 1..=5 {
        let started = "SELECT count(*) FROM tool_executions WHERE status='started'";
        for _ in 0..500 {
            if s.rt.db.count(started, []).unwrap() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let row = s.task(&t).unwrap();
        assert_eq!((&row["state"], &row["attempt"]), (&json!("running"), &json!(n)), "{row}");
        s.shutdown().await;
        drop((l, s));
        s = h.start(Mode::Daemon).await;
        l = link(&s, "a", Role::Operator).await;
    }
    // Its first real error may be tried again.
    let row = until(&l, &t, &["retrying", "failed", "interrupted"]).await;
    assert_eq!(row["state"], "retrying", "{row}");
    assert!(row["error"].as_str().unwrap().starts_with("attempt 1 of 2"), "{row}");
}

#[tokio::test]
async fn a_whole_id_means_only_that_one() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let later = json!({"session": sid, "prompt": "x", "not_before": "2999-01-01T00:00:00Z"});
    let t = id(&act(&l, "task.submit", later.clone()).await);
    // Another whose id ends the same.
    let copy = |table: &str, id: &str| {
        let mut row = s.rt.db.row(&format!("SELECT * FROM {table} WHERE id=?1"), [id]).unwrap().unwrap();
        row["id"] = json!(format!("x{id}"));
        let o = row.as_object().unwrap();
        let columns = o.keys().cloned().collect::<Vec<_>>().join(",");
        let text = |v: &Value| v.as_str().map(String::from).or_else(|| (!v.is_null()).then(|| v.to_string()));
        let values: Vec<_> = o.values().map(text).collect();
        let marks = vec!["?"; values.len()].join(",");
        let sql = format!("INSERT INTO {table}({columns}) VALUES({marks})");
        s.rt.db.exec(&sql, healix_storage::rusqlite::params_from_iter(values)).unwrap();
    };
    copy("sessions", &sid);
    copy("agent_tasks", &t);
    assert_eq!(id(&get(&l, "task.get", json!({"id": t})).await), t);
    assert_eq!(id(&get(&l, "session.get", json!({"session": sid})).await), sid);
    assert_eq!(code_of(l.get("task.get", json!({"id": t[4..]})).await), code::FAILED, "the end fits both");
    // A dependency is kept as the whole id, whatever comes later.
    let u = id(&act(&l, "task.submit", later).await);
    let after = json!({"session": sid, "prompt": "y", "depends_on": [u[u.len() - 8..]]});
    let v = act(&l, "task.submit", after).await;
    assert_eq!(v["depends_on"], json!([u]));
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
        // A requested call is not an execution. Snapshot only after the
        // daemon has durably recorded the in-flight operation.
        let sql = "SELECT status, mutates FROM tool_executions WHERE session_id=?1 AND tool='exec'";
        let start = Instant::now();
        loop {
            if let Some(call) = s.rt.db.row(sql, [&sid]).unwrap() {
                assert_eq!(call["status"], "started", "{call}");
                assert_eq!(call["mutates"], i64::from(risk == "R2"), "{call}");
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{prompt} never started exec");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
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
async fn lost_tool_results_survive_a_second_crash_during_repair() {
    use healix_providers::{Message, ToolCall};
    use healix_storage::rusqlite::params;

    for (status, mutates, expected) in [
        ("ok", true, "succeeded"),
        ("error", true, "reported an error"),
        ("started", true, "had started"),
        ("ok", false, "succeeded"),
    ] {
        let h = Host::new(json!([]), |_| {});
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "a", Role::Operator).await;
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        let t =
            act(&l, "task.submit", json!({"session": sid, "prompt": "job", "not_before":"2999-01-01T00:00:00Z"})).await;
        let tid = id(&t);
        s.rt.db.exec("UPDATE agent_tasks SET state='running',attempt=1 WHERE id=?1", [&tid]).unwrap();
        let c = ToolCall::parse("c".into(), "exec".into(), "{}");
        s.rt.sessions
            .append(&sid, &Message::Assistant { text: String::new(), tool_calls: vec![c], meta: Value::Null })
            .unwrap();
        s.rt.db
            .exec(
                "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,started_at)
                 VALUES('e',?1,'c','exec','R2',?2,'{}',?3,?4)",
                params![sid, mutates, status, healix_core::now()],
            )
            .unwrap();
        if mutates {
            // Check the ordering, even when the daemon stays up through repair.
            s.rt.db
                .exec(
                    "CREATE TRIGGER guard_before_answer BEFORE INSERT ON messages
                 WHEN NEW.role='tool' AND NOT EXISTS (SELECT 1 FROM agent_tasks
                     WHERE session_id=NEW.session_id AND recovery='requires_verification')
                 BEGIN SELECT RAISE(ABORT, 'missing verification guard'); END",
                    [],
                )
                .unwrap();
        }
        crash(&h, s).await;
        let s = h.start(Mode::Daemon).await;
        let history = s.rt.sessions.active(&sid).unwrap();
        assert!(history.last().unwrap().1.text().contains(expected));
        if !mutates {
            assert_eq!(s.task(&tid).unwrap()["state"], "queued");
            s.shutdown().await;
            continue;
        }
        assert_eq!(s.task(&tid).unwrap()["state"], "interrupted");
        // Restore the snapshot between repairing the messages and marking
        // the task. The durable decision is now the only evidence left.
        s.rt.db.exec("UPDATE agent_tasks SET state='recovering' WHERE id=?1", [&tid]).unwrap();
        crash(&h, s).await;
        let s = h.start(Mode::Daemon).await;
        let t = s.task(&tid).unwrap();
        assert_eq!(t["state"], "interrupted");
        assert_eq!(t["recovery"], "requires_verification");
        assert_eq!(s.rt.sessions.active(&sid).unwrap().len(), history.len());
        s.shutdown().await;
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
            let pictures: Vec<_> =
                s.rt.db
                    .messages(&sid, false)
                    .unwrap()
                    .into_iter()
                    .filter(|(_, body)| body.contains("image/png"))
                    .collect();
            (pictures.last().map(|(seq, _)| *seq), pictures.len() as i64)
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

/// A database that refuses something, as when the disk is full.
fn refuse(h: &Host, when: &str) -> healix_storage::Db {
    let db = healix_storage::Db::open(&h.paths().database()).unwrap();
    db.exec(&format!("CREATE TRIGGER refuse BEFORE {when} BEGIN SELECT RAISE(ABORT,'full'); END"), []).unwrap();
    db
}

#[tokio::test]
async fn a_task_that_cannot_be_marked_does_not_keep_its_session() {
    let h = Host::new(json!([{"text": "done"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let db = refuse(&h, "UPDATE ON agent_tasks WHEN new.state='running'");
    let t = id(&act(&l, "task.submit", json!({"session": ses, "prompt": "one"})).await);
    let t = until(&l, &t, &["failed"]).await;
    assert!(t["error"].as_str().unwrap().contains("full"), "{t}");
    db.exec("DROP TRIGGER refuse", []).unwrap();
    let t = id(&act(&l, "task.submit", json!({"session": ses, "prompt": "two"})).await);
    until(&l, &t, &["completed"]).await;
    s.shutdown().await;
}

#[tokio::test]
async fn the_end_of_work_is_told_even_if_it_cannot_be_stored() {
    let h = Host::new(json!([{"text": "done"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let f = Filter { session: ses.clone(), kinds: vec!["task.".into()], ..Default::default() };
    let mut feed = l.feed(f, 0);
    let db = refuse(&h, "INSERT ON session_events WHEN new.kind='task.completed'");
    let mut next = async || match tokio::time::timeout(Duration::from_secs(30), feed.recv()).await {
        Ok(Some(healix_client::Feed::Event(e))) => (e.kind, e.seq > 0),
        f => panic!("no event: {f:?}"),
    };
    let one = |k: &str, stored: bool| (k.to_string(), stored);
    act(&l, "task.submit", json!({"session": ses, "prompt": "one"})).await;
    for want in [one("task.created", true), one("task.started", true), one("task.completed", false)] {
        assert_eq!(next().await, want);
    }
    // It goes on from the same place, and nothing comes twice.
    db.exec("DROP TRIGGER refuse", []).unwrap();
    act(&l, "task.submit", json!({"session": ses, "prompt": "two"})).await;
    for want in [one("task.created", true), one("task.started", true), one("task.completed", true)] {
        assert_eq!(next().await, want);
    }
    s.shutdown().await;
}

#[tokio::test]
async fn an_end_that_cannot_be_stored_is_told_and_stored_later() {
    for mode in [Mode::Daemon, Mode::Standalone] {
        let h = Host::new(json!([{"text": "the answer"}]), |_| {});
        let s = h.start(mode).await;
        let l = link(&s, "me", Role::Operator).await;
        let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        let f = Filter { session: ses.clone(), kinds: vec!["task.".into()], ..Default::default() };
        let mut feed = l.feed(f, 0);
        let mut next = async || match tokio::time::timeout(Duration::from_secs(30), feed.recv()).await {
            Ok(Some(healix_client::Feed::Event(e))) => e,
            f => panic!("no event: {f:?}"),
        };
        let db = refuse(&h, "UPDATE ON agent_tasks WHEN new.state='completed'");
        let one = id(&act(&l, "task.submit", json!({"session": ses, "prompt": "one"})).await);
        assert_eq!((next().await.kind.as_str(), next().await.kind.as_str()), ("task.created", "task.started"));
        let e = next().await;
        assert_eq!((e.kind.as_str(), e.seq), ("task.completed", 0));
        assert_eq!((&e.payload["result"], &e.payload["state"]), (&json!("the answer"), &json!("completed")));
        // Everybody who asks hears the same, and nobody can change it.
        let t = get(&l, "task.get", json!({"id": one})).await;
        assert_eq!((&t["state"], &t["result"]), (&json!("completed"), &json!("the answer")));
        assert_eq!(e.payload["pending_save"], true);
        assert_eq!(t["pending_save"], true);
        let other = link(&s, "other", Role::Observer).await;
        let v = get(&other, "session.attach", json!({"session": ses, "mode": "read_only"})).await;
        assert_eq!(v["tasks"], json!([]));
        assert!(l.act("task.cancel", json!({"id": one})).await.is_err());
        let raw = || db.row("SELECT state,attempt FROM agent_tasks WHERE id=?1", [&one]).unwrap().unwrap();
        assert_eq!(raw()["state"], "running", "not stored");
        let two = id(&act(&l, "task.submit", json!({"session": ses, "prompt": "two"})).await);
        assert_eq!(next().await.kind, "task.created");

        db.exec("DROP TRIGGER refuse", []).unwrap();
        let e = next().await;
        assert_eq!((e.kind.as_str(), &e.payload["id"], e.seq > 0), ("task.completed", &json!(one), true));
        assert_eq!(raw(), json!({"state": "completed", "attempt": 1}), "and not run again");
        assert_ne!(e.payload["pending_save"], true);
        until(&l, &two, &["completed"]).await;
        assert_eq!(db.count("SELECT count(*) FROM messages WHERE role='assistant'", []).unwrap(), 2);
        s.shutdown().await;
    }
}

#[tokio::test]
async fn who_cancels_is_heard_while_the_outcome_cannot_be_stored() {
    for (what, refused) in
        [("task.cancel", true), ("session.interrupt", true), ("session.stop", true), ("task.cancel", false)]
    {
        let h = Host::new(json!([{"error": "auth"}]), |_| {});
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "me", Role::Operator).await;
        let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        let db = healix_storage::Db::open(&h.paths().database()).unwrap();
        if refused {
            refuse(&h, "UPDATE ON agent_tasks WHEN new.state IN ('retrying','cancelled')");
        }
        let t = id(&act(&l, "task.submit", json!({"session": ses, "prompt": "x", "max_attempts": 3})).await);
        until(&l, &t, &["retrying"]).await;
        let p = if what == "task.cancel" { json!({"id": t}) } else { json!({"session": ses}) };
        act(&l, what, p).await;
        until(&l, &t, &["cancelled"]).await;
        let raw = || db.row("SELECT state,attempt,not_before FROM agent_tasks WHERE id=?1", [&t]).unwrap().unwrap();
        if refused {
            assert_eq!(raw()["state"], "running", "{what}: not stored");
            db.exec("DROP TRIGGER refuse", []).unwrap();
        }
        while get(&l, "daemon.info", json!({})).await["running_tasks"] != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!((&raw()["state"], &raw()["attempt"]), (&json!("cancelled"), &json!(1)), "{what}");
        assert!(!refused || raw()["not_before"].is_null(), "{what}");
        let state = get(&l, "session.get", json!({"session": ses})).await["state"].clone();
        assert_eq!(state, if what == "session.stop" { "stopped" } else { "idle" }, "{what}");
        s.shutdown().await;
    }
}

#[tokio::test]
async fn incomplete_answers_do_not_release_dependent_work() {
    let h = Host::new(
        json!([
            {"when":"cut", "cut":true, "text":"partial"},
            {"when":"refuse","refuse":true, "text":"declined"},
            {"when":"empty","refuse":true},
            {"when":"recover","step":0,"cut":true,"text":"part"},
            {"when":"recover","step":1,"text":"done"}
        ]),
        |_| {},
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a()})).await);
    for (prompt, content, steps) in [("cut", "partial", 4), ("refuse", "declined", 1), ("empty", "", 1)] {
        let t = act(&l, "task.submit", json!({"session":sid,"prompt":prompt})).await;
        let end = until(&l, &id(&t), &["failed", "completed"]).await;
        assert_eq!(end["state"], "failed", "{end}");
        assert_eq!(end["steps"], steps, "{end}");
        assert_eq!(end["result"], content);
        assert!(end["error"].as_str().unwrap().contains(if prompt == "cut" { "did not finish" } else { "declined" }));
        let after = act(&l, "task.submit", json!({"session":sid,"prompt":"after","depends_on":[id(&t)]})).await;
        let blocked = until(&l, &id(&after), &["failed", "completed"]).await;
        assert!(blocked["error"].as_str().unwrap().contains("depends"));
    }
    let t = act(&l, "task.submit", json!({"session":sid,"prompt":"recover"})).await;
    assert_eq!(until(&l, &id(&t), &["failed", "completed"]).await["state"], "completed");
}

#[tokio::test]
async fn dashboard_pages_five_thousand_large_tasks_within_the_frame_limit() {
    use healix_client::proto::{MAX_FRAME, response};
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "dashboard", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"name":"large","cwd":h.a()})).await);
    // Same timestamps exercise the tie breaker. The old response would include
    // 30 MB of prompts and results alone, before escaping or task metadata.
    let body = "한글".repeat(660);
    s.rt.db
        .exec(
            "WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<5000)
         INSERT INTO agent_tasks(id,session_id,title,prompt,result,state,created_at,updated_at)
         SELECT printf('tsk_%05d',n),?1,'large',?2,?2,'completed','t','t' FROM ids",
            healix_storage::rusqlite::params![sid, body],
        )
        .unwrap();
    let l = link(&s, "viewer", Role::Observer).await;
    assert!(l.hello().capabilities.iter().any(|c| c == "snapshot.task_pages"));
    let legacy = get(&l, "daemon.snapshot", json!({"tasks":1})).await;
    assert_eq!(legacy["tasks"][0]["result"], body);
    let small = get(&l, "daemon.snapshot", json!({"tasks":1,"task_summaries":true})).await;
    assert!(small["tasks"][0].get("prompt").is_none());
    assert!(small["tasks_next"].is_null());
    let mut v = get(&l, "daemon.snapshot", json!({"tasks":5000,"task_summaries":true})).await;
    let mut count = 0;
    assert!(v["tasks_next"].is_array());
    loop {
        let rows = v["tasks"].as_array().unwrap();
        assert!(!rows.is_empty());
        for t in rows {
            assert_eq!(id(t), format!("tsk_{:05}", 5000 - count));
            assert_eq!(t["session_name"], "large");
            assert!(t.get("prompt").is_none() && t.get("result").is_none());
            count += 1;
        }
        let next = v["tasks_next"].clone();
        assert!(response(&json!(1), Ok(v)).len() < MAX_FRAME);
        if next.is_null() {
            break;
        }
        v = get(&l, "task.page", json!({"cursor":next,"limit":5000-count})).await;
    }
    assert_eq!(count, 5000);
    l.close();
    let l = link(&s, "viewer", Role::Observer).await;
    let again = get(&l, "daemon.snapshot", json!({"tasks":5000,"task_summaries":true})).await;
    assert_eq!(id(&again["tasks"][0]), "tsk_05000");
    assert!(again["tasks_next"].is_array());
    let full = get(&l, "task.get", json!({"id":"tsk_05000"})).await;
    assert_eq!(full["result"], body);
}

#[tokio::test]
async fn attachment_carries_the_daemons_busy_preference() {
    for (mode, wanted) in
        [(healix_core::config::WhileBusy::Join, "join"), (healix_core::config::WhileBusy::Queue, "queue")]
    {
        let h = Host::new(json!([]), |c| c.execution.while_busy = mode);
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "operator", Role::Operator).await;
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        let a = get(&l, "session.attach", json!({"session": sid,"mode":"interactive"})).await;
        assert_eq!(a["while_busy"], wanted);
        assert!(l.hello().capabilities.iter().any(|c| c == "tasks.busy_actions"));
        s.shutdown().await;
    }
}

#[tokio::test]
async fn a_busy_choice_cannot_interrupt_a_successor_or_branch_without_control() {
    let h = Host::new(json!([{"when":"hold","until":"never","text":"finished"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "operator", Role::Operator).await;
    let w = link(&s, "watcher", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a()})).await);
    get(&l, "session.attach", json!({"session":sid,"mode":"interactive"})).await;
    get(&w, "session.attach", json!({"session":sid,"mode":"read_only"})).await;
    let task = id(&act(&l, "task.submit", json!({"session":sid,"prompt":"hold"})).await);
    until(&l, &task, &["running"]).await;
    let same = json!({"session":sid,"expected_task":task});
    for method in ["session.interrupt", "session.fork"] {
        assert!(l.act(method, json!({"session":sid,"expected_task":"previous"})).await.is_err());
        assert!(w.act(method, same.clone()).await.is_err());
    }
    assert_eq!(get(&l, "task.get", json!({"id":task})).await["state"], "running");
    assert_ne!(id(&act(&l, "session.fork", same.clone()).await), sid);
    assert_eq!(act(&l, "session.interrupt", same).await["task"], task);
    until(&l, &task, &["cancelled"]).await;
    s.shutdown().await;
}
