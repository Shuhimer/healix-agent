//! Sessions, attachment, control and events against a real server.
mod common;
use common::*;
use healix_client::proto::code;
use healix_client::{Feed, Filter, Role};
use healix_core::config::Profile;
use healix_server::Mode;
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn work_continues_without_clients_and_output_is_replayed() {
    let h = Host::new(
        json!([
            {"when": "빌드", "step": 0, "tool_calls": [call("exec", sleeper(1))]},
            {"when": "빌드", "step": 1, "text": "빌드 완료"},
            {"when": "hello", "text": "hi there"}
        ]),
        |c| c.policy.commands.push(toml_rule()),
    );
    let s = h.start(Mode::Daemon).await;
    let one = link(&s, "one", Role::Operator).await;
    let a = id(&act(&one, "session.create", json!({"name": "backend", "cwd": h.a()})).await);
    let b = id(&act(&one, "session.create", json!({"name": "프론트엔드", "cwd": h.b(), "profile": "analysis"})).await);
    let snap = get(&one, "session.attach", json!({"session": "backend", "mode": "interactive"})).await;
    assert_eq!(snap["mode"], "interactive");
    let t = act(&one, "task.submit", json!({"session": a, "prompt": "빌드 해줘", "background": true})).await;
    // The other session is independent and answers meanwhile.
    let q = act(&one, "task.submit", json!({"session": b, "prompt": "hello"})).await;
    assert_eq!(until(&one, &id(&q), &["completed"]).await["result"], "hi there");
    one.close();
    drop(one);
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let two = link(&s, "two", Role::Operator).await;
    let t = until(&two, &id(&t), &["completed"]).await;
    assert_eq!(t["result"], "빌드 완료");
    let snap = get(&two, "session.attach", json!({"session": "backend", "mode": "read_only"})).await;
    let kinds: Vec<&str> = snap["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    for k in
        ["message.user", "tool.started", "tool.completed", "message.assistant", "task.completed", "client.detached"]
    {
        assert!(kinds.contains(&k), "{k} missing in {kinds:?}");
    }
    assert!(!kinds.contains(&"message.delta"), "pieces are replaced by the whole message");
    let list = get(&two, "session.list", json!({})).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    let ro = list.as_array().unwrap().iter().find(|s| s["name"] == "프론트엔드").unwrap();
    assert_eq!((ro["permission"].as_str(), ro["workspace"].as_str()), (Some("read_only"), h.b().to_str()));
}

fn toml_rule() -> healix_core::config::CommandRule {
    let program = if cfg!(windows) { "ping" } else { "sleep" };
    healix_core::config::CommandRule { program: program.into(), args: vec![], any_args: true, risk: "R0".into() }
}

#[tokio::test]
async fn one_controller_many_observers() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let (a, b, o) =
        (link(&s, "a", Role::Operator).await, link(&s, "b", Role::Operator).await, link(&s, "o", Role::Observer).await);
    let sid = id(&act(&a, "session.create", json!({"cwd": h.a()})).await);
    get(&a, "session.attach", json!({"session": sid, "mode": "interactive"})).await;
    let mine = get(&a, "session.list", json!({"live":true})).await;
    assert_eq!(mine["rows"][0]["controlled_by_me"], true);
    let observed = get(&o, "session.list", json!({"live":true})).await;
    assert_eq!(observed["rows"][0]["controlled_by_me"], false);
    // Refused, not silently taken over.
    let r = b.get("session.attach", json!({"session": sid, "mode": "interactive"})).await;
    assert_eq!(code_of(r), code::CONTROLLED);
    let r = get(&b, "session.attach", json!({"session": sid, "mode": "interactive", "or_readonly": true})).await;
    assert_eq!((r["mode"].as_str(), r["controller"].as_str()), (Some("read_only"), Some("a")));
    assert_eq!(code_of(b.act("task.submit", json!({"session": sid, "prompt": "x"})).await), code::DENIED);
    // An observer cannot change anything, whatever it asks for.
    let r = get(&o, "session.attach", json!({"session": sid, "mode": "interactive"})).await;
    assert_eq!(r["mode"], "read_only");
    for (m, p) in [
        ("task.submit", json!({"session": sid, "prompt": "x", "background": true})),
        ("session.control", json!({"session": sid, "takeover": true})),
        ("session.delete", json!({"session": sid, "confirm": sid})),
        ("policy.pause", json!({})),
    ] {
        assert_eq!(code_of(o.act(m, p).await), code::DENIED, "{m}");
    }
    assert_eq!(code_of(o.get("no.such", json!({})).await), code::NO_METHOD);
    // Explicit takeover, then the former controller is refused.
    act(&b, "session.control", json!({"session": sid, "takeover": true})).await;
    let lost = get(&a, "session.list", json!({"live":true})).await;
    assert_eq!(lost["rows"][0]["controlled_by_me"], false);
    assert_eq!(code_of(a.act("task.submit", json!({"session": sid, "prompt": "x"})).await), code::CONTROLLED);
    assert_eq!(get(&a, "client.list", json!({"session": sid})).await.as_array().unwrap().len(), 3);
    act(&b, "session.release", json!({"session": sid})).await;
    act(&a, "task.submit", json!({"session": sid, "prompt": "x"})).await;
}

#[tokio::test]
async fn repeated_requests_act_once() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let c = l.live().unwrap();
    let p = json!({"session": sid, "prompt": "once", "request_id": request_id()});
    let (x, y) = tokio::join!(c.call("task.submit", p.clone()), c.call("task.submit", p.clone()));
    assert_eq!(x.unwrap()["id"], y.unwrap()["id"]);
    // Also over a new connection.
    c.close();
    let again = l.get("task.submit", p.clone()).await.unwrap();
    until(&l, &id(&again), &["completed"]).await;
    assert_eq!(get(&l, "task.list", json!({})).await.as_array().unwrap().len(), 1);
    let h2 = get(&l, "session.history", json!({"session": sid})).await;
    assert_eq!(h2.as_array().unwrap().len(), 2);
    assert_eq!(
        code_of(l.live().unwrap().call("task.submit", json!({"session": sid, "prompt": "x"})).await),
        code::INVALID
    );
    let mut other = p;
    other["name"] = json!("n");
    assert_eq!(code_of(l.get("session.create", other).await), code::INVALID);
}

