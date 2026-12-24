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
        let h = Host::new(script(), edit);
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
