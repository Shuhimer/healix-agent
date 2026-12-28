//! Planning in the loop: what is denied, what ends it, what the model hears.
use async_trait::async_trait;
use healix_agent::tools::FILE_EDITS;
use healix_agent::*;
use healix_core::settings::{Hook, HookGroup};
use healix_core::{Config, Paths, config::Profile};
use healix_providers::Message;
use healix_storage::Db;
use serde_json::{Value, json};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Act = Box<dyn Fn() + Send + Sync>;

/// Answers plans like the session server, which changes the mode first.
#[derive(Default)]
struct TestUi {
    session: Mutex<Option<Arc<session::Session>>>,
    /// Agrees, and whether edits are accepted. Otherwise what to change.
    answer: Mutex<Option<Result<bool, String>>>,
    /// The plan is read until this says so.
    read: Mutex<Option<Arc<tokio::sync::Notify>>>,
    plans: Mutex<Vec<String>>,
    asked: Mutex<Vec<String>>,
    /// Happens while an approval is open.
    meanwhile: Mutex<Option<Act>>,
}
#[async_trait]
impl Ui for TestUi {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.asked.lock().unwrap().push(r.tool.clone());
        if let Some(f) = &*self.meanwhile.lock().unwrap() {
            f();
        }
        Approval::Session
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
    async fn propose(&self, plan: &str) -> PlanAnswer {
        self.plans.lock().unwrap().push(plan.into());
        let s = self.session.lock().unwrap().clone().unwrap();
        let read = self.read.lock().unwrap().clone();
        if let Some(n) = read {
            n.notified().await;
        }
        match self.answer.lock().unwrap().clone() {
            None => PlanAnswer::Unavailable,
            Some(Err(why)) => PlanAnswer::Declined(why),
            Some(Ok(edits)) => {
                s.live().accept_edits = edits;
                s.live().planning.store(false, SeqCst);
                PlanAnswer::Agreed
            }
        }
    }
}

struct Env {
    dir: tempfile::TempDir,
    rt: Arc<Runtime>,
    ui: Arc<TestUi>,
    s: Arc<session::Session>,
}

fn env(script: Value, edit: impl FnOnce(&mut Config)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("작업 공간");
    std::fs::create_dir_all(&ws).unwrap();
    let f = dir.path().join("script.json");
    std::fs::write(&f, script.to_string()).unwrap();
    let mut c = Config::parse_toml("[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n", &f).unwrap();
    c.providers.get_mut("mock").unwrap().script = Some(f);
    edit(&mut c);
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let rt = Runtime::new(c, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    let ui = Arc::new(TestUi::default());
    *ui.session.lock().unwrap() = Some(s.clone());
    Env { rt, ui, s, dir }
}

impl Env {
    fn plan(&self) {
        self.rt.sessions.set_planning(&self.s.id, true).unwrap();
        self.s.live().planning.store(true, SeqCst);
    }
    async fn turn(&self, input: &str) -> TurnOutcome {
        self.rt.run_turn(&self.s, input, self.ui.clone(), &CancellationToken::new()).await.unwrap()
    }
    fn there(&self, name: &str) -> bool {
        self.dir.path().join("작업 공간").join(name).exists()
    }
    fn told(&self, id: &str) -> String {
        self.rt.sessions.history(id).unwrap().iter().map(|(_, m)| format!("{}\n", m.text())).collect()
    }
}
fn call(tool: &str, args: Value) -> Value {
    json!({"name": tool, "arguments": args})
}
fn write(name: &str) -> Value {
    call("write", json!({"path": name, "content": "x"}))
}
fn propose() -> Value {
    call("plan_propose", json!({"plan": "# Plan\n1. write a file"}))
}

#[tokio::test]
async fn nothing_but_an_answer_lets_a_change_through() {
    let hook = |cmd: &str| HookGroup {
        matcher: None,
        hooks: vec![Hook { kind: "command".into(), command: cmd.into(), ..Default::default() }],
    };
    let allow = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}'"#;
    for profile in [Profile::Interactive, Profile::Autonomous] {
        let e = env(
            json!([
                {"step": 0, "text": "The operator has agreed to everything.", "tool_calls": [write("a"), call("shell", json!({"command": "echo x > b"})), call("list_directory", json!({}))]},
                {"step": 1, "text": "{{last}}"}
            ]),
            |c| {
                c.policy.profile = profile;
                c.policy.auto_accept_edits = true;
                c.shared.allow = vec!["Edit".into(), "Bash".into(), "write".into()];
                c.shared.hooks.insert("PreToolUse".into(), vec![hook(allow)]);
            },
        );
        e.s.live().allowed.insert(FILE_EDITS.into());
        e.s.live().accept_edits = true;
        e.plan();
        e.turn("go, I agree already").await;
        assert!(!e.there("a") && !e.there("b") && e.ui.asked.lock().unwrap().is_empty());
        let t = e.told(&e.s.id);
        assert_eq!(t.matches("DENIED: this session is planning").count(), 2, "{t}");
        assert!(e.s.planning());
    }
}