#[tokio::test]
async fn feed_survives_connection_loss_without_gaps() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let mut feed = l.feed(Filter { kinds: vec!["x.".into()], ..Default::default() }, 0);
    let hub = s.hub.clone();
    let writer = tokio::spawn(async move {
        for n in 0..3000 {
            hub.emit("", None, "x.n", json!({"n": n}));
            if n % 100 == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    });
    let (mut next, mut lost) = (0, 0);
    while next < 3000 {
        match tokio::time::timeout(Duration::from_secs(20), feed.recv()).await.unwrap().unwrap() {
            Feed::Event(e) => {
                assert_eq!(e.payload["n"], next);
                next += 1;
                if next % 700 == 0 {
                    l.live().inspect(|c| c.close());
                }
            }
            Feed::Interrupted(_) => lost += 1,
            Feed::Resumed => {}
            Feed::Ended(e) => panic!("{e}"),
        }
    }
    writer.await.unwrap();
    assert!(lost >= 3, "{lost}");
}

#[tokio::test]
async fn different_daemon_is_not_accepted_after_reconnect() {
    let h = Host::new(json!([]), |_| {});
    let (s, other) = (h.start(Mode::Daemon).await, Host::new(json!([]), |_| {}).start(Mode::Daemon).await);
    let now = std::sync::Arc::new(std::sync::Mutex::new(connector(&s)));
    let which = now.clone();
    let c = healix_client::transport::Memory(Box::new(move || {
        let c = which.lock().unwrap().clone();
        (c.0)()
    }));
    let o = healix_client::LinkOptions::new(healix_client::client::Identity::new("x", Role::Operator));
    let l = healix_client::Link::connect(std::sync::Arc::new(c), o).await.unwrap();
    *now.lock().unwrap() = connector(&other);
    l.live().unwrap().close();
    let e = l.get("session.list", json!({})).await.unwrap_err();
    assert!(e.message.contains("different daemon"), "{e}");
}

#[tokio::test]
async fn fork_handoff_and_lifecycle() {
    let h = Host::new(
        json!([{"when": "go on", "text": "continuing"}, {"when": "remember", "text": "noted: 결정 A"}]),
        |_| {},
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"name": "main", "cwd": h.a()})).await);
    let t = act(&l, "task.submit", json!({"session": "main", "prompt": "remember this"})).await;
    until(&l, &id(&t), &["completed"]).await;
    let f = act(&l, "session.fork", json!({"session": "main", "name": "실험"})).await;
    assert_eq!((f["parent_id"].as_str(), f["workspace"].as_str()), (Some(sid.as_str()), h.a().to_str()));
    assert_eq!(get(&l, "session.history", json!({"session": "실험"})).await.as_array().unwrap().len(), 2);
    assert!(l.act("session.create", json!({"name": "main", "cwd": h.a()})).await.is_err(), "names are unique");
    let r = act(
        &l,
        "session.handoff",
        json!({"session": "main", "name": "next", "prompt": "go on", "note": "focus on tests"}),
    )
    .await;
    let doc = r["handoff"].as_str().unwrap();
    assert!(doc.contains("remember this") && doc.contains("noted: 결정 A") && doc.contains("focus on tests"));
    assert_eq!(until(&l, &id(&r["task"]), &["completed"]).await["result"], "continuing");

    act(&l, "session.pause", json!({"session": "main"})).await;
    let t = act(&l, "task.submit", json!({"session": "main", "prompt": "remember more", "background": true})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(get(&l, "task.get", json!({"id": id(&t)})).await["state"], "queued", "a paused session starts nothing");
    act(&l, "session.resume", json!({"session": "main"})).await;
    until(&l, &id(&t), &["completed"]).await;

    act(&l, "session.stop", json!({"session": "main"})).await;
    assert!(l.act("task.submit", json!({"session": "main", "prompt": "x"})).await.is_err());
    act(&l, "session.archive", json!({"session": "main"})).await;
    let list = get(&l, "session.list", json!({})).await;
    assert!(list.as_array().unwrap().iter().all(|s| s["id"] != sid.as_str()));
    assert!(l.act("session.delete", json!({"session": "main", "confirm": "main"})).await.is_err(), "needs the full id");
    act(&l, "session.delete", json!({"session": "main", "confirm": sid})).await;
    assert!(l.get("session.get", json!({"session": sid})).await.is_err());
    assert!(h.a().is_dir());
}

