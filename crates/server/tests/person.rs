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

#[tokio::test]
async fn a_person_goes_back_to_an_earlier_prompt() {
    let edit = |a: &str, b: &str| call("edit", json!({"path": "f.txt", "old": a, "new": b}));
    let script = json!([
        {"when": "first", "step": 0, "tool_calls": [call("write", json!({"path": "f.txt", "content": "a\n"}))]},
        {"when": "second", "step": 0, "tool_calls": [edit("a", "b"), call("write", json!({"path": "g.txt", "content": "g\n"})),
            call("task_create", json!({"title": "a plan"})), call("shell", json!({"command": "echo made > h.txt"}))]},
        {"when": "third", "step": 0, "tool_calls": [edit("b", "c")]},
        {"when": "blind", "step": 0, "tool_calls": [edit("c", "d")]},
        {"when": "slow", "step": 0, "text": "", "delay_ms": 20000, "tool_calls": []},
        {"when": "", "text": "done"}
    ]);
    let h = Host::new(script, |c| c.policy.profile = Profile::Autonomous);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await);
    let me = json!({"session": ses});
    let say = async |p: &str| {
        let t = act(&l, "task.submit", json!({"session": ses, "prompt": p})).await;
        let t = id(&t);
        if until(&l, &t, &["completed", "failed", "waiting_for_approval"]).await["state"] == "waiting_for_approval" {
            let a = get(&l, "approval.list", json!({})).await[0].clone();
            let yes = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
            act(&l, "approval.resolve", yes).await;
        }
        until(&l, &t, &["completed"]).await;
    };
    let point = async |p: &str| {
        let v = get(&l, "session.points", me.clone()).await["points"].clone();
        v.as_array().unwrap().iter().find(|x| x["prompt"] == p).unwrap_or_else(|| panic!("no {p} in {v}")).clone()
    };
    let go = async |p: &serde_json::Value, talk: bool, files: bool| {
        let p = json!({"session": ses, "point": p["point"], "conversation": talk, "files": files});
        l.act("session.rewind", p).await
    };
    let (f, g) = (h.a().join("f.txt"), h.a().join("g.txt"));
    let read = || std::fs::read_to_string(&f).unwrap();
    for p in ["first", "second", "third"] {
        say(p).await;
    }
    assert_eq!(read(), "c\n");
    let all = get(&l, "session.points", me.clone()).await["points"].clone();
    let files: Vec<_> = all.as_array().unwrap().iter().map(|p| p["files"].as_u64().unwrap()).collect();
    assert_eq!(files, [1, 2, 2], "newest first: {all}");
    let second = point("second").await;

    // Who only watches cannot, and nothing is half done.
    let w = link(&s, "watcher", Role::Observer).await;
    let p = json!({"session": ses, "point": second["point"], "conversation": true});
    assert!(w.act("session.rewind", p.clone()).await.is_err());
    act(&l, "session.attach", json!({"session": ses, "mode": "interactive"})).await;
    let other = link(&s, "other", Role::Operator).await;
    assert!(other.act("session.rewind", p).await.is_err(), "somebody else controls it");
    assert!(go(&second, false, false).await.is_err());
    assert!(go(&json!({"point": 0}), true, false).await.is_err());
    // A file that somebody changed stops all of it.
    std::fs::write(&f, "mine\n").unwrap();
    let e = go(&second, true, true).await.unwrap_err();
    assert!(e.message.contains("changed since") && g.exists(), "{e:?}");
    assert_eq!((read().as_str(), point("third").await["files"].as_u64()), ("mine\n", Some(1)));
    std::fs::write(&f, "c\n").unwrap();

    let v = go(&second, true, true).await.unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!((read().as_str(), g.exists()), ("a\n", false));
    assert!(h.a().join("h.txt").exists(), "what a command did stays");
    let said = text(&get(&l, "session.history", me.clone()).await);
    assert!(said.contains("first") && !said.contains("second"), "{said}");
    // The model knows what is left.
    assert!(said.contains("Files put back to how they were") && said.contains("echo made > h.txt"), "{said}");
    assert_eq!(get(&l, "session.get", me.clone()).await["steps"], json!([]));
    let e = text(&get(&l, "session.export", me.clone()).await);
    assert!(!e.contains("a plan"), "{e}");

    // Done again in the order in which it was made.
    // Both may have been undone within the same millisecond.
    let db = healix_storage::Db::open(&h.paths().database()).unwrap();
    db.exec("UPDATE file_changes SET undone='2026-01-01T00:00:00.000Z' WHERE undone IS NOT NULL", []).unwrap();
    act(&l, "session.redo", me.clone()).await;
    assert_eq!((read().as_str(), g.exists()), ("b\n", true));
    act(&l, "session.redo", me.clone()).await;
    assert_eq!(read(), "c\n");

    // Only the files, then only the conversation.
    say("read f.txt").await;
    let first = point("first").await;
    say("third").await; // Finds no "b" and changes nothing.
    go(&first, false, true).await.unwrap();
    assert!(!f.exists() && !g.exists());
    assert_eq!(point("first").await["files"], 0);
    act(&l, "session.redo", me.clone()).await;
    go(&point("first").await, true, false).await.unwrap();
    assert_eq!((read().as_str(), get(&l, "session.points", me.clone()).await), ("a\n", json!({"points": []})));
    let said = text(&get(&l, "session.history", me.clone()).await);
    assert!(said.contains("still changed"), "{said}");
    // It has to read a file again that it does not know any more.
    std::fs::write(&f, "c\n").unwrap();
    say("blind").await;
    assert_eq!(read(), "c\n");
    let said = text(&get(&l, "session.history", me.clone()).await);
    assert!(said.contains("was not read in this session"), "{said}");

    // Not while something runs.
    let t = act(&l, "task.submit", json!({"session": ses, "prompt": "slow"})).await;
    until(&l, &id(&t), &["running"]).await;
    let e = go(&point("blind").await, true, false).await.unwrap_err();
    assert!(e.message.contains("cancel it or wait"), "{e:?}");
    act(&l, "session.interrupt", me.clone()).await;
    s.shutdown().await;
}

