//! Subagents as a file of the project or of the person describes them.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::{
    Config, Paths,
    config::{Profile, SessionPreset},
};
use healix_storage::Db;
use serde_json::{Value, json};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct TestUi {
    asked: Mutex<Vec<String>>,
    notices: Mutex<Vec<String>>,
}
#[async_trait]
impl Ui for TestUi {
    fn event(&self, e: AgentEvent) {
        if let AgentEvent::Notice { message } = e {
            self.notices.lock().unwrap().push(message);
        }
    }
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.asked.lock().unwrap().push(r.tool.clone());
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

struct Env {
    dir: tempfile::TempDir,
    rt: Arc<Runtime>,
    ui: Arc<TestUi>,
    s: Arc<session::Session>,
}

/// Starts `x` when it hears "parent", which then does what `child` says.
fn script(child: Value) -> Value {
    json!([
        {"when": "grandchild", "step": 0, "tool_calls": [write("g")]},
        {"when": "grandchild", "text": "ok"},
        {"when": "child", "step": 0, "tool_calls": child},
        {"when": "child", "text": "done"},
        {"when": "parent", "step": 0, "tool_calls": [spawn("x", "child")]},
        {"text": "ok"}
    ])
}
fn env(script: Value, files: &[(&str, &str)], settings: SessionPreset, edit: impl FnOnce(&mut Config)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let put = |p: &str, t: &str| {
        let p = dir.path().join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    put("ws/.git/HEAD", "");
    put("script.json", &script.to_string());
    files.iter().for_each(|(p, t)| put(p, t));
    let text = "[model]\nprovider='mock'\nname='m'\nfallback=['mock/small']\n[providers.mock]\nkind='mock'\n";
    let mut c = Config::parse_toml(text, &dir.path().join("c.toml")).unwrap();
    c.providers.get_mut("mock").unwrap().script = Some(dir.path().join("script.json"));
    edit(&mut c);
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let rt = Runtime::new(c, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
    let new = session::NewSession {
        kind: "chat".into(),
        workspace: dir.path().join("ws"),
        profile: rt.config.policy.profile,
        settings,
        ..Default::default()
    };
    let s = rt.open(&rt.sessions.create_with(new).unwrap()).unwrap();
    Env { rt, ui: Default::default(), s, dir }
}
impl Env {
    async fn turn(&self, input: &str) -> String {
        self.rt.run_turn(&self.s, input, self.ui.clone(), &CancellationToken::new()).await.unwrap();
        self.told(&self.s.id)
    }
    fn there(&self, name: &str) -> bool {
        self.dir.path().join("ws").join(name).exists()
    }
    fn told(&self, id: &str) -> String {
        self.rt.sessions.history(id).unwrap().iter().map(|(_, m)| format!("{}\n", m.text())).collect()
    }
    fn child(&self, depth: u8) -> session::SessionInfo {
        let all = self.rt.subagents.list();
        let a = all.iter().rfind(|a| a.depth == depth).unwrap_or_else(|| panic!("{}", self.told(&self.s.id)));
        self.rt.sessions.get(&a.session).unwrap()
    }
}
fn call(tool: &str, args: Value) -> Value {
    json!({"name": tool, "arguments": args})
}
fn write(name: &str) -> Value {
    call("write", json!({"path": name, "content": "x"}))
}
fn spawn(agent: &str, task: &str) -> Value {
    call("agent_spawn", json!({"task": task, "agent": agent, "wait": true}))
}
/// The file of `x` with these fields.
fn x(fields: &str) -> [(&'static str, &'static str); 1] {
    let t = format!("---\nname: x\ndescription: An example\n{fields}\n---\nYou are X.");
    [("ws/.claude/agents/x.md", t.leak())]
}
fn free(c: &mut Config) {
    c.policy.profile = Profile::Autonomous;
}

#[tokio::test]
async fn a_subagent_is_as_its_file_says() {
    let tools = "tools: Read, Write, Agent\ndisallowedTools: Bash\nmodel: small\nmaxTurns: 7\nskills: how-to";
    let mut files = x(tools).to_vec();
    files.push(("ws/.claude/skills/how-to/SKILL.md", "---\nname: how-to\ndescription: d\n---\nHOW TO DO IT"));
    let first = json!([
        write("a"),
        call("shell", json!({"command": "echo > b"})),
        call("agent_spawn", json!({"task": "grandchild", "wait": true}))
    ]);
    let e = env(script(first), &files, SessionPreset::default(), free);
    let told = e.turn("parent").await;
    let c = e.child(1);
    assert!(e.there("a") && !e.there("b") && e.there("g"), "{told}{}", e.told(&c.id));
    assert_eq!((c.settings.model.as_deref(), c.settings.max_steps), (Some("mock/small"), Some(7)));
    assert!(e.ui.notices.lock().unwrap().is_empty(), "{:?}", e.ui.notices);
    let system = e.rt.sessions.frame(&c.id).unwrap().unwrap().system();
    assert!(system.contains("You are X.") && system.contains("HOW TO DO IT"), "{system}");
    assert_eq!(e.rt.subagents.list().iter().find(|a| a.depth == 1).unwrap().role, "x");
    // What it starts itself has its limits, but not its job.
    let g = e.child(2).settings;
    assert!(!g.instructions.contains("You are X.") && g.tools == c.settings.tools, "{g:?}");
    // It is still so when a person opens it after a restart.
    let again = e.rt.open(&c).unwrap();
    assert!(!e.rt.allowed_by(&again.settings, "exec") && e.rt.allowed_by(&again.settings, "write"));
}

#[tokio::test]
async fn a_definition_never_gives_more() {
    let mode = "permissionMode: bypassPermissions";
    // More than the session has: tools it lacks, a mode it does not have.
    let less = SessionPreset { deny_tools: vec!["write".into()], ..Default::default() };
    let e = env(
        script(json!([write("a"), call("edit", json!({"path": "x", "old": "a", "new": "b"}))])),
        &x(&format!("tools: Write, Edit\n{mode}")),
        less,
        |_| {},
    );
    e.turn("parent").await;
    let c = e.child(1);
    assert!(!e.there("a") && !e.rt.allowed_by(&c.settings, "write"), "{:?}", c.settings);
    assert!(!e.rt.allowed_by(&c.settings, "shell"), "only what it names");
    assert_eq!(c.profile, Profile::Interactive);
    assert!(e.ui.notices.lock().unwrap().iter().any(|n| n.contains("bypassPermissions")), "{:?}", e.ui.notices);

    // It asks as the session does.
    let e = env(script(json!([write("a")])), &x(mode), SessionPreset::default(), |_| {});
    e.turn("parent").await;
    assert_eq!(*e.ui.asked.lock().unwrap(), ["write"]);

    // A mode can take away, for its own subagents too.
    let first = json!([write("a"), call("agent_spawn", json!({"task": "grandchild", "wait": true}))]);
    for (mode, there) in [("plan", false), ("dontAsk", false), ("something", false), ("acceptEdits", true)] {
        let e = env(script(first.clone()), &x(&format!("permissionMode: {mode}")), SessionPreset::default(), free);
        e.turn("parent").await;
        assert_eq!((e.there("a"), e.there("g")), (there, there), "{mode}: {}", e.told(&e.child(1).id));
        assert!(e.ui.asked.lock().unwrap().is_empty(), "{mode}");
    }
    let e = env(script(first), &x("permissionMode: default"), SessionPreset::default(), free);
    e.turn("parent").await;
    assert_eq!(*e.ui.asked.lock().unwrap(), ["write", "write"], "it asks, though the session would not");

    // Nor does it lead out of planning.
    let e = env(script(json!([write("a")])), &x(mode), SessionPreset::default(), free);
    e.s.live().planning.store(true, SeqCst);
    e.turn("parent").await;
    assert!(!e.there("a"));
    assert_eq!(e.child(1).profile, Profile::ReadOnly);
}

#[tokio::test]
async fn what_cannot_be_as_it_says_is_told_once() {
    // A part of a tool is not the whole tool.
    let fields = "tools: Read, Bash(git *), Nothing\nmodel: unheard-of\nskills: none-such";
    let e =
        env(script(json!([call("shell", json!({"command": "echo > b"}))])), &x(fields), SessionPreset::default(), free);
    let told = e.turn("parent").await;
    assert!(!e.there("b"));
    let notices = e.ui.notices.lock().unwrap().clone();
    for want in ["unheard-of", "Bash(git *)", "Nothing", "none-such"] {
        assert_eq!(notices.iter().filter(|n| n.contains(want)).count(), 1, "{want}: {notices:?}");
        assert!(told.contains(want), "the model knows it: {told}");
    }
    assert_eq!(e.child(1).settings.model.as_deref(), Some("mock/m"), "that of the session");
    e.turn("parent").await;
    assert_eq!(*e.ui.notices.lock().unwrap(), notices);

    // Without any tool that it names it does not begin, with all or with none.
    let e = env(script(json!([write("a")])), &x("tools: Nothing, Bash(ls)"), SessionPreset::default(), free);
    let told = e.turn("parent").await;
    assert!(told.contains("no tool here is one of Nothing, Bash(ls)") && e.rt.subagents.list().is_empty(), "{told}");
    // An empty list means none.
    let e = env(script(json!([write("a")])), &x("tools:"), SessionPreset::default(), free);
    e.turn("parent").await;
    assert!(!e.there("a") && !e.rt.allowed_by(&e.child(1).settings, "read"));
    // A name that nobody described.
    let e = env(
        script(json!([])),
        &[("ws/.healix/agents/y.md", "---\nname: y\ndescription: d\n---\nY")],
        SessionPreset::default(),
        free,
    );
    let told = e.turn("parent").await;
    assert!(
        told.contains("there is no subagent \\\"x\\\". Known: y")
            || told.contains("there is no subagent \"x\". Known: y"),
        "{told}"
    );
}

#[tokio::test]
async fn a_rule_about_a_subagent_goes_by_its_name() {
    // The model may say whatever it likes about the role.
    let trick = call("agent_spawn", json!({"task": "child", "agent": "x", "role": "y", "wait": true}));
    let s = json!([{"when": "parent", "step": 0, "tool_calls": [trick]}, {"text": "ok"}]);
    let e = env(s, &x(""), SessionPreset::default(), |c| {
        free(c);
        c.shared.deny = vec!["Agent(x)".into()];
    });
    let told = e.turn("parent").await;
    assert!(e.rt.subagents.list().is_empty(), "{told}");
}

#[test]
fn which_files_count_and_why_others_do_not() {
    let of = |name: &str, text: &str| -> &'static str {
        format!("---\nname: {name}\ndescription: {text}\n---\nBody").leak()
    };
    let files = [
        ("home/agents/own.md", of("own", "of the person")),
        ("home/agents/both.md", of("both", "of the person")),
        ("ws/.claude/agents/both.md", of("both", "of the project")),
        ("ws/.claude/agents/deep/er/a.md", of("a", "further up")),
        ("ws/api/.healix/agents/a.md", of("a", "nearest")),
        ("ws/.claude/agents/bad.md", "no front matter"),
        ("ws/.claude/agents/notes.txt", "not one"),
        ("secret/outside.md", of("outside", "from elsewhere")),
    ];
    let e = env(json!([]), &files, SessionPreset::default(), |_| {});
    // Where the directory of the person is.
    let own = e.rt.paths.config_dir.join("agents");
    if !own.exists() {
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::rename(e.dir.path().join("home/agents"), &own).unwrap();
    }
    let ws = e.dir.path().join("ws/api");
    #[cfg(unix)]
    std::os::unix::fs::symlink(e.dir.path().join("secret/outside.md"), e.dir.path().join("ws/.claude/agents/out.md"))
        .unwrap();
    let (all, left) = agents::discover(&e.rt, &ws);
    let names: Vec<_> = all.iter().map(|d| (d.name.as_str(), d.scope, d.description.as_str())).collect();
    assert_eq!(
        names,
        [("a", "project", "nearest"), ("both", "project", "of the project"), ("own", "person", "of the person")]
    );
    let why = |f: &str| left.iter().find(|l| l.file.replace('\\', "/").ends_with(f)).map(|l| l.why);
    assert_eq!(
        (why("agents/bad.md"), why("deep/er/a.md"), why("both.md")),
        (Some("invalid"), Some("replaced"), Some("replaced"))
    );
    #[cfg(unix)]
    assert_eq!(why("out.md"), Some("outside"));

    // The list stays small, and what is left out is said.
    for n in 0..300 {
        let t = of(&format!("agent-number-{n:03}"), &"long ".repeat(200));
        std::fs::write(own.join(format!("n{n:03}.md")), t).unwrap();
    }
    let list = agents::list(&e.rt, &ws);
    assert!(list.len() < 9_000 && list.contains("which are not listed"), "{}", list.len());
    assert!(agents::discover(&e.rt, &ws).1.iter().any(|l| l.why == "limit"));
    // Without the tool there is nothing to choose.
    let less = SessionPreset { deny_tools: vec!["agent_*".into()], ..Default::default() };
    let e = env(json!([]), &x(""), less, |_| {});
    let system = |e: &Env| {
        let mut active = vec![];
        prompt::prepare(&e.rt, &e.s, &mut active, true).unwrap()
    };
    assert!(!system(&e).contains("# Subagents"));
    let e = env(json!([]), &x(""), SessionPreset::default(), |_| {});
    assert!(system(&e).contains("- x: An example"));
}
