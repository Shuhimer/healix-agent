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
    /// How long it takes to read a plan.
    reading: Mutex<std::time::Duration>,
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
        let reading = *self.reading.lock().unwrap();
        tokio::time::sleep(reading).await;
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
        self.rt.sessions.set_planning(&self.s.id, Some(false)).unwrap();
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
    let caps = e.rt.router.capabilities(None, "default").unwrap();
    context::compact(&e.rt, &e.s, "default", caps.context_window, Some(""), &CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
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
    let e = env(
        json!([{"step": 0, "tool_calls": [propose()]}, {"step": 1, "tool_calls": [write("a")]}, {"step": 2, "text": "ok"}]),
        |c| c.agent.max_turn_secs = 2,
    );
    e.plan();
    *e.ui.answer.lock().unwrap() = Some(Ok(true));
    *e.ui.reading.lock().unwrap() = std::time::Duration::from_millis(2500);
    let o = e.turn("go").await;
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
