//! The steps that the agent notes for its work, as people see them.
mod common;
use common::*;
use healix_client::{Feed, Filter, Link, Role};
use healix_core::config::Profile;
use healix_server::{Mode, Server};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

struct Desk {
    h: Host,
    s: Arc<Server>,
    l: Arc<Link>,
    /// Somebody else, who only looks. One for all looks: a link that is
    /// dropped stays connected.
    other: Arc<Link>,
    ses: String,
}

/// `▸b ·c 1/3`: marks and titles, and what is done.
fn short(v: &Value) -> String {
    let mut out = String::new();
    for s in v["list"].as_array().unwrap_or_else(|| panic!("no list: {v}")) {
        let mark = match s["status"].as_str().unwrap() {
            "completed" => "✓",
            "in_progress" => "▸",
            "pending" => "·",
            "failed" => "✗",
            "cancelled" => "–",
            s => s,
        };
        out.push_str(&format!("{mark}{} ", s["title"].as_str().unwrap()));
    }
    if out.is_empty() {
        assert_eq!((&v["total"], &v["current"]), (&json!(0), &Value::Null), "{v}");
        return out;
    }
    format!("{out}{}/{}", v["done"], v["total"])
}

fn set(id: usize, status: &str) -> Value {
    call("task_update", json!({"id": format!("{{{{id {id}}}}}"), "status": status}))
}
fn new(title: &str) -> Value {
    call("task_create", json!({"title": title}))
}
/// "plan" leaves two of three steps open, "go on" does them.
fn plan(mut more: Vec<Value>) -> Value {
    more.extend([
        json!({"when": "plan", "step": 0, "tool_calls": [new("a"), new("b"), new("c")]}),
        json!({"when": "plan", "step": 1, "tool_calls": [set(1, "in_progress")]}),
        json!({"when": "plan", "step": 2, "tool_calls": [set(1, "completed"), set(2, "in_progress")]}),
        json!({"when": "go on", "step": 0, "tool_calls": [set(2, "completed"), set(3, "in_progress")]}),
        json!({"when": "go on", "step": 1, "until": "go", "tool_calls": [set(3, "completed")]}),
        json!({"when": "", "text": "done"}),
    ]);
    json!(more)
}

