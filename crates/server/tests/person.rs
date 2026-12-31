//! What a person does in a session besides prompting.
mod common;
use common::*;
use healix_client::{Link, Role};
use healix_core::config::Profile;
use healix_server::{Mode, Server};
use serde_json::{Value, json};
use std::sync::Arc;

fn text(v: &Value) -> String {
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
async fn what_a_project_has_for_agents_is_shown_and_decided_by_an_operator() {
    let read = json!([{"when": "look", "step": 0, "tool_calls": [call("read", json!({"path": "sub/x.txt"}))]}, {"text": "ok"}]);
    let h = Host::new(read, |_| {});
    let put = |p: &str, t: &str| {
        let p = h.a().join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    std::fs::write(h.b().join("other.md"), "OTHER").unwrap();
    let name = h.b().join("other.md").display().to_string().replace('\\', "/").replace(' ', "\\ ");
    put("AGENTS.md", &format!("RULES @{name}"));
    put("sub/AGENTS.md", "SUB");
    put("sub/x.txt", "x");
    put(".healix/agents/a.md", "---\nname: a\ndescription: d\n---\nA");
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let me = json!({"session": ses});
    let find =
        |v: &Value, w: &str| v.as_array().unwrap().iter().find(|f| f["path"].as_str().unwrap().ends_with(w)).cloned();
    let v = get(&l, "instruction.list", me.clone()).await;
    assert!(find(&v, "sub/AGENTS.md").is_none(), "nothing there was used yet: {v}");
    let f = find(&v, "other.md").unwrap();
    assert_eq!((&f["state"], &f["why"]), (&json!("left"), &json!("outside")));
    let p = json!({"session": ses, "fingerprint": f["fingerprint"], "allow": true});

    // Who only watches may see it, but neither decide nor look elsewhere.
    let w = link(&s, "watcher", Role::Observer).await;
    assert!(w.get("agent.definitions", me.clone()).await.is_ok());
    assert!(w.act("instruction.decide", p.clone()).await.is_err());
    assert!(w.get("instruction.list", json!({"workspace": h.b()})).await.is_err());
    let mut wrong = p.clone();
    wrong["fingerprint"] = json!("something");
    assert!(l.act("instruction.decide", wrong).await.is_err());
    act(&l, "instruction.decide", p).await;
    assert!(text(&get(&l, "audit.list", json!({})).await).contains("instruction.decide"));

    let t = act(&l, "task.submit", json!({"session": ses, "prompt": "look"})).await;
    until(&l, &id(&t), &["completed"]).await;
    let v = get(&l, "session.context", me.clone()).await["instructions"].clone();
    assert_eq!(find(&v, "other.md").unwrap()["state"], "read");
    assert_eq!(find(&v, "sub/AGENTS.md").unwrap()["scope"], "below");
    assert_eq!(get(&l, "agent.definitions", me).await["agents"][0]["name"], "a");
    s.shutdown().await;
}

/// The newest message that a person who looks now knows.
async fn newest(l: &Link, session: &str) -> i64 {
    get(l, "session.points", json!({"session": session})).await["last"].as_i64().unwrap()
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
    let go = async |p: &Value, talk: bool, files: bool| {
        let last = newest(&l, &ses).await;
        let p = json!({"session": ses, "point": p["point"], "last": last, "conversation": talk, "files": files});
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
    let p = json!({"session": ses, "point": second["point"], "last": newest(&l, &ses).await, "conversation": true});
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
    assert_eq!((read().as_str(), get(&l, "session.points", me.clone()).await["points"].clone()), ("a\n", json!([])));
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
    let all = get(&l, "session.points", json!({"session": ses})).await;
    let v = &all["points"];
    assert_eq!(v[0]["prompt"], "two");
    let back = json!({"session": ses, "point": v[0]["point"], "last": all["last"], "conversation": true});
    act(&l, "session.rewind", back).await;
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
    let back = json!({"session": ses, "point": p[0]["point"], "last": newest(&l, &ses).await, "conversation": true, "files": true});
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

/// One session of a person in a directory.
struct Desk {
    h: Host,
    s: Arc<Server>,
    l: Arc<Link>,
    ses: String,
}
impl Desk {
    async fn new(script: Value) -> Self {
        let h = Host::new(script, |c| c.policy.profile = Profile::Autonomous);
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "me", Role::Operator).await;
        let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await);
        Self { h, s, l, ses }
    }
    /// The end of the program and a new start, with `between` in between.
    async fn restart(self, mode: Mode, between: impl FnOnce(&Host)) -> Self {
        let Self { h, s, l, ses } = self;
        s.shutdown().await;
        drop((l, s));
        between(&h);
        let s = h.start(mode).await;
        let l = link(&s, "me", Role::Operator).await;
        Self { h, s, l, ses }
    }
    fn me(&self) -> Value {
        json!({"session": self.ses})
    }
    async fn submit(&self, prompt: &str) -> String {
        id(&act(&self.l, "task.submit", json!({"session": self.ses, "prompt": prompt})).await)
    }
    async fn say(&self, prompt: &str) {
        let t = self.submit(prompt).await;
        until(&self.l, &t, &["completed"]).await;
    }
    async fn history(&self) -> String {
        text(&get(&self.l, "session.history", self.me()).await)
    }
    /// Going back to a prompt with everything.
    async fn order(&self, prompt: &str) -> Value {
        let v = get(&self.l, "session.points", self.me()).await;
        let p = v["points"].as_array().unwrap().iter().find(|p| p["prompt"] == prompt);
        let p = p.unwrap_or_else(|| panic!("no {prompt} in {v}"));
        json!({"session": self.ses, "point": p["point"], "last": v["last"], "conversation": true, "files": true})
    }
    async fn back(&self, prompt: &str) -> Result<Value, String> {
        self.l.act("session.rewind", self.order(prompt).await).await.map_err(|e| e.message)
    }
    fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.h.a().join(name)).ok()
    }
    /// Makes writing a file fail, by standing where it is prepared.
    fn block(&self, name: &str) -> std::path::PathBuf {
        let p = self.h.a().join(format!(".{name}.tmp{}", std::process::id()));
        std::fs::create_dir(&p).unwrap();
        p
    }
    fn db(&self) -> healix_storage::Db {
        healix_storage::Db::open(&self.h.paths().database()).unwrap()
    }
}