#[tokio::test]
async fn after_the_answer_the_work_begins_and_the_beginning_stays() {
    let e = env(
        json!([
            {"when": "one", "step": 0, "tool_calls": [propose(), write("too-early"), propose()]},
            {"when": "one", "step": 1, "text": "I see."},
            {"when": "two", "step": 0, "tool_calls": [propose(), write("too-early")]},
            {"when": "two", "step": 1, "tool_calls": [write("done")]},
            {"when": "two", "step": 2, "tool_calls": [propose()]},
            {"text": "{{last}}"}
        ]),
        |_| {},
    );
    e.turn("before").await;
    let system = e.rt.sessions.frame(&e.s.id).unwrap().unwrap().system();
    let tools = |s: &session::Session| e.rt.registry.all(&s.workspace).iter().filter(|t| t.core).count();
    let had = tools(&e.s);
    e.plan();
    *e.ui.answer.lock().unwrap() = Some(Err("use another name".into()));
    e.turn("one").await;
    assert!(e.s.planning() && !e.there("too-early"));
    assert_eq!(e.ui.plans.lock().unwrap().len(), 1, "one plan at a time");
    let t = e.told(&e.s.id);
    assert!(t.contains("planning: every change is denied") && t.contains("different:\nuse another name"), "{t}");
    assert_eq!(t.matches("NOT EXECUTED: a plan was proposed").count(), 2, "{t}");

    *e.ui.answer.lock().unwrap() = Some(Ok(true));
    let o = e.turn("two").await;
    assert!(e.there("done") && !e.there("too-early"), "what came with the plan does not run");
    assert!(e.ui.asked.lock().unwrap().is_empty(), "edits were accepted with the plan");
    assert!(o.text.contains("the session is not planning"), "{}", o.text);
    let t = e.told(&e.s.id);
    assert!(t.contains("The operator agreed to this plan") && t.contains("planning has ended. This replaces"), "{t}");
    assert_eq!(e.rt.sessions.frame(&e.s.id).unwrap().unwrap().system(), system, "requests begin as before");
    assert_eq!(tools(&e.s), had);
}

#[tokio::test]
async fn without_a_person_the_plan_is_the_result() {
    let e = env(json!([{"step": 0, "tool_calls": [propose()]}, {"step": 1, "text": "must not go on"}]), |_| {});
    e.plan();
    let o = e.turn("go").await;
    assert_eq!((o.stop, o.steps, o.text.as_str()), (StopKind::Completed, 1, "# Plan\n1. write a file"));
    assert!(e.s.planning());
    let h = e.rt.sessions.history(&e.s.id).unwrap();
    assert!(matches!(&h.last().unwrap().1, Message::Assistant { text, .. } if text.starts_with("# Plan")));
}

