//! Planning in the daemon: who ends it, and what can come in between.
mod common;
use common::*;
use healix_client::{Link, Role};
use healix_core::config::Profile;
use healix_server::{Mode, Server};
use serde_json::{Value, json};
use std::sync::Arc;

const PLAN: &str = "# Plan\n\n1. write `f.txt`\n2. read it again";

fn script() -> Value {
    json!([
        {"when": "again", "step": 0, "tool_calls": [call("plan_propose", json!({"plan": "# Second plan"}))]},
        {"when": "again", "step": 1, "text": "{{last}}"},
        {"when": "plan", "step": 0, "tool_calls": [call("plan_propose", json!({"plan": PLAN}))]},
        {"when": "plan", "step": 1, "tool_calls": [call("write", json!({"path": "f.txt", "content": "v1"}))]},
        {"when": "plan", "step": 2, "text": "result: {{last}}"},
        {"when": "write", "step": 0, "tool_calls": [call("write", json!({"path": "g.txt", "content": "v1"}))]},
        {"text": "said: {{last}}"}
    ])
}

struct Case {
    h: Host,
    s: Arc<Server>,
    l: Arc<Link>,
    sid: String,
}

impl Case {
    async fn new(edit: impl FnOnce(&mut healix_core::Config)) -> Self {
        Self::with(script(), edit).await
    }
    async fn with(script: Value, edit: impl FnOnce(&mut healix_core::Config)) -> Self {
        let h = Host::new(script, edit);
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "a", Role::Operator).await;
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        Self { h, s, l, sid }
    }
    async fn planning() -> Self {
        let c = Self::new(|_| {}).await;
        let v = c.set(json!({"planning": true})).await;
        assert_eq!((&v["planning"], &v["permission"]), (&json!(true), &json!("read_only")));
        assert_eq!(v["permission_after"], "interactive");
        c
    }
    async fn set(&self, mut p: Value) -> Value {
        p["session"] = json!(self.sid);
        act(&self.l, "session.update", p).await
    }
    async fn session(&self) -> Value {
        get(&self.l, "session.get", json!({"session": self.sid})).await
    }
    async fn submit(&self, prompt: &str) -> String {
        id(&act(&self.l, "task.submit", json!({"session": self.sid, "prompt": prompt})).await)
    }
    /// The plan that waits, as a client that arrives now sees it.
    async fn question(&self) -> Value {
        let eye = link(&self.s, "eye", Role::Observer).await;
        get(&eye, "session.attach", json!({"session": self.sid, "tail": 0})).await["question"].clone()
    }
    /// Ask for a plan and wait until it is there.
    async fn proposed(&self) -> (String, Value) {
        let t = self.submit("plan it").await;
        until(&self.l, &t, &["waiting_for_input"]).await;
        (t, self.question().await)
    }
    fn answer(&self, q: &Value, answer: &str) -> Value {
        json!({"session": self.sid, "id": q["id"], "fingerprint": q["plan"]["fingerprint"], "answer": answer})
    }
    async fn history(&self) -> String {
        get(&self.l, "session.history", json!({"session": self.sid})).await.to_string()
    }
    fn wrote(&self) -> bool {
        self.h.a().join("f.txt").exists() || self.h.a().join("g.txt").exists()
    }
}

#[tokio::test]
async fn a_yes_goes_back_to_the_mode_from_before() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    assert_eq!(q["plan"]["text"], PLAN, "the whole plan");
    assert_eq!((&q["plan"]["permission_after"], &q["plan"]["can_accept_edits"]), (&json!("interactive"), &json!(true)));
    let v = act(&c.l, "plan.answer", c.answer(&q, "yes")).await;
    assert_eq!(
        (&v["planning"], &v["permission"], &v["accept_edits"]),
        (&json!(false), &json!("interactive"), &json!(false))
    );
    // Agreeing to the plan is not agreeing to each change.
    until(&c.l, &t, &["waiting_for_approval"]).await;
    assert!(!c.wrote());
    act(&c.l, "task.cancel", json!({"id": t})).await;
    until(&c.l, &t, &["cancelled"]).await;
    assert_eq!(c.session().await["planning"], false);

    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let v = act(&c.l, "plan.answer", c.answer(&q, "accept_edits")).await;
    assert_eq!((&v["permission"], &v["accept_edits"]), (&json!("interactive"), &json!(true)));
    until(&c.l, &t, &["completed"]).await;
    assert!(c.wrote());
}

#[tokio::test]
async fn a_no_says_what_to_change_and_planning_goes_on() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let mut no = c.answer(&q, "no");
    no["text"] = json!("다른 파일로 해 주세요");
    act(&c.l, "plan.answer", no).await;
    let r = until(&c.l, &t, &["completed"]).await;
    assert!(r["result"].as_str().unwrap().contains("DENIED: this session is planning"), "{r}");
    assert!(c.history().await.contains("다른 파일로 해 주세요") && !c.wrote());
    assert_eq!(c.session().await["planning"], true);
}

#[tokio::test]
async fn only_the_answer_to_this_plan_by_an_operator_counts() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let o = link(&c.s, "o", Role::Observer).await;
    assert_eq!(code_of(o.act("plan.answer", c.answer(&q, "yes")).await), -32001);
    let mut wrong = c.answer(&q, "yes");
    wrong["fingerprint"] = json!("0000");
    assert!(c.l.act("plan.answer", wrong).await.is_err());
    let mut other = c.answer(&q, "yes");
    other["id"] = json!("qst_other");
    assert!(c.l.act("plan.answer", other).await.is_err());
    assert!(c.l.act("plan.answer", c.answer(&q, "sure")).await.is_err());
    // Somebody else controls the session.
    act(&c.l, "session.control", json!({"session": c.sid})).await;
    let b = link(&c.s, "b", Role::Operator).await;
    assert!(b.act("plan.answer", c.answer(&q, "yes")).await.is_err());
    // An approval of the tool, given in advance, is none of the plan.
    assert!(c.l.act("approval.resolve", json!({"id": q["id"], "decision": "approve"})).await.is_err());
    assert_eq!(c.session().await["planning"], true);
    // A client that does not know plans can only say what to change.
    act(&c.l, "question.answer", json!({"session": c.sid, "question": q["id"], "text": "yes, do it"})).await;
    until(&c.l, &t, &["completed"]).await;
    assert!(!c.wrote());
    assert_eq!(c.session().await["planning"], true);

    // The answer to an earlier plan does not fit the next one.
    let t = c.submit("again").await;
    until(&c.l, &t, &["waiting_for_input"]).await;
    assert!(c.l.act("plan.answer", c.answer(&q, "yes")).await.is_err());
    assert_eq!(c.question().await["plan"]["text"], "# Second plan");
    assert_eq!(c.session().await["planning"], true);
}