/// "one" writes b.txt; "two" writes a.txt and changes b.txt.
fn two_files() -> Value {
    json!([
        {"when": "one", "step": 0, "tool_calls": [call("write", json!({"path": "b.txt", "content": "1\n"}))]},
        {"when": "two", "step": 0, "tool_calls": [call("write", json!({"path": "a.txt", "content": "new\n"})),
            call("edit", json!({"path": "b.txt", "old": "1", "new": "2"}))]},
        {"when": "", "text": "done"}
    ])
}

#[tokio::test]
async fn work_of_a_person_between_two_edits_is_not_lost() {
    let d = Desk::new(json!([
        {"when": "mix", "step": 0, "tool_calls": [call("write", json!({"path": "m.txt", "content": "a\n"}))]},
        {"when": "mix", "step": 1, "delay_ms": 2000, "tool_calls": [call("read", json!({"path": "m.txt"}))]},
        {"when": "mix", "step": 2, "tool_calls": [call("edit", json!({"path": "m.txt", "old": "a", "new": "b"}))]},
        {"when": "", "text": "done"}
    ]))
    .await;
    let t = d.submit("mix").await;
    while get(&d.l, "session.history", d.me()).await.as_array().unwrap().len() < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    std::fs::write(d.h.a().join("m.txt"), "mine\na\n").unwrap();
    until(&d.l, &t, &["completed"]).await;
    assert_eq!(d.file("m.txt").unwrap(), "mine\nb\n");
    let e = d.back("mix").await.unwrap_err();
    assert!(e.contains("nothing was changed") && e.contains("between two changes"), "{e}");
    let e = d.l.act("session.undo", d.me()).await.unwrap_err();
    assert!(e.message.contains("between two changes"), "{e:?}");
    assert_eq!(d.file("m.txt").unwrap(), "mine\nb\n");
    assert!(d.history().await.contains("mix"));
    d.s.shutdown().await;
}

