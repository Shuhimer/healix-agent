//! Work that a model ends before it is done, while nobody is there to say
//! "go on" (ADR 74).
use async_trait::async_trait;
use healix_agent::session::Session;
use healix_agent::*;
use healix_core::{Config, Paths, config::Profile};
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// A person who could type.
struct Person;
#[async_trait]
impl Ui for Person {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

struct Env {
    dir: tempfile::TempDir,
    rt: Arc<Runtime>,
}

fn env_with(script: Value, edit: impl FnOnce(&mut Config)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ws")).unwrap();
    let f = dir.path().join("script.json");
    std::fs::write(&f, script.to_string()).unwrap();
    let mut c = Config::parse_toml("[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n", &f).unwrap();
    c.providers.get_mut("mock").unwrap().script = Some(f);
    c.policy.profile = Profile::Autonomous;
    c.policy.approval_timeout_secs = 1;
    edit(&mut c);
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    Env { rt: Runtime::new(c, paths, db).unwrap(), dir }
}
fn env(script: Value) -> Env {
    env_with(script, |_| {})
}

impl Env {
    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }
    fn session(&self) -> Arc<Session> {
        self.rt.create_session("chat", &self.ws()).unwrap()
    }
    async fn alone(&self, s: &Arc<Session>, input: &str) -> TurnOutcome {
        self.rt.run_turn(s, input, Arc::new(QuietUi), &CancellationToken::new()).await.unwrap()
    }
    async fn with_person(&self, s: &Arc<Session>, input: &str) -> TurnOutcome {
        self.rt.run_turn(s, input, Arc::new(Person), &CancellationToken::new()).await.unwrap()
    }
    /// What the model was told at the end of its work.
    fn checks(&self, s: &Session) -> Vec<String> {
        let h = self.rt.sessions.history(&s.id).unwrap();
        h.iter()
            .filter(|(_, m)| m.is_notice() && m.text().contains("what was asked for"))
            .map(|(_, m)| m.text().to_string())
            .collect()
    }
}

fn call(tool: &str, args: Value) -> Value {
    json!({"name": tool, "arguments": args})
}
fn step(title: &str) -> Value {
    call("task_create", json!({"title": title}))
}
fn write(path: &str) -> Value {
    call("write", json!({"path": path, "content": "x"}))
}
/// An answer after each of these, in order.
fn script(answers: Vec<Value>) -> Value {
    let numbered = answers.into_iter().enumerate().map(|(i, mut a)| {
        a["step"] = json!(i);
        a
    });
    numbered.collect()
}
fn calls(calls: Value) -> Value {
    json!({"tool_calls": calls})
}
fn text(text: &str) -> Value {
    json!({"text": text})
}

#[tokio::test]
async fn work_that_is_said_to_be_complete_goes_on_if_something_is_left() {
    let e = env(script(vec![
        calls(json!([step("one")])),
        calls(json!([write("one")])),
        text("Complete. The remaining items follow in sequence."),
        calls(json!([write("two")])),
        text("Both are done."),
        text("Both are done, checked against SPEC.md."),
        text("never asked for"),
    ]));
    let s = e.session();
    let request =
        format!("Read SPEC.md and build all of it. {} Work without asking me.", "Note the steps first. ".repeat(9));
    let o = e.alone(&s, &request).await;
    assert!(e.ws().join("two").exists());
    // Once more after the change, and not again after an answer without one.
    assert_eq!((o.stop, o.steps, o.text.as_str()), (StopKind::Completed, 6, "Both are done, checked against SPEC.md."));
    let told = e.checks(&s);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told.iter().all(|t| t.contains(&request)), "{told:?}");
    // It says nothing about the steps itself.
    let open = "SELECT count(*) FROM tasks WHERE status='pending'";
    assert_eq!(e.rt.db.count(open, []).unwrap(), 1);
}