#[tokio::test]
async fn of_two_answers_at_once_one_counts() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let b = link(&c.s, "b", Role::Operator).await;
    let (x, y) =
        tokio::join!(c.l.act("plan.answer", c.answer(&q, "yes")), b.act("plan.answer", c.answer(&q, "accept_edits")));
    assert_ne!(x.is_ok(), y.is_ok(), "{x:?} {y:?}");
    let v = c.session().await;
    assert_eq!((&v["planning"], &v["accept_edits"]), (&json!(false), &json!(y.is_ok())));
    until(&c.l, &t, &["waiting_for_approval", "completed"]).await;
    // The same request once more changes nothing, even when planning is on again.
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let client = c.l.live().unwrap();
    let mut p = c.answer(&q, "yes");
    p["request_id"] = json!(request_id());
    client.call("plan.answer", p.clone()).await.unwrap();
    until(&c.l, &t, &["waiting_for_approval"]).await;
    c.set(json!({"planning": true})).await;
    client.call("plan.answer", p).await.unwrap();
    assert_eq!(c.session().await["planning"], true);
}

#[tokio::test]
async fn a_changed_mode_closes_the_plan() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let v = c.set(json!({"permission": "interactive"})).await;
    assert_eq!(
        (&v["planning"], &v["permission"], &v["accept_edits"]),
        (&json!(false), &json!("interactive"), &json!(false))
    );
    assert!(c.question().await.is_null());
    assert!(c.l.act("plan.answer", c.answer(&q, "accept_edits")).await.is_err(), "too late");
    until(&c.l, &t, &["waiting_for_approval"]).await;
    assert_eq!(c.session().await["accept_edits"], false);
    assert!(c.history().await.contains("ended planning by changing the mode"));
    act(&c.l, "task.cancel", json!({"id": t})).await;

    // Read-only instead of planning: less, not more.
    let c = Case::planning().await;
    let (t, _) = c.proposed().await;
    let v = c.set(json!({"permission": "read_only"})).await;
    assert_eq!((&v["planning"], &v["permission"]), (&json!(false), &json!("read_only")));
    until(&c.l, &t, &["completed"]).await;
    let all = c.history().await;
    assert!(all.contains("the read-only profile allows no changes") && !c.wrote(), "{all}");
}

#[tokio::test]
async fn a_cancelled_task_takes_its_plan_with_it() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    act(&c.l, "session.interrupt", json!({"session": c.sid})).await;
    until(&c.l, &t, &["cancelled"]).await;
    assert!(c.question().await.is_null());
    assert!(c.l.act("plan.answer", c.answer(&q, "yes")).await.is_err());
    assert_eq!(c.session().await["planning"], true);
}

