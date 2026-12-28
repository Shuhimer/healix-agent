//! Work that nobody is there to answer: what the model is told, and what the
//! end of the work says about what is left.
mod common;
use common::*;
use healix_client::Role;
use healix_core::config::Profile;
use healix_server::Mode;
use serde_json::{Value, json};

fn touch(name: &str) -> Value {
    call("shell", json!({"command": format!("python3 {name}")}))
}

/// The answer that the model gets to the first request, after `more` was said
/// with the refusal.
async fn refused(more: Value) -> (String, Value) {
    let script = json!([{"step": 0, "tool_calls": [touch("x")]}, {"step": 1, "text": "{{last}}"}]);
    let h = Host::new(script, |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = id(&act(&l, "task.submit", json!({"session": sid, "prompt": "go"})).await);
    until(&l, &t, &["waiting_for_approval"]).await;
    let a = get(&l, "approval.list", json!({"pending": true})).await[0].clone();
    let mut p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "deny"});
    p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let a = act(&l, "approval.resolve", p).await;
    let t = until(&l, &t, &["completed"]).await;
    (t["result"].as_str().unwrap().into(), a)
}

#[tokio::test]
async fn nobody_there_is_not_a_person_who_refuses() {
    let (person, a) = refused(json!({})).await;
    assert!(person.contains("DENIED by the operator"), "{person}");
    assert!(a["context"]["nobody"].is_null(), "{a}");
    let (nobody, a) = refused(json!({"nobody": true})).await;
    assert!(nobody.starts_with("NOT APPROVED: nobody can approve"), "{nobody}");
    assert!(nobody.contains("another command") && nobody.contains("at the end"), "{nobody}");
    // It is refused all the same.
    assert_eq!((&a["status"], &a["context"]["nobody"]), (&json!("denied"), &json!(true)));
}

#[tokio::test]
async fn nobody_there_approves_nothing() {
    let script = json!([{"step": 0, "tool_calls": [touch("x")]}, {"step": 1, "text": "{{last}}"}]);
    let h = Host::new(script, |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = id(&act(&l, "task.submit", json!({"session": sid, "prompt": "go"})).await);
    until(&l, &t, &["waiting_for_approval"]).await;
    let a = get(&l, "approval.list", json!({"pending": true})).await[0].clone();
    let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "nobody": true});
    assert!(l.act("approval.resolve", p).await.is_err());
    act(&l, "task.cancel", json!({"id": t})).await;
}

#[tokio::test]
async fn the_end_of_work_says_what_is_left_whatever_the_model_says() {
    let step = |t: &str| call("task_create", json!({"title": t}));
    let script = json!([
        {"when": "go", "step": 0, "tool_calls": [step("one"), step("two"), step("three")]},
        {"when": "go", "step": 1, "tool_calls": [touch("x")]},
        {"when": "go", "step": 2, "text": "Everything is done."},
        {"when": "plain", "text": "Yes."}
    ]);
    let h = Host::new(script, |c| {
        c.policy.approval_timeout_secs = 1;
        c.policy.profile = Profile::Autonomous;
    });
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "go", "background": true})).await;
    let t = until(&l, &id(&t), &["completed"]).await;
    assert_eq!(t["result"], "Everything is done.");
    assert_eq!((&t["unfinished_steps"], &t["open_approvals"]), (&json!(3), &json!(1)), "{t}");
    // Nothing starts again by itself, and other work has nothing open.
    let other = id(&act(&l, "session.create", json!({"cwd": h.b()})).await);
    let p = act(&l, "task.submit", json!({"session": other, "prompt": "plain"})).await;
    let p = until(&l, &id(&p), &["completed"]).await;
    assert_eq!((&p["unfinished_steps"], &p["open_approvals"]), (&json!(0), &json!(0)), "{p}");
    assert_eq!(get(&l, "task.get", json!({"id": id(&t)})).await["attempt"], t["attempt"]);
}