#[tokio::test]
async fn an_answer_to_somebody_or_to_a_small_task_ends_the_turn() {
    let noted = || script(vec![calls(json!([step("one"), write("one")])), text("Done."), text("again")]);
    // A person can say "go on" themselves.
    let e = env(noted());
    let s = e.session();
    assert_eq!(e.with_person(&s, "go").await.text, "Done.");
    // Nothing was noted.
    let e = env(script(vec![calls(json!([write("one")])), text("Done."), text("again")]));
    let s = e.session();
    assert_eq!(e.alone(&s, "go").await.text, "Done.");
    // Nothing may be changed yet.
    let e = env(noted());
    let s = e.session();
    s.live().planning.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(e.alone(&s, "go").await.text, "Done.");
    // Its parent reads what a subagent says.
    let e = env(noted());
    let info = e.rt.sessions.create("subagent", &e.ws(), Profile::Autonomous, None).unwrap();
    let s = e.rt.open_with(&info, None, 1).unwrap();
    assert_eq!(e.alone(&s, "go").await.text, "Done.");
}

#[tokio::test]
async fn steps_of_earlier_work_do_not_count() {
    let e = env(json!([
        {"when": "first", "step": 0, "tool_calls": [step("one"), step("two")]},
        {"when": "first", "step": 1, "text": "Done."},
        // The instructions ask for this.
        {"when": "question", "step": 0, "tool_calls": [call("task_update", json!({"id": "{{id 2}}", "status": "cancelled"}))]},
        {"when": "question", "step": 1, "text": "Yes."},
        {"when": "go on", "step": 0, "tool_calls": [call("task_update", json!({"id": "{{id 1}}", "status": "completed"}))]},
        {"when": "go on", "step": 1, "text": "One is done."},
        {"when": "go on", "step": 2, "text": "One is done, two is not needed."}
    ]));
    let s = e.session();
    e.with_person(&s, "first").await;
    assert_eq!(e.alone(&s, "question").await.text, "Yes.");
    // Going on with a step of earlier work makes it part of this one.
    assert_eq!(e.alone(&s, "go on").await.text, "One is done, two is not needed.");
    let told = e.checks(&s);
    assert!(told.len() == 1 && told[0].contains("go on") && !told[0].contains("question"), "{told:?}");
}

#[tokio::test]
async fn a_check_that_gives_nothing_leaves_the_answer_as_it_was() {
    let nothing = [
        text(" "),
        json!({"error": "auth"}),
        json!({"text": "I cannot", "refuse": true}),
        json!({"text": "The rep", "cut": true}),
    ];
    for n in nothing {
        let mut all = vec![calls(json!([step("one")])), text("The report.")];
        all.extend(std::iter::repeat_n(n.clone(), 5));
        let e = env(script(all));
        let s = e.session();
        let o = e.alone(&s, "go").await;
        assert_eq!((o.stop, o.text.as_str()), (StopKind::Completed, "The report."), "{n}");
        assert_eq!(e.checks(&s).len(), 1, "{n}");
    }
}

/// The notice asks to look at the files again, so that is no new work.
#[tokio::test]
async fn looking_again_without_a_change_leaves_the_answer_as_it_was() {
    let look = || calls(json!([call("glob", json!({"pattern": "*"}))]));
    let cut = || json!({"text": "The rep", "cut": true});
    let failure = || json!({"error": "auth"});
    let refused = || calls(json!([call("write", json!({"path": "../home/config/settings.json", "content": "x"}))]));
    // What follows the check, and the most steps.
    let cases: Vec<(&str, Vec<Value>, u32)> = vec![
        ("failure", vec![look(), failure()], 50),
        ("failure after a refused change", vec![refused(), failure()], 50),
        ("refusal", vec![look(), json!({"text": "I cannot", "refuse": true})], 50),
        ("cut", vec![look(), cut(), cut(), cut(), cut()], 50),
        ("cut and failure", vec![cut(), failure()], 50),
        ("steps", vec![look(), text("late")], 3),
        ("cut and steps", vec![cut(), text("late")], 3),
        ("circle", std::iter::repeat_with(look).take(40).collect(), 50),
        (
            "a remark and failure",
            vec![json!({"text": "Let me look.", "tool_calls": look()["tool_calls"]}), failure()],
            50,
        ),
    ];
    for (what, after, most) in cases {
        let mut all = vec![calls(json!([step("one")])), text("The report.")];
        all.extend(after);
        let e = env_with(script(all), |c| c.agent.max_steps = most);
        let s = e.session();
        let o = e.rt.run_turn(&s, "go", Arc::new(QuietUi), &CancellationToken::new()).await;
        let o = o.unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!((o.stop, o.text.as_str()), (StopKind::Completed, "The report."), "{what}");
    }
}

