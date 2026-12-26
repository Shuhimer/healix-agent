//! Stopping at a guardrail is terminal until a person asks to continue.
mod common;
use common::*;
use healix_client::Role;
use healix_server::Mode;
use serde_json::json;

async fn limit(reason: &str) {
    let n = if reason == "loop" { 3 } else { 1 };
    let mut script = vec![];
    for step in 0..n {
        script.push(json!({
            "step":step, "delay_ms":if reason == "time" { 1100 } else { 0 },
            "usage":{"input":200,"output":10,"cached":0},
            "tool_calls":[call("read",json!({"path":"file.txt"}))]
        }));
    }
    script.push(json!({"step":n,"text":"progress"}));
    script.push(json!({"step":n+1,"text":"done"}));
    let h = Host::new(json!(script), |c| match reason {
        "steps" => c.agent.max_steps = 1,
        "tokens" => c.agent.max_turn_tokens = 100,
        "time" => c.agent.max_turn_secs = 1,
        "loop" => c.agent.max_identical_calls = 1,
        _ => unreachable!(),
    });
    std::fs::write(h.a().join("file.txt"), "test").unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "person", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a()})).await);
    let task = id(&act(&l, "task.submit", json!({"session":sid,"prompt":"begin","max_attempts":3})).await);
    let stopped = until(&l, &task, &["completed", "failed"]).await;
    assert_eq!(stopped["state"], "failed", "{stopped}");
    assert_eq!(stopped["result"], "progress", "{stopped}");
    assert_eq!(stopped["limit_kind"], reason, "{stopped}");
    assert_eq!(stopped["attempt"], 1);
    let page = get(&l, "task.page", json!({"limit":10})).await;
    assert_eq!(page["tasks"][0]["limit_kind"], reason);
    let calls = || s.rt.db.count("SELECT count(*) FROM tool_executions WHERE session_id=?1", [&sid]).unwrap();
    let before = calls();
    assert!(before > 0);
    let observer = link(&s, "watch", Role::Observer).await;
    let p = json!({"id":task,"reviewed_attempt":1});
    assert!(observer.act("task.resume", p.clone()).await.is_err());
    assert!(l.act("task.resume", json!({"id":task,"reviewed_attempt":0})).await.is_err());
    if reason == "loop" {
        assert!(l.act("task.resume", json!({"id":task})).await.is_err());
    }
    act(&l, "task.resume", p).await;
    let done = until(&l, &task, &["completed", "failed"]).await;
    assert_eq!(done["result"], "done", "{done}");
    assert_eq!(done["state"], "completed");
    assert_eq!(done["attempt"], 2);
    assert!(done["limit_kind"].is_null());
    assert_eq!(calls(), before);
    assert_eq!(
        s.rt.db.count("SELECT count(*) FROM session_events WHERE task_id=?1 AND kind='message.user'", [&task]).unwrap(),
        1
    );
    s.shutdown().await;
}

#[tokio::test]
async fn step_limit() {
    limit("steps").await;
}
#[tokio::test]
async fn token_limit() {
    limit("tokens").await;
}
#[tokio::test]
async fn time_limit() {
    limit("time").await;
}
#[tokio::test]
async fn loop_limit() {
    limit("loop").await;
}

#[tokio::test]
async fn task_timeout_preserves_the_admitted_prompt() {
    let h = Host::new(json!([{"until":"ready","text":"done"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "person", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a()})).await);
    let task = id(&act(&l, "task.submit", json!({"session":sid,"prompt":"wait","timeout_secs":2})).await);
    let end = until(&l, &task, &["failed"]).await;
    assert_eq!(end["limit_kind"], "timeout", "{end}");
    std::fs::write(h.dir.path().join("ready"), "ok").unwrap();
    act(&l, "task.resume", json!({"id":task,"reviewed_attempt":1})).await;
    assert_eq!(until(&l, &task, &["completed", "failed"]).await["result"], "done");
    assert_eq!(
        s.rt.db.count("SELECT count(*) FROM session_events WHERE task_id=?1 AND kind='message.user'", [&task]).unwrap(),
        1
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_resume_needs_a_durable_request_marker() {
    let h = Host::new(json!([{"text":"done"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "person", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a()})).await);
    let task =
        id(&act(&l, "task.submit", json!({"session":sid,"prompt":"go","not_before":"2099-01-01T00:00:00Z"})).await);
    act(&l, "task.pause", json!({"id":task})).await;
    s.rt.db
        .exec(
            "CREATE TRIGGER no_marker BEFORE INSERT ON client_requests
        WHEN NEW.method='task.resume' AND json_type(NEW.response,'$.started') IS NOT NULL
        BEGIN SELECT RAISE(ABORT,'disk full'); END",
            [],
        )
        .unwrap();
    assert!(l.act("task.resume", json!({"id":task})).await.is_err());
    assert_eq!(s.task(&task).unwrap()["state"], "paused");
    s.shutdown().await;
}