#[tokio::test]
async fn work_that_was_interrupted_does_not_go_on_after_going_back() {
    let h = Host::new(json!([{"when": "", "text": "ok"}]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let mut tasks = vec![];
    for p in ["one", "two"] {
        let t = id(&act(&l, "task.submit", json!({"session": ses, "prompt": p})).await);
        until(&l, &t, &["completed"]).await;
        tasks.push(t);
    }
    // As after a crash during each of them.
    let db = healix_storage::Db::open(&h.paths().database()).unwrap();
    db.exec("UPDATE agent_tasks SET state='interrupted'", []).unwrap();
    let v = get(&l, "session.points", json!({"session": ses})).await["points"].clone();
    assert_eq!(v[0]["prompt"], "two");
    act(&l, "session.rewind", json!({"session": ses, "point": v[0]["point"], "conversation": true})).await;
    assert!(l.act("task.resume", json!({"id": tasks[1]})).await.is_err());
    act(&l, "task.resume", json!({"id": tasks[0]})).await;
    s.shutdown().await;
}

#[tokio::test]
async fn a_prompt_that_joined_running_work_is_a_point_of_its_own() {
    let script = json!([
        {"when": "long", "step": 0, "tool_calls": [call("write", json!({"path": "j.txt", "content": "1\n"}))]},
        {"when": "long", "step": 1, "delay_ms": 3000, "tool_calls": [call("read", json!({"path": "j.txt"}))]},
        {"when": "added", "step": 0, "tool_calls": [call("edit", json!({"path": "j.txt", "old": "1", "new": "2"}))]},
        {"when": "", "text": "done"}
    ]);
    let h = Host::new(script, |c| c.policy.profile = Profile::Autonomous);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await);
    let me = json!({"session": ses});
    let f = h.a().join("j.txt");
    let t = id(&act(&l, "task.submit", json!({"session": ses, "prompt": "long"})).await);
    // Until the first call has its result, and then into the slow second request.
    while get(&l, "session.history", me.clone()).await.as_array().unwrap().len() < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    act(&l, "task.submit", json!({"session": ses, "prompt": "added", "join": true})).await;
    until(&l, &t, &["completed"]).await;
    let read = || std::fs::read_to_string(&f).unwrap();
    assert_eq!(read(), "2\n");
    let p = get(&l, "session.points", me.clone()).await["points"].clone();
    assert_eq!((&p[0]["prompt"], &p[0]["files"], &p[1]["prompt"]), (&json!("added"), &json!(1), &json!("long")), "{p}");
    let back = json!({"session": ses, "point": p[0]["point"], "conversation": true, "files": true});
    act(&l, "session.rewind", back).await;
    assert_eq!(read(), "1\n");
    // The call before it still has its result.
    let v = get(&l, "session.history", me.clone()).await;
    let roles: Vec<&str> = v.as_array().unwrap().iter().map(|m| m["message"]["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "tool", "assistant", "tool", "user"], "{v}");
    // The rest of the same work, then all of it again.
    act(&l, "session.undo", me.clone()).await;
    assert!(!f.exists());
    act(&l, "session.redo", me.clone()).await;
    assert_eq!(read(), "2\n");
    s.shutdown().await;
}