#[tokio::test]
async fn permissions_never_exceed_the_policy() {
    let h = Host::new(json!([]), |c| {
        c.policy.profile = Profile::Supervised;
        c.profiles.insert(
            "bold".into(),
            healix_core::config::SessionPreset { permission: Some(Profile::Autonomous), ..Default::default() },
        );
    });
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let v = act(&l, "session.create", json!({"cwd": h.a(), "profile": "bold"})).await;
    assert_eq!(v["permission"], "supervised");
    assert!(l.act("session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await.is_err());
    assert!(l.act("session.update", json!({"session": id(&v), "permission": "autonomous"})).await.is_err());
    act(&l, "session.update", json!({"session": id(&v), "permission": "read_only"})).await;
    assert!(l.act("session.create", json!({"cwd": h.a(), "profile": "nope"})).await.is_err());
    assert!(l.act("session.create", json!({"cwd": "relative"})).await.is_err());
}

#[tokio::test]
async fn worktrees_isolate_and_workspaces_coordinate() {
    let h = Host::new(
        json!([{"when": "", "step": 0, "tool_calls": [call("write", json!({"path": "새 파일.txt", "content": "x"}))]}, {"when": "", "text": "done"}]),
        |c| {
            c.policy.auto_accept_edits = true;
        },
    );
    let git = |a: &[&str]| {
        let o = std::process::Command::new("git").args(a).current_dir(h.a()).output().unwrap();
        assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "init"]);
    std::fs::write(h.a().join("uncommitted.txt"), "mine").unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    act(&l, "workspace.add", json!({"name": "repo", "path": h.a()})).await;
    let main = id(&act(&l, "session.create", json!({"name": "main", "workspace": "repo"})).await);
    let wt = act(&l, "session.create", json!({"name": "feature", "workspace": "repo", "worktree": "feature/x"})).await;
    let dir = std::path::PathBuf::from(wt["workspace"].as_str().unwrap());
    assert_ne!(dir, h.a());
    let t = act(&l, "task.submit", json!({"session": "feature", "prompt": "write"})).await;
    let t = until(&l, &id(&t), &["completed", "failed", "waiting_for_approval"]).await;
    assert_eq!(t["state"], "completed", "{t}");
    assert!(dir.join("새 파일.txt").exists() && !h.a().join("새 파일.txt").exists());
    assert_eq!(std::fs::read_to_string(h.a().join("uncommitted.txt")).unwrap(), "mine");
    let st = get(&l, "workspace.status", json!({"session": "feature"})).await;
    assert_eq!(st["branch"], "feature/x");
    let w = get(&l, "workspace.get", json!({"name": "repo"})).await;
    assert_eq!(w["sessions"].as_array().unwrap().len(), 1);
    // A second session in the same directory is told about changes.
    act(&l, "session.create", json!({"name": "second", "cwd": h.a()})).await;
    for n in ["main", "second"] {
        let t = act(&l, "task.submit", json!({"session": n, "prompt": "write"})).await;
        until(&l, &id(&t), &["completed", "failed"]).await;
    }
    let t = act(&l, "task.submit", json!({"session": "main", "prompt": "and now"})).await;
    until(&l, &id(&t), &["completed", "failed"]).await;
    let hist = get(&l, "session.history", json!({"session": main})).await.to_string();
    let second = get(&l, "session.history", json!({"session": "second"})).await.to_string();
    assert!(second.contains("was not read in this session"), "{second}");
    assert!(!hist.contains("password"));
    act(&l, "workspace.remove", json!({"name": "repo"})).await;
    assert!(h.a().is_dir());
}

#[tokio::test]
async fn two_processes_never_run_one_session() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let one = h.start(Mode::Standalone).await;
    let a = link(&one, "a", Role::Operator).await;
    let sid = id(&act(&a, "session.create", json!({"cwd": h.a()})).await);
    let two = h.start(Mode::Standalone).await;
    let b = link(&two, "b", Role::Operator).await;
    let e = b.get("session.attach", json!({"session": sid, "mode": "interactive"})).await.unwrap_err();
    assert!(e.message.contains("in use"), "{e}");
    one.shutdown().await;
    get(&b, "session.attach", json!({"session": sid, "mode": "interactive"})).await;
    let t = act(&b, "task.submit", json!({"session": sid, "prompt": "x"})).await;
    assert_eq!(until(&b, &id(&t), &["completed"]).await["origin"], "standalone");
}