/// The rest of an answer is not all of it.
#[tokio::test]
async fn an_answer_to_the_check_that_was_cut_is_put_together() {
    let cut = |t: &str| json!({"text": t, "cut": true});
    let remark = json!({"text": "I look.", "tool_calls": [call("glob", json!({"pattern": "*"}))]});
    for (after, whole) in [
        (vec![cut("The re"), cut("port, "), text("again.")], "The report, again."),
        (vec![cut("Let me"), remark, text("The end.")], "The end."),
    ] {
        let mut all = vec![calls(json!([step("one")])), text("The report.")];
        all.extend(after);
        let e = env(script(all));
        let o = e.alone(&e.session(), "go").await;
        assert_eq!((o.stop, o.text.as_str()), (StopKind::Completed, whole));
    }
}

#[tokio::test]
async fn an_answer_from_before_the_work_is_not_that_of_the_work() {
    let e = env(script(vec![
        calls(json!([step("one")])),
        text("The rest follows."),
        calls(json!([write("rest")])),
        text(""),
        text(""),
    ]));
    let s = e.session();
    let o = e.alone(&s, "go").await;
    assert!(e.ws().join("rest").exists());
    assert_eq!((o.stop, o.text.as_str(), e.checks(&s).len()), (StopKind::Completed, "", 2));
}

#[tokio::test]
async fn a_subagent_that_ends_during_a_failed_check_does_not_make_the_work_fail() {
    let spawn = call("agent_spawn", json!({"task": "child work"}));
    let gate = |mut v: Value, name: &str| {
        v["until"] = json!(name);
        v
    };
    // The check fails, or its look around takes the last step.
    let look = calls(json!([call("glob", json!({"pattern": "*"}))]));
    for (check, most) in [(json!({"error": "auth"}), 50), (look, 3)] {
        let parent = script(vec![calls(json!([step("one"), spawn])), text("The report."), gate(check, "ended")]);
        let mut all = vec![gate(json!({"when": "child work", "text": "found"}), "checking")];
        all.extend(parent.as_array().unwrap().iter().cloned());
        let e = env_with(json!(all), |c| c.agent.max_steps = most);
        let s = e.session();
        let (stop, ui) = (CancellationToken::new(), Arc::new(QuietUi));
        let order = async {
            while e.checks(&s).is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            std::fs::write(e.dir.path().join("checking"), "").unwrap();
            while e.rt.subagents.list().iter().any(|a| a.state == "running") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            std::fs::write(e.dir.path().join("ended"), "").unwrap();
        };
        let both = async { tokio::join!(e.rt.run_turn(&s, "go", ui, &stop), order).0 };
        let o = tokio::time::timeout(Duration::from_secs(20), both).await.expect("it ends").unwrap();
        assert_eq!((o.stop, o.text.as_str()), (StopKind::Completed, "The report."), "{most}");
    }
}

#[tokio::test]
async fn what_fails_after_the_check_has_found_work_is_no_success() {
    let e = env(script(vec![
        calls(json!([step("one")])),
        text("The report."),
        calls(json!([write("two")])),
        json!({"error": "auth"}),
    ]));
    let s = e.session();
    assert!(e.rt.run_turn(&s, "go", Arc::new(QuietUi), &CancellationToken::new()).await.is_err());
}

#[tokio::test]
async fn checking_ends_also_if_the_model_changes_something_each_time() {
    let mut all = vec![calls(json!([step("one")])), text("0")];
    for i in 1..20 {
        all.extend([calls(json!([write(&format!("f{i}"))])), text(&i.to_string())]);
    }
    let e = env(script(all));
    let s = e.session();
    let o = e.alone(&s, "go").await;
    assert_eq!((o.stop, o.text.as_str(), e.checks(&s).len()), (StopKind::Completed, "5", 5));
}

