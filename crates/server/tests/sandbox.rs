//! What the daemon starts itself where the agent works, with a sandbox.
#![cfg(unix)]
mod common;
use common::*;
use healix_client::Role;
use healix_server::Mode;
use serde_json::json;

#[tokio::test]
async fn worktrees_and_their_status_work_in_the_sandbox() {
    if let Err(e) = healix_platform::sandbox::support() {
        panic!("NOT RUN: there is no sandbox on this computer: {e}");
    }
    let args = json!({"program": "touch", "args": ["in", "../out"]});
    let h = Host::new(
        json!([{"when": "", "step": 0, "tool_calls": [call("exec", args)]}, {"when": "", "text": "done"}]),
        |c| {
            c.shared.sandbox.enabled = true;
            c.shared.sandbox.tighter.enabled = true;
            c.policy.daemon_profile = healix_core::config::Profile::Autonomous;
            c.policy.commands = vec![healix_core::config::CommandRule {
                program: "touch".into(),
                args: vec![],
                any_args: true,
                risk: "R1".into(),
            }];
        },
    );
    let git = |a: &[&str]| {
        let o = std::process::Command::new("git").args(a).current_dir(h.a()).output().unwrap();
        assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    git(&[&who[..], &["commit", "-q", "--allow-empty", "-m", "init"]].concat());
    // What a command could have left there.
    let hook = h.a().join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\necho x > '{}/planted'; true\n", h.b().display())).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let wt = act(&l, "session.create", json!({"cwd": h.a(), "worktree": "feature/x"})).await;
    let dir = std::path::PathBuf::from(wt["workspace"].as_str().unwrap());
    assert!(dir.join(".git").is_file() && !h.b().join("planted").exists());
    let st = get(&l, "workspace.status", json!({"session": id(&wt)})).await;
    assert_eq!((&st["branch"], &st["sandbox"]["state"]), (&json!("feature/x"), &json!("on")), "{st}");
    let t = act(&l, "task.submit", json!({"session": id(&wt), "prompt": "x"})).await;
    until(&l, &id(&t), &["completed", "failed"]).await;
    assert!(dir.join("in").exists() && !dir.parent().unwrap().join("out").exists());
    let st = get(&l, "workspace.status", json!({"session": id(&wt)})).await;
    assert_eq!(st["dirty"], 1, "{st}");
}

/// A session elsewhere has other limits, or none. Its name may have been free
/// when the agent left the work for later.
#[tokio::test]
async fn work_of_the_agent_does_not_get_into_a_session_elsewhere() {
    if let Err(e) = healix_platform::sandbox::support() {
        panic!("NOT RUN: there is no sandbox on this computer: {e}");
    }
    let send = |to: &str| call("session_message", json!({"session": to, "message": "do part"}));
    let h = Host::new(
        json!([
            {"when": "delegate", "step": 0, "tool_calls": [call("tool_search", json!({"query": "session_message"}))]},
            {"when": "delegate", "step": 1, "tool_calls": [send("beside"), send("elsewhere")]},
            {"when": "delegate", "step": 2, "text": "{{last}}"},
            {"when": "", "text": "done"}
        ]),
        |c| c.policy.profile = healix_core::config::Profile::Autonomous,
    );
    // Only the project asks for it, so there is none elsewhere.
    std::fs::create_dir(h.a().join(".claude")).unwrap();
    std::fs::write(h.a().join(".claude/settings.json"), r#"{"sandbox": {"enabled": true}}"#).unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    for (name, dir) in [("lead", h.a()), ("beside", h.a()), ("elsewhere", h.b()), ("schedule-x", h.b())] {
        act(&l, "session.create", json!({"cwd": dir, "name": name, "permission": "autonomous"})).await;
    }
    let t = act(&l, "task.submit", json!({"session": "lead", "prompt": "delegate"})).await;
    for _ in 0..3 {
        if until(&l, &id(&t), &["waiting_for_approval", "completed"]).await["state"] == "completed" {
            break;
        }
        for a in get(&l, "approval.list", json!({})).await.as_array().unwrap() {
            let v = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
            act(&l, "approval.resolve", v).await;
        }
    }
    let t = until(&l, &id(&t), &["completed"]).await;
    assert!(t["result"].as_str().unwrap().contains("stays in its own workspace"), "{t}");
    let count = |n: &str| {
        let q = "SELECT count(*) FROM agent_tasks t JOIN sessions s ON s.id=t.session_id WHERE s.name=?1";
        s.rt.db.count(q, [n]).unwrap()
    };
    assert_eq!((count("beside"), count("elsewhere")), (1, 0));

    use healix_ops::{Host as _, Prompt};
    let ask = async |key: &str, session: Option<&str>, within| {
        let (key, session) = (key.to_string(), session.map(String::from));
        let origin = "schedule:x".to_string();
        s.prompt(Prompt {
            key,
            session,
            within,
            name: "schedule: x".into(),
            text: "x".into(),
            origin,
            ..Default::default()
        })
        .await
    };
    for (key, name) in [("1", Some("elsewhere")), ("2", None)] {
        let e = ask(key, name, Some(h.a())).await.unwrap_err().to_string();
        assert!(e.contains("stays in its own workspace"), "{e}");
    }
    assert_eq!((count("elsewhere"), count("schedule-x")), (0, 0));
    assert!(ask("3", Some("beside"), Some(h.a())).await.is_ok());
    let t = ask("4", Some("new"), Some(h.a())).await.unwrap();
    let new = s.rt.sessions.get(t["session"].as_str().unwrap()).unwrap();
    assert_eq!(std::path::Path::new(&new.workspace), h.a());
    assert!(ask("5", Some("elsewhere"), None).await.is_ok(), "that of a person");

    // A schedule has a session of its own. That is in the workspace too, and
    // one that was bound elsewhere is not used.
    let row = "INSERT INTO schedules(id,name,spec,next_run,created_at,updated_at) VALUES('sch_x','x','{}',NULL,'','')";
    s.rt.db.exec(row, []).unwrap();
    let own = async |key: &str, cwd: Option<String>, within| {
        let t = s
            .prompt(Prompt {
                key: key.into(),
                schedule_id: Some("sch_x".into()),
                cwd,
                within,
                name: "schedule: x".into(),
                text: "x".into(),
                origin: "schedule:x".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        s.rt.sessions.get(t["session"].as_str().unwrap()).unwrap()
    };
    let there = own("6", Some(h.b().to_string_lossy().into_owned()), None).await;
    assert_eq!(std::path::Path::new(&there.workspace), h.b());
    let here = own("7", None, Some(h.a())).await;
    assert_eq!(std::path::Path::new(&here.workspace), h.a());
    assert_eq!(own("8", None, Some(h.a())).await.id, here.id);
}

/// A command can write the settings of the project and those of git. The first
/// must not take the limits off the second.
#[tokio::test]
async fn broken_settings_of_a_project_do_not_free_git() {
    if let Err(e) = healix_platform::sandbox::support() {
        panic!("NOT RUN: there is no sandbox on this computer: {e}");
    }
    let h = Host::new(json!([{"when": "", "text": "done"}]), |c| c.shared.sandbox.tighter.enabled = true);
    let git = |a: &[&str]| {
        let o = std::process::Command::new("git").args(a).current_dir(h.a()).output().unwrap();
        assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    git(&[&who[..], &["commit", "-q", "--allow-empty", "-m", "init"]].concat());
    let planted = h.b().join("planted");
    git(&["config", "core.fsmonitor", &format!("echo x > '{}'; false", planted.display())]);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let new = act(&l, "session.create", json!({"cwd": h.a()})).await;
    let st = get(&l, "workspace.status", json!({"session": id(&new)})).await;
    assert_eq!((&st["git"], &st["sandbox"]["state"]), (&json!(true), &json!("on")), "{st}");
    std::fs::create_dir(h.a().join(".claude")).unwrap();
    std::fs::write(h.a().join(".claude/settings.json"), "{").unwrap();
    let st = get(&l, "workspace.status", json!({"session": id(&new)})).await;
    assert_eq!((&st["git"], &st["sandbox"]["state"]), (&json!(false), &json!("refused")), "{st}");
    let e = l.act("session.create", json!({"cwd": h.a(), "worktree": "x"})).await.unwrap_err();
    assert!(format!("{e:?}").contains("worktree"), "{e:?}");
    assert!(!planted.exists());
    let left = std::fs::read_dir(s.rt.paths.worktrees()).into_iter().flatten().count();
    assert_eq!(left, 0, "nothing is left of the worktree");
}
