//! What a person does in a session besides prompting.
mod common;
use common::*;
use healix_client::Role;
use healix_core::config::Profile;
use healix_server::Mode;
use serde_json::json;

fn text(v: &serde_json::Value) -> String {
    v.to_string()
}

#[tokio::test]
async fn changes_are_taken_back_and_done_again() {
    let script = json!([
        {"when": "both", "step": 0, "tool_calls": [
            call("write", json!({"path": "new/한글.txt", "content": "one\n"})),
            call("read", json!({"path": "old.txt"}))]},
        {"when": "both", "step": 1, "tool_calls": [call("edit", json!({"path": "old.txt", "old": "a", "new": "b"}))]},
        {"when": "both", "step": 2, "tool_calls": [call("edit", json!({"path": "old.txt", "old": "b", "new": "c"}))]},
        {"when": "both", "step": 3, "text": "done"},
        {"when": "second", "step": 0, "tool_calls": [call("edit", json!({"path": "old.txt", "old": "c", "new": "d"}))]},
        {"when": "second", "step": 1, "text": "done"},
        {"when": "", "text": "ok"}
    ]);
    let h = Host::new(script, |c| c.policy.profile = Profile::Autonomous);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let old = h.a().join("old.txt");
    // Bytes that are not UTF-8 text come back as they were.
    std::fs::write(&old, b"\xef\xbb\xbfa\r\n").unwrap();
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await);
    let me = json!({"session": ses});
    assert!(l.act("session.undo", me.clone()).await.is_err());
    for p in ["both", "second"] {
        let t = act(&l, "task.submit", json!({"session": ses, "prompt": p})).await;
        let t = until(&l, &id(&t), &["completed", "waiting_for_approval"]).await;
        assert_eq!(t["state"], "completed", "{t}");
    }
    let new = h.a().join("new/한글.txt");
    let after = std::fs::read(&old).unwrap();
    let c = get(&l, "session.changes", me.clone()).await;
    assert_eq!(c.as_array().unwrap().len(), 2, "{c}");
    assert!(text(&c).contains("+d") && text(&c).contains("created"), "{c}");

    // One prompt at a time, the latest first.
    let u = act(&l, "session.undo", me.clone()).await;
    assert_eq!((u["prompt"].as_str(), u["files"].as_array().unwrap().len()), (Some("second"), 1));
    assert!(new.exists() && std::fs::read_to_string(&old).unwrap().contains('c'));
    // A file that somebody changed stops all of it.
    let ours = std::fs::read(&old).unwrap();
    std::fs::write(&old, "mine").unwrap();
    let e = l.act("session.undo", me.clone()).await.unwrap_err();
    assert!(e.message.contains("changed since") && new.exists(), "{e:?}");
    assert_eq!(std::fs::read(&old).unwrap(), b"mine");
    std::fs::write(&old, ours).unwrap();
    act(&l, "session.undo", me.clone()).await;
    assert_eq!((std::fs::read(&old).unwrap(), new.exists()), (b"\xef\xbb\xbfa\r\n".to_vec(), false));
    assert_eq!(get(&l, "session.changes", me.clone()).await, json!([]));

    act(&l, "session.redo", me.clone()).await;
    act(&l, "session.redo", me.clone()).await;
    assert_eq!((std::fs::read(&old).unwrap(), new.exists()), (after, true));
    assert!(l.act("session.redo", me.clone()).await.is_err());
    // The model is told.
    let said = text(&get(&l, "session.history", me.clone()).await);
    assert!(said.contains("the operator has undone changes of yours"), "{said}");
    s.shutdown().await;
}

#[tokio::test]
async fn a_person_runs_a_command_within_the_policy() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |c| c.shared.deny.push("Bash(git push:*)".into()));
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let run = async |c: &str| l.act("session.shell", json!({"session": ses, "command": c})).await;
    // Without quotes PowerShell writes two lines.
    let v = run("echo 'hello there'").await.unwrap();
    assert!(v["ok"] == true && v["text"].as_str().unwrap().contains("hello there"), "{v}");
    assert_eq!(run("exit 3").await.unwrap()["ok"], false);
    let said = text(&get(&l, "session.history", json!({"session": ses})).await);
    assert!(said.contains("<untrusted source=\\\"shell\\\">") && said.contains("hello there"), "{said}");
    assert!(run("git push origin main").await.unwrap_err().message.contains("not run"));
    let w = link(&s, "watcher", Role::Observer).await;
    assert!(w.act("session.shell", json!({"session": ses, "command": "echo x"})).await.is_err());

    // It can be interrupted.
    let slow = if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" };
    let start = std::time::Instant::now();
    let stop = async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        act(&l, "session.interrupt", json!({"session": ses})).await
    };
    let (r, i) = tokio::join!(run(slow), stop);
    assert!(i["shells"] == 1 && r.is_ok_and(|r| r["ok"] == false) && start.elapsed().as_secs() < 15);
    s.shutdown().await;
}

#[tokio::test]
async fn commands_of_a_project_are_prompts() {
    let h = Host::new(json!([]), |_| {});
    let dir = h.a().join(".claude/commands/git");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tidy.md"), "---\ndescription: Tidy\n---\nTidy $1, then stop.").unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let all = text(&get(&l, "command.list", json!({"session": ses})).await["commands"]);
    assert!(["git:tidy", "init", "review"].iter().all(|c| all.contains(c)), "{all}");
    let p = json!({"session": ses, "name": "git:tidy", "arguments": "'the log' x"});
    assert_eq!(get(&l, "command.expand", p).await["prompt"], "Tidy the log, then stop.");
    assert!(l.get("command.expand", json!({"session": ses, "name": "none"})).await.is_err());
    // Who only watches cannot have any directory read.
    let w = link(&s, "watcher", Role::Observer).await;
    assert!(w.get("command.list", json!({"workspace": h.a()})).await.is_err());
    assert!(w.get("mcp.list", json!({"session": ses})).await.is_ok());
    s.shutdown().await;
}