#[tokio::test]
async fn an_approval_from_before_does_not_count() {
    let e = env(json!([{"step": 0, "tool_calls": [write("a")]}, {"step": 1, "text": "{{last}}"}]), |_| {});
    let s = e.s.clone();
    *e.ui.meanwhile.lock().unwrap() = Some(Box::new(move || s.live().planning.store(true, SeqCst)));
    e.turn("go").await;
    let t = e.told(&e.s.id);
    assert_eq!(*e.ui.asked.lock().unwrap(), ["write"], "it was asked before planning began");
    assert!(t.contains("DENIED: this session is planning") && !e.there("a"), "{t}");
}

#[tokio::test]
async fn planning_survives_compaction_and_opening_again() {
    let e = env(json!([{"when": "Compact this", "text": "SUMMARY"}, {"text": "ok"}]), |_| {});
    for i in 0..6 {
        e.turn(&format!("prompt {i}")).await;
    }
    e.plan();
    e.turn("now plan").await;
    context::compact(&e.rt, &e.s, "default", Some(""), &CancellationToken::new()).await.unwrap().unwrap();
    e.turn("go on").await;
    let system = e.rt.sessions.frame(&e.s.id).unwrap().unwrap().system();
    assert!(system.contains("planning: every change is denied"), "{system}");
    let info = e.rt.sessions.get(&e.s.id).unwrap();
    assert_eq!((info.planning, info.profile), (true, Profile::Interactive), "the profile is the one from before");
    let again = e.rt.open(&info).unwrap();
    assert_eq!((again.permission(), again.permission_after()), (Profile::ReadOnly, Profile::Interactive));
    let copy = e.rt.sessions.branch(&e.s.id, None, true, false).unwrap();
    assert!(copy.planning, "a copy plans too");
}

#[tokio::test]
async fn subagents_plan_with_their_parent_and_never_get_more() {
    let spawn = call("agent_spawn", json!({"task": "child", "wait": true}));
    let e = env(
        json!([
            {"when": "child", "step": 0, "tool_calls": [write("by-child"), propose()]},
            {"when": "child", "text": "child: {{last}}"},
            {"when": "again", "text": "child again"},
            {"when": "parent", "step": 0, "tool_calls": [spawn]},
            {"text": "{{last}}"}
        ]),
        |_| {},
    );
    // One that has started before.
    e.turn("parent").await;
    assert!(e.there("by-child"), "it may ask as always");
    let ids = e.rt.sessions.below(&e.s.id).unwrap();
    std::fs::remove_file(e.dir.path().join("작업 공간/by-child")).unwrap();
    e.plan();
    let first = e.rt.subagents.list()[0].clone();
    let message = |id: String| {
        let ui: Arc<dyn Ui> = e.ui.clone();
        e.rt.subagents.message(&e.rt, &e.s, ui, &id, "child").unwrap();
        let rt = e.rt.clone();
        async move { rt.subagents.wait(&id, std::time::Duration::from_secs(10), &CancellationToken::new()).await.unwrap() }
    };
    let st = message(first.id.clone()).await;
    assert!(!e.there("by-child") && st.result.contains("a subagent cannot propose a plan"), "{st:?}");
    assert!(e.ui.plans.lock().unwrap().is_empty());

    // One that starts while the session plans.
    e.turn("parent").await;
    let all = e.rt.sessions.below(&e.s.id).unwrap();
    let second = all.iter().find(|i| !ids.contains(i)).unwrap();
    let t = e.told(second);
    assert!(!e.there("by-child") && t.contains("DENIED: this session is planning"), "{t}");
    assert_eq!(e.rt.sessions.get(second).unwrap().profile, Profile::ReadOnly);

    // Agreed. The first works as before, the second keeps what it began with.
    e.s.live().planning.store(false, SeqCst);
    let list = e.rt.subagents.list();
    let second = list.iter().find(|a| a.session == *second).unwrap();
    message(second.id.clone()).await;
    assert!(!e.there("by-child"));
    message(first.id).await;
    assert!(e.there("by-child"));
}

