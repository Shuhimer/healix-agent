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
        // Also after it was asked to compare.
        {"when": "go", "step": 3, "text": "Everything is done."},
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

/// A model that puts what was not approved into ever new lines.
#[cfg(unix)]
#[tokio::test]
async fn a_command_that_waits_for_an_answer_makes_no_further_requests() {
    let sh = |c: &str| json!([call("shell", json!({"command": c}))]);
    let lines =
        ["rm -f x.json", "cd . && rm -f x.json", "ls; rm -f ./x.json", "echo 1 && rm -f x.json", "rm -f y.json"];
    let mut script: Vec<Value> =
        lines.iter().enumerate().map(|(n, l)| json!({"when": "go", "step": n, "tool_calls": sh(l)})).collect();
    script.push(json!({"when": "go", "step": lines.len(), "text": "said"}));
    let h = Host::new(json!(script), |c| c.policy.approval_timeout_secs = 1);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    std::fs::write(h.a().join("x.json"), "").unwrap();
    let go = async || {
        let t = act(&l, "task.submit", json!({"session": sid, "prompt": "go", "background": true})).await;
        until(&l, &id(&t), &["completed"]).await
    };
    go().await;
    let said = get(&l, "session.history", json!({"session": sid, "limit": 100})).await.to_string();
    assert!(said.contains("`rm -f x.json` was already in 3 requests of this work"), "{said}");
    assert!(h.a().join("x.json").exists());
    let open = async || {
        let all = get(&l, "approval.list", json!({"pending": true})).await;
        all.as_array()
            .unwrap()
            .iter()
            .map(|a| a["context"]["summary"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let now = open().await;
    assert_eq!(now.len(), 4, "another file is another request: {now:?}");
    assert!(!now.contains(&lines[3].to_string()), "{now:?}");
    // A person who has answered may be asked again.
    for a in get(&l, "approval.list", json!({"pending": true})).await.as_array().unwrap() {
        act(&l, "approval.resolve", json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "deny"})).await;
    }
    assert!(open().await.is_empty());
    go().await;
    assert_eq!(open().await.len(), 4, "other work asks anew");
}

/// Two steps of twelve, and then an answer that announces the rest.
fn ends_early() -> Value {
    json!([
        {"step": 0, "tool_calls": [call("task_create", json!({"title": "one"}))]},
        {"step": 1, "text": "The rest follows."},
        {"step": 2, "text": "Checked.", "until": "go"},
        {"text": "asked too often"}
    ])
}

#[tokio::test]
async fn work_is_checked_before_it_ends_if_nobody_can_type_into_its_session() {
    let h = Host::new(ends_early(), |_| {});
    std::fs::write(h.dir.path().join("go"), "").unwrap();
    for (mode, standalone, said) in [
        (None, false, "Checked."),
        (None, true, "Checked."),
        (Some("read_only"), false, "Checked."),
        (Some("follow"), false, "Checked."),
        (Some("interactive"), false, "The rest follows."),
        (Some("interactive"), true, "The rest follows."),
    ] {
        let s = h.start(if standalone { Mode::Standalone } else { Mode::Daemon }).await;
        let (l, watcher) = (link(&s, "a", Role::Operator).await, link(&s, "b", Role::Operator).await);
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        if let Some(mode) = mode {
            get(&watcher, "session.attach", json!({"session": sid, "mode": mode})).await;
        }
        // Whoever controls a session is the only one to give it work.
        let by = if mode == Some("interactive") { &watcher } else { &l };
        let t = act(by, "task.submit", json!({"session": sid, "prompt": "build it"})).await;
        let t = until(&l, &id(&t), &["completed"]).await;
        assert_eq!(t["result"], said, "{mode:?} {standalone}");
        // It is for people to see, and changes no step.
        assert_eq!(t["unfinished_steps"], 1);
        s.shutdown().await;
    }
}

#[tokio::test]
async fn a_person_who_leaves_is_gone_but_one_whose_connection_is_lost_is_not_yet() {
    for (leaves, said) in [(true, "Checked."), (false, "The rest follows.")] {
        let mut script = ends_early();
        script[1]["until"] = json!("left");
        let h = Host::new(script, |_| {});
        std::fs::write(h.dir.path().join("go"), "").unwrap();
        let s = h.start(Mode::Daemon).await;
        let (l, person) = (link(&s, "a", Role::Operator).await, link(&s, "b", Role::Operator).await);
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        get(&person, "session.attach", json!({"session": sid, "mode": "interactive"})).await;
        let t = act(&person, "task.submit", json!({"session": sid, "prompt": "build it"})).await;
        if leaves {
            get(&person, "session.detach", json!({"session": sid})).await;
        }
        person.close();
        let gone = json!({"filter": {"session": sid, "kinds": ["client.detached"]}});
        for i in 0.. {
            if !get(&l, "event.query", gone.clone()).await.as_array().unwrap().is_empty() {
                break;
            }
            assert!(i < 500, "still connected");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::fs::write(h.dir.path().join("left"), "").unwrap();
        assert_eq!(until(&l, &id(&t), &["completed", "failed"]).await["result"], said, "{leaves}");
    }
}

#[tokio::test]
async fn a_restart_during_the_check_does_not_make_it_endless() {
    let h = Host::new(ends_early(), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = id(&act(&l, "task.submit", json!({"session": sid, "prompt": "build it", "background": true})).await);
    let checks = |s: &healix_server::Server| {
        let all = s.rt.sessions.history(&sid).unwrap();
        all.iter().filter(|(_, m)| m.is_notice() && m.text().contains("what was asked for")).count()
    };
    for _ in 0..500 {
        if checks(&s) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(checks(&s), 1);
    crash(&h, s).await;
    std::fs::write(h.dir.path().join("go"), "").unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let t = until(&l, &t, &["completed", "failed", "interrupted"]).await;
    assert_eq!(t["state"], "completed", "{t}");
    assert!((1..=2).contains(&checks(&s)), "{}", checks(&s));
}