impl Desk {
    async fn new(script: Value) -> Self {
        let h = Host::new(script, |c| c.policy.profile = Profile::Autonomous);
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "me", Role::Operator).await;
        let ses = id(&act(&l, "session.create", json!({"cwd": h.a(), "permission": "autonomous"})).await);
        let other = link(&s, "other", Role::Observer).await;
        Self { h, s, l, other, ses }
    }
    async fn submit(&self, session: &str, prompt: &str) -> String {
        id(&act(&self.l, "task.submit", json!({"session": session, "prompt": prompt})).await)
    }
    async fn say(&self, prompt: &str) {
        let t = self.submit(&self.ses, prompt).await;
        self.ended(&t, "completed").await;
    }
    /// Until the task has let go of its session too, and everything is told.
    async fn ended(&self, task: &str, state: &str) {
        until(&self.l, task, &[state]).await;
        while get(&self.l, "daemon.info", json!({})).await["running_tasks"] != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    /// Let the model answer that waits for this.
    fn release(&self, name: &str) {
        std::fs::write(self.h.dir.path().join(name), "").unwrap();
    }
    async fn attached(&self, session: &str) -> Value {
        get(&self.other, "session.attach", json!({"session": session, "mode": "read_only", "tail": 0})).await
    }
    /// What somebody sees who opens the session now.
    async fn of(&self, session: &str) -> String {
        let v = self.attached(session).await;
        let seen = short(&v["steps"]);
        // The dashboard says the same in short.
        let step = &v["session"]["step"];
        assert_eq!(step.is_null(), v["steps"]["total"] == 0, "{v}");
        if !step.is_null() {
            assert!(seen.ends_with(&format!("{}/{}", step["done"], step["total"])), "{seen}: {step}");
        }
        seen
    }
    async fn now(&self) -> String {
        self.of(&self.ses).await
    }
    async fn wait(&self, session: &str, what: &str) {
        for _ in 0..3000 {
            // Not `of`: the list may change while it compares.
            if short(&self.attached(session).await["steps"]) == what {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never {what:?}, but {}", self.attached(session).await["steps"]);
    }
    /// Every list that clients were told, in order.
    async fn told(&self) -> Vec<String> {
        let p = json!({"filter": {"session": self.ses, "kinds": ["steps.changed"]}, "limit": 500});
        let v = get(&self.l, "event.query", p).await;
        let v = v.as_array().or(v["events"].as_array()).unwrap_or_else(|| panic!("{v}")).clone();
        v.iter().map(|e| short(&e["payload"])).collect()
    }
    fn db(&self) -> healix_storage::Db {
        healix_storage::Db::open(&self.h.paths().database()).unwrap()
    }
    async fn back(&self, prompt: &str) {
        let v = get(&self.l, "session.points", json!({"session": self.ses})).await;
        let p = v["points"].as_array().unwrap().iter().find(|p| p["prompt"] == prompt).unwrap().clone();
        let p = json!({"session": self.ses, "point": p["point"], "last": v["last"], "conversation": true});
        act(&self.l, "session.rewind", p).await;
    }
}

#[tokio::test]
async fn steps_reach_everybody_and_follow_the_work() {
    let d = Desk::new(plan(vec![])).await;
    d.say("hello").await;
    assert_eq!((d.now().await, d.told().await), (String::new(), vec![]), "work without steps says nothing");
    d.say("plan").await;
    // What is open stays visible after the end of the work, with what was done.
    assert_eq!(d.now().await, "✓a ▸b ·c 1/3");
    let told = d.told().await;
    let steps = ["·a 0/1", "·a ·b 0/2", "·a ·b ·c 0/3", "▸a ·b ·c 0/3", "✓a ·b ·c 1/3", "✓a ▸b ·c 1/3"];
    assert_eq!(told, steps);

    let t = d.submit(&d.ses, "go on").await;
    // What earlier work has finished is not part of this.
    d.wait(&d.ses, "✓b ▸c 1/2").await;
    d.release("go");
    d.ended(&t, "completed").await;
    d.wait(&d.ses, "").await;
    assert_eq!(d.told().await[steps.len()..], ["▸b ·c 0/2", "✓b ·c 1/2", "✓b ▸c 1/2", "✓b ✓c 2/2", ""]);
    let all = get(&d.l, "session.get", json!({"session": d.ses})).await["steps"].clone();
    assert_eq!(all.as_array().unwrap().len(), 3, "/steps still knows them: {all}");

    // Going back makes them what they were, for everybody.
    d.back("go on").await;
    assert_eq!(d.now().await, "✓a ▸b ·c 1/3");
    assert_eq!(d.told().await.last().unwrap(), "✓a ▸b ·c 1/3");
    d.say("go on").await;
    d.wait(&d.ses, "").await;
    d.back("plan").await;
    assert_eq!(d.now().await, "");
    d.s.shutdown().await;
}

#[tokio::test]
async fn steps_survive_a_restart_and_shortening() {
    let d = Desk::new(plan(vec![])).await;
    d.say("plan").await;
    let Desk { h, s, l, other, ses } = d;
    s.shutdown().await;
    drop((l, other, s));
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "me", Role::Operator).await;
    let other = link(&s, "other", Role::Observer).await;
    let d = Desk { h, s, l, other, ses };
    assert_eq!(d.now().await, "✓a ▸b ·c 1/3");
    let v = act(&d.l, "session.compact", json!({"session": d.ses})).await;
    assert_eq!((&v["compacted"], d.now().await.as_str()), (&json!(true), "✓a ▸b ·c 1/3"), "{v}");
    // What the model knows of them is counted as part of the summary.
    let v = get(&d.l, "session.context", json!({"session": d.ses})).await["usage"].clone();
    let parts = v["parts"].as_array().unwrap();
    let info = d.s.rt.sessions.get(&d.ses).unwrap();
    assert!(info.summary.contains("[in_progress] b") && info.summary.contains("[pending] c"), "{}", info.summary);
    let summary = parts.iter().find(|p| p["part"] == "summary").unwrap()["tokens"].as_u64().unwrap() as usize;
    assert!(summary >= healix_core::text::estimate_tokens(&info.summary), "{v}");
    assert_eq!(parts.iter().map(|p| p["tokens"].as_u64().unwrap()).sum::<u64>(), v["total"].as_u64().unwrap());
    // The messages that tell the earlier states are no longer in the context.
    d.say("hello").await;
    d.db().exec("UPDATE messages SET active=0", []).unwrap();
    d.say("hello again").await;
    assert_eq!(d.now().await, "▸b ·c 0/2");
    d.back("hello").await;
    assert_eq!(d.now().await, "✓a ▸b ·c 1/3");
    // An empty conversation in the same place has none.
    let other = id(&act(&d.l, "session.create", json!({"cwd": d.h.a()})).await);
    assert_eq!(d.of(&other).await, "");
    d.s.shutdown().await;
}

#[tokio::test]
async fn a_copy_goes_on_with_steps_of_its_own() {
    let d = Desk::new(plan(vec![])).await;
    d.say("plan").await;
    let fork = async |of: &str| id(&act(&d.l, "session.fork", json!({"session": of, "history": true})).await);
    // The model knows only the names in the messages, also in a copy of a copy.
    let copy = fork(&fork(&d.ses).await).await;
    assert_eq!(d.of(&copy).await, "▸b ·c 0/2");
    let t = d.submit(&copy, "go on").await;
    d.wait(&copy, "✓b ▸c 1/2").await;
    // While work runs, a copy does not continue it.
    let aside = fork(&copy).await;
    assert_eq!(d.of(&aside).await, "");
    d.release("go");
    d.ended(&t, "completed").await;
    d.wait(&copy, "").await;
    assert_eq!(d.now().await, "✓a ▸b ·c 1/3", "the original stays as it is");
    let empty = id(&act(&d.l, "session.fork", json!({"session": d.ses, "history": false})).await);
    assert_eq!(d.of(&empty).await, "");
    d.s.shutdown().await;
}

#[tokio::test]
async fn steps_of_a_subagent_are_its_own() {
    let d = Desk::new(json!([
        {"when": "start", "step": 0, "tool_calls": [new("mine"), call("tool_search", json!({"query": "agent_spawn"}))]},
        {"when": "start", "step": 1, "tool_calls": [call("agent_spawn", json!({"task": "below", "wait": true}))]},
        {"when": "below", "step": 0, "tool_calls": [new("theirs")]},
        {"when": "", "text": "done"}
    ]))
    .await;
    d.say("start").await;
    assert_eq!((d.now().await.as_str(), d.told().await), ("·mine 0/1", vec!["·mine 0/1".to_string()]));
    let all = d.db().rows("SELECT title FROM tasks ORDER BY title", []).unwrap();
    assert_eq!(json!(all), json!([{"title": "mine"}, {"title": "theirs"}]), "it did note one");
    d.s.shutdown().await;
}

#[tokio::test]
async fn work_that_was_stopped_or_got_an_addition_keeps_its_list() {
    let d = Desk::new(json!([
        {"when": "long", "step": 0, "tool_calls": [new("a"), new("b")]},
        {"when": "long", "step": 1, "tool_calls": [set(1, "completed"), set(2, "in_progress")]},
        {"when": "long", "step": 2, "until": "joined", "tool_calls": [call("task_list", json!({}))]},
        {"when": "added", "step": 0, "until": "never", "text": "late"},
        {"when": "give up", "step": 0, "tool_calls": [set(2, "cancelled"), new("c")]},
        {"when": "give up", "step": 1, "tool_calls": [set(3, "failed")]},
        {"when": "give up", "step": 2, "until": "end", "text": "done"},
        {"when": "", "text": "done"}
    ]))
    .await;
    let t = d.submit(&d.ses, "long").await;
    d.wait(&d.ses, "✓a ▸b 1/2").await;
    act(&d.l, "task.submit", json!({"session": d.ses, "prompt": "added", "join": true})).await;
    d.release("joined");
    // The prompt has become part of the same work.
    loop {
        let v = get(&d.l, "session.points", json!({"session": d.ses})).await;
        if v["points"][0]["prompt"] == "added" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(d.now().await, "✓a ▸b 1/2");
    act(&d.l, "session.interrupt", json!({"session": d.ses})).await;
    d.ended(&t, "cancelled").await;
    assert_eq!(d.now().await, "✓a ▸b 1/2");
    let t = d.submit(&d.ses, "give up").await;
    d.wait(&d.ses, "–b ✗c 0/1").await;
    d.release("end");
    d.ended(&t, "completed").await;
    // What failed is over as well; it would stay for good otherwise.
    d.wait(&d.ses, "").await;
    d.s.shutdown().await;
}

#[tokio::test]
async fn a_long_list_keeps_its_order_and_a_title_its_place() {
    let odd = "x\u{1b}[2J\r\ny password=hunter22 ".to_string() + &"긴".repeat(500);
    let many: Vec<Value> = (0..70).map(|i| new(&format!("n{i}"))).chain([new(&odd)]).collect();
    let d = Desk::new(json!([
        {"when": "many", "step": 0, "tool_calls": many},
        {"when": "many", "step": 1, "tool_calls": [set(31, "in_progress"), set(71, "blocked")]},
        {"when": "", "text": "done"}
    ]))
    .await;
    d.say("many").await;
    let v = d.attached(&d.ses).await["steps"].clone();
    let list = v["list"].as_array().unwrap();
    assert_eq!((list.len(), &v["more"], &v["total"], &v["current"]), (50, &json!(21), &json!(71), &json!("n30")));
    assert_eq!((&list[0]["title"], &list[10]["title"]), (&json!("n20"), &json!("n30")), "one after another");
    d.say("hello").await;
    d.db().exec("UPDATE tasks SET status='cancelled' WHERE title LIKE 'n%'", []).unwrap();
    let v = d.attached(&d.ses).await["steps"].clone();
    let title = v["current"].as_str().unwrap();
    assert!(title.starts_with("x  y") && title.ends_with('…'), "{title}");
    assert!(!v.to_string().contains("hunter22") && title.chars().all(|c| !c.is_control()), "{v}");
    d.s.shutdown().await;
}

#[tokio::test]
async fn many_steps_leave_the_conversation_in_view() {
    let many: Vec<Value> = (0..120).map(|i| new(&format!("n{i}"))).collect();
    let d = Desk::new(json!([
        {"when": "many", "step": 0, "tool_calls": many},
        {"when": "many", "step": 1, "tool_calls": [call("task_update", json!({"id": "nothing", "status": "completed"}))]},
        {"when": "", "text": "done"}
    ]))
    .await;
    d.say("hello").await;
    d.say("many").await;
    let p = json!({"session": d.ses, "mode": "read_only", "tail": 60, "without_steps": true});
    let v = get(&d.other, "session.attach", p).await;
    let seen = v["events"].as_array().unwrap();
    let said: Vec<&Value> =
        seen.iter().filter(|e| e["kind"] == "message.user").map(|e| &e["payload"]["text"]).collect();
    assert_eq!(said, ["hello", "many"]);
    let calls: Vec<&Value> = seen
        .iter()
        .filter(|e| !e["payload"]["call_id"].is_null() || e["kind"] == "steps.changed")
        .map(|e| &e["kind"])
        .collect();
    assert_eq!(calls, ["tool.started", "tool.failed"], "only what went wrong");
    assert_eq!(v["steps"]["total"], 120);
    // Scripts did not ask for less.
    let all = get(&d.other, "session.attach", json!({"session": d.ses, "mode": "read_only", "tail": 5000})).await;
    let n = |k: &str| all["events"].as_array().unwrap().iter().filter(|e| e["kind"] == k).count();
    assert_eq!((n("tool.started"), n("tool.completed"), n("steps.changed")), (121, 120, 120));
    // Who reads on from a number gets everything.
    let mut feed = d
        .l
        .feed(Filter { session: d.ses.clone(), kinds: vec!["steps.".into(), "tool.".into()], ..Default::default() }, 0);
    for _ in 0..120 * 3 + 2 {
        let e = tokio::time::timeout(Duration::from_secs(20), feed.recv()).await.expect("every event");
        assert!(matches!(e, Some(Feed::Event(_))));
    }
    d.s.shutdown().await;
}

#[tokio::test]
async fn words_of_others_and_secrets_stay_what_they_are() {
    let secret = json!({"id": "{{id 1}}", "status": "in_progress", "result": "password=hunter22"});
    let d = Desk::new(json!([
        {"when": "one", "step": 0, "tool_calls": [new("a")]},
        {"when": "one", "step": 1, "tool_calls": [call("task_update", secret)]},
        {"when": "one", "text": "It is password=hunter22"},
        {"when": "two", "step": 0, "tool_calls": [set(1, "completed")]},
        {"when": "look", "step": 0, "tool_calls": [call("tool_search", json!({"query": "session_list"}))]},
        {"when": "look", "step": 1, "tool_calls": [call("session_list", json!({}))]},
        {"when": "", "text": "done"}
    ]))
    .await;
    d.say("one").await;
    d.say("two").await;
    d.back("two").await;
    assert_eq!(d.now().await, "▸a 0/1");
    let row = d.db().row("SELECT result FROM tasks", []).unwrap().unwrap();
    let result = row["result"].as_str().unwrap();
    assert!(result.starts_with("password=") && !result.contains("hunter22"), "{result}");

    let p = json!({"session": d.ses, "note": "api_key=hunter22hunter22", "name": "next"});
    let v = act(&d.l, "session.handoff", p).await;
    let doc = v["handoff"].as_str().unwrap();
    assert!(doc.contains("It is password=") && !v.to_string().contains("hunter22"), "{doc}");

    d.say("look").await;
    let sql = "SELECT seq FROM messages WHERE role='tool' ORDER BY seq DESC LIMIT 1";
    let row = d.db().row(sql, []).unwrap().unwrap();
    let body: Value = serde_json::from_str(&d.db().message(row["seq"].as_i64().unwrap()).unwrap()).unwrap();
    let text = body.to_string();
    assert!(text.contains("<untrusted source=\\\"session_list\\\">") && text.contains(&d.ses), "{text}");
    d.s.shutdown().await;
}
