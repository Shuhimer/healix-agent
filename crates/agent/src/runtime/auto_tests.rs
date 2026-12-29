use super::*;
use crate::session::Turn;

struct Decline;

#[async_trait::async_trait]
impl Ui for Decline {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Deny
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

fn setup(config: Config) -> (tempfile::TempDir, Arc<Runtime>, Arc<Session>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(config, paths, db).unwrap();
    let workspace = dir.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    let s = rt.create_session("chat", &workspace).unwrap();
    s.live().turn = Some(Turn::new("tsk_1", &s.id, "go"));
    (dir, rt, s)
}

fn enable(rt: &Runtime, s: &Session) {
    let scope = rt.auto_scope(s, true, true);
    s.live().auto.enable(scope, 0, false);
    s.live().auto.bind("tsk_1");
}

async fn prepare(rt: &Arc<Runtime>, s: &Arc<Session>, name: &str, arguments: Value) -> Prepared {
    let ui: Arc<dyn Ui> = Arc::new(Decline);
    let call = ToolCall { id: new_id("call"), name: name.into(), arguments, invalid: None };
    rt.prepare(s, call, &ui, &CancellationToken::new()).await.unwrap()
}

#[tokio::test]
async fn approval_is_only_for_ordinary_sources_in_the_attended_task() {
    let (_dir, rt, s) = setup(Config::default());
    let edits = async |path: &str| {
        let p = prepare(&rt, &s, "write", json!({"path":path, "content":"ok"})).await;
        matches!(p.outcome, Prep::Run { .. })
    };
    assert!(!edits("src/lib.rs").await);
    enable(&rt, &s);
    assert!(edits("src/lib.rs").await);
    for path in
        ["../lib.rs", ".git/config", ".env", "package.json", "build.rs", ".github/workflows/x.yml", "credentials.rs"]
    {
        assert!(!edits(path).await, "{path}");
    }
    s.live().turn.as_mut().unwrap().attended = false;
    assert!(!edits("src/lib.rs").await);
    s.live().turn = Some(Turn::new("tsk_2", &s.id, "go"));
    assert!(!edits("src/lib.rs").await);
}

#[tokio::test]
async fn only_exact_exec_in_a_closed_sandbox_can_use_a_bundle() {
    let mut config = Config::default();
    config.shared.sandbox.tighter.enabled = true;
    let (_dir, rt, s) = setup(config);
    rt.policy
        .sandbox_support
        .set(|| Ok(healix_platform::sandbox::Support { means: "mock", devices: true, signals: true }))
        .unwrap();
    let manifest = s.workspace.join("Cargo.toml");
    std::fs::write(&manifest, "[workspace]").unwrap();
    enable(&rt, &s);
    let runs = async |args| matches!(prepare(&rt, &s, "exec", args).await.outcome, Prep::Run { .. });
    for op in ["test", "build", "check", "clippy"] {
        assert!(runs(json!({"program":"cargo","args":[op]})).await, "{op}");
    }
    for args in [
        json!({"program":"cargo","args":["publish"]}),
        json!({"program":"cargo","args":["test","--release"]}),
        json!({"program":"cargo","args":["test"],"env":{"X":"y"}}),
        json!({"program":"cargo","args":["test"],"stdin":"1"}),
        json!({"program":"cargo","args":["test"],"cwd":"."}),
        json!({"program":"git","args":["push"]}),
    ] {
        assert!(!runs(args.clone()).await, "{args}");
    }
    std::fs::write(&manifest, "[workspace]\nmembers=[]").unwrap();
    assert!(!runs(json!({"program":"cargo","args":["test"]})).await);
}

#[tokio::test]
async fn dispatch_rechecks_consent_before_writing_and_tracks_uses() {
    let (_dir, rt, s) = setup(Config::default());
    let ui: Arc<dyn Ui> = Arc::new(Decline);
    let run = async |prepared| {
        rt.flush(&s, &mut vec![prepared], &mut Repeats::new(3), &ui, &CancellationToken::new()).await.unwrap();
    };
    let write = async |path: &str| prepare(&rt, &s, "write", json!({"path":path,"content":"ok"})).await;
    enable(&rt, &s);
    let first = write("a.rs").await;
    assert!(matches!(first.outcome, Prep::Run { automatic: Some(_), .. }));
    s.live().auto.revoke();
    enable(&rt, &s);
    run(first).await;
    assert!(!s.workspace.join("a.rs").exists());
    run(write("b.rs").await).await;
    assert_eq!(std::fs::read_to_string(s.workspace.join("b.rs")).unwrap(), "ok");
    assert_eq!(s.live().auto.summary()["uses"], 1);
    let third = write("c.rs").await;
    s.live().planning.store(true, SeqCst);
    run(third).await;
    assert!(!s.workspace.join("c.rs").exists());
}

#[tokio::test]
async fn mandatory_reviews_explicit_denials_and_unavailable_isolation_hold() {
    let mut config = Config::default();
    config.shared.ask.push("Write(./review.rs)".into());
    config.shared.deny.push("Write(./denied.rs)".into());
    let (_dir, rt, s) = setup(config);
    std::fs::write(s.workspace.join("Cargo.toml"), "[workspace]").unwrap();
    std::fs::write(s.workspace.join("package.json"), "{}").unwrap();
    let scope = rt.auto_scope(&s, true, true);
    assert!(!scope.cargo() && !scope.node());
    s.live().auto.enable(scope, 30, true);
    s.live().auto.bind("tsk_1");
    for path in ["review.rs", "denied.rs", "../other.rs"] {
        let p = prepare(&rt, &s, "write", json!({"path":path,"content":"test"})).await;
        assert!(matches!(p.outcome, Prep::Answer(_)), "{path}");
    }
    assert!(s.live().turn.as_ref().unwrap().auto_blocked);
    assert_eq!(rt.db.count("SELECT count(*) FROM approvals", []).unwrap(), 0);
    s.live().auto.finish("tsk_1");
    assert!(s.live().auto.active());
    s.live().auto.bind("tsk_2");
    assert!(Ticket::current(&s).is_none());
    s.live().turn = Some(Turn::new("tsk_2", &s.id, "more"));
    assert!(Ticket::current(&s).is_some());
    s.live().auto.revoke();
    enable(&rt, &s);
    s.live().auto.finish("tsk_1");
    assert!(!s.live().auto.active());
}

#[tokio::test]
async fn an_edit_cannot_change_a_second_name() {
    let (dir, rt, s) = setup(Config::default());
    let other = dir.path().join("other");
    std::fs::write(&other, "old").unwrap();
    std::fs::hard_link(&other, s.workspace.join("src.rs")).unwrap();
    enable(&rt, &s);
    let p = prepare(&rt, &s, "write", json!({"path":"src.rs","content":"new"})).await;
    assert!(matches!(p.outcome, Prep::Answer(_)));
}

#[tokio::test]
async fn the_launch_is_confined_and_inherits_no_script_overrides_or_credentials() {
    let mut config = Config::default();
    config.shared.sandbox.tighter.enabled = true;
    let (_dir, rt, s) = setup(config);
    rt.policy
        .sandbox_support
        .set(|| Ok(healix_platform::sandbox::Support { means: "mock", devices: true, signals: true }))
        .unwrap();
    std::fs::write(s.workspace.join("Cargo.toml"), "[workspace]").unwrap();
    enable(&rt, &s);
    let prepared = prepare(&rt, &s, "exec", json!({"program":"cargo","args":["test"]})).await;
    let Prep::Run { automatic: Some(ticket), tool, .. } = prepared.outcome else {
        panic!("expected a confined launch")
    };
    let ui: Arc<dyn Ui> = Arc::new(Decline);
    let ctx = rt.ctx(&s, &ui, &CancellationToken::new(), &prepared.call);
    let spec = ticket.start(&ctx, &tool, &prepared.call.arguments).await.unwrap().unwrap();
    assert!(Path::new(&spec.program).is_absolute());
    assert!(spec.sandbox.as_ref().is_some_and(|l| !l.network));
    for variable in ["NODE_OPTIONS", "BASH_ENV", "RUSTC_WRAPPER", "AWS_ACCESS_KEY_ID", "GITHUB_TOKEN"] {
        assert!(spec.is_scrubbed(variable.as_ref()), "{variable}");
        assert!(!spec.env.iter().any(|(k, _)| k == variable));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_cargo_test_can_run_in_the_confirmed_sandbox() {
    healix_platform::sandbox::support().expect("sandbox required to test a real bundle");
    let mut config = Config::default();
    config.shared.sandbox.tighter.enabled = true;
    let (_dir, rt, s) = setup(config);
    let root = &s.workspace;
    std::fs::create_dir(root.join("target")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='local_check'\nversion='1.0.0'\nedition='2021'\n[lib]\npath='lib.rs'\ndoctest=false\n",
    )
    .unwrap();
    std::fs::write(root.join("Cargo.lock"), "version = 3\n[[package]]\nname = \"local_check\"\nversion = \"1.0.0\"\n")
        .unwrap();
    std::fs::write(
        root.join("lib.rs"),
        r#"#[test] fn confined() {
        assert!(std::fs::write("../outside", "no").is_err());
        std::fs::write("target/inside", "ok").unwrap();
    }"#,
    )
    .unwrap();
    enable(&rt, &s);
    let p = prepare(&rt, &s, "exec", json!({"program":"cargo","args":["test"]})).await;
    let Prep::Run { automatic: Some(ticket), tool, .. } = p.outcome else { panic!("no automatic ticket") };
    let ui: Arc<dyn Ui> = Arc::new(Decline);
    let ctx = rt.ctx(&s, &ui, &CancellationToken::new(), &p.call);
    let spec = ticket.start(&ctx, &tool, &p.call.arguments).await.unwrap().unwrap();
    let out = spec.run(&ctx.cancel).await.unwrap();
    assert!(out.success(), "{} {}", out.stdout, out.stderr);
    assert!(root.join("target/inside").is_file());
    assert!(!root.join("../outside").exists());
}

#[tokio::test]
async fn a_scope_shows_its_binding_and_never_covers_unreviewed_commands() {
    let mut config = Config::default();
    config.shared.sandbox.tighter.enabled = true;
    let (_dir, rt, s) = setup(config);
    rt.policy
        .sandbox_support
        .set(|| Ok(healix_platform::sandbox::Support { means: "mock", devices: true, signals: true }))
        .unwrap();
    std::fs::write(s.workspace.join("Cargo.toml"), "[workspace]").unwrap();
    std::fs::write(s.workspace.join("package.json"), "{}").unwrap();
    let scope = rt.auto_scope(&s, true, true);
    assert!(scope.cargo());
    s.live().auto.enable(scope, 30, false);
    assert_eq!(s.live().auto.summary()["bound"], false);
    s.live().auto.bind("tsk_1");
    assert_eq!(s.live().auto.summary()["bound"], true);
    for line in [
        "cargo test --workspace",
        "cargo build --release",
        "cargo fmt",
        "cargo clean",
        "cargo install demo",
        "cargo run",
        "cargo check --all-targets",
        "cargo clippy --fix",
        "npm run test",
        "npm ci",
        "npm install",
        "npm run lint",
        "npm run dev",
        "npm publish",
        "npx tsc",
        "pnpm test",
        "yarn build",
        "python -m pytest",
        "go test ./...",
        "make test",
        "git add .",
        "git commit -m x",
        "git push",
        "git reset --hard",
        "git status",
        "git diff",
    ] {
        let mut words = line.split_whitespace();
        let args = json!({"program":words.next().unwrap(),"args":words.collect::<Vec<_>>()});
        let p = prepare(&rt, &s, "exec", args).await;
        assert!(!matches!(p.outcome, Prep::Run { automatic: Some(_), .. }), "{line}");
    }
    s.live().auto.finish("tsk_1");
    assert_eq!(s.live().auto.summary()["bound"], false);
}