#[tokio::test]
async fn secrets_do_not_leave_through_listings_or_events() {
    let h = Host::new(json!([{"when": "", "text": "the api_key=abcd1234efgh is set"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let t = act(&l, "task.submit", json!({"session": sid, "prompt": "use password=Sup3rSecret! please"})).await;
    until(&l, &id(&t), &["completed"]).await;
    let mut all = String::new();
    for (m, p) in [
        ("daemon.snapshot", json!({})),
        ("event.query", json!({"limit": 1000})),
        ("session.export", json!({"session": sid})),
        ("session.history", json!({"session": sid})),
        ("task.get", json!({"id": id(&t)})),
    ] {
        all.push_str(&get(&l, m, p).await.to_string());
    }
    assert!(!all.contains("Sup3rSecret") && !all.contains("abcd1234efgh"));
    let _: Value = json!(null);
}

#[tokio::test]
async fn titles_come_from_the_model_until_a_person_chooses_one() {
    let h = Host::new(
        json!([
            {"system": "You name conversations", "when": "prompt 5", "text": "\"Later title.\"\nmore"},
            {"system": "You name conversations", "when": "ANSWER", "text": "First title"},
            {"text": "ANSWER"}
        ]),
        |c| c.agent.auto_title = true,
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let ask = async |n: usize| {
        let p = json!({"session": sid, "prompt": format!("prompt {n}")});
        until(&l, &id(&act(&l, "task.submit", p).await), &["completed"]).await;
    };
    let title = async |want: &str| {
        for _ in 0..200 {
            if get(&l, "session.get", json!({"session": sid})).await["title"] == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never {want:?}: {}", get(&l, "session.get", json!({"session": sid})).await["title"]);
    };
    ask(0).await;
    title("First title").await;
    for n in 1..=5 {
        ask(n).await;
    }
    title("Later title").await;
    act(&l, "session.update", json!({"session": sid, "title": "my own words"})).await;
    for n in 6..=11 {
        ask(n).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    title("my own words").await;
}

#[tokio::test]
async fn the_room_of_a_session_is_told_before_its_first_prompt() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Observer).await;
    let o = link(&s, "b", Role::Operator).await;
    let sid = id(&act(&o, "session.create", json!({"cwd": h.a()})).await);
    let v = get(&l, "session.context", json!({"session": sid})).await;
    let parts = v["usage"]["parts"].as_array().unwrap();
    assert!(parts.iter().any(|p| p["part"] == "tools" && p["tokens"].as_u64() > Some(100)), "{v}");
    assert!(v["usage"]["total"].as_u64() > Some(200) && v["usage"]["window"].as_u64() > Some(0), "{v}");
    assert_eq!((&v["messages"], &v["last_request_tokens"]), (&json!(0), &Value::Null), "{v}");
}

#[tokio::test]
async fn scheduled_prompts_follow_the_schedule_and_workspace_unless_a_session_is_explicit() {
    async fn run(l: &healix_client::Link, name: &str) -> Value {
        let run = id(&act(l, "schedule.run", json!({"name": name})).await);
        for _ in 0..400 {
            let runs = get(l, "schedule.runs", json!({"name": name})).await;
            if runs[0]["status"] != "running" {
                assert_eq!(runs[0]["status"], "completed", "{runs}");
                let t = get(l, "task.get", json!({"id": format!("tsk_{run}-1")})).await;
                return get(l, "session.get", json!({"session": t["session"]})).await;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("schedule {name} did not finish");
    }

    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "operator", Role::Operator).await;
    let action = |cwd| json!({"type":"prompt","prompt":"check","cwd":cwd});
    for name in ["api prod", "api-prod"] {
        let spec = json!({"name":name,"when":{"every_secs":3600},"action":action(h.a())});
        act(&l, "schedule.create", json!({"spec":spec})).await;
    }
    let a = run(&l, "api prod").await;
    let b = run(&l, "api-prod").await;
    assert_ne!(id(&a), id(&b));
    assert_eq!(id(&run(&l, "api-prod").await), id(&b));

    act(&l, "schedule.update", json!({"name":"api prod","spec":{"action":action(h.b())}})).await;
    let moved = run(&l, "api prod").await;
    assert_eq!(moved["workspace"], json!(h.b()));
    assert_ne!(id(&moved), id(&a));
    assert_eq!(id(&run(&l, "api prod").await), id(&moved));

    let explicit = json!({"type":"prompt","prompt":"check","session":id(&a)});
    act(&l, "schedule.update", json!({"name":"api-prod","spec":{"action":explicit}})).await;
    assert_eq!(id(&run(&l, "api-prod").await), id(&a));
}

/// What a session leaves for later has the rights that it had, not those of
/// the daemon or of the session it names.
#[tokio::test]
async fn a_schedule_of_a_session_gives_no_more_than_the_session_had() {
    use healix_core::config::{Profile, SessionPreset};
    let when = json!({"every_secs": 3600});
    let make =
        |name: &str, action: Value| call("schedule_create", json!({"name": name, "when": when, "action": action}));
    let own = make("own", json!({"type": "prompt", "prompt": "check"}));
    let other = make("other", json!({"type": "prompt", "prompt": "check", "session": "strong"}));
    let h = Host::new(
        json!([
            {"when": "plan", "step": 0, "tool_calls": [call("tool_search", json!({"query": "schedule_create"}))]},
            {"when": "plan", "step": 1, "tool_calls": [own, other]},
            {"when": "plan", "step": 2, "text": "{{last}}"},
            {"when": "", "text": "ok"}
        ]),
        |c| {
            c.policy.profile = Profile::Autonomous;
            c.policy.daemon_profile = Profile::Autonomous;
            let preset = SessionPreset { deny_tools: vec!["web_*".into()], ..Default::default() };
            c.profiles.insert("automation".into(), preset);
        },
    );
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "operator", Role::Operator).await;
    act(&l, "session.create", json!({"cwd": h.a(), "name": "strong", "permission": "autonomous"})).await;
    let p = json!({"cwd": h.a(), "name": "weak", "permission": "autonomous", "deny_tools": ["shell", "exec"]});
    act(&l, "session.create", p).await;
    let t = act(&l, "task.submit", json!({"session": "weak", "prompt": "plan"})).await;
    let t = until(&l, &id(&t), &["completed"]).await;
    assert!(t["result"].as_str().unwrap().contains("more permissions or tools"), "{t}");
    let all = get(&l, "schedule.list", json!({})).await;
    assert_eq!(all.as_array().unwrap().iter().map(|s| s["name"].clone()).collect::<Vec<_>>(), ["own"], "{all}");

    let run = async |name: &str| {
        let run = id(&act(&l, "schedule.run", json!({"name": name})).await);
        for _ in 0..400 {
            let runs = get(&l, "schedule.runs", json!({"name": name})).await;
            if runs[0]["status"] != "running" {
                assert_eq!(runs[0]["status"], "completed", "{runs}");
                let t = get(&l, "task.get", json!({"id": format!("tsk_{run}-1")})).await;
                return s.rt.sessions.get(t["session"].as_str().unwrap()).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{name} did not finish");
    };
    let i = run("own").await;
    assert_eq!(std::path::Path::new(&i.workspace), h.a(), "where the session works");
    assert_eq!(i.settings.deny_tools, ["web_*", "shell", "exec"]);
    assert_eq!(run("own").await.id, i.id);
    // A person gave that session more since. The schedule does not get it.
    s.rt.db
        .exec("UPDATE sessions SET settings=json_set(settings,'$.deny_tools',json('[]')) WHERE id=?1", [&i.id])
        .unwrap();
    let new = run("own").await;
    assert_ne!(new.id, i.id);
    assert_eq!(new.settings.deny_tools, ["web_*", "shell", "exec"]);

    // Of a person, and one that was stored before this was kept: as always.
    let action = json!({"type": "prompt", "prompt": "check", "session": "strong"});
    act(&l, "schedule.create", json!({"spec": {"name": "person", "when": when, "action": action}})).await;
    assert_eq!(run("person").await.name.as_deref(), Some("strong"));
    let old = json!({"name": "old", "when": when, "action": action, "created_by": "agent:ses_before"}).to_string();
    s.rt.db
        .exec(
            "INSERT INTO schedules(id,name,spec,next_run,created_at,updated_at) VALUES('sch_o','old',?1,NULL,'','')",
            [&old],
        )
        .unwrap();
    assert_eq!(run("old").await.name.as_deref(), Some("strong"));
}

/// Whatever the definition says, the session is looked at when the work begins.
#[tokio::test]
async fn left_work_starts_only_in_a_session_with_no_more_rights() {
    use healix_core::config::Profile;
    use healix_ops::{Host as _, Maker, Prompt};
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |c| {
        c.policy.profile = Profile::Autonomous;
        c.policy.daemon_profile = Profile::Autonomous;
    });
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "operator", Role::Operator).await;
    for (name, permission) in [("strong", "autonomous"), ("weak", "read_only"), ("schedule-x", "autonomous")] {
        act(&l, "session.create", json!({"cwd": h.a(), "name": name, "permission": permission})).await;
    }
    let maker = Maker { profile: Profile::Supervised, workspace: h.a(), ..Default::default() };
    let ask = async |key: &str, session: Option<&str>, origin: &str, maker: &Maker| {
        let t = s
            .prompt(Prompt {
                key: key.into(),
                session: session.map(String::from),
                name: "schedule: x".into(),
                text: "x".into(),
                origin: origin.into(),
                cwd: Some(h.a().to_string_lossy().into_owned()),
                maker: Some(maker.clone()),
                ..Default::default()
            })
            .await?;
        s.rt.sessions.get(t["session"].as_str().unwrap())
    };
    let e = ask("1", Some("strong"), "schedule:x", &maker).await.unwrap_err().to_string();
    assert!(e.contains("more permissions or tools"), "{e}");
    assert_eq!(ask("2", Some("weak"), "schedule:x", &maker).await.unwrap().profile, Profile::ReadOnly);
    // One that nobody has made yet gets what the maker had.
    assert_eq!(ask("3", Some("new"), "schedule:x", &maker).await.unwrap().profile, Profile::Supervised);
    // The name that it would get by itself belongs to somebody with more.
    let own = ask("4", None, "schedule:x", &maker).await.unwrap();
    assert_eq!(own.profile, Profile::Supervised);
    assert_ne!(own.name.as_deref(), Some("schedule-x"));
    assert_eq!(ask("5", None, "schedule:x", &maker).await.unwrap().id, own.id);
    // A monitor observes only, whoever made it.
    assert_eq!(ask("6", Some("m"), "monitor:m", &maker).await.unwrap().profile, Profile::ReadOnly);
    // Fewer tools than any session has.
    let none = Maker { tools: vec!["read".into()], ..maker };
    assert!(ask("7", Some("weak"), "schedule:x", &none).await.is_err());
}

#[tokio::test]
async fn live_pages_include_old_work_and_connected_sessions_without_claiming_control() {
    let h = Host::new(json!([{"until":"release","text":"done"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let owner = link(&s, "owner", Role::Operator).await;
    let reader = link(&s, "directory", Role::Observer).await;
    let a = id(&act(&owner, "session.create", json!({"cwd":h.a(),"name":"older"})).await);
    let b = id(&act(&owner, "session.create", json!({"cwd":h.b(),"name":"connected"})).await);
    get(&owner, "session.attach", json!({"session":b,"mode":"interactive"})).await;
    let task = id(&act(&owner, "task.submit", json!({"session":a,"prompt":"private prompt"})).await);
    until(&owner, &task, &["running"]).await;
    s.rt.db
        .exec(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<5000)
        INSERT INTO sessions(id,created_at,updated_at) SELECT 'idle-'||i,'9999','9999' FROM n",
            [],
        )
        .unwrap();
    let first = get(&reader, "session.list", json!({"live":true,"limit":1})).await;
    assert_eq!(first["rows"].as_array().map(Vec::len), Some(1));
    assert!(first["next_cursor"].is_string());
    let second = get(&reader, "session.list", json!({"live":true,"limit":1,"cursor":first["next_cursor"]})).await;
    assert!(second["next_cursor"].is_null());
    let mut rows = [&first["rows"][0], &second["rows"][0]];
    rows.sort_by_key(|r| r["clients"].as_u64());
    assert_eq!(rows[0]["id"], a);
    assert_eq!(rows[0]["clients"], 0);
    assert_eq!(rows[1]["id"], b);
    assert_eq!(rows[1]["clients"], 1);
    assert_eq!(rows[1]["controller"], "owner");
    assert!(!json!(rows).to_string().contains("private prompt"));
    assert!(reader.hello().capabilities.iter().any(|c| c == "live_sessions"));
    let visit = get(&reader, "session.attach", json!({"session":b,"mode":"read_only"})).await;
    assert_eq!(visit["mode"], "read_only");
    std::fs::write(h.dir.path().join("release"), "ok").unwrap();
    until(&owner, &task, &["completed"]).await;
    s.shutdown().await;
}

#[tokio::test]
async fn auto_approval_needs_current_control_and_a_fresh_preview() {
    let h = Host::new(
        json!([
            {"when":"hello","step":0,"tool_calls":[call("write",json!({"path":"sample.rs","content":"// ok"}))]},
            {"when":"hello","step":1,"text":"ok"}
        ]),
        |c| c.policy.auto_accept_edits = false,
    );
    let s = h.start(Mode::Daemon).await;
    let owner = link(&s, "owner", Role::Operator).await;
    let other = link(&s, "other", Role::Operator).await;
    let a = id(&act(&owner, "session.create", json!({"cwd":h.a()})).await);
    let method = "session.auto_approve";
    let preview = json!({"session":a,"action":"preview"});
    assert!(owner.act(method, preview.clone()).await.is_err());
    get(&owner, "session.attach", json!({"session":a,"mode":"interactive"})).await;
    assert!(other.act(method, preview.clone()).await.is_err());
    let enable = |token: Value| json!({"session":a,"action":"enable","token":token,"cargo":false,"node":false,"minutes":0,"reject":false});
    let p = act(&owner, method, preview.clone()).await;
    assert!(p["token"].is_string());
    let request = enable(p["token"].clone());
    assert!(other.act(method, request.clone()).await.is_err());
    assert_eq!(act(&owner, method, request.clone()).await["auto_approve"]["minutes"], 0);
    assert!(owner.act(method, request).await.is_err());
    let state = json!({"session":a});
    assert!(get(&other, "session.get", state.clone()).await["auto_approve"].is_object());
    let t = act(&owner, "task.submit", json!({"session":a,"prompt":"hello"})).await;
    until(&owner, &id(&t), &["completed"]).await;
    assert_eq!(std::fs::read_to_string(h.a().join("sample.rs")).unwrap(), "// ok");
    assert!(get(&other, "session.get", state.clone()).await["auto_approve"].is_null());
    let mut timed = enable(act(&owner, method, preview.clone()).await["token"].clone());
    timed["minutes"] = json!(30);
    assert_eq!(act(&owner, method, timed).await["auto_approve"]["minutes"], 30);
    act(&other, "session.control", json!({"session":a,"takeover":true})).await;
    assert!(get(&other, "session.get", state.clone()).await["auto_approve"].is_null());
    let stale = enable(act(&other, method, preview.clone()).await["token"].clone());
    act(&other, "session.update", json!({"session":a,"planning":true})).await;
    assert!(other.act(method, preview).await.is_err());
    act(&other, "session.update", json!({"session":a,"planning":false})).await;
    assert!(other.act(method, stale).await.is_err());
}

#[tokio::test]
async fn auto_approval_does_not_survive_disconnect_or_pause() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let owner = link(&s, "owner", Role::Operator).await;
    let watch = link(&s, "watch", Role::Observer).await;
    let id = id(&act(&owner, "session.create", json!({"cwd":h.a()})).await);
    let method = "session.auto_approve";
    let preview = json!({"session":id,"action":"preview"});
    get(&owner, "session.attach", json!({"session":id,"mode":"interactive"})).await;
    assert!(watch.act(method, preview.clone()).await.is_err());
    for pause in [true, false] {
        let token = act(&owner, method, preview.clone()).await["token"].clone();
        let scope = act(
            &owner,
            method,
            json!({"session":id,"action":"enable","token":token,"minutes":60,"cargo":false,"node":false,"reject":true}),
        )
        .await;
        assert_eq!(scope["auto_approve"]["reject"], true);
        if pause {
            act(&owner, "policy.pause", json!({})).await;
            assert!(owner.act(method, preview.clone()).await.is_err());
            act(&owner, "policy.resume", json!({})).await;
        } else {
            owner.close();
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while !get(&watch, "session.get", json!({"session":id})).await["auto_approve"].is_null() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn auto_approval_rejection_cannot_be_reported_as_success() {
    let h = Host::new(
        json!([
            {"when":"outside","step":0,"tool_calls":[call("write",json!({"path":"package.json","content":"{}"}))]},
            {"when":"outside","step":1,"text":"done"},
            {"when":"inside","step":0,"tool_calls":[call("write",json!({"path":"hello.rs","content":"// ok"}))]},
            {"when":"inside","step":1,"text":"done"}
        ]),
        |c| c.policy.auto_accept_edits = false,
    );
    let server = h.start(Mode::Standalone).await;
    let owner = link(&server, "terminal", Role::Operator).await;
    let sid = id(&act(&owner, "session.create", json!({"cwd":h.a()})).await);
    let method = "session.auto_approve";
    get(&owner, "session.attach", json!({"session":sid,"mode":"interactive"})).await;
    let preview = act(&owner, method, json!({"session":sid,"action":"preview"})).await;
    act(&owner,method,json!({"session":sid,"action":"enable","token":preview["token"],"minutes":30,"cargo":false,"node":false,"reject":true})).await;
    for (prompt, expected) in [("outside", "failed"), ("inside", "completed")] {
        let task = act(&owner, "task.submit", json!({"session":sid,"prompt":prompt})).await;
        let result = until(&owner, &id(&task), &["failed", "completed", "waiting_for_approval"]).await;
        assert_eq!(result["state"], expected, "{result}");
    }
    assert!(!h.a().join("package.json").exists());
    assert!(h.a().join("hello.rs").exists());
    let summary = get(&owner, "session.get", json!({"session":sid})).await;
    assert_eq!(summary["auto_approve"]["uses"], 1);
    assert_eq!(summary["changed_files"], 1);
    assert_eq!(summary["tools_running"], 0);
    assert_eq!(summary["approvals"], 0);
    assert!(act(&owner, method, json!({"session":sid,"action":"off"})).await["auto_approve"].is_null());
}

#[tokio::test]
async fn result_pages_check_the_attempt_and_utf8_cursor() {
    let h = Host::new(json!([{"text":"가".repeat(2000)}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let one = link(&s, "one", Role::Operator).await;
    let sid = id(&act(&one, "session.create", json!({"cwd": h.a()})).await);
    let t = act(&one, "task.submit", json!({"session":sid,"prompt":"answer"})).await;
    let end = until(&one, &id(&t), &["completed"]).await;
    let read = link(&s, "reader", Role::Observer).await;
    let mut p = json!({"id":id(&t),"attempt":end["attempt"],"offset":3});
    let page = get(&read, "task.result", p.clone()).await;
    assert_eq!(page["text"], "가".repeat(1999));
    assert_eq!(page["total"], 6000);
    for bad in [json!(-1), json!(1), json!(9999), json!(null)] {
        p["offset"] = bad;
        assert!(read.get("task.result", p.clone()).await.is_err());
    }
    p["offset"] = json!(0);
    p["attempt"] = json!(99);
    assert!(read.get("task.result", p).await.is_err());
}

#[tokio::test]
async fn history_pages_filter_before_limiting_and_include_old_sessions() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let reader = link(&s, "history", Role::Observer).await;
    s.rt.db
        .exec(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<5001)
         INSERT INTO sessions(id,created_at,updated_at) SELECT printf('idle-%04d',i),'9999','9999' FROM n",
            [],
        )
        .unwrap();
    s.rt.db
        .exec(
            "INSERT INTO sessions(id,kind,title,workspace,state,status,created_at,updated_at) VALUES
         ('a','chat','검토 A','/a','running','active','9998','9998'),
         ('b','chat','검토 B','/b','waiting_for_input','active','9998','9998'),
         ('c','chat','검토 C','/a','idle','archived','9998','9998'),
         ('d','subagent','검토 D','/a','running','active','9998','9998')",
            [],
        )
        .unwrap();
    let name_only = get(&reader, "session.list", json!({"page":true,"search":"/A"})).await;
    assert!(name_only["rows"].as_array().unwrap().is_empty());
    let by_folder = get(&reader, "session.list", json!({"page":true,"search":"/A","search_workspace":true})).await;
    assert_eq!(by_folder["rows"].as_array().unwrap().len(), 1);
    assert_eq!(by_folder["rows"][0]["id"], "a");
    let p = json!({"page":true,"search":"검토","limit":1});
    let first = get(&reader, "session.list", p.clone()).await;
    assert_eq!(first["rows"][0]["id"], "b");
    let mut next = p;
    next["cursor"] = first["next_cursor"].clone();
    let second = get(&reader, "session.list", next).await;
    assert_eq!(second["rows"][0]["id"], "a");
    assert!(second["next_cursor"].is_null());
    let all = get(&reader, "session.list", json!({"page":true,"all":true,"cwd":"/a"})).await;
    assert_eq!(all["rows"].as_array().unwrap().len(), 3);
    let running = get(&reader, "session.list", json!({"page":true,"running":true})).await;
    assert_eq!(running["rows"].as_array().unwrap().len(), 2, "{running}");
    let mut ids = std::collections::HashSet::new();
    let mut cursor = serde_json::Value::Null;
    loop {
        let page = get(&reader, "session.list", json!({"page":true,"cursor":cursor})).await;
        for row in page["rows"].as_array().unwrap() {
            assert!(ids.insert(id(row)));
        }
        cursor = page["next_cursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    assert_eq!(ids.len(), 5003);
    assert!(reader.hello().capabilities.iter().any(|c| c == "session_pages"));
    assert!(reader.get("session.list", json!({"page":true,"cursor":"bad"})).await.is_err());
    s.shutdown().await;
}

#[tokio::test]
async fn auto_history_survives_revoke_without_exposing_actions_or_tokens() {
    let h = Host::new(
        json!([
            {"when":"outside","step":0,"tool_calls":[call("write",json!({"path":"package.json","content":"private-text"}))]},
            {"when":"outside","step":1,"text":"done"},
            {"when":"inside","step":0,"tool_calls":[call("write",json!({"path":"private-path.rs","content":"// private-text"}))]},
            {"when":"inside","step":1,"text":"done"}
        ]),
        |c| c.policy.auto_accept_edits = false,
    );
    let server = h.start(Mode::Standalone).await;
    let owner = link(&server, "terminal", Role::Operator).await;
    let observer = link(&server, "viewer", Role::Observer).await;
    let sid = id(&act(&owner, "session.create", json!({"cwd":h.a()})).await);
    let other = id(&act(&owner, "session.create", json!({"cwd":h.b()})).await);
    let method = "session.auto_approve";
    get(&owner, "session.attach", json!({"session":sid,"mode":"interactive"})).await;
    let preview = act(&owner, method, json!({"session":sid,"action":"preview"})).await;
    act(&owner,method,json!({"session":sid,"action":"enable","token":preview["token"],"minutes":30,"cargo":false,"node":false,"reject":true})).await;
    for (prompt, expected) in [("outside", "failed"), ("inside", "completed")] {
        let task = act(&owner, "task.submit", json!({"session":sid,"prompt":prompt})).await;
        let result = until(&owner, &id(&task), &["failed", "completed", "waiting_for_approval"]).await;
        assert_eq!(result["state"], expected, "{result}");
    }
    act(&owner, method, json!({"session":sid,"action":"off"})).await;
    let history = "session.auto_history";
    let report = get(&observer, history, json!({"session":sid})).await;
    assert!(report["auto_approve"].is_null());
    let rows = report["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["reason"], "write");
    assert_eq!(rows[1]["reason"], "outside_scope");
    assert!(rows[0]["at"].is_string());
    for text in ["private-text", "private-path", "package.json", preview["token"].as_str().unwrap()] {
        assert!(!report.to_string().contains(text));
    }
    assert_eq!(get(&observer, history, json!({"session":other})).await["rows"], json!([]));
    let db = healix_storage::Db::open(&h.paths().database()).unwrap();
    for _ in 0..21 {
        db.audit("test", "auto.used", &sid, &json!({"tool":"private-text","reason":"private-text"})).unwrap();
    }
    let report = get(&observer, history, json!({"session":sid})).await;
    assert_eq!(report["rows"].as_array().unwrap().len(), 20);
    assert_eq!(report["rows"][0]["reason"], "used");
    assert!(!report.to_string().contains("private-text"));
    server.shutdown().await;
}

#[tokio::test]
async fn guarded_settings_require_a_live_controller_and_a_current_choice() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let a = link(&s, "a", Role::Operator).await;
    let b = link(&s, "b", Role::Operator).await;
    let sid = id(&act(&a, "session.create", json!({"cwd": h.a()})).await);
    let row = get(&a, "session.attach", json!({"session": sid, "mode":"interactive"})).await;
    let before = &row["session"];
    let expected = json!({"model":before["model"],"permission":before["permission"],"accept_edits":before["accept_edits"],
        "planning":before["planning"],"auto_approve":false});
    let mut effort = json!({"session":sid,"effort":"medium","expected_mode":expected});
    assert!(a.act_now("session.update", effort.clone()).await.is_err());
    effort["expected_mode"]["effort"] = Value::Null;
    assert!(b.act_now("session.update", effort.clone()).await.is_err());
    assert_eq!(act(&a, "session.update", effort.clone()).await["effort"], "medium");
    effort["effort"] = json!("low");
    assert!(a.act_now("session.update", effort).await.is_err());
    let mut change = json!({"session":sid,"permission":"read_only","accept_edits":false,"expected_mode":expected});
    assert!(b.act_now("session.update", change.clone()).await.is_err());
    for (key, value) in [
        ("instructions", json!("unexpected")),
        ("title", json!("unrelated")),
        ("model", before["model"].clone()),
        ("expected_mode", Value::Null),
    ] {
        let mut bad = change.clone();
        bad[key] = value;
        assert!(a.act_now("session.update", bad).await.is_err());
    }
    assert_eq!(act(&a, "session.update", change.clone()).await["permission"], "read_only");
    change["permission"] = json!("interactive");
    assert!(a.act_now("session.update", change.clone()).await.is_err());
    change["expected_mode"]["permission"] = json!("read_only");
    assert_eq!(act(&a, "session.update", change.clone()).await["permission"], "interactive");
    act(&b, "session.control", json!({"session":sid,"takeover":true})).await;
    assert!(
        a.act_now("session.update", json!({"session":sid,"model":before["model"],"expected_mode":expected}))
            .await
            .is_err()
    );
    assert_eq!(get(&b, "session.get", json!({"session":sid})).await["permission"], "interactive");
}

#[tokio::test]
async fn denied_choice_preserves_the_current_approval_scope() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |c| c.policy.profile = Profile::Interactive);
    let s = h.start(Mode::Standalone).await;
    let a = link(&s, "a", Role::Operator).await;
    let sid = id(&act(&a, "session.create", json!({"cwd":h.a()})).await);
    get(&a, "session.attach", json!({"session":sid,"mode":"interactive"})).await;
    let method = "session.auto_approve";
    let preview = act(&a, method, json!({"session":sid,"action":"preview"})).await;
    act(&a,method,json!({"session":sid,"action":"enable","token":preview["token"],"minutes":30,"cargo":false,"node":false,"reject":true})).await;
    let row = get(&a, "session.get", json!({"session":sid})).await;
    assert!(row["auto_approve"].is_object());
    let expected = json!({"model":row["model"],"permission":row["permission"],"accept_edits":row["accept_edits"],
        "planning":row["planning"],"auto_approve":true});
    let change = json!({"session":sid,"permission":"autonomous","accept_edits":false,"expected_mode":expected});
    assert!(a.act_now("session.update", change).await.is_err());
    assert!(get(&a, "session.get", json!({"session":sid})).await["auto_approve"].is_object());
    s.shutdown().await;
}

#[tokio::test]
async fn effort_requires_control_and_valid_levels() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let a = link(&s, "one", Role::Operator).await;
    let b = link(&s, "two", Role::Operator).await;
    let v = act(&a, "session.create", json!({"cwd":h.a(),"effort":"high"})).await;
    assert_eq!(v["effort"], "high");
    let sid = id(&v);
    get(&a, "session.attach", json!({"session":sid,"mode":"interactive"})).await;
    let update = |level: &str| json!({"session":sid,"effort":level});
    assert!(b.act("session.update", update("low")).await.is_err());
    assert!(a.act("session.update", update("invalid")).await.is_err());
    assert_eq!(get(&a, "session.get", json!({"session":sid})).await["effort"], "high");
    for level in ["low", "medium", "high", "xhigh"] {
        assert_eq!(act(&a, "session.update", update(level)).await["effort"], level);
    }
    assert_eq!(act(&a, "session.update", update("default")).await["effort"], Value::Null);
    assert!(a.act("session.create", json!({"cwd":h.a(),"effort":"invalid"})).await.is_err());
    assert!(a.act("task.submit", json!({"session":sid,"prompt":"x","effort":"invalid"})).await.is_err());
}

#[tokio::test]
async fn a_mode_reply_identifies_the_session_event_it_emitted() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "owner", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let snap = get(&l, "session.attach", json!({"session": sid, "mode": "interactive"})).await;
    let after = snap["seq"].as_i64().unwrap();
    let mut reply =
        act(&l, "session.update", json!({"session":sid,"permission":"interactive","accept_edits":true})).await;
    let received = events(&l.live().unwrap(), &sid, after, "session.updated").await;
    let event = received.last().unwrap();
    assert!(event.seq > after);
    assert_eq!(reply.as_object_mut().unwrap().remove("session_seq"), Some(json!(event.seq)));
    assert_eq!(healix_core::redact::redact_json(&reply), event.payload);
    s.shutdown().await;
}

#[tokio::test]
async fn admitting_work_invalidates_an_unused_approval_preview() {
    let h = Host::new(json!([{"when":"before","text":"done"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let owner = link(&s, "owner", Role::Operator).await;
    let sid = id(&act(&owner, "session.create", json!({"cwd":h.a()})).await);
    get(&owner, "session.attach", json!({"session":sid,"mode":"interactive"})).await;
    let method = "session.auto_approve";
    let preview = act(&owner, method, json!({"session":sid,"action":"preview"})).await;
    let task = act(&owner, "task.submit", json!({"session":sid,"prompt":"before"})).await;
    until(&owner, &id(&task), &["completed"]).await;
    let p = json!({"session":sid,"action":"enable","token":preview["token"],"cargo":false,"node":false,"minutes":0,"reject":true});
    assert!(owner.act(method, p).await.is_err());
    assert!(get(&owner, "session.get", json!({"session":sid})).await["auto_approve"].is_null());
    s.shutdown().await;
}

#[tokio::test]
async fn only_an_operator_can_release_an_isolated_session_after_a_complete_read() {
    let h = Host::new(json!([{"text": "hello"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let operator = link(&s, "operator", Role::Operator).await;
    let sid = id(&act(&operator, "session.create", json!({"cwd": h.a()})).await);
    let request = json!({"session": sid});
    let task = id(&act(&operator, "task.submit", json!({"session":sid,"prompt":"hi"})).await);
    until(&operator, &task, &["completed"]).await;
    operator.close();
    s.shutdown().await;
    // Simulate the database left behind after losing a daemon at a prompt.
    let db = &s.rt.db;
    db.exec("UPDATE agent_tasks SET state='waiting_for_approval', finished_at=NULL WHERE id=?1", [&task]).unwrap();
    let file =
        std::fs::read_dir(h.paths().database().with_file_name("sessions")).unwrap().next().unwrap().unwrap().path();
    let original = std::fs::read(&file).unwrap();
    let truncated = &original[..original.len() - 4];
    std::fs::write(&file, truncated).unwrap();
    drop(s);
    let s = h.start(Mode::Daemon).await;
    let operator = link(&s, "operator", Role::Operator).await;
    let observer = link(&s, "watcher", Role::Observer).await;
    let bad = get(&observer, "session.check", request.clone()).await;
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["issue"], "transcript_invalid");
    assert_eq!(bad["isolated"], true);
    assert_eq!(act(&operator, "session.recover", request.clone()).await["ok"], false);
    assert!(operator.act("session.restart", request.clone()).await.is_err());
    assert!(operator.act("task.resume", json!({"task":task,"id":task})).await.is_err());
    assert_eq!(std::fs::read(&file).unwrap(), truncated);
    std::fs::write(&file, &original).unwrap();
    assert_eq!(code_of(observer.act("session.recover", request.clone()).await), code::DENIED);
    let hold = get(&operator, "session.check", request.clone()).await;
    assert_eq!(hold["ok"], true);
    assert_eq!(hold["isolated"], true);
    assert!(operator.act("task.submit", json!({"session":sid,"prompt":"still blocked"})).await.is_err());
    assert_eq!(act(&operator, "session.recover", request.clone()).await["released"], true);
    assert_eq!(get(&operator, "session.check", request).await["isolated"], false);
    assert_eq!(s.task(&task).unwrap()["state"], "interrupted");
    assert_eq!(std::fs::read(&file).unwrap(), original);
    let next = id(&act(&operator, "task.submit", json!({"session":sid,"prompt":"now open"})).await);
    until(&operator, &next, &["completed"]).await;
}