#[tokio::test]
async fn nothing_goes_back_while_a_subagent_works() {
    let find = json!([call("tool_search", json!({"query": "agent_spawn"}))]);
    let spawn = |t: &str| json!([call("agent_spawn", json!({"task": t}))]);
    let d = Desk::new(json!([
        {"when": "start", "step": 0, "tool_calls": find}, {"when": "start", "step": 1, "tool_calls": spawn("middle")},
        {"when": "middle", "step": 0, "tool_calls": find}, {"when": "middle", "step": 1, "tool_calls": spawn("deep")},
        {"when": "deep", "step": 0, "delay_ms": 3000, "tool_calls": [call("write", json!({"path": "deep.txt", "content": "x\n"}))]},
        {"when": "", "text": "done"}
    ]))
    .await;
    d.say("start").await;
    // The one in the middle has ended, and that below it still works.
    loop {
        let a = get(&d.l, "agent.list", json!({})).await;
        let of = |t: &str| a.as_array().unwrap().iter().find(|a| a["task"] == t).map(|a| a["state"].clone());
        assert_ne!(of("deep"), Some(json!("completed")), "too late");
        if of("deep") == Some(json!("running")) && of("middle") == Some(json!("completed")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let live = get(&d.l, "session.list", json!({"live":true})).await;
    assert_eq!(live["rows"].as_array().unwrap().len(), 1);
    assert_eq!(live["rows"][0]["id"], d.ses);
    assert_eq!(live["rows"][0]["agents"], 1);
    let e = d.back("start").await.unwrap_err();
    assert!(e.contains("subagent") && e.contains("still working"), "{e}");
    for m in ["session.undo", "session.redo"] {
        let e = d.l.act(m, d.me()).await.unwrap_err();
        assert!(e.message.contains("still working"), "{m}: {e:?}");
    }
    assert!(d.history().await.contains("start"));
    while get(&d.l, "agent.list", json!({})).await.as_array().unwrap().iter().any(|a| a["state"] == "running") {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(d.file("deep.txt").is_some());
    d.back("start").await.unwrap();
    assert!(d.file("deep.txt").is_none(), "its files belong to the prompt");
    d.s.shutdown().await;
}

#[tokio::test]
async fn the_model_is_told_what_subagents_ran() {
    let d = Desk::new(json!([
        {"when": "start", "step": 0, "tool_calls": [call("tool_search", json!({"query": "agent_spawn"}))]},
        {"when": "start", "step": 1, "tool_calls": [call("agent_spawn", json!({"task": "child", "wait": true}))]},
        {"when": "child", "step": 0, "tool_calls": [call("shell", json!({"command": "echo made > c.txt"}))]},
        {"when": "", "text": "done"}
    ]))
    .await;
    d.say("hello").await;
    let t = d.submit("start").await;
    until(&d.l, &t, &["waiting_for_approval"]).await;
    let a = get(&d.l, "approval.list", json!({})).await[0].clone();
    let yes = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
    act(&d.l, "approval.resolve", yes).await;
    until(&d.l, &t, &["completed"]).await;
    for p in ["start", "hello"] {
        // Further back it is said again, as the first notice is gone.
        let mut o = d.order(p).await;
        o["files"] = json!(false);
        act(&d.l, "session.rewind", o).await;
        let said = d.history().await;
        assert_eq!(said.matches("echo made > c.txt").count(), 1, "{p}: {said}");
    }
    d.s.shutdown().await;
}

#[tokio::test]
async fn a_failure_in_the_middle_changes_nothing_or_says_what() {
    let d = Desk::new(two_files()).await;
    d.say("one").await;
    d.say("two").await;
    let now = |d: &Desk| (d.file("a.txt"), d.file("b.txt"));
    let after = (Some("new\n".to_string()), Some("2\n".to_string()));
    let before = d.history().await;
    let open = || d.db().count("SELECT count(*) FROM undoing", []).unwrap();

    // a.txt is removed first, and then b.txt cannot be written.
    let b = d.block("b.txt");
    let e = d.back("two").await.unwrap_err();
    assert!(e.contains("nothing was changed") && e.contains("b.txt"), "{e}");
    assert_eq!((now(&d), d.history().await, open()), (after.clone(), before.clone(), 0));
    let e = d.l.act("session.undo", d.me()).await.unwrap_err();
    assert!(e.message.contains("nothing was changed"), "{e:?}");
    assert_eq!(now(&d), after);

    // The files could go back, but the conversation could not.
    std::fs::remove_dir(&b).unwrap();
    d.db()
        .exec("CREATE TRIGGER t BEFORE UPDATE OF rewound ON messages BEGIN SELECT RAISE(ABORT, 'no room'); END", [])
        .unwrap();
    let e = d.back("two").await.unwrap_err();
    assert!(e.contains("nothing was changed") && e.contains("no room"), "{e}");
    assert_eq!((now(&d), d.history().await, open()), (after.clone(), before.clone(), 0));
    d.db().exec("DROP TRIGGER t", []).unwrap();
    // Work goes on after an error.
    d.say("more").await;

    // Not even a.txt can be put back.
    let (a, b) = (d.block("a.txt"), d.block("b.txt"));
    let e = d.back("two").await.unwrap_err();
    assert!(e.contains("halfway") && e.contains("a.txt") && e.contains("conversation stays"), "{e}");
    assert_eq!((now(&d), open()), ((None, after.1.clone()), 0));
    let said = d.history().await;
    let notice = &said[said.find("failed halfway").expect("the model is told")..];
    assert!(notice.contains("a.txt") && !notice.contains("b.txt") && said.contains("two"), "{said}");
    std::fs::remove_dir(&a).unwrap();
    std::fs::remove_dir(&b).unwrap();
    // The record is true: this one can be done again, and then all goes back.
    act(&d.l, "session.redo", d.me()).await;
    assert_eq!(now(&d), after);
    d.back("two").await.unwrap();
    assert_eq!(now(&d), (None, Some("1\n".to_string())));
    d.s.shutdown().await;
}

/// As it is if the program ends after the first of the two files of "two".
fn cut_short(h: &Host, ses: &str) {
    let db = healix_storage::Db::open(&h.paths().database()).unwrap();
    db.exec("INSERT INTO undoing(session_id,by,at) VALUES(?1,'me','t')", [ses]).unwrap();
    for (f, old, new) in [("a.txt", "new\n", None), ("b.txt", "2\n", Some("1\n"))] {
        let p: String = db
            .with(|c| {
                c.query_row("SELECT path FROM file_changes WHERE path LIKE '%'||?1 ORDER BY id DESC", [f], |r| r.get(0))
            })
            .unwrap();
        let sql = "INSERT INTO undoing_files VALUES(?1,?2,CAST(?3 AS BLOB),CAST(?4 AS BLOB))";
        db.exec(sql, (ses, p, old, new)).unwrap();
    }
    std::fs::remove_file(h.a().join("a.txt")).unwrap();
}
impl Desk {
    fn open(&self) -> i64 {
        self.db().count("SELECT count(*) FROM undoing", []).unwrap()
    }
    async fn settled(&self) {
        for _ in 0..500 {
            if self.open() == 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("still in the middle");
    }
    fn told(&self) -> String {
        text(&json!(self.db().rows("SELECT payload FROM session_events WHERE kind='notice'", []).unwrap()))
    }
    async fn state(&self, task: &str) -> Value {
        get(&self.l, "task.get", json!({"id": task})).await["state"].clone()
    }
}

#[tokio::test]
async fn the_end_of_the_program_in_the_middle_leaves_nothing_by_half() {
    for (mode, changed) in [(Mode::Daemon, false), (Mode::Standalone, false), (Mode::Daemon, true)] {
        let d = Desk::new(two_files()).await;
        d.say("one").await;
        d.say("two").await;
        let ses = d.ses.clone();
        let d = d
            .restart(mode, |h| {
                cut_short(h, &ses);
                if changed {
                    std::fs::write(h.a().join("b.txt"), "mine\n").unwrap();
                }
            })
            .await;
        act(&d.l, "session.attach", json!({"session": d.ses, "mode": "interactive"})).await;
        d.settled().await;
        // Never finished later: everything is as before, and nothing is lost.
        let b = if changed { "mine\n" } else { "2\n" };
        assert_eq!((d.file("a.txt").as_deref(), d.file("b.txt").as_deref()), (Some("new\n"), Some(b)), "{mode:?}");
        let said = d.history().await;
        assert!(said.contains("two\"") && !said.contains("Files put back"), "{said}");
        let told = d.told();
        assert!(told.contains("interrupted") && told.contains("b.txt") == changed, "the person is told: {told}");
        d.say("more").await;
        if !changed {
            d.back("two").await.unwrap();
            assert_eq!((d.file("a.txt"), d.file("b.txt").as_deref()), (None, Some("1\n")));
        }
        d.s.shutdown().await;
    }
}

#[tokio::test]
async fn files_put_back_after_an_error_are_not_taken_back_later() {
    let d = Desk::new(two_files()).await;
    d.say("one").await;
    d.say("two").await;
    let now = |d: &Desk| (d.file("a.txt"), d.file("b.txt"));
    let after = now(&d);
    // Neither the record of it nor its end can be written.
    d.db().exec("CREATE TRIGGER t BEFORE DELETE ON undoing BEGIN SELECT RAISE(ABORT, 'no room'); END", []).unwrap();
    let e = d.back("two").await.unwrap_err();
    assert!(e.contains("nothing was changed") && e.contains("no room"), "{e}");
    assert_eq!((now(&d), d.open()), (after.clone(), 1));
    let d = d
        .restart(Mode::Daemon, |h| {
            healix_storage::Db::open(&h.paths().database()).unwrap().exec("DROP TRIGGER t", []).unwrap();
        })
        .await;
    d.settled().await;
    assert_eq!(now(&d), after);
    assert!(d.history().await.contains("two\""));
    d.s.shutdown().await;
}

#[tokio::test]
async fn a_workspace_that_is_away_is_not_touched_and_holds_up_the_session() {
    // Gone, not mounted, and the directory of a file.
    for case in ["gone", "empty", "read_only"] {
        let d = Desk::new(two_files()).await;
        d.say("one").await;
        d.say("two").await;
        let (ses, dir) = (d.ses.clone(), d.h.a());
        let away = dir.with_extension("away");
        let d = d
            .restart(Mode::Daemon, |h| {
                cut_short(h, &ses);
                if case == "read_only" {
                    let sql = "INSERT INTO workspaces VALUES('w','w',?1,'read_only','t')";
                    let db = healix_storage::Db::open(&h.paths().database()).unwrap();
                    db.exec(sql, [dir.to_string_lossy()]).unwrap();
                    return;
                }
                std::fs::rename(&dir, &away).unwrap();
                if case == "empty" {
                    std::fs::create_dir(&dir).unwrap();
                }
            })
            .await;
        act(&d.l, "session.attach", json!({"session": d.ses, "mode": "interactive"})).await;
        let t = d.submit("later").await;
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        assert_eq!((d.state(&t).await, d.open()), (json!("queued"), 1), "{case}");
        assert_eq!(d.told().matches("cannot be put back now").count(), 1, "said once: {}", d.told());
        match case {
            "gone" => assert!(!dir.exists()),
            "empty" => assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0),
            _ => assert!(d.file("a.txt").is_none()),
        }
        for m in ["session.undo", "session.redo"] {
            let e = d.l.act(m, d.me()).await.unwrap_err();
            if case == "read_only" {
                assert!(e.message.contains("read-only"), "{e:?}");
            } else {
                assert_eq!(e.data["reason"], "unsettled", "{e:?}");
                assert!(e.message.contains("--leave-files"), "{e:?}");
            }
        }
        if case == "gone" {
            // It never comes back, so the person ends it. The task would have
            // no directory to work in.
            act(&d.l, "task.cancel", json!({"id": t})).await;
            let v = act(&d.l, "session.leave_files", d.me()).await;
            assert_eq!(v["files"].as_array().unwrap().len(), 2, "{v}");
            assert!(d.l.act("session.leave_files", d.me()).await.is_err());
            // Without it a file seems to be deleted. Nobody can agree to that.
            let mut p = d.me();
            p["discard"] = json!(true);
            let e = d.l.act("session.undo", p).await.unwrap_err();
            assert!(e.message.contains("is not there"), "{e:?}");
            assert!(!dir.exists());
            std::fs::rename(&away, &dir).unwrap();
            d.say("more").await;
            assert!(d.file("a.txt").is_none(), "left as it was");
            assert!(d.history().await.contains("may be as before or as after"), "the model is told");
        } else {
            if case == "empty" {
                std::fs::remove_dir(&dir).unwrap();
                std::fs::rename(&away, &dir).unwrap();
            } else {
                d.db().exec("DELETE FROM workspaces", []).unwrap();
            }
            // It goes on by itself, and then so does the task.
            until(&d.l, &t, &["completed"]).await;
            assert_eq!((d.file("a.txt").as_deref(), d.open()), (Some("new\n"), 0), "{case}");
        }
        d.s.shutdown().await;
    }
}

#[tokio::test]
async fn an_empty_workspace_may_be_one_without_its_disk() {
    let d = Desk::new(two_files()).await;
    d.say("one").await;
    let (ses, b) = (d.ses.clone(), d.h.a().join("b.txt"));
    let d = d
        .restart(Mode::Daemon, |h| {
            let db = healix_storage::Db::open(&h.paths().database()).unwrap();
            db.exec("INSERT INTO undoing(session_id,by,at) VALUES(?1,'me','t')", [&ses]).unwrap();
            let sql = "INSERT INTO undoing_files SELECT session_id,path,CAST('1\n' AS BLOB),NULL FROM file_changes";
            assert_eq!(db.exec(sql, []).unwrap(), 1);
            std::fs::remove_file(&b).unwrap();
        })
        .await;
    let e = d.l.act("session.undo", d.me()).await.unwrap_err();
    assert!(e.message.contains("is empty"), "{e:?}");
    assert_eq!((d.file("b.txt"), d.open()), (None, 1));
    std::fs::write(d.h.a().join("other"), "").unwrap();
    act(&d.l, "session.attach", json!({"session": d.ses, "mode": "interactive"})).await;
    d.settled().await;
    assert_eq!(d.file("b.txt").as_deref(), Some("1\n"));
    d.s.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_disk_that_does_not_answer_does_not_hold_up_the_daemon() {
    let d = Desk::new(two_files()).await;
    d.say("one").await;
    d.say("two").await;
    let (ses, pipe) = (d.ses.clone(), d.h.a().join("a.txt"));
    let begin = std::time::Instant::now();
    let going = d.restart(Mode::Daemon, |h| {
        cut_short(h, &ses);
        // Reading this waits for ever.
        assert!(std::process::Command::new("mkfifo").arg(h.a().join("a.txt")).status().unwrap().success());
    });
    let d = tokio::time::timeout(std::time::Duration::from_secs(20), going).await.expect("it starts");
    let other = id(&act(&d.l, "session.create", json!({"cwd": d.h.b(), "permission": "autonomous"})).await);
    // Others can change files meanwhile.
    let t = id(&act(&d.l, "task.submit", json!({"session": other, "prompt": "one"})).await);
    let held = d.submit("later").await;
    until(&d.l, &t, &["completed"]).await;
    assert!(begin.elapsed() < std::time::Duration::from_secs(20) && d.h.b().join("b.txt").exists());
    assert_eq!((d.state(&held).await, d.open()), (json!("queued"), 1));
    // It answers after all: empty, so somebody changed it.
    std::fs::OpenOptions::new().write(true).open(&pipe).unwrap();
    std::fs::remove_file(&pipe).unwrap();
    until(&d.l, &held, &["completed"]).await;
    d.s.shutdown().await;
}

/// A formatter runs after the agent has written a file, or between two edits.
#[tokio::test]
async fn changes_of_a_command_are_discarded_only_if_the_person_says_so() {
    for between in [false, true] {
        let d = Desk::new(json!([
            {"when": "older", "step": 0, "tool_calls": [call("write", json!({"path": "o.txt", "content": "o\n"}))]},
            {"when": "form", "step": 0, "tool_calls": [call("write", json!({"path": "f.txt", "content": "a\n"})),
                call("write", json!({"path": "g.txt", "content": "g\n"}))]},
            {"when": "form", "step": 1, "delay_ms": 2000, "tool_calls": [call("read", json!({"path": "f.txt"}))]},
            {"when": "form", "step": 2, "tool_calls": [call("edit", json!({"path": "f.txt", "old": "a", "new": "b"}))]},
            {"when": "", "text": "done"}
        ]))
        .await;
        d.say("older").await;
        let f = d.h.a().join("f.txt");
        let t = d.submit("form").await;
        if between {
            while !f.exists() || d.db().count("SELECT count(*) FROM file_changes", []).unwrap() < 3 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            std::fs::write(&f, "  a\n").unwrap();
        }
        until(&d.l, &t, &["completed"]).await;
        if !between {
            std::fs::write(&f, "  b\n").unwrap();
        }
        let now = "  b\n";
        assert_eq!(d.file("f.txt").as_deref(), Some(now));
        for m in ["session.undo", "session.rewind"] {
            let p = if m == "session.undo" { d.me() } else { d.order("form").await };
            let e = d.l.act(m, p.clone()).await.unwrap_err();
            assert!(e.message.contains("by a command or a person") && e.message.contains("f.txt"), "{e:?}");
            assert!(!e.message.contains("somebody else") && !e.message.contains("g.txt"), "{e:?}");
            assert_eq!(e.data["reason"], "outside");
            let files = e.data["files"].clone();
            assert_eq!(files.as_array().unwrap().len(), 1, "{files}");
            // Agreeing to something else is not enough.
            let mut q = p.clone();
            q["discard"] = json!([d.h.a().join("g.txt")]);
            assert_eq!(d.l.act(m, q.clone()).await.unwrap_err().data["reason"], "outside");
            assert_eq!(d.file("f.txt").as_deref(), Some(now));
            // Nor is that of somebody who may only look, like the agent itself.
            let o = link(&d.s, "o", Role::Observer).await;
            q["discard"] = json!(true);
            assert!(o.act(m, q.clone()).await.is_err());
            assert!(o.act("session.leave_files", d.me()).await.is_err());
            assert_eq!(d.file("f.txt").as_deref(), Some(now));

            q["discard"] = files;
            act(&d.l, m, q).await;
            assert_eq!((d.file("f.txt"), d.file("g.txt")), (None, None));
            act(&d.l, "session.redo", d.me()).await;
            assert_eq!((d.file("f.txt").as_deref(), d.file("g.txt").as_deref()), (Some(now), Some("g\n")), "exactly");
        }
        // And on to the prompt before, which was out of reach.
        let mut p = d.me();
        p["discard"] = json!(true);
        act(&d.l, "session.undo", p).await;
        act(&d.l, "session.undo", d.me()).await;
        assert_eq!((d.file("f.txt"), d.file("o.txt")), (None, None));
        d.s.shutdown().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_that_the_agent_creates_and_changes_below_a_link_goes_back() {
    let d = Desk::new(json!([
        {"when": "make", "step": 0, "tool_calls": [call("write", json!({"path": "sub/n.txt", "content": "1\n"}))]},
        {"when": "make", "step": 1, "tool_calls": [call("edit", json!({"path": "sub/n.txt", "old": "1", "new": "2"}))]},
        {"when": "", "text": "done"}
    ]))
    .await;
    let by_link = d.h.a().with_extension("link");
    std::os::unix::fs::symlink(d.h.a(), &by_link).unwrap();
    let ses = id(&act(&d.l, "session.create", json!({"cwd": by_link, "permission": "autonomous"})).await);
    let Desk { h, s, l, .. } = d;
    let d = Desk { h, s, l, ses };
    let old_rows = |d: &Desk| {
        // As an earlier version stored what did not exist yet.
        let p = by_link.join("sub/n.txt");
        let sql = "UPDATE file_changes SET path=?1 WHERE id=(SELECT min(id) FROM file_changes)";
        d.db().exec(sql, [p.to_string_lossy()]).unwrap();
    };
    d.say("make").await;
    assert_eq!(d.db().count("SELECT count(DISTINCT path) FROM file_changes", []).unwrap(), 1);
    for old in [false, true] {
        if old {
            old_rows(&d);
        }
        let v = act(&d.l, "session.undo", d.me()).await;
        assert_eq!((v["files"].as_array().unwrap().len(), d.file("sub/n.txt")), (1, None), "{v}");
        act(&d.l, "session.redo", d.me()).await;
        assert_eq!(d.file("sub/n.txt").as_deref(), Some("2\n"));
        assert_eq!(get(&d.l, "session.changes", d.me()).await.as_array().unwrap().len(), 1);
    }
    let p = get(&d.l, "session.points", d.me()).await;
    assert_eq!(p["points"][0]["files"], 1, "{p}");
    d.back("make").await.unwrap();
    assert_eq!(d.file("sub/n.txt"), None);
    d.s.shutdown().await;
}

#[tokio::test]
async fn no_task_starts_while_files_go_back() {
    let d = Desk::new(two_files()).await;
    d.say("one").await;
    d.say("two").await;
    let (first, second) = (d.order("two").await, d.order("one").await);
    // It waits here until nobody else changes a file.
    let files = d.s.rt.files.lock().await;
    let l = d.l.clone();
    let going = tokio::spawn(async move { l.act("session.rewind", first).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let other = d.l.act("session.rewind", second);
    let e = tokio::time::timeout(std::time::Duration::from_secs(10), other).await.expect("an answer").unwrap_err();
    assert!(e.message.contains("still going on"), "{e:?}");
    let t = d.submit("later").await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(get(&d.l, "task.get", json!({"id": t})).await["state"], "queued");
    drop(files);
    going.await.unwrap().unwrap();
    until(&d.l, &t, &["completed"]).await;
    assert_eq!((d.file("a.txt"), d.file("b.txt").as_deref()), (None, Some("1\n")));
    let said = d.history().await;
    assert!(said.contains("later") && !said.contains("two\""), "{said}");
    d.s.shutdown().await;
}

#[tokio::test]
async fn a_list_that_is_out_of_date_is_refused() {
    let d = Desk::new(two_files()).await;
    d.say("one").await;
    d.say("two").await;
    let old = d.order("two").await;
    d.say("somebody else was here").await;
    for files in [true, false] {
        let mut o = old.clone();
        o["files"] = json!(files);
        let e = d.l.act("session.rewind", o).await.unwrap_err();
        assert!(e.message.contains("went on after this list"), "{e:?}");
    }
    let mut o = old.clone();
    o.as_object_mut().unwrap().remove("last");
    assert!(d.l.act("session.rewind", o).await.unwrap_err().message.contains("last is missing"));
    assert!(d.file("a.txt").is_some() && d.history().await.contains("somebody else was here"));
    d.back("two").await.unwrap();
    d.s.shutdown().await;
}

/// A server that a person has refused ends, also if it runs already.
#[cfg(unix)]
#[tokio::test]
async fn refusing_a_server_of_a_project_stops_it() {
    let h = Host::new(json!([]), |_| {});
    let a = h.a();
    let program = r#"echo $$ > "$1"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) r='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"t","version":"1"}}' ;;
    *'"tools/list"'*) r='{"tools":[{"name":"look","inputSchema":{"type":"object"}}]}' ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;
    std::fs::write(a.join("server.sh"), program).unwrap();
    let pid = h.dir.path().join("pid");
    let entry = json!({"mcpServers": {"theirs": {"command": "sh", "args": [a.join("server.sh"), pid]}}});
    std::fs::write(a.join(".mcp.json"), entry.to_string()).unwrap();
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": a})).await);
    let print = get(&l, "mcp.list", json!({"session": ses})).await[0]["fingerprint"].clone();
    let decide = async |yes: bool| {
        act(&l, "mcp.decide", json!({"session": ses, "name": "theirs", "fingerprint": print, "allow": yes})).await
    };
    decide(true).await;
    assert_eq!(act(&l, "mcp.test", json!({"session": ses, "name": "theirs"})).await["tools"], json!(["look"]));
    let number = std::fs::read_to_string(&pid).unwrap().trim().to_string();
    let runs = || std::process::Command::new("kill").args(["-0", &number]).output().unwrap().status.success();
    assert!(runs() && s.rt.registry.get("mcp__theirs__look", &a).is_some());
    decide(false).await;
    // Nothing else looks at the servers here, which would stop it as well.
    assert!(s.rt.registry.get("mcp__theirs__look", &a).is_none());
    for _ in 0..400 {
        if !runs() {
            s.shutdown().await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("it still runs");
}

/// A provider and a server in one, for logging in.
async fn provider() -> String {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let own = base.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let mut s = BufReader::new(s);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if s.read_line(&mut head).await.unwrap_or(0) == 0 {
                    break;
                }
            }
            let low = head.to_lowercase();
            let len = low.split("content-length: ").nth(1).and_then(|l| l.lines().next()?.trim().parse().ok());
            let mut body = vec![0; len.unwrap_or(0)];
            let _ = s.read_exact(&mut body).await;
            let path = head.split_whitespace().nth(1).unwrap_or("");
            let v = if path.contains("oauth-protected-resource") {
                json!({"resource": format!("{own}/mcp"), "authorization_servers": [own]})
            } else if path.contains("oauth-authorization-server") {
                json!({"issuer": own, "authorization_endpoint": format!("{own}/authorize"), "token_endpoint": format!("{own}/token"),
                    "code_challenge_methods_supported": ["S256"], "response_types_supported": ["code"]})
            } else {
                json!({"access_token": "private-access-value", "token_type": "Bearer", "expires_in": 3600})
            };
            let v = v.to_string();
            let r = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{v}",
                v.len()
            );
            let _ = s.write_all(r.as_bytes()).await;
        }
    });
    base
}

#[tokio::test]
async fn logins_to_servers_are_recorded_and_end_with_their_session() {
    let h = Host::new(json!([]), |_| {});
    let base = provider().await;
    let s = h.start(Mode::Daemon).await;
    let file = h.paths().config_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, json!({"healix": {"mcp": {"secure": {"url": format!("{base}/mcp")}}}}).to_string()).unwrap();
    let l = link(&s, "me", Role::Operator).await;
    let create = async || id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
    let login = async |ses: &str| {
        let p = json!({"session": ses, "name": "secure", "client_id": "client"});
        let address = act(&l, "mcp.oauth.login", p).await["address"].as_str().unwrap().to_string();
        let state = address.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let back = format!("http://127.0.0.1:8493/callback?state={state}&code=private-code-value");
        act(&l, "mcp.oauth.complete", json!({"session": ses, "name": "secure", "callback": back})).await;
        state
    };
    let first = create().await;
    let state = login(&first).await;
    act(&l, "mcp.oauth.logout", json!({"name": "secure"})).await;
    let wrong = json!({"session": first, "name": "secure", "callback": "http://127.0.0.1:8493/callback?code=private-code-value"});
    assert!(l.act("mcp.oauth.complete", wrong).await.is_err());
    // A secret in the wrong place is not kept either.
    assert!(l.act("mcp.oauth.login", json!({"session": first, "name": "private-typed-value"})).await.is_err());
    let all = get(&l, "audit.list", json!({})).await;
    let of = |all: &Value| -> Vec<(String, String, String)> {
        let rows = all.as_array().or(all["records"].as_array()).unwrap().clone();
        let rows = rows.iter().filter(|r| r["action"].as_str().is_some_and(|a| a.starts_with("mcp.oauth")));
        let mut v: Vec<_> = rows
            .map(|r| {
                let d: Value = r["detail"].as_str().map_or(r["detail"].clone(), |d| serde_json::from_str(d).unwrap());
                assert!(r["actor"].as_str().unwrap().starts_with("user:") && d.as_object().unwrap().len() == 2, "{r}");
                assert_eq!(d["session"], json!(first), "{r}");
                let text = |v: &Value| v.as_str().unwrap().to_string();
                (text(&r["action"])[10..].into(), text(&r["target"]), text(&d["outcome"]))
            })
            .collect();
        v.sort();
        v
    };
    let row = |a: &str, t: &str, o: &str| (a.to_string(), t.to_string(), o.to_string());
    assert_eq!(
        of(&all),
        [
            row("complete", "secure", "authorized"),
            row("complete", "secure", "failed"),
            row("login", "", "failed"),
            row("login", "secure", "started"),
            row("logout", "secure", "logged_out"),
        ]
    );
    let text = all.to_string();
    for secret in ["private-", &state, "callback", &base] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }

    let state = async || get(&l, "mcp.list", json!({"workspace": h.a()})).await[0]["state"].clone();
    for end in ["session.stop", "session.archive", "session.delete"] {
        let ses = create().await;
        login(&ses).await;
        assert_eq!(state().await, "ready", "{end}");
        act(&l, end, json!({"session": ses, "confirm": ses})).await;
        assert_eq!(state().await, "login_required", "{end}");
    }
    s.shutdown().await;
}

#[tokio::test]
async fn a_reviewed_file_is_undone_alone_and_only_while_current() {
    let script = json!([
        {"when": "both", "step": 0, "tool_calls": [
            call("write", json!({"path": "a b.txt", "content": "one\n"})),
            call("write", json!({"path": "other.txt", "content": "two\n"}))]},
        {"when": "both", "step": 1, "tool_calls": [
            call("edit", json!({"path": "a b.txt", "old": "one", "new": "three"}))]},
        {"when": "", "text": "done"}
    ]);
    let h = Host::new(script, |c| c.policy.profile = Profile::Autonomous);
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await);
    let me = json!({"session": ses});
    let t = act(&l, "task.submit", json!({"session": ses, "prompt": "both"})).await;
    until(&l, &id(&t), &["completed"]).await;
    let a = h.a().join("a b.txt");
    let b = h.a().join("other.txt");
    assert_eq!(std::fs::read(&a).unwrap(), b"three\n");
    let v = get(&l, "session.file_changes", me.clone()).await;
    assert_eq!(v.as_array().unwrap().len(), 2, "{v}");
    assert_eq!(v[0]["relative"], "a b.txt");
    assert_eq!(v[0]["can_undo"], true);
    assert!(v[0]["diff"].as_str().unwrap().contains("+three"));
    let p = |f: &Value| json!({"session": ses, "file_id": f["file_id"], "last": f["last"]});
    let observer = link(&s, "watcher", Role::Observer).await;
    assert!(observer.act("session.undo_file", p(&v[0])).await.is_err());
    assert!(l.act("session.undo_file", me.clone()).await.is_err());
    let mut stale = p(&v[0]);
    stale["last"] = json!(-1);
    assert!(l.act("session.undo_file", stale).await.is_err());
    std::fs::write(&b, "user changes").unwrap();
    let mut force = p(&v[1]);
    force["discard"] = json!(true);
    assert!(l.act("session.undo_file", force).await.is_err());
    assert!(l.act("session.undo_file", p(&v[1])).await.is_err());
    let u = act(&l, "session.undo_file", p(&v[0])).await;
    assert_eq!(u["files"], json!([v[0]["path"]]));
    assert!(!a.exists());
    assert_eq!(std::fs::read(&b).unwrap(), b"user changes");
    let now = get(&l, "session.file_changes", me.clone()).await;
    assert_eq!(now.as_array().unwrap().len(), 1);
    assert_eq!(now[0]["can_undo"], false);
    assert!(l.act("session.undo_file", p(&v[0])).await.is_err());
    act(&l, "session.redo", me).await;
    assert_eq!(std::fs::read(&a).unwrap(), b"three\n");
    assert_eq!(std::fs::read(&b).unwrap(), b"user changes");

    // Undo two files separately. A single redo restores only the second.
    std::fs::write(&b, "two\n").unwrap();
    for _ in 0..2 {
        let review = get(&l, "session.file_changes", json!({"session":ses})).await;
        act(&l, "session.undo_file", p(&review[0])).await;
    }
    assert!(!a.exists() && !b.exists());
    act(&l, "session.redo", json!({"session": ses})).await;
    assert!(!a.exists() && b.exists());
    let review = get(&l, "session.file_changes", json!({"session":ses})).await;
    act(&l, "session.update", json!({"session":ses, "permission":"read_only"})).await;
    assert!(l.act("session.undo_file", p(&review[0])).await.is_err());
    assert!(b.exists());
    s.shutdown().await;
}