#[tokio::test]
async fn the_same_change_again_and_a_refused_one_are_no_progress() {
    for again in [write("one"), call("write", json!({"path": "../home/config/settings.json", "content": "x"}))] {
        let mut all = vec![calls(json!([step("one"), write("one")])), text("0")];
        for i in 1..9 {
            all.extend([calls(json!([again])), text(&i.to_string())]);
        }
        let e = env(script(all));
        let s = e.session();
        assert_eq!((e.alone(&s, "go").await.text.as_str(), e.checks(&s).len()), ("1", 1));
    }
}

#[tokio::test]
async fn limits_and_a_cancelled_turn_come_first() {
    let all = || script(vec![calls(json!([step("one")])), text("Done."), json!({"text": "late", "delay_ms": 20_000})]);
    // The answer took the last step. It is no failure.
    let e = env_with(all(), |c| c.agent.max_steps = 2);
    let s = e.session();
    let o = e.alone(&s, "go").await;
    assert_eq!((o.stop, o.text.as_str(), e.checks(&s).len()), (StopKind::Completed, "Done.", 0));
    // Cancelled while it is checking.
    let e = env(all());
    let s = e.session();
    let cancel = CancellationToken::new();
    let stop = async {
        while e.checks(&s).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let (o, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(e.rt.run_turn(&s, "go", Arc::new(QuietUi), &cancel), stop)
    })
    .await
    .unwrap();
    assert_eq!(o.unwrap().stop, StopKind::Cancelled);
}

#[tokio::test]
async fn the_request_is_known_after_compacting_and_a_restart() {
    let e = env(json!([
        {"when": "build", "step": 0, "tool_calls": [step("one")]},
        {"when": "build", "step": 1, "text": "Begun."},
        // Without the request in the context.
        {"text": "Checked."}
    ]));
    let s = e.session();
    e.with_person(&s, "build all of SPEC.md").await;
    let last = e.rt.sessions.active(&s.id).unwrap().last().unwrap().0;
    e.rt.sessions.compact(&s.id, last, last, "one of twelve", None).unwrap();
    let s = e.rt.open(&e.rt.sessions.get(&s.id).unwrap()).unwrap();
    assert_eq!(e.alone(&s, "").await.stop, StopKind::Completed);
    let told = e.checks(&s);
    assert!(told.len() == 1 && told[0].contains("build all of SPEC.md"), "{told:?}");
}

/// A hook that does not let the turn end at first, and then this answer.
#[cfg(unix)]
fn held(last: Value) -> Env {
    let all = script(vec![calls(json!([step("one")])), text("Early."), text("Final."), last]);
    env_with(all, |c| {
        let log = r#"cat >> "$CLAUDE_PROJECT_DIR/log.txt"; echo >> "$CLAUDE_PROJECT_DIR/log.txt"
            test -e "$CLAUDE_PROJECT_DIR/once" && exit 0; touch "$CLAUDE_PROJECT_DIR/once"; echo more >&2; exit 2"#;
        let g = serde_json::from_value(json!({"hooks": [{"type": "command", "command": log}]})).unwrap();
        c.shared.hooks.entry("Stop".into()).or_default().push(g);
    })
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_for_the_end_see_the_answer_after_the_check() {
    let e = held(text("After the hook."));
    let s = e.session();
    assert_eq!(e.alone(&s, "go").await.text, "After the hook.");
    let log = std::fs::read_to_string(e.ws().join("log.txt")).unwrap();
    let said: Vec<Value> = log.lines().filter(|l| !l.is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect();
    let said: Vec<&str> = said.iter().map(|v| v["last_assistant_message"].as_str().unwrap()).collect();
    assert_eq!(said, ["Final.", "After the hook."]);
    assert_eq!(e.checks(&s).len(), 1);
    // It has nothing to add to what the hook says.
    let e = held(text(" "));
    let s = e.session();
    assert_eq!(e.alone(&s, "go").await.text, "Final.");
}