#[tokio::test]
async fn prompts_that_wait_are_planned_too() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let queued = c.submit("write").await;
    let mut p = json!({"session": c.sid, "prompt": "write now", "join": true});
    p["request_id"] = json!(request_id());
    act(&c.l, "task.submit", p).await;
    // Another session has come and gone meanwhile, so that the daemon has
    // looked at what is queued.
    let other = id(&act(&c.l, "session.create", json!({"cwd": c.h.b()})).await);
    let o = id(&act(&c.l, "task.submit", json!({"session": other, "prompt": "hello"})).await);
    until(&c.l, &o, &["completed"]).await;
    assert_eq!(c.question().await["id"], q["id"], "a prompt is no answer");
    act(&c.l, "plan.answer", c.answer(&q, "no")).await;
    until(&c.l, &t, &["completed"]).await;
    until(&c.l, &queued, &["completed"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn planning_and_its_plan_survive_the_end_of_the_daemon() {
    let c = Case::new(|c| c.policy.profile = Profile::Supervised).await;
    c.set(json!({"accept_edits": true})).await;
    c.set(json!({"planning": true})).await;
    // Twice is the same as once.
    c.set(json!({"planning": true})).await;
    let (t, old) = c.proposed().await;
    c.s.shutdown().await;
    drop(c.l);
    let s = c.h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let c = Case { h: c.h, s, l, sid: c.sid };
    // The task goes on where it was, and the answer to the plan of the process
    // that is gone does not count.
    let v = c.session().await;
    assert_eq!((&v["planning"], &v["permission_after"]), (&json!(true), &json!("supervised")));
    assert!(c.l.act("plan.answer", c.answer(&old, "accept_edits")).await.is_err());
    let r = until(&c.l, &t, &["completed"]).await;
    assert!(r["result"].as_str().unwrap().contains("DENIED: this session is planning"), "{r}");
    // Leaving without another choice goes back to what was before, except that
    // accepted edits end with the daemon, as always.
    let v = c.set(json!({"planning": false})).await;
    assert_eq!(
        (&v["planning"], &v["permission"], &v["accept_edits"]),
        (&json!(false), &json!("supervised"), &json!(false))
    );
    // In the same daemon they are still there.
    c.set(json!({"accept_edits": true})).await;
    c.set(json!({"planning": true})).await;
    assert_eq!(c.set(json!({"planning": false})).await["accept_edits"], true);

    // An answer holds as well.
    c.set(json!({"planning": true})).await;
    let (t, q) = c.proposed().await;
    act(&c.l, "plan.answer", c.answer(&q, "yes")).await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    c.s.shutdown().await;
    let s = c.h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let v = get(&l, "session.get", json!({"session": c.sid})).await;
    assert_eq!((&v["planning"], &v["permission"]), (&json!(false), &json!("supervised")));
}

#[tokio::test]
async fn work_without_a_person_only_plans() {
    let c = Case::planning().await;
    let t = act(&c.l, "task.submit", json!({"session": c.sid, "prompt": "plan it", "background": true})).await;
    assert_eq!(until(&c.l, &id(&t), &["completed"]).await["result"], PLAN);
    assert!(c.session().await["planning"] == true && !c.wrote());
    // The same if the program of the person says that nobody is there.
    let (t, q) = c.proposed().await;
    act(&c.l, "question.answer", json!({"session": c.sid, "question": q["id"], "text": null})).await;
    assert_eq!(until(&c.l, &t, &["completed"]).await["result"], PLAN);
    assert!(c.session().await["planning"] == true && !c.wrote());
}

#[tokio::test]
async fn a_yes_never_gives_more_than_there_was() {
    // More than accepting edits is there already.
    let c = Case::new(|c| c.policy.profile = Profile::Autonomous).await;
    c.set(json!({"planning": true})).await;
    let (_, q) = c.proposed().await;
    assert_eq!((&q["plan"]["permission_after"], &q["plan"]["can_accept_edits"]), (&json!("autonomous"), &json!(false)));
    assert!(c.l.act("plan.answer", c.answer(&q, "accept_edits")).await.is_err());
    assert!(!c.question().await.is_null(), "a mistake does not use up the plan");
    act(&c.l, "plan.answer", c.answer(&q, "yes")).await;
    assert_eq!(c.session().await["permission"], "autonomous");

    // A workspace that is read-only stays so.
    let c = Case::new(|_| {}).await;
    act(&c.l, "workspace.add", json!({"name": "w", "path": c.h.a(), "policy": "read_only"})).await;
    c.set(json!({"planning": true})).await;
    let (t, q) = c.proposed().await;
    assert_eq!((&q["plan"]["permission_after"], &q["plan"]["can_accept_edits"]), (&json!("read_only"), &json!(false)));
    act(&c.l, "plan.answer", c.answer(&q, "yes")).await;
    until(&c.l, &t, &["completed"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn new_sessions_plan_if_the_settings_or_the_person_say_so() {
    let c = Case::new(|c| c.policy.plan = true).await;
    assert_eq!(c.session().await["planning"], true);
    for (p, plans) in [
        (json!({"permission": "interactive"}), false),
        (json!({"kind": "schedule"}), false),
        (json!({"permission": "interactive", "planning": true}), true),
        (json!({"planning": false}), false),
    ] {
        let v = act(&c.l, "session.create", p.clone()).await;
        assert_eq!(v["planning"], plans, "{p}");
    }
    let copy = act(&c.l, "session.fork", json!({"session": c.sid})).await;
    assert_eq!(copy["planning"], true);
    let next = act(&c.l, "session.handoff", json!({"session": c.sid})).await;
    assert_eq!(
        (&next["session"]["planning"], &next["session"]["permission_after"]),
        (&json!(true), &json!("interactive"))
    );
    let both = json!({"session": c.sid, "planning": true, "permission": "interactive"});
    assert!(c.l.act("session.update", both).await.is_err());
    // Forgetting what was allowed does not forget this.
    act(&c.l, "session.restart", json!({"session": c.sid})).await;
    let t = c.submit("write").await;
    until(&c.l, &t, &["completed"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn planning_reaches_a_task_that_runs() {
    let c = Case::new(|_| {}).await;
    let t = c.submit("write").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    c.set(json!({"planning": true})).await;
    let a = get(&c.l, "approval.list", json!({})).await[0].clone();
    act(&c.l, "approval.resolve", json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"})).await;
    until(&c.l, &t, &["completed"]).await;
    let all = c.history().await;
    assert!(all.contains("DENIED: this session is planning") && !c.wrote(), "{all}");
}

#[tokio::test]
async fn a_yes_that_asks_forgets_what_was_allowed_for_the_session() {
    let c = Case::new(|_| {}).await;
    let t = c.submit("write").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let a = get(&c.l, "approval.list", json!({})).await[0].clone();
    let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "remember": true});
    act(&c.l, "approval.resolve", p).await;
    until(&c.l, &t, &["completed"]).await;
    std::fs::remove_file(c.h.a().join("g.txt")).unwrap();
    c.set(json!({"planning": true})).await;
    let (t, q) = c.proposed().await;
    act(&c.l, "plan.answer", c.answer(&q, "yes")).await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn a_plan_that_waits_takes_no_place_from_others() {
    let c = Case::new(|c| (c.limits.max_running_tasks, c.limits.reserved_tasks) = (1, 0)).await;
    c.set(json!({"planning": true})).await;
    let (t, q) = c.proposed().await;
    let other = id(&act(&c.l, "session.create", json!({"cwd": c.h.b()})).await);
    let submit = |prompt: &str| act(&c.l, "task.submit", json!({"session": other, "prompt": prompt}));
    let o = id(&submit("hello").await);
    until(&c.l, &o, &["completed"]).await;
    // One that works takes the only place. The answer counts at once, and the
    // work goes on when there is room.
    let o = id(&submit("write").await);
    until(&c.l, &o, &["waiting_for_approval"]).await;
    let v = act(&c.l, "plan.answer", c.answer(&q, "accept_edits")).await;
    assert_eq!(v["planning"], false);
    let later = id(&act(&c.l, "task.submit", json!({"session": other, "prompt": "hello again"})).await);
    assert_eq!(get(&c.l, "task.get", json!({"id": t})).await["state"], "waiting_for_input");
    assert!(!c.wrote());
    act(&c.l, "task.cancel", json!({"id": o})).await;
    until(&c.l, &t, &["completed"]).await;
    assert!(c.wrote());
    until(&c.l, &later, &["completed"]).await;
    // A cancelled one leaves nothing behind.
    c.set(json!({"planning": true})).await;
    let (t, _) = c.proposed().await;
    act(&c.l, "task.cancel", json!({"id": t})).await;
    until(&c.l, &t, &["cancelled"]).await;
    let o = id(&submit("hello").await);
    until(&c.l, &o, &["completed"]).await;
}

#[tokio::test]
async fn more_takes_control_and_less_does_not() {
    let c = Case::planning().await;
    act(&c.l, "session.control", json!({"session": c.sid})).await;
    let b = link(&c.s, "b", Role::Operator).await;
    let set = |mut p: Value| {
        p["session"] = json!(c.sid);
        b.act("session.update", p)
    };
    for more in [
        json!({"permission": "interactive"}),
        json!({"permission": "interactive", "accept_edits": true}),
        json!({"accept_edits": false}),
        json!({"planning": false}),
    ] {
        assert!(set(more.clone()).await.is_err(), "{more}");
        assert_eq!(c.session().await["planning"], true);
    }
    set(json!({"permission": "read_only"})).await.unwrap();
    assert!(set(json!({"permission": "interactive"})).await.is_err());
    set(json!({"planning": true})).await.unwrap();
    set(json!({"title": "a title"})).await.unwrap();
    c.set(json!({"permission": "interactive", "accept_edits": true})).await;
    assert_eq!(set(json!({"accept_edits": false})).await.unwrap()["accept_edits"], false);
}

#[tokio::test]
async fn the_plan_is_there_when_its_event_is_long_gone() {
    let c = Case::planning().await;
    let (_, q) = c.proposed().await;
    let eye = link(&c.s, "eye", Role::Observer).await;
    for n in 0..210 {
        c.set(json!({"title": format!("title {n}")})).await;
    }
    let v = get(&eye, "session.attach", json!({"session": c.sid, "tail": 200})).await;
    assert!(v["events"].as_array().unwrap().iter().all(|e| e["kind"] != "input.requested"));
    assert_eq!((&v["question"]["plan"]["text"], &v["question"]["id"]), (&json!(PLAN), &q["id"]));
}

#[tokio::test]
async fn settings_that_only_read_are_named_with_the_plan() {
    let c = Case::new(|c| (c.policy.profile, c.policy.plan) = (Profile::ReadOnly, true)).await;
    let (t, q) = c.proposed().await;
    assert_eq!(
        (&q["plan"]["limited_by"], &q["plan"]["permission_after"]),
        (&json!("healix.policy.profile"), &json!("read_only"))
    );
    act(&c.l, "plan.answer", c.answer(&q, "yes")).await;
    until(&c.l, &t, &["completed"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn an_answer_does_not_show_a_key() {
    let c = Case::planning().await;
    let (t, q) = c.proposed().await;
    let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
    let p = json!({"session": c.sid, "question": q["id"], "text": format!("use {key}")});
    act(&c.l, "question.answer", p).await;
    until(&c.l, &t, &["completed"]).await;
    let v = get(&c.l, "session.attach", json!({"session": c.sid, "tail": 200})).await;
    let e = v["events"].as_array().unwrap().iter().find(|e| e["kind"] == "input.resolved").unwrap().to_string();
    assert!(e.contains("use ") && !e.contains(key), "{e}");
}

/// A finished subagent of an autonomous session, for prompts of its own.
async fn with_subagent() -> (Case, String) {
    let c = Case::with(
        json!([
            {"when": "GRAND", "text": "ok"},
            {"when": "CHILD", "step": 0, "tool_calls": [call("agent_spawn", json!({"task": "GRAND", "wait": true}))]},
            {"when": "CHILD", "text": "ok"},
            {"when": "plan it", "step": 0, "tool_calls": [call("plan_propose", json!({"plan": PLAN}))]},
            {"when": "write", "step": 0, "tool_calls": [call("write", json!({"path": "g.txt", "content": "x"}))]},
            {"when": "parent", "step": 0, "tool_calls": [call("agent_spawn", json!({"task": "CHILD", "wait": true}))]},
            {"text": "said: {{last}}"}
        ]),
        |c| c.policy.profile = Profile::Autonomous,
    )
    .await;
    let t = c.submit("parent").await;
    until(&c.l, &t, &["completed"]).await;
    let all = get(&c.l, "agent.list", json!({})).await;
    let child = all.as_array().unwrap().iter().find(|a| a["parent"] == c.sid.as_str()).unwrap();
    (c, child["session"].as_str().unwrap().to_string())
}

async fn done(c: &Case, session: &str, prompt: &str) -> Value {
    let t = id(&act(&c.l, "task.submit", json!({"session": session, "prompt": prompt})).await);
    until(&c.l, &t, &["completed"]).await
}

#[tokio::test]
async fn a_subagent_started_after_a_restart_of_its_session_follows_it() {
    let c = Case::with(
        json!([
            {"when": "CHILD", "step": 0, "delay_ms": 3000, "tool_calls": [call("write", json!({"path": "g.txt", "content": "x"}))]},
            {"when": "CHILD", "text": "ok"},
            {"when": "parent", "step": 0, "delay_ms": 1500, "tool_calls": [call("agent_spawn", json!({"task": "CHILD"}))]},
            {"text": "done"}
        ]),
        |c| c.policy.profile = Profile::Autonomous,
    )
    .await;
    c.set(json!({"accept_edits": true})).await;
    let t = c.submit("parent").await;
    until(&c.l, &t, &["running"]).await;
    // While the task works, which goes on with the same session.
    let v = act(&c.l, "session.restart", json!({"session": c.sid})).await;
    assert_eq!(v["accept_edits"], false);
    until(&c.l, &t, &["completed"]).await;
    c.set(json!({"permission": "read_only"})).await;
    for _ in 0..200 {
        let a = get(&c.l, "agent.list", json!({})).await[0].clone();
        if a["state"] == "completed" {
            assert!(!c.wrote());
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the subagent did not finish");
}

#[tokio::test]
async fn a_restart_forgets_what_was_allowed() {
    let c = Case::new(|_| {}).await;
    let t = c.submit("write").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let a = get(&c.l, "approval.list", json!({})).await[0].clone();
    let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "remember": true});
    act(&c.l, "approval.resolve", p).await;
    until(&c.l, &t, &["completed"]).await;
    std::fs::remove_file(c.h.a().join("g.txt")).unwrap();
    act(&c.l, "session.restart", json!({"session": c.sid})).await;
    let t = c.submit("write").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn a_prompt_for_a_subagent_does_not_step_over_its_session() {
    let (c, child) = with_subagent().await;
    let permission = |s: String| {
        let l = c.l.clone();
        async move { get(&l, "session.get", json!({"session": s})).await["permission"].clone() }
    };
    c.set(json!({"planning": true})).await;
    assert_eq!(permission(child.clone()).await, "read_only");
    let r = done(&c, &child, "write").await;
    assert!(r["result"].as_str().unwrap().contains("DENIED: this session is planning") && !c.wrote(), "{r}");
    // Nobody decides on a plan there, and its session plans on.
    done(&c, &child, "plan it").await;
    assert_eq!(c.session().await["planning"], true);
    assert!(c.l.act("session.update", json!({"session": child, "planning": false})).await.is_ok());
    done(&c, &child, "write").await;
    // More for itself is not more than the session above has.
    act(&c.l, "session.update", json!({"session": child, "permission": "supervised"})).await;
    done(&c, &child, "write").await;
    // A copy of it is limited in the same way.
    let copy = id(&act(&c.l, "session.fork", json!({"session": child})).await);
    done(&c, &copy, "write").await;
    // Work that is handed off from it begins with what applies now.
    c.set(json!({"permission": "read_only"})).await;
    let next = act(&c.l, "session.handoff", json!({"session": child})).await;
    assert_eq!(next["session"]["permission"], "read_only", "{next}");
    done(&c, &child, "write").await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn subagents_of_before_find_their_limit_after_a_restart_of_the_daemon() {
    let (c, child) = with_subagent().await;
    let all = get(&c.l, "agent.list", json!({})).await;
    let grand = all.as_array().unwrap().iter().find(|a| a["parent"] == child.as_str()).unwrap()["session"].clone();
    let grand = grand.as_str().unwrap().to_string();
    c.set(json!({"planning": true})).await;
    c.s.shutdown().await;
    drop(c.l);
    let s = c.h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let c = Case { h: c.h, s, l, sid: c.sid };
    // The deepest first: both that are above it are opened for it.
    for who in [&grand, &child] {
        let r = done(&c, who, "write").await;
        assert!(r["result"].as_str().unwrap().contains("DENIED: this session is planning") && !c.wrote(), "{r}");
    }
    c.set(json!({"permission": "read_only"})).await;
    done(&c, &grand, "write").await;
    assert!(!c.wrote());
    c.set(json!({"permission": "autonomous"})).await;
    done(&c, &grand, "write").await;
    assert!(c.wrote(), "with the session above it may do again what it could");
    std::fs::remove_file(c.h.a().join("g.txt")).unwrap();
    // Without the session above nobody knows what limits it.
    act(&c.l, "session.delete", json!({"session": child, "confirm": child})).await;
    let e = c.l.act("task.submit", json!({"session": grand, "prompt": "write"})).await.unwrap_err();
    assert!(e.message.contains("is gone"), "{}", e.message);
}

#[tokio::test]
async fn a_session_that_another_process_uses_is_not_opened_for_its_subagent() {
    let (c, child) = with_subagent().await;
    let h = c.h;
    c.s.shutdown().await;
    for mode in [Mode::Standalone, Mode::Daemon] {
        let one = h.start(Mode::Standalone).await;
        let a = link(&one, "a", Role::Operator).await;
        get(&a, "session.attach", json!({"session": c.sid, "mode": "interactive"})).await;
        act(&a, "session.update", json!({"session": c.sid, "permission": "read_only"})).await;
        let two = h.start(mode).await;
        let b = link(&two, "b", Role::Operator).await;
        let prompt = json!({"session": child, "prompt": "write"});
        let e = b.act("task.submit", prompt.clone()).await.unwrap_err();
        assert!(e.message.contains("in use"), "{}", e.message);
        one.shutdown().await;
        // And then with what applies by now.
        let t = act(&b, "task.submit", prompt).await;
        until(&b, &id(&t), &["completed"]).await;
        assert!(!h.a().join("g.txt").exists());
        // It stays ours when it has worked.
        let t = act(&b, "task.submit", json!({"session": c.sid, "prompt": "hello"})).await;
        until(&b, &id(&t), &["completed"]).await;
        let three = h.start(Mode::Standalone).await;
        let l = link(&three, "c", Role::Operator).await;
        let e = l.get("session.attach", json!({"session": c.sid, "mode": "interactive"})).await.unwrap_err();
        assert!(e.message.contains("in use"), "{}", e.message);
        three.shutdown().await;
        two.shutdown().await;
    }
}

#[tokio::test]
async fn questions_of_one_answer_come_one_after_the_other() {
    let ask = |q: &str| call("ask_user", json!({"question": q}));
    let c = Case::with(
        json!([
            {"when": "both", "step": 0, "tool_calls": [ask("A?"), ask("B?")]},
            {"text": "said: {{last}}"}
        ]),
        |c| (c.limits.max_running_tasks, c.limits.reserved_tasks) = (1, 0),
    )
    .await;
    let other = id(&act(&c.l, "session.create", json!({"cwd": c.h.b()})).await);
    let t = c.submit("both").await;
    for (n, question) in ["A?", "B?"].iter().enumerate() {
        let mut q = Value::Null;
        for _ in 0..200 {
            q = c.question().await;
            if q["question"] == *question {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(q["question"], *question);
        // Both leave their place to others.
        done(&c, &other, "hello").await;
        let p = json!({"session": c.sid, "question": q["id"], "text": format!("answer {n}")});
        act(&c.l, "question.answer", p).await;
    }
    until(&c.l, &t, &["completed"]).await;
    let all = c.history().await;
    assert!(all.contains("answer 0") && all.contains("answer 1"), "{all}");
}

#[tokio::test]
async fn accepted_edits_of_the_settings_make_interactive_more_than_supervised() {
    // For chats, while the settings permit all.
    let c = Case::new(|c| (c.policy.profile, c.policy.auto_accept_edits) = (Profile::Autonomous, true)).await;
    c.set(json!({"permission": "supervised"})).await;
    act(&c.l, "session.control", json!({"session": c.sid})).await;
    let b = link(&c.s, "b", Role::Operator).await;
    let more = json!({"session": c.sid, "permission": "interactive"});
    assert!(b.act("session.update", more.clone()).await.is_err(), "it would edit without asking");
    c.set(json!({"permission": "interactive"})).await;
    let less = json!({"session": c.sid, "permission": "supervised"});
    assert_eq!(b.act("session.update", less).await.unwrap()["permission"], "supervised");
    // What the daemon starts by itself may be supervised at most.
    let s = act(&c.l, "session.create", json!({"kind": "schedule"})).await;
    assert_eq!(s["permission"], "supervised");
    assert!(c.l.act("session.update", json!({"session": s["id"], "permission": "interactive"})).await.is_err());
}

#[tokio::test]
async fn rules_that_allow_edits_count_for_what_a_yes_leads_to() {
    for (allow, ask, profile, asks, edits) in [
        (vec!["Edit"], vec![], Profile::Interactive, false, false),
        (vec!["Edit(*.md)"], vec![], Profile::Interactive, true, true),
        (vec!["Edit"], vec!["Edit"], Profile::Interactive, true, false),
        (vec!["Edit"], vec![], Profile::Supervised, false, false),
        (vec![], vec![], Profile::Autonomous, false, false),
    ] {
        let c = Case::new(|c| {
            c.policy.profile = profile;
            c.shared.allow = allow.iter().map(|r| r.to_string()).collect();
            c.shared.ask = ask.iter().map(|r| r.to_string()).collect();
        })
        .await;
        c.set(json!({"planning": true})).await;
        let (_, q) = c.proposed().await;
        assert_eq!(
            (&q["plan"]["asks_after"], &q["plan"]["can_accept_edits"]),
            (&json!(asks), &json!(edits)),
            "{allow:?} {ask:?} {profile:?}"
        );
    }
}

#[tokio::test]
async fn a_report_is_not_written_while_planning() {
    let report = call("report_generate", json!({"kind": "daily"}));
    let c = Case::with(json!([{"when": "go", "step": 0, "tool_calls": [report]}, {"text": "said: {{last}}"}]), |_| {})
        .await;
    let r = done(&c, &c.sid, "go").await;
    assert!(!r["result"].as_str().unwrap().contains("DENIED"), "{r}");
    c.set(json!({"planning": true})).await;
    let r = done(&c, &c.sid, "go").await;
    assert!(r["result"].as_str().unwrap().contains("DENIED: this session is planning"), "{r}");
}

#[tokio::test]
async fn a_cancelled_plan_on_a_full_disk_keeps_no_place_and_no_question() {
    let c = Case::new(|c| (c.limits.max_running_tasks, c.limits.reserved_tasks) = (1, 0)).await;
    c.set(json!({"planning": true})).await;
    let (t, q) = c.proposed().await;
    let db = healix_storage::Db::open(&c.h.paths().database()).unwrap();
    let full = "CREATE TRIGGER refuse BEFORE UPDATE ON agent_tasks WHEN new.state='cancelled'
                BEGIN SELECT RAISE(ABORT,'full'); END";
    db.exec(full, []).unwrap();
    act(&c.l, "session.interrupt", json!({"session": c.sid})).await;
    until(&c.l, &t, &["cancelled"]).await;
    assert!(c.question().await.is_null());
    assert!(c.l.act("plan.answer", c.answer(&q, "yes")).await.is_err(), "nobody waits for it");
    // Until the end is stored the task holds its session, and so its place.
    let other = id(&act(&c.l, "session.create", json!({"cwd": c.h.b()})).await);
    let next = c.submit("hello").await;
    let o = id(&act(&c.l, "task.submit", json!({"session": other, "prompt": "hello"})).await);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    for t in [&next, &o] {
        assert_eq!(get(&c.l, "task.get", json!({"id": t})).await["state"], "queued");
    }
    db.exec("DROP TRIGGER refuse", []).unwrap();
    until(&c.l, &o, &["completed"]).await;
    until(&c.l, &next, &["completed"]).await;
    assert!(c.session().await["planning"] == true && !c.wrote());
}

#[tokio::test]
async fn planning_and_a_restart_leave_the_tools_as_they_were() {
    let load = call("tool_search", json!({"query": "memory_search"}));
    let c = Case::with(json!([{"when": "load", "step": 0, "tool_calls": [load]}, {"text": "ok"}]), |_| {}).await;
    let tools = async || {
        let v = get(&c.l, "session.context", json!({"session": c.sid})).await;
        v["usage"]["parts"].as_array().unwrap().iter().find(|p| p["part"] == "tools").unwrap()["tokens"].clone()
    };
    done(&c, &c.sid, "hello").await;
    let before = tools().await;
    done(&c, &c.sid, "load").await;
    let loaded = tools().await;
    assert_ne!(before, loaded);
    c.set(json!({"planning": true})).await;
    done(&c, &c.sid, "hello").await;
    assert_eq!(tools().await, loaded);
    act(&c.l, "session.restart", json!({"session": c.sid})).await;
    done(&c, &c.sid, "hello").await;
    assert_eq!((tools().await, &c.session().await["planning"]), (loaded.clone(), &json!(true)));
    c.set(json!({"planning": false})).await;
    done(&c, &c.sid, "hello").await;
    assert_eq!(tools().await, loaded);
}

/// A finished subagent that was started to only read, for prompts of its own.
async fn with_reader() -> (Case, String) {
    let c = Case::with(
        json!([
            {"when": "CHILD", "text": "ok"},
            {"when": "write", "step": 0, "tool_calls": [call("write", json!({"path": "g.txt", "content": "x"}))]},
            {"when": "parent", "step": 0, "tool_calls": [call("agent_spawn", json!({"task": "CHILD", "wait": true, "read_only": true}))]},
            {"text": "said: {{last}}"}
        ]),
        |c| (c.policy.profile, c.policy.daemon_profile) = (Profile::Autonomous, Profile::Autonomous),
    )
    .await;
    let t = c.submit("parent").await;
    until(&c.l, &t, &["completed"]).await;
    let a = get(&c.l, "agent.list", json!({})).await[0].clone();
    (c, a["session"].as_str().unwrap().into())
}

#[tokio::test]
async fn nobody_widens_a_subagent_that_only_reads() {
    let (c, child) = with_reader().await;
    let widen = [
        json!({"permission": "autonomous"}),
        json!({"permission": "interactive", "accept_edits": true}),
        json!({"accept_edits": true}),
    ];
    for restarted in [false, true] {
        for mut p in widen.clone() {
            (p["session"], p["title"]) = (json!(child), json!("changed"));
            let e = c.l.act("session.update", p).await.unwrap_err();
            assert!(e.message.contains("only to read"), "{}", e.message);
        }
        let v = get(&c.l, "session.get", json!({"session": child})).await;
        assert!(v["permission"] == "read_only" && v["title"] != "changed", "refused as a whole: {v}");
        // What does not widen it still works.
        act(&c.l, "session.update", json!({"session": child, "permission": "read_only"})).await;
        c.set(json!({"planning": true})).await;
        c.set(json!({"permission": "autonomous"})).await;
        act(&c.l, "session.update", json!({"session": child, "planning": false})).await;
        done(&c, &child, "write").await;
        let copy = id(&act(&c.l, "session.fork", json!({"session": child})).await);
        done(&c, &copy, "write").await;
        assert!(!c.wrote(), "{restarted}");
        if !restarted {
            act(&c.l, "session.restart", json!({"session": child})).await;
            done(&c, &child, "write").await;
            assert!(!c.wrote());
        }
    }
}

#[tokio::test]
async fn a_subagent_that_only_reads_does_so_after_a_restart_of_the_daemon() {
    let (c, child) = with_reader().await;
    c.s.shutdown().await;
    drop(c.l);
    let s = c.h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let c = Case { h: c.h, s, l, sid: c.sid };
    done(&c, &child, "write").await;
    let e = c.l.act("session.update", json!({"session": child, "permission": "autonomous"})).await.unwrap_err();
    assert!(e.message.contains("only to read"), "{}", e.message);
    done(&c, &child, "write").await;
    assert!(!c.wrote());
    done(&c, &c.sid.clone(), "write").await;
    assert!(c.wrote(), "its session may");
}

#[tokio::test]
async fn a_subagent_is_found_by_the_end_of_its_id() {
    let (c, child) = with_subagent().await;
    let all = get(&c.l, "agent.list", json!({})).await;
    let agent = all.as_array().unwrap().iter().find(|a| a["session"] == child.as_str()).unwrap()["id"].clone();
    let agent = agent.as_str().unwrap();
    // As `healix agent list` of earlier versions shows it, and shorter.
    for part in [&agent[agent.len() - 8..], &agent[agent.len() - 6..], agent] {
        let v = get(&c.l, "agent.get", json!({"id": part})).await;
        assert_eq!((&v["id"], &v["session"]), (&json!(agent), &json!(child)));
        act(&c.l, "agent.cancel", json!({"id": part})).await;
    }
    for part in ["", &agent[agent.len() - 3..], "nothing"] {
        for r in [c.l.get("agent.get", json!({"id": part})).await, c.l.act("agent.cancel", json!({"id": part})).await] {
            assert!(r.unwrap_err().message.contains("no such subagent"), "{part:?}");
        }
    }
}

#[tokio::test]
async fn activity_thinking_times_only_observed_intervals() {
    let c = Case::with(
        json!([
            {"when":"stream","thinking_seen":true,"text":"done"},
            {"when":"late","thinking_seen":false,"text":"done"},
            {"text":"done"}
        ]),
        |_| {},
    )
    .await;
    for (input, expected) in [("stream", 2), ("late", 1), ("plain", 0)] {
        let mut feed = c.s.hub.lost(&healix_client::Filter {
            session: c.sid.clone(),
            kinds: vec!["thinking.".into()],
            ..Default::default()
        });
        let task = c.submit(input).await;
        until(&c.l, &task, &["completed"]).await;
        feed.look();
        let signals = feed.among(vec![], false);
        assert_eq!(signals.len(), expected, "{signals:?}");
        if expected == 2 {
            assert_eq!(signals[0].kind, "thinking.started");
            assert_eq!(signals[1].kind, "thinking.completed");
            assert!(signals[1].payload["elapsed_ms"].is_u64());
        } else if expected == 1 {
            assert_eq!(signals[0].kind, "thinking.completed");
            assert!(signals[0].payload.get("elapsed_ms").is_none());
        }
    }
}

#[tokio::test]
async fn activity_agents_stay_scoped_and_survive_restart() {
    let (c, child) = with_subagent().await;
    let other = id(&act(&c.l, "session.create", json!({"cwd":c.h.b()})).await);
    let snap = get(&c.l, "session.attach", json!({"session":other,"tail":0})).await;
    assert_eq!(snap["agents"], json!([]));
    assert_eq!(get(&c.l, "agent.list", json!({"session": other})).await, json!([]));
    let snap = get(&c.l, "session.attach", json!({"session":c.sid,"tail":0})).await;
    assert!(snap["agents"].as_array().unwrap().iter().any(|a| a["session"] == child));
    c.s.shutdown().await;
    drop(c.l);
    let s = c.h.start(Mode::Daemon).await;
    let l = link(&s, "b", Role::Operator).await;
    let restored = get(&l, "session.attach", json!({"session":c.sid,"tail":0})).await;
    assert!(restored["agents"].as_array().unwrap().iter().any(|a| a["session"] == child));
    assert_eq!(restored["agents"][0]["state"], "completed");
    assert_eq!(get(&l, "agent.list", json!({"session": c.sid})).await, restored["agents"]);
    let mut last = snap["agents"][0].clone();
    last["state"] = json!("running");
    s.hub.emit(&c.sid, None, "agent.updated", last);
    let unknown = get(&l, "agent.list", json!({"session": c.sid})).await;
    assert_eq!(unknown[0]["state"], "unknown");
    assert!(unknown[0]["run_id"].is_null());
}

#[tokio::test]
async fn activity_guarded_cancel_checks_lease_host_session_and_run() {
    let c = Case::with(json!([
        {"when":"parent","step":0,"tool_calls":[call("agent_spawn",json!({"task":"CHILD","role":"tester","wait":true}))]},
        {"when":"CHILD","step":0,"tool_calls":[call("write",json!({"path":"f.txt","content":"x"}))]},
        {"text":"done"}
    ]), |_| {}).await;
    let attach = json!({"session":c.sid,"mode":"interactive","tail":0});
    get(&c.l, "session.attach", attach.clone()).await;
    let task = c.submit("parent").await;
    until(&c.l, &task, &["waiting_for_approval"]).await;
    let snap = get(&c.l, "session.attach", attach).await;
    let child = &snap["agents"][0];
    let approval = &snap["approvals"][0];
    assert_eq!(approval["agent_role"], "tester", "{snap}");
    assert_eq!(approval["agent_id"], child["id"]);
    assert_eq!(child["approval_id"], approval["id"]);
    let method = "agent.cancel_guarded";
    assert!(c.l.hello().capabilities.iter().any(|cap| cap == method));
    let target = json!({"server_id":c.s.server_id,"session":c.sid,"id":child["id"],"run_id":child["run_id"]});
    let observer = link(&c.s, "other", Role::Operator).await;
    assert!(observer.act(method, target.clone()).await.is_err());
    let other = id(&act(&c.l, "session.create", json!({"cwd":c.h.b()})).await);
    get(&c.l, "session.attach", json!({"session":other,"mode":"interactive"})).await;
    for field in ["id", "session", "run_id", "server_id"] {
        let mut wrong = target.clone();
        wrong[field] = json!(other);
        assert!(c.l.act(method, wrong).await.is_err(), "{field}");
    }
    act(&c.l, method, target.clone()).await;
    assert!(c.l.act(method, target).await.is_err());
    until(&c.l, &task, &["completed"]).await;
    assert!(!c.wrote());
}

#[tokio::test]
async fn unread_edits_never_prompt_or_disclose_existence() {
    let c = Case::with(
        json!([
            {"step":0, "tool_calls":[call("edit", json!({"path":"f.txt","old":"before","new":"after"}))]},
            {"text":"{{last}}"}
        ]),
        |_| {},
    )
    .await;
    std::fs::write(c.h.a().join("f.txt"), "before").unwrap();
    let other = id(&act(&c.l, "session.create", json!({"cwd":c.h.b()})).await);
    for session in [&c.sid, &other] {
        let task = id(&act(&c.l, "task.submit", json!({"session":session,"prompt":"edit it"})).await);
        let result = until(&c.l, &task, &["completed", "waiting_for_approval"]).await;
        assert_eq!(result["state"], "completed");
        assert_eq!(
            result["result"],
            healix_core::i18n::Said::new("e.edit_requires_read").text(c.h.config.language.interface())
        );
    }
    assert_eq!(c.s.rt.db.count("SELECT count(*) FROM approvals", []).unwrap(), 0);
    assert_eq!(std::fs::read_to_string(c.h.a().join("f.txt")).unwrap(), "before");
    assert!(!c.h.b().join("f.txt").exists());
}

#[tokio::test]
async fn scoped_child_output_is_ephemeral_and_repaired_at_attach() {
    use std::time::Duration;
    let c = Case::with(json!([
        {"when":"parent","step":0,"tool_calls":[call("agent_spawn",json!({"task":"CHILD","role":"tester","wait":true}))]},
        {"when":"CHILD","step":0,"text":"visible progress sk-thisisafakecredential1234567 ",
          "tool_calls":[call("exec",json!({"program":"git","args":["--version"]}))]},
        {"when":"CHILD","step":1,"tool_calls":[call("write",json!({"path":"f.txt","content":"x"}))]},
        {"text":"done"}
    ]), |_| {}).await;
    let attach = json!({"session":c.sid,"mode":"interactive","tail":0});
    get(&c.l, "session.attach", attach.clone()).await;
    let other = id(&act(&c.l, "session.create", json!({"cwd":c.h.b()})).await);
    let client = c.l.live().unwrap();
    let stream =
        |session: String| healix_client::Filter { session, kinds: vec!["agent.output".into()], ..Default::default() };
    let mut feed = client.subscribe(&stream(c.sid.clone()), 0).await.unwrap();
    let mut global = client.subscribe(&stream(String::new()), 0).await.unwrap();
    let mut unrelated = client.subscribe(&stream(other.clone()), 0).await.unwrap();
    let task = c.submit("parent").await;
    until(&c.l, &task, &["waiting_for_approval"]).await;
    let snap = get(&c.l, "session.attach", attach).await;
    let child = &snap["agents"][0];
    assert_eq!(child["state"], "running");
    let preview = &child["preview"];
    assert!(preview["text"].as_str().unwrap_or_default().contains("visible progress"), "{snap}");
    assert!(!preview.to_string().contains("thisisafakecredential"));
    assert!(preview["text"].as_str().unwrap().contains("git version"), "{preview}");
    assert!(
        preview["streams"].as_array().unwrap().iter().any(|s| s["stream"] == "stdout"
            && s["end"].as_u64().is_some_and(|n| n > 0)
            && s["attempt_id"].is_string())
    );
    assert_eq!(preview["run_id"], child["run_id"]);
    assert_eq!(get(&c.l, "agent.list", json!({"session":other})).await, json!([]));
    let event = tokio::time::timeout(Duration::from_secs(5), feed.next()).await.unwrap().unwrap();
    assert_eq!(event.seq, 0);
    assert_eq!(event.payload["run_id"], child["run_id"]);
    assert!(!event.payload.to_string().contains("thisisafakecredential"));
    for sub in [&mut global, &mut unrelated] {
        assert!(tokio::time::timeout(Duration::from_millis(100), sub.next()).await.is_err());
    }
    assert_eq!(c.s.rt.db.count("SELECT count(*) FROM session_events WHERE kind='agent.output'", []).unwrap(), 0);
    act(
        &c.l,
        "agent.cancel_guarded",
        json!({"server_id":c.s.server_id,"session":c.sid,"id":child["id"],"run_id":child["run_id"]}),
    )
    .await;
    until(&c.l, &task, &["completed"]).await;
    assert!(get(&c.l, "agent.list", json!({"session":c.sid})).await[0].get("preview").is_none());
}