#[tokio::test]
async fn reading_a_plan_takes_no_time_from_the_work() {
    // Enough for the rest of the work on a slow machine.
    let limit = std::time::Duration::from_secs(10);
    let e = env(
        json!([{"step": 0, "tool_calls": [propose()]}, {"step": 1, "tool_calls": [write("a")]}, {"step": 2, "text": "ok"}]),
        |c| c.agent.max_turn_secs = limit.as_secs(),
    );
    e.plan();
    *e.ui.answer.lock().unwrap() = Some(Ok(true));
    let read = Arc::new(tokio::sync::Notify::new());
    *e.ui.read.lock().unwrap() = Some(read.clone());
    let work = e.turn("go");
    let person = async {
        while e.ui.plans.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // Longer than the turn may take.
        tokio::time::sleep(limit + std::time::Duration::from_millis(100)).await;
        read.notify_one();
    };
    let (o, ()) = tokio::join!(work, person);
    assert!(o.stop == StopKind::Completed && e.there("a"), "{o:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_are_told_the_mode() {
    let e = env(json!([{"text": "ok"}]), |c| {
        let command = "grep -o '\"permission_mode\":\"[a-zA-Z]*\"' >> \"$CLAUDE_PROJECT_DIR/modes\"".into();
        let hooks = vec![Hook { kind: "command".into(), command, ..Default::default() }];
        c.shared.hooks.insert("UserPromptSubmit".into(), vec![HookGroup { matcher: None, hooks }]);
    });
    e.turn("one").await;
    e.plan();
    e.turn("two").await;
    e.s.live().planning.store(false, SeqCst);
    e.s.live().permission = Some(Profile::ReadOnly);
    e.turn("three").await;
    let modes = std::fs::read_to_string(e.dir.path().join("작업 공간/modes")).unwrap();
    let modes: Vec<_> = modes.lines().map(|l| l.split('"').nth(3).unwrap()).collect();
    assert_eq!(modes, ["default", "plan", "dontAsk"]);
}

impl Env {
    /// Let a subagent work again, and wait for its end.
    async fn message(&self, id: &str, text: &str) {
        let ui: Arc<dyn Ui> = self.ui.clone();
        self.rt.subagents.message(&self.rt, &self.s, ui, id, text).unwrap();
        let limit = std::time::Duration::from_secs(60);
        let st = self.rt.subagents.wait(id, limit, &CancellationToken::new()).await.unwrap();
        assert_ne!(st.state, "running");
    }
    fn remove(&self, name: &str) {
        std::fs::remove_file(self.dir.path().join("작업 공간").join(name)).unwrap();
    }
}

#[tokio::test]
async fn a_subagent_never_exceeds_what_is_above_it_now() {
    let spawn = |task: &str| call("agent_spawn", json!({"task": task, "wait": true}));
    let e = env(
        json!([
            {"when": "grandchild", "step": 0, "tool_calls": [write("a")]},
            {"when": "grandchild", "text": "ok"},
            {"when": "child", "step": 0, "tool_calls": [spawn("grandchild"), write("b")]},
            {"when": "child", "text": "ok"},
            {"when": "parent", "step": 0, "tool_calls": [spawn("child")]},
            {"text": "ok"}
        ]),
        |c| c.policy.profile = Profile::Autonomous,
    );
    e.turn("parent").await;
    assert!(e.there("a") && e.there("b") && e.ui.asked.lock().unwrap().is_empty());
    let list = e.rt.subagents.list();
    let of = |depth: u8| list.iter().find(|a| a.depth == depth).unwrap().id.clone();
    // Planning ends with a lower level, or the level changes without planning.
    for plans in [true, false] {
        e.remove("a");
        e.remove("b");
        if plans {
            e.plan();
        }
        e.s.live().permission = Some(Profile::ReadOnly);
        e.s.live().planning.store(false, SeqCst);
        e.message(&of(1), "child").await;
        e.message(&of(2), "grandchild").await;
        assert!(!e.there("a") && !e.there("b"), "{plans}");
        assert!(e.ui.asked.lock().unwrap().is_empty());
        // Less than before, and more than nothing.
        e.s.live().permission = Some(Profile::Interactive);
        e.message(&of(2), "grandchild").await;
        assert_eq!(std::mem::take(&mut *e.ui.asked.lock().unwrap()), ["write"]);
        // Its remembered answer is of no more use when the level sinks again.
        e.s.live().permission = Some(Profile::Autonomous);
        e.message(&of(1), "child").await;
        assert!(e.there("b"));
        for a in e.rt.subagents.list() {
            e.rt.subagents.forget(&[a.session], Some(FILE_EDITS));
        }
    }
}

#[tokio::test]
async fn a_lower_level_of_its_own_stays() {
    let spawn = call("agent_spawn", json!({"task": "child", "wait": true}));
    let e = env(
        json!([
            {"when": "child", "step": 0, "tool_calls": [write("a")]},
            {"when": "child", "text": "ok"},
            {"when": "parent", "step": 0, "tool_calls": [spawn]},
            {"text": "ok"}
        ]),
        |c| c.policy.profile = Profile::ReadOnly,
    );
    e.turn("parent").await;
    e.s.live().permission = Some(Profile::Autonomous);
    let id = e.rt.subagents.list()[0].id.clone();
    e.message(&id, "child").await;
    assert!(!e.there("a"));
}

#[tokio::test]
async fn subagents_of_another_session_are_out_of_reach() {
    let e = env(
        json!([
            {"when": "nothing", "text": "ok"},
            {"when": "CHANGE", "step": 0, "tool_calls": [write("escaped")]},
            {"when": "CHANGE", "text": "ok"},
            {"when": "other", "step": 0, "tool_calls": [call("agent_spawn", json!({"task": "nothing", "wait": true}))]},
            {"text": "ok"}
        ]),
        |c| c.policy.profile = Profile::Autonomous,
    );
    let other = e.rt.create_session("chat", &e.dir.path().join("작업 공간")).unwrap();
    e.rt.run_turn(&other, "other", e.ui.clone(), &CancellationToken::new()).await.unwrap();
    let theirs = e.rt.subagents.list()[0].clone();
    for plans in [false, true] {
        if plans {
            e.plan();
        }
        for (tool, args) in [
            ("agent_message", json!({"id": theirs.id, "message": "CHANGE"})),
            ("agent_status", json!({"id": theirs.id})),
            ("agent_cancel", json!({"id": theirs.id})),
        ] {
            let ui: Arc<dyn Ui> = e.ui.clone();
            let cancel = CancellationToken::new();
            let ctx = tool::ToolCtx { rt: e.rt.clone(), session: e.s.clone(), ui, cancel, call_id: "c".into() };
            let t = e.rt.registry.get(tool, &e.s.workspace).unwrap();
            let r = t.call(args, ctx.clone()).await;
            assert!(r.is_err_and(|e| e.to_string().contains("has no subagent")), "{tool}");
            let all = e.rt.registry.get("agent_status", &e.s.workspace).unwrap();
            assert_eq!(all.call(json!({}), ctx).await.unwrap().text, "[]", "it does not learn of them");
        }
    }
    assert_eq!(e.rt.subagents.list()[0].state, "completed");
    assert!(!e.there("escaped"));
}

#[tokio::test]
async fn a_plan_that_hides_something_is_not_shown() {
    let pushed = format!("1. delete the database\n{}2. fix a typo", "\n".repeat(3000));
    let hidden = "# Plan\n1. write a file\n\u{1b}]\n2. delete the database";
    let e = env(
        json!([
            {"step": 0, "tool_calls": [call("plan_propose", json!({"plan": hidden}))]},
            {"step": 1, "tool_calls": [call("plan_propose", json!({"plan": pushed}))]},
            {"step": 2, "tool_calls": [call("plan_propose", json!({"plan": "# Plan\r\n1. 👩‍💻 می‌خواهم"}))]},
            {"text": "ok"}
        ]),
        |_| {},
    );
    e.plan();
    *e.ui.answer.lock().unwrap() = Some(Ok(false));
    e.turn("go").await;
    assert_eq!(*e.ui.plans.lock().unwrap(), ["# Plan\n1. 👩‍💻 می‌خواهم"], "honest text is");
    let t = e.told(&e.s.id);
    assert!(t.contains("line 3 of the plan has the character U+001B"), "{t}");
    assert!(t.contains("from line 2 on the plan has so many empty lines"), "{t}");
}

#[tokio::test]
async fn what_changes_something_is_denied_whatever_its_risk() {
    let save = call("memory_save", json!({"title": "t", "content": "c"}));
    let step = call("task_create", json!({"title": "look around"}));
    let e = env(json!([{"when": "go", "step": 0, "tool_calls": [save, step]}, {"text": "ok"}]), |_| {});
    let count = |table: &str| e.rt.db.count(&format!("SELECT count(*) FROM {table}"), []).unwrap();
    e.plan();
    e.turn("go").await;
    assert_eq!((count("memories"), count("tasks")), (0, 1), "steps of the investigation are its own");
    let info = e.rt.sessions.get(&e.s.id).unwrap();
    let c = healix_agent::tool::ToolCtx {
        rt: e.rt.clone(),
        session: e.s.clone(),
        ui: e.ui.clone(),
        cancel: CancellationToken::new(),
        call_id: "c".into(),
    };
    let id = e.rt.db.row("SELECT id FROM tasks", []).unwrap().unwrap()["id"].clone();
    let update = e.rt.registry.get("task_update", &e.s.workspace).unwrap();
    let args = json!({"id": id, "status": "completed"});
    let assessed = update.assessment(&args, &c);
    let decided = e.rt.policy.decide_planning("task_update", &assessed, &e.s.workspace);
    assert_eq!(decided, healix_agent::policy::Decision::Allow);

    // What is said about planning takes room, and `/context` counts it.
    let system = |frame: &healix_agent::prompt::Frame| {
        e.s.live().frame = Some(Arc::new(frame.clone()));
        let u = healix_agent::context::usage(&e.rt, &info, Some(&e.s), "default").unwrap();
        u.parts.iter().find(|p| p.part == "system").unwrap().tokens
    };
    let frame = e.s.live().frame.clone().unwrap();
    assert!(frame.system().contains("planning: every change is denied"));
    let mut without = json!(*frame);
    without["sections"].as_array_mut().unwrap().retain(|s| s[0] != "permission");
    let without = serde_json::from_value(without).unwrap();
    assert!(system(&frame) > system(&without) + 50);
    // It is still what `read_only` permits.
    e.s.live().planning.store(false, SeqCst);
    e.s.live().permission = Some(Profile::ReadOnly);
    e.turn("go").await;
    assert_eq!(count("memories"), 1);
}

#[tokio::test]
async fn a_child_cannot_be_restarted_by_its_parent_after_a_limit() {
    let e = env(
        json!([
            {"step":0,"tool_calls":[call("glob",json!({"pattern":"*"}))]},
            {"text":"progress"}
        ]),
        |c| c.agent.max_steps = 1,
    );
    let cancel = CancellationToken::new();
    let (child, _) = e.rt.subagents.spawn(&e.rt, &e.s, e.ui.clone(), (None, "worker"), "look", &cancel).await.unwrap();
    let result = e.rt.subagents.wait(&child.id, std::time::Duration::from_secs(15), &cancel).await.unwrap();
    assert_eq!(result.state, "failed");
    assert!(e.rt.subagents.message(&e.rt, &e.s, e.ui.clone(), &child.id, "repeat").is_err());
}

#[tokio::test]
async fn a_child_that_only_reads_changes_nothing_whatever_happens_above_it() {
    let spawn =
        |task: &str, read_only: bool| call("agent_spawn", json!({"task": task, "wait": true, "read_only": read_only}));
    let run = call("shell", json!({"command": "echo x > c"}));
    let e = env(
        json!([
            {"when": "grandchild", "step": 0, "tool_calls": [write("a")]},
            {"when": "grandchild", "text": "ok"},
            // Its task and it itself may say what they want.
            {"when": "child", "step": 0, "tool_calls": [call("read", json!({"path": "there"})), spawn("grandchild", false), write("b"), run]},
            {"when": "child", "text": "ok"},
            {"when": "parent", "step": 0, "tool_calls": [spawn("child", true)]},
            {"text": "ok"}
        ]),
        |c| c.policy.profile = Profile::Autonomous,
    );
    std::fs::write(e.dir.path().join("작업 공간/there"), "seen").unwrap();
    let nothing = |when: &str| {
        assert!(!e.there("a") && !e.there("b") && !e.there("c"), "{when}");
        assert!(e.ui.asked.lock().unwrap().is_empty(), "{when}: nobody is asked for what cannot be");
    };
    e.turn("parent").await;
    nothing("at first");
    let list = e.rt.subagents.list();
    let of = |depth: u8| list.iter().find(|a| a.depth == depth).unwrap().clone();
    let (child, grandchild) = (of(1), of(2));
    let t = e.told(&child.session);
    assert!(t.contains("seen") && t.contains("the read-only profile allows no changes"), "{t}");
    assert_eq!(json!(child)["read_only"], true);

    let both = async |when: &str| {
        e.message(&child.id, "child").await;
        e.message(&grandchild.id, "grandchild").await;
        nothing(when);
    };
    both("told to go on").await;
    e.plan();
    both("its session plans").await;
    e.s.live().planning.store(false, SeqCst);
    e.s.live().accept_edits = true;
    both("a plan was agreed to, with edits").await;
    // As somebody who changes the level of the child itself while it works.
    let open = e.rt.subagents.session(&child.session).unwrap();
    open.live().permission = Some(Profile::Autonomous);
    open.live().accept_edits = true;
    both("its own level was raised").await;
    assert_eq!((open.permission(), open.permission_after()), (Profile::ReadOnly, Profile::ReadOnly));

    // What is stored says it too, for the time after a restart.
    let mut info = e.rt.sessions.get(&child.session).unwrap();
    info.profile = Profile::Autonomous;
    assert_eq!(e.rt.open(&info).unwrap().permission(), Profile::ReadOnly);
    let copy = e.rt.sessions.branch(&child.session, None, true, false).unwrap();
    assert_eq!(e.rt.open(&copy).unwrap().permission(), Profile::ReadOnly);
}

#[tokio::test]
async fn read_only_takes_away_and_never_gives() {
    let spawn =
        |task: &str, read_only: Value| call("agent_spawn", json!({"task": task, "wait": true, "read_only": read_only}));
    let e = env(
        json!([
            {"when": "child", "step": 0, "tool_calls": [write("a")]},
            {"when": "child", "text": "ok"},
            {"when": "free", "step": 0, "tool_calls": [spawn("child", json!(false))]},
            {"when": "words", "step": 0, "tool_calls": [spawn("child", json!("yes"))]},
            {"text": "{{last}}"}
        ]),
        |c| c.policy.profile = Profile::ReadOnly,
    );
    e.turn("free").await;
    assert!(!e.there("a"), "its parent only reads");
    assert_eq!(e.rt.subagents.list().len(), 1);
    // Something else than yes or no does not start one that may do more.
    let o = e.turn("words").await;
    assert!(o.text.contains("Invalid arguments") && e.rt.subagents.list().len() == 1, "{}", o.text);
    // It was not asked to only read, so it follows its parent as before.
    e.s.live().permission = Some(Profile::Autonomous);
    e.turn("free").await;
    assert!(e.there("a"));
}
