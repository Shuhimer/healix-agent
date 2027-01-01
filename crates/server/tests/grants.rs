//! Approval in advance: what is asked about all the same, who can grant, and
//! what happens in between.
#![cfg(unix)]
mod common;
use common::*;
use healix_client::{Link, Role};
use healix_core::settings::{Hook, HookGroup};
use healix_server::{Mode, Server};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

fn sh(command: &str) -> Value {
    call("shell", json!({"command": command}))
}
/// A prompt `when` makes these calls, one after the other.
fn says(when: &str, calls: &[Value]) -> Vec<Value> {
    let each = calls.iter().enumerate();
    let mut v: Vec<Value> = each.map(|(n, c)| json!({"when": when, "step": n, "tool_calls": [c]})).collect();
    v.push(json!({"when": when, "step": calls.len(), "text": "said: {{last}}"}));
    v
}
/// A call that waits until the test opens the gate.
fn gate() -> Value {
    call("read", json!({"path": "gate"}))
}
fn gated(c: &mut healix_core::Config) {
    let wait = "while [ ! -e gate ]; do sleep 0.02; done; rm gate";
    let h = Hook { kind: "command".into(), command: wait.into(), ..Default::default() };
    c.shared.hooks.insert("PreToolUse".into(), vec![HookGroup { matcher: Some("Read".into()), hooks: vec![h] }]);
}
fn script(parts: &[Vec<Value>]) -> Value {
    json!(parts.concat())
}

struct Case {
    h: Host,
    s: Arc<Server>,
    l: Arc<Link>,
    sid: String,
}

impl Case {
    async fn new(script: Value) -> Self {
        Self::with(script, |_| {}).await
    }
    async fn with(script: Value, edit: impl FnOnce(&mut healix_core::Config)) -> Self {
        let h = Host::new(script, edit);
        let s = h.start(Mode::Daemon).await;
        let l = link(&s, "a", Role::Operator).await;
        let sid = id(&act(&l, "session.create", json!({"cwd": h.a()})).await);
        Self { h, s, l, sid }
    }
    async fn restart(self) -> Self {
        self.s.shutdown().await;
        let s = self.h.start(Mode::Daemon).await;
        let l = link(&s, "a", Role::Operator).await;
        Self { h: self.h, s, l, sid: self.sid }
    }
    /// A prompt as a conversation sends it, all of it typed.
    async fn typed(&self, prompt: &str) -> String {
        self.send(prompt, Some(prompt)).await
    }
    async fn send(&self, prompt: &str, typed: Option<&str>) -> String {
        id(&act(&self.l, "task.submit", json!({"session": self.sid, "prompt": prompt, "typed": typed})).await)
    }
    /// Whether the work of a prompt is asked about. Then it is cancelled.
    async fn asks(&self, prompt: &str) -> bool {
        self.asked(&self.send(prompt, Some("")).await).await
    }
    async fn asked(&self, t: &str) -> bool {
        let r = until(&self.l, t, &["waiting_for_approval", "completed", "failed"]).await;
        assert_ne!(r["state"], "failed", "{r}");
        if r["state"] == "completed" {
            // It may have been put off already.
            let e =
                get(&self.l, "event.query", json!({"filter": {"session": self.sid, "kinds": ["approval.requested"]}}));
            return e.await.as_array().unwrap().iter().any(|e| e["task"] == t);
        }
        act(&self.l, "task.cancel", json!({"id": t})).await;
        until(&self.l, t, &["cancelled"]).await;
        true
    }
    async fn done(&self, t: &str) -> String {
        until(&self.l, t, &["completed"]).await["result"].as_str().unwrap().into()
    }
    async fn add(&self, command: &str, more: Value) -> Result<Value, healix_client::RpcError> {
        let mut p = json!({"session": self.sid, "command": command});
        for (k, v) in more.as_object().unwrap() {
            p[k] = v.clone();
        }
        let shown = self.l.get("grant.check", p.clone()).await?;
        p["fingerprint"] = shown["fingerprint"].clone();
        self.l.act("grant.add", p).await
    }
    async fn grants(&self) -> Vec<Value> {
        let v = get(&self.l, "grant.list", json!({"session": self.sid, "all": true})).await;
        v["grants"].as_array().unwrap().clone()
    }
    async fn list(&self) -> Value {
        let eye = link(&self.s, "eye", Role::Observer).await;
        get(&eye, "session.attach", json!({"session": self.sid, "tail": 0})).await["approval_list"].clone()
    }
    async fn history(&self) -> String {
        get(&self.l, "session.history", json!({"session": self.sid, "limit": 1000})).await.to_string()
    }
    async fn pending(&self) -> Vec<Value> {
        get(&self.l, "approval.list", json!({})).await.as_array().unwrap().clone()
    }
    /// How many requests are in this state.
    fn states(&self, state: &str) -> i64 {
        self.s.rt.db.count("SELECT count(*) FROM approvals WHERE status=?1", [state]).unwrap()
    }
    /// Work that asks and gets no answer, so that its requests are on the list.
    async fn unanswered(&self, prompt: &str) -> Value {
        self.done(&self.typed(prompt).await).await;
        self.list().await
    }
    fn open_gate(&self) {
        std::fs::write(self.h.a().join("gate"), "").unwrap();
    }
    fn there(&self, f: &str) -> bool {
        self.h.a().join(f).exists()
    }
    fn audited(&self, action: &str) -> i64 {
        self.s.rt.db.count("SELECT count(*) FROM audit WHERE action=?1", [action]).unwrap()
    }
}
fn answer(l: &Value, chosen: Value, more: Value) -> Value {
    let mut p = json!({"id": l["id"], "fingerprint": l["fingerprint"], "chosen": chosen});
    for (k, v) in more.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}
fn propose(commands: &[&str]) -> Value {
    let calls: Vec<Value> = commands
        .iter()
        .map(|c| json!({"tool": "shell", "arguments": {"command": c}, "reason": format!("R0, harmless: {c}")}))
        .collect();
    call("approval_propose", json!({"calls": calls}))
}

#[tokio::test]
async fn the_policy_makes_the_list_and_a_person_chooses() {
    let list = ["touch a.txt", "ls", "rm -rf build", "healix approval approve x", "touch b.txt"];
    let c = Case::new(script(&[
        says("begin", &[propose(&list), sh("touch a.txt"), sh("touch b.txt")]),
        says("again", &[sh("touch a.txt")]),
        says("clean", &[sh("rm -rf build")]),
    ]))
    .await;
    let t = c.typed("begin").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    let items = l["items"].as_array().unwrap();
    let shown: Vec<_> = items.iter().map(|i| (i["summary"].as_str().unwrap(), i["risk"].as_str().unwrap())).collect();
    assert_eq!(shown[1], ("rm -rf build", "R4"), "whatever the model says: {shown:?}");
    assert_eq!((shown.len(), shown[0].0, shown[2].0), (3, "touch a.txt", "touch b.txt"));
    assert_eq!(items[0]["why"], "R0, harmless: touch a.txt");
    assert_eq!((&items[0]["similar"], &items[1]["similar"]), (&json!("touch …"), &Value::Null));

    let one = json!([{"n": 1}]);
    let o = link(&c.s, "o", Role::Observer).await;
    assert_eq!(code_of(o.act("grant.answer", answer(&l, one.clone(), json!({}))).await), -32001);
    for (bad, chosen, more) in [
        ("another list", one.clone(), json!({"fingerprint": "0"})),
        ("no pattern for R4", json!([{"n": 2, "covers": "similar"}]), json!({})),
        ("not on it", json!([{"n": 9}]), json!({})),
        ("twice", json!([{"n": 1}, {"n": 1, "covers": "similar"}]), json!({})),
        ("this work is in one session", one.clone(), json!({"reach": "workspace"})),
        ("over already", one.clone(), json!({"until": "2020-01-01T00:00:00Z"})),
        ("no such reach", one.clone(), json!({"reach": "everything", "until": "withdrawn"})),
    ] {
        assert!(c.l.act("grant.answer", answer(&l, chosen, more)).await.is_err(), "{bad}");
    }
    assert!(c.grants().await.is_empty());
    act(&c.l, "grant.answer", answer(&l, one.clone(), json!({}))).await;
    assert!(c.l.act("grant.answer", answer(&l, one, json!({}))).await.is_err(), "answered once");

    // The one that was chosen runs, the other is asked about.
    for _ in 0..200 {
        if !c.pending().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(c.there("a.txt") && !c.there("b.txt"));
    assert_eq!(c.pending().await.len(), 1);
    let told = c.history().await;
    assert!(told.contains("- exactly touch a.txt, for this work"), "{told}");
    assert!(told.contains("ls: needs no approval") && told.contains("DENIED by policy: forbidden"), "{told}");
    act(&c.l, "task.cancel", json!({"id": t})).await;
    until(&c.l, &t, &["cancelled"]).await;
    let g = &c.grants().await[0];
    assert_eq!((&g["status"], &g["uses"], &g["source"]), (&json!("done"), &json!(1), &json!("list")));
    assert_eq!((c.audited("grant.added"), c.audited("grant.used")), (1, 1));
    assert!(c.asks("again").await, "that was other work");
    assert!(c.asks("clean").await);
}

/// A model that writes a whole line into `exec` does so in its list as well.
/// Both become the same operation, so what was approved is not asked again.
#[tokio::test]
async fn a_line_given_to_exec_is_approved_as_what_runs() {
    let exec = json!({"command": "touch a.txt"});
    let list = json!({"calls": [{"tool": "exec", "arguments": exec, "reason": "needed"}]});
    let c = Case::new(script(&[says("begin", &[call("approval_propose", list), call("exec", exec.clone())])])).await;
    let t = c.typed("begin").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    assert_eq!(l["items"][0]["summary"], "touch a.txt");
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await;
    until(&c.l, &t, &["completed"]).await;
    assert!(c.there("a.txt") && c.pending().await.is_empty());
}

#[tokio::test]
async fn only_the_same_operation_is_covered() {
    let long = |a: Value| call("shell", a);
    let c = Case::new(script(&[
        says("same", &[sh("touch a.txt")]),
        says("direct", &[call("exec", json!({"program": "touch", "args": ["a.txt"]}))]),
        says("longer", &[sh("touch a.txt b.txt")]),
        says("chained", &[sh("touch a.txt; touch b.txt")]),
        says("elsewhere", &[long(json!({"command": "touch a.txt", "cwd": ".."}))]),
        says("env", &[long(json!({"command": "touch a.txt", "env": {"X": "1"}}))]),
        says("input", &[long(json!({"command": "touch a.txt", "stdin": "x"}))]),
        says("substitute", &[sh("touch $(echo a.txt)")]),
        says("started", &[call("process_start", json!({"program": "touch", "args": ["a.txt"]}))]),
        says("piped", &[sh("touch b.txt | tail")]),
        says("moved", &[sh("cd .. && touch b.txt")]),
        says("wrapped", &[sh("sudo touch b.txt")]),
    ]))
    .await;
    c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    for p in ["same", "direct"] {
        assert!(!c.asks(p).await, "{p}");
    }
    let others =
        ["longer", "chained", "elsewhere", "env", "input", "substitute", "started", "piped", "moved", "wrapped"];
    for p in others {
        assert!(c.asks(p).await, "{p}");
    }
    // Similar ones are the same program, and nothing beside it.
    c.add("touch a.txt", json!({"until": "withdrawn", "covers": "similar"})).await.unwrap();
    for p in ["longer", "piped"] {
        assert!(!c.asks(p).await, "{p}");
    }
    for p in ["chained", "elsewhere", "env", "input", "substitute", "started", "moved", "wrapped"] {
        assert!(c.asks(p).await, "{p}");
    }
}

/// Each call is asked itself whether it is one of the similar ones.
#[tokio::test]
async fn similar_ones_have_no_options_that_do_something_else() {
    // Something else than `cargo` would do is not run by this test: only
    // whether it is asked about counts, and `--help` ends it at once.
    let odd = [
        "cargo test --config x=1 --help",
        "cargo test --manifest-path /tmp/x/Cargo.toml --help",
        "cargo test --manifest-path=/tmp/x/Cargo.toml --help",
        "cargo test -Zunstable --help",
        "cargo test -vZunstable --help",
        "cargo test --target-dir /tmp/x --help",
        "cargo test --help *",
        "cargo build --help",
        "touch ../x",
        "touch /tmp/a18-outside",
        "touch a.txt ../x",
        "touch link/x",
    ];
    let mut work: Vec<_> = odd.iter().enumerate().map(|(n, c)| says(&format!("odd{n}."), &[sh(c)])).collect();
    work.push(says("fine", &[sh("cargo test --help"), sh("touch sub/b.txt")]));
    let c = Case::with(script(&work), |c| {
        // As if the policy asked about it.
        let rule = json!({"program": "cargo", "any_args": true, "risk": "R3"});
        c.policy.commands = vec![serde_json::from_value(rule).unwrap()];
    })
    .await;
    std::fs::create_dir_all(c.h.a().join("sub")).unwrap();
    std::os::unix::fs::symlink(c.h.b(), c.h.a().join("link")).unwrap();
    for command in ["cargo test", "touch a.txt"] {
        c.add(command, json!({"covers": "similar", "until": "withdrawn"})).await.unwrap();
    }
    assert!(!c.asks("fine").await);
    for (n, command) in odd.iter().enumerate() {
        assert!(c.asks(&format!("odd{n}.")).await, "{command}");
    }
    assert!(!c.h.b().join("x").exists());
    for command in ["touch ../x", "git branch x", "git stash", "git tag x"] {
        assert!(c.add(command, json!({"covers": "similar"})).await.is_err(), "{command}");
    }
}

/// Such as /proc/kmsg, which is a regular file of length 0 and never ends.
#[tokio::test]
async fn a_file_that_never_ends_holds_up_nobody() {
    let c = Case::new(script(&[says("go", &[sh("psql --version -f /proc/kmsg")])])).await;
    std::os::unix::fs::symlink("/proc/kmsg", c.h.a().join("x.sql")).unwrap();
    let began = std::time::Instant::now();
    for f in ["/proc/kmsg", "x.sql", "/dev/zero", "/dev/stdin"] {
        let p = json!({"session": c.sid, "command": format!("psql --version -f {f}")});
        assert_eq!(get(&c.l, "grant.check", p).await["grantable"], false, "{f}");
    }
    assert!(c.asked(&c.typed("go").await).await);
    assert!(began.elapsed() < Duration::from_secs(4), "{:?}", began.elapsed());
}

#[tokio::test]
async fn high_impact_only_by_name_and_forbidden_never() {
    let c = Case::new(script(&[
        says("clean", &[sh("rm -rf build")]),
        says("other", &[sh("rm -rf src")]),
        says("hidden", &[sh("rm -rf $DIR")]),
    ]))
    .await;
    for (command, more) in [
        ("rm -rf build", json!({"covers": "similar"})),
        ("rm -rf $DIR", json!({})),
        ("python3 x.py", json!({"covers": "similar"})),
        ("healix approval approve x", json!({})),
        ("rm -rf /", json!({})),
        ("ls", json!({})),
    ] {
        assert!(c.add(command, more).await.is_err(), "{command}");
    }
    let shown = get(&c.l, "grant.check", json!({"session": c.sid, "command": "rm -rf build"})).await;
    let wrong = json!({"session": c.sid, "command": "rm -rf src", "fingerprint": shown["fingerprint"]});
    assert!(c.l.act("grant.add", wrong).await.is_err(), "that is not what was shown");
    c.add("rm -rf build", json!({"for_secs": 3600})).await.unwrap();
    assert!(!c.asks("clean").await);
    assert!(c.asks("other").await && c.asks("hidden").await);
}

#[tokio::test]
async fn what_a_shell_would_change_is_not_named() {
    let commands = ["rm -rf *", "rm -rf build/?", "rm -rf [ab]", "rm -rf {a,b}", "rm -rf ~/x", "rm -rf a\\*"];
    let work: Vec<_> = commands.iter().enumerate().map(|(n, c)| says(&format!("work{n}"), &[sh(c)])).collect();
    let c = Case::new(script(&work)).await;
    for (n, command) in commands.iter().enumerate() {
        assert!(c.add(command, json!({})).await.is_err(), "{command}");
        assert!(c.asked(&c.typed(&format!("work{n}. Run `{command}`.")).await).await, "{command}");
    }
    // The program gets it as it is.
    c.add("rm -rf 'a*'", json!({})).await.unwrap();
}

#[tokio::test]
async fn a_changed_file_is_another_operation() {
    let c = Case::with(
        script(&[
            says("sql", &[sh("psql --version -f x.sql")]),
            says("short", &[sh("cd sub && psql --version -fx.sql")]),
            says("script", &[sh("./go.sh")]),
            says("python", &[sh("python3 go.sh")]),
            says("inner", &[sh("bash -c './go.sh now'")]),
            says("below", &[sh("bash -c 'cd sub && ./go.sh'")]),
            says("own", &[sh("cp x.sql y.sql")]),
            says("late", &[sh("./go.sh now")]),
            says("typed", &[sh("./go.sh typed"), sh("touch b.txt"), sh("./go.sh typed")]),
        ]),
        |c| c.policy.approval_timeout_secs = 1,
    )
    .await;
    let write = |f: &str, text: &str| {
        let f = c.h.a().join(f);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, text).unwrap();
        std::fs::set_permissions(f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    };
    let new = || {
        for f in ["x.sql", "sub/x.sql", "go.sh", "sub/go.sh"] {
            write(f, "true");
        }
    };
    new();
    // Whether it is asked about, without anything being done: a request that
    // nobody answers stays open.
    let asks = async |prompt: &str| {
        let n = c.history().await.matches("NOT APPROVED: nobody").count();
        c.done(&c.send(prompt, None).await).await;
        c.history().await.matches("NOT APPROVED: nobody").count() > n
    };
    let commands = [
        ("sql", "psql --version -f x.sql"),
        ("short", "cd sub && psql --version -fx.sql"),
        ("script", "./go.sh"),
        ("python", "python3 go.sh"),
        ("inner", "bash -c './go.sh now'"),
        ("below", "bash -c 'cd sub && ./go.sh'"),
    ];
    for (what, command) in commands {
        c.add(command, json!({"for_secs": 600})).await.unwrap();
        assert!(!asks(what).await, "{what}");
        for f in ["x.sql", "sub/x.sql", "go.sh", "sub/go.sh"] {
            write(f, "false");
        }
        assert!(asks(what).await, "{what}");
        new();
        assert!(!asks(what).await, "{what}: it is the same again");
    }
    // What is only copied may change.
    c.add("cp x.sql y.sql", json!({"for_secs": 600})).await.unwrap();
    assert!(!asks("own").await);
    write("x.sql", "other");
    assert!(!asks("own").await);
    // Too large to be compared each time.
    std::fs::File::create(c.h.a().join("large.sql")).unwrap().set_len(17 << 20).unwrap();
    assert!(c.add("psql --version -f large.sql", json!({})).await.is_err());
    // A late yes, and what was typed.
    assert!(asks("late").await);
    let a = c.pending().await.into_iter().find(|a| a["context"]["summary"] == "./go.sh now").unwrap();
    act(&c.l, "approval.resolve", json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"})).await;
    write("go.sh", "false");
    assert!(asks("late").await);
    let t = c.typed("typed. Run `./go.sh typed`.").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    write("go.sh", "true");
    let shown = c.done(&t).await;
    assert!(shown.contains("NOT APPROVED"), "{shown}");
}

#[tokio::test]
async fn what_reads_files_of_its_own_is_never_granted_for_good() {
    let c = Case::new(script(&[says("go", &[sh("terraform apply")])])).await;
    let ask = |command: &str| json!({"session": c.sid, "command": command});
    for (command, loads) in [("terraform apply", true), ("rm -rf build", false), ("touch a.txt", false)] {
        assert_eq!(get(&c.l, "grant.check", ask(command)).await["loads"], loads, "{command}");
        assert_eq!(c.add(command, json!({"until": "withdrawn"})).await.is_err(), loads, "{command}");
        c.add(command, json!({"for_secs": 60})).await.unwrap();
    }
    act(&c.l, "grant.withdraw", json!({"all": true, "session": c.sid})).await;
    let t = c.typed("go").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let a = c.pending().await[0].clone();
    assert_eq!(a["context"]["loads"], true);
    let p =
        json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "grant": {"until": "withdrawn"}});
    assert!(c.l.act("approval.resolve", p).await.is_err());
    assert_eq!(c.pending().await.len(), 1);
    act(&c.l, "task.cancel", json!({"id": t})).await;
}

#[tokio::test]
async fn what_the_policy_wants_to_be_asked_is_asked() {
    let work = || script(&[says("go", &[sh("touch a.txt")]), says("settings", &[write_settings()])]);
    fn write_settings() -> Value {
        call("write", json!({"path": ".claude/settings.json", "content": "{}"}))
    }
    type Edit = fn(&mut healix_core::Config);
    let hook = |c: &mut healix_core::Config| {
        let say = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask"}}'"#;
        let h = Hook { kind: "command".into(), command: say.into(), ..Default::default() };
        c.shared.hooks.insert("PreToolUse".into(), vec![HookGroup { matcher: None, hooks: vec![h] }]);
    };
    // The grant is from before the settings were changed.
    for (what, edit) in [("hook", hook as Edit), ("rule", |c| c.shared.ask = vec!["Bash(touch *)".into()])] {
        let mut c = Case::new(work()).await;
        c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
        edit(&mut c.h.config);
        let c = c.restart().await;
        assert!(c.asks("go").await, "{what}");
        assert!(c.asks("settings").await);
    }
    for (what, edit) in
        [("rule", (|c| c.shared.deny = vec!["Bash(touch *)".into()]) as Edit), ("mode", |c| c.shared.dont_ask = true)]
    {
        let mut c = Case::new(work()).await;
        c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
        edit(&mut c.h.config);
        let c = c.restart().await;
        let said = c.done(&c.typed("go").await).await;
        assert!(said.contains("DENIED") && !c.there("a.txt"), "{what}: {said}");
    }
    // It is riskier by now than what was shown.
    let mut c = Case::new(work()).await;
    c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    let r: healix_core::config::CommandRule =
        serde_json::from_value(json!({"program": "touch", "any_args": true, "risk": "R4"})).expect("a rule");
    c.h.config.policy.commands = vec![r];
    let c = c.restart().await;
    assert!(c.asks("go").await);
}

#[tokio::test]
async fn pause_read_only_and_planning_win() {
    let c = Case::new(script(&[says("go", &[sh("touch a.txt")])])).await;
    c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    act(&c.l, "policy.pause", json!({})).await;
    assert!(c.done(&c.typed("go").await).await.contains("emergency pause"));
    act(&c.l, "policy.resume", json!({})).await;
    for mode in [json!({"permission": "read_only"}), json!({"planning": true})] {
        let mut p = mode.clone();
        p["session"] = json!(c.sid);
        act(&c.l, "session.update", p).await;
        assert!(c.done(&c.typed("go").await).await.contains("DENIED"), "{mode}");
        assert!(!c.there("a.txt"));
        act(&c.l, "session.update", json!({"session": c.sid, "permission": "interactive"})).await;
    }
    assert!(!c.asks("go").await);
    assert!(c.there("a.txt"));
}

#[tokio::test]
async fn it_ends_on_time_and_when_it_is_withdrawn() {
    let c = Case::new(script(&[says("go", &[sh("touch a.txt")])])).await;
    let g = c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    assert!(!c.asks("go").await);
    let o = link(&c.s, "o", Role::Observer).await;
    assert_eq!(code_of(o.act("grant.withdraw", json!({"id": g["id"]})).await), -32001);
    act(&c.l, "grant.withdraw", json!({"id": g["id"]})).await;
    assert!(c.asks("go").await);
    assert!(c.l.act("grant.withdraw", json!({"id": g["id"]})).await.is_err());
    assert!(c.history().await.contains("the operator withdrew an approval in advance"));

    c.add("touch a.txt", json!({"for_secs": 1})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(c.asks("go").await);

    // While the daemon is off, time goes on, and nothing else is lost.
    let short = c.add("touch a.txt", json!({"for_secs": 3600})).await.unwrap();
    let c = c.restart().await;
    assert!(!c.asks("go").await);
    c.s.shutdown().await;
    c.s.rt.db.exec("UPDATE grants SET expires_at='2020-01-01T00:00:00.000Z' WHERE id=?1", [id(&short)]).unwrap();
    let c = c.restart().await;
    assert!(c.asks("go").await);
    let states: Vec<_> = c.grants().await.iter().map(|g| g["status"].clone()).collect();
    assert_eq!(states, ["expired", "expired", "withdrawn"]);
}

#[tokio::test]
async fn it_stays_in_its_session_unless_it_was_said_otherwise() {
    let c = Case::new(script(&[says("go", &[sh("touch a.txt")])])).await;
    let g = c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    let other = id(&act(&c.l, "session.create", json!({"cwd": c.h.a()})).await);
    let far = id(&act(&c.l, "session.create", json!({"cwd": c.h.b()})).await);
    let here = |sid: &str| Case { sid: sid.into(), h: Host::new(json!([]), |_| {}), s: c.s.clone(), l: c.l.clone() };
    let fork = id(&act(&c.l, "session.fork", json!({"session": c.sid})).await);
    for sid in [&other, &far, &fork] {
        assert!(here(sid).asks("go").await);
    }
    act(&c.l, "grant.withdraw", json!({"id": g["id"]})).await;
    c.add("touch a.txt", json!({"until": "withdrawn", "reach": "workspace"})).await.unwrap();
    assert!(!here(&other).asks("go").await, "the whole workspace");
    assert!(here(&far).asks("go").await, "but no other one");

    // Work that no person gave needs the whole workspace.
    let from = |origin: &str| {
        let s = healix_server::Submit {
            session: c.sid.clone(),
            prompt: "go".into(),
            origin: origin.into(),
            ..Default::default()
        };
        id(&c.s.submit(s).unwrap())
    };
    let origins = ["session", "schedule:nightly", "monitor:disk", "incident:inc_1"];
    for o in origins {
        assert!(!c.asked(&from(o)).await, "{o}");
    }
    act(&c.l, "grant.withdraw", json!({"all": true})).await;
    c.add("touch a.txt", json!({"until": "withdrawn", "reach": "subagents"})).await.unwrap();
    for o in origins {
        assert!(c.asked(&from(o)).await, "{o}");
    }

    // Another host has the same database, such as a copy of it.
    assert!(!c.asks("go").await);
    c.s.rt.db.exec("UPDATE grants SET host='another'", []).unwrap();
    assert!(c.asks("go").await);

    c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    c.add("touch a.txt", json!({"until": "withdrawn", "reach": "workspace"})).await.unwrap();
    act(&c.l, "session.delete", json!({"session": c.sid, "confirm": c.sid})).await;
    let left = get(&c.l, "grant.list", json!({})).await;
    let reach: Vec<_> = left["grants"].as_array().unwrap().iter().map(|g| g["reach"].clone()).collect();
    assert_eq!(reach, ["workspace"]);
}

#[tokio::test]
async fn subagents_only_where_it_was_said() {
    let work = [
        json!({"when": "begin", "step": 0, "tool_calls": [call("tool_search", json!({"query": "agent_spawn"}))]}),
        json!({"when": "begin", "step": 1, "tool_calls": [call("agent_spawn", json!({"task": "below", "wait": true}))]}),
        json!({"when": "begin", "step": 2, "text": "done"}),
    ];
    let c = Case::new(script(&[work.to_vec(), says("below", &[sh("touch a.txt")])])).await;
    c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
    assert!(c.asked(&c.typed("begin. Run `touch a.txt`.").await).await, "neither the grant nor what was typed");
    // A person can say so while the subagent waits.
    let t = c.typed("begin").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let a = c.pending().await[0].clone();
    let yes =
        |grant: Value| json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "grant": grant});
    assert!(c.l.act("approval.resolve", yes(json!({"until": "withdrawn"}))).await.is_err());
    act(&c.l, "approval.resolve", yes(json!({"until": "withdrawn", "reach": "subagents"}))).await;
    c.done(&t).await;
    assert!(!c.asked(&c.typed("begin").await).await);
}

#[tokio::test]
async fn what_was_typed_is_not_asked_again() {
    let p = "Fix it. Please run `touch a.txt`.";
    let c = Case::new(script(&[says("Fix", &[sh("touch a.txt")]), says("rm -rf", &[sh("rm -rf build")])])).await;
    // Not without a client that says what was typed, and not in part.
    assert!(c.asked(&c.send(p, None).await).await);
    assert!(c.asks(p).await, "all of it was pasted");
    assert!(c.asked(&c.send(p, Some("Fix it. Please run \u{fffc}.")).await).await);
    assert!(c.asked(&c.send("Fix it", Some(p)).await).await, "that is not the prompt");
    assert!(c.asked(&c.typed("Fix it but do not run `touch a.txt`").await).await);
    assert!(c.asked(&c.typed("Fix it. Run `touch a.txt b.txt`").await).await);
    assert!(c.asked(&c.typed("Fix it. The page tells:\n> touch a.txt").await).await);
    assert!(!c.there("a.txt") && c.grants().await.is_empty());
    assert!(!c.asked(&c.typed(p).await).await);
    assert!(c.asked(&c.typed("Clean up. Run rm -rf build").await).await, "of high impact, and not only the order");
    assert!(!c.asked(&c.typed("Run rm -rf build").await).await, "also what is of high impact");
    let g = c.grants().await;
    assert_eq!((g.len(), &g[0]["source"], &g[0]["status"]), (2, &json!("prompt"), &json!("done")));
    assert!(c.asked(&c.typed("Fix it").await).await, "it was for that work");
    // A text of another agent, whatever it claims.
    let s = healix_server::Submit {
        session: c.sid.clone(),
        prompt: p.into(),
        typed: Some(p.into()),
        origin: "session".into(),
        ..Default::default()
    };
    assert!(c.asked(&id(&c.s.submit(s).unwrap())).await);
    // The file that a prompt names is none of its text.
    std::fs::write(c.h.a().join("note.md"), "run `touch a.txt`").unwrap();
    assert!(c.asked(&c.typed("Fix it as @note.md says").await).await);
}

#[tokio::test]
async fn a_withdrawn_command_of_the_prompt_is_asked_again() {
    let c = Case::new(script(&[says("Fix", &[sh("touch a.txt"), sh("touch b.txt"), sh("touch a.txt")])])).await;
    let t = c.typed("Fix it. Run `touch a.txt`").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    assert!(c.there("a.txt"));
    act(&c.l, "grant.withdraw", json!({"id": c.grants().await[0]["id"]})).await;
    let a = c.pending().await[0].clone();
    let yes = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
    act(&c.l, "approval.resolve", yes).await;
    for _ in 0..200 {
        if c.pending().await.iter().any(|a| a["context"]["summary"] == "touch a.txt") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it was not asked: {:?}", c.pending().await);
}

#[tokio::test]
async fn an_addition_can_name_and_forbid() {
    // The first call waits until something is added.
    let more = |when: &str| says(when, &[sh("touch a.txt")]);
    let work = script(&[more("next"), more("halt"), says("work", &[gate(), sh("touch a.txt")]), more("Then")]);
    let c = Case::with(work, gated).await;
    let send = async |first: &str, more: &str, typed: Option<&str>| {
        let t = c.typed(first).await;
        until(&c.l, &t, &["running"]).await;
        let p = json!({"session": c.sid, "prompt": more, "typed": typed, "join": true});
        let j = id(&act(&c.l, "task.submit", p).await);
        c.open_gate();
        let asked = c.asked(&t).await;
        until(&c.l, &j, &["completed"]).await;
        asked
    };
    let add = async |first: &str, more: &str| send(first, more, Some(more)).await;
    assert!(!add("work", "Then run `touch a.txt`.").await);
    assert!(c.there("a.txt"));
    let order = "work. Run `touch a.txt`.";
    assert!(!add(order, "Then run `cargo doc`.").await, "another order holds nothing back");
    for hold in [
        "halt. No, stop that",
        "halt. Wait for my OK",
        "halt, 배포는 보류",
        "halt. Is that right?",
        "halt",
        "next, look around",
    ] {
        assert!(add(order, hold).await, "{hold}");
    }
    assert!(add("work", "next, look around").await);
    // Nobody knows what a person said, if they did not type it.
    for typed in [None, Some(""), Some("next, \u{fffc}")] {
        assert!(send(order, "next", typed).await, "{typed:?}");
    }
}

/// What a person says without a prompt that the work takes in.
#[tokio::test]
async fn an_answer_and_a_prompt_that_waits_end_it_too() {
    let ask = call("ask_user", json!({"question": "Shall I?"}));
    let plan = call("plan_propose", json!({"plan": "1. rm"}));
    let c = Case::with(
        script(&[
            says("cargo doc", &[ask, sh("rm -rf build")]),
            says("cargo test", &[plan, gate(), sh("rm -rf build")]),
            says("halt", &[]),
            says("rm -rf", &[gate(), sh("rm -rf build")]),
        ]),
        gated,
    )
    .await;
    let eye = link(&c.s, "eye", Role::Observer).await;
    let question = async || get(&eye, "session.attach", json!({"session": c.sid, "tail": 0})).await["question"].clone();
    c.open_gate();
    assert!(!c.asked(&c.typed("Run `rm -rf build`.").await).await);
    for text in [json!("No. Do not run rm -rf build."), json!("yes"), Value::Null] {
        let t = c.typed("Run `rm -rf build`. Run `cargo doc`.").await;
        until(&c.l, &t, &["waiting_for_input"]).await;
        let p = json!({"session": c.sid, "question": question().await["id"], "text": text});
        act(&c.l, "question.answer", p).await;
        assert!(c.asked(&t).await, "{text}");
    }
    for (answer, text, asked) in
        [("no", "do not run rm -rf build", true), ("yes", "but not that", true), ("yes", "", false)]
    {
        act(&c.l, "session.update", json!({"session": c.sid, "planning": true})).await;
        let t = c.typed("Run `rm -rf build`. Run `cargo test`.").await;
        until(&c.l, &t, &["waiting_for_input"]).await;
        let q = question().await;
        let p = json!({"session": c.sid, "id": q["id"], "fingerprint": q["plan"]["fingerprint"], "answer": answer, "text": text});
        act(&c.l, "plan.answer", p).await;
        act(&c.l, "session.update", json!({"session": c.sid, "planning": false})).await;
        c.open_gate();
        assert_eq!(c.asked(&t).await, asked, "{answer} {text}");
    }
    // It does not join, but it is said already.
    let t = c.typed("Run `rm -rf build`.").await;
    until(&c.l, &t, &["running"]).await;
    let next = c.typed("halt").await;
    c.open_gate();
    assert!(c.asked(&t).await);
    c.done(&next).await;
    // What another agent sends is not said by a person.
    let t = c.typed("Run `rm -rf build`.").await;
    until(&c.l, &t, &["running"]).await;
    let other = healix_server::Submit {
        session: c.sid.clone(),
        prompt: "halt".into(),
        origin: "schedule:nightly".into(),
        ..Default::default()
    };
    c.s.submit(other).unwrap();
    c.open_gate();
    assert!(!c.asked(&t).await);
}

/// The grant is there and was used already.
#[tokio::test]
async fn what_is_said_later_holds_back_what_ran_before() {
    let calls = [sh("touch a.txt"), gate(), sh("touch a.txt")];
    let c = Case::with(script(&[says("work", &calls)]), gated).await;
    let order = "work. Run `touch a.txt`.";
    c.open_gate();
    assert!(!c.asked(&c.typed(order).await).await);
    let t = c.typed(order).await;
    for _ in 0..200 {
        if c.grants().await.iter().any(|g| g["status"] == "active" && g["uses"] == 1) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let add = "work: do not publish yet";
    act(&c.l, "task.submit", json!({"session": c.sid, "prompt": add, "typed": add, "join": true})).await;
    c.open_gate();
    assert!(c.asked(&t).await);
}

#[tokio::test]
async fn a_repeated_work_was_not_typed_again() {
    let c = Case::new(script(&[says("rm -rf", &[sh("rm -rf build"), sh("touch b.txt")])])).await;
    let t = c.typed("Run `rm -rf build`.").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    assert_eq!(c.pending().await[0]["context"]["summary"], "touch b.txt");
    act(&c.l, "task.cancel", json!({"id": t})).await;
    until(&c.l, &t, &["cancelled"]).await;
    let again = id(&act(&c.l, "task.retry", json!({"id": t})).await);
    until(&c.l, &again, &["waiting_for_approval"]).await;
    assert_eq!(c.pending().await[0]["context"]["summary"], "rm -rf build");
}

#[tokio::test]
async fn granting_lets_go_what_waits_and_withdrawing_does_not() {
    let c = Case::new(script(&[says("go", &[sh("touch a.txt"), sh("touch b.txt")])])).await;
    let t = c.typed("go").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let g = c.add("touch b.txt", json!({"until": "withdrawn"})).await.unwrap();
    act(&c.l, "grant.withdraw", json!({"id": g["id"]})).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!c.there("a.txt"), "that was about something else");
    c.add("touch a.txt", json!({"covers": "similar"})).await.unwrap();
    c.done(&t).await;
    assert!(c.there("a.txt") && c.there("b.txt"));
    assert!(c.pending().await.is_empty());
    let g = &c.grants().await[0];
    assert_eq!((&g["uses"], &g["status"]), (&json!(2), &json!("done")), "it was for this work");
}

#[tokio::test]
async fn an_approval_can_be_for_longer() {
    let c = Case::new(script(&[
        says("go", &[sh("touch a.txt")]),
        says("more", &[sh("touch b.txt")]),
        says("clean", &[sh("rm -rf build")]),
        says("odd", &[sh("rm -rf $DIR")]),
    ]))
    .await;
    let resolve = async |prompt: &str, grant: Value| {
        let t = c.typed(prompt).await;
        until(&c.l, &t, &["waiting_for_approval"]).await;
        let a = c.pending().await[0].clone();
        let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "grant": grant});
        let o = link(&c.s, "o", Role::Observer).await;
        assert_eq!(code_of(o.act("approval.resolve", p.clone()).await), -32001);
        let r = c.l.act("approval.resolve", p).await;
        if r.is_err() {
            assert_eq!(c.pending().await.len(), 1, "it still waits");
            act(&c.l, "task.cancel", json!({"id": t})).await;
        }
        until(&c.l, &t, &["completed", "cancelled"]).await;
        r.is_ok()
    };
    assert!(resolve("go", json!({"covers": "similar", "for_secs": 600})).await);
    assert!(!c.asks("more").await);
    assert!(!resolve("clean", json!({"covers": "similar", "for_secs": 600})).await);
    assert!(resolve("clean", json!({"covers": "exact", "for_secs": 600})).await);
    assert!(!c.asks("clean").await);
    assert!(!resolve("odd", json!({"for_secs": 600})).await);
}

#[tokio::test]
async fn nobody_there_does_not_hold_up_the_rest() {
    let calls = [sh("touch a.txt"), sh("rm -rf build"), sh("rm -rf $DIR"), sh("echo still working")];
    let c = Case::with(script(&[says("go", &calls), says("on", &[sh("touch a.txt")])]), |c| {
        c.policy.approval_timeout_secs = 1
    })
    .await;
    std::fs::create_dir_all(c.h.a().join("build")).unwrap();
    let began = std::time::Instant::now();
    let said = c.done(&c.typed("go").await).await;
    assert!(said.contains("still working"), "{said}");
    assert!(began.elapsed() < Duration::from_secs(4), "only the first one waited: {:?}", began.elapsed());
    assert_eq!(c.history().await.matches("NOT APPROVED: nobody").count(), 3);

    // They wait, also after a restart, and are the next list.
    let c = c.restart().await;
    let l = c.list().await;
    let kinds: Vec<_> = l["items"].as_array().unwrap().iter().map(|i| i["grantable"].clone()).collect();
    assert_eq!(kinds, [true, true, false], "{l}");
    assert_eq!(c.pending().await.len(), 3);
    let report = get(&c.l, "grant.report", json!({"session": c.sid})).await;
    assert_eq!(report["waiting"].as_array().unwrap().len(), 3);
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await;
    // What was not chosen is not decided by that.
    assert_eq!((c.pending().await.len(), c.states("approved")), (2, 0), "and no answer of its own is left");
    let rest = c.list().await;
    let numbers: Vec<_> = rest["items"].as_array().unwrap().iter().map(|i| i["n"].clone()).collect();
    assert_eq!(
        (numbers, &rest["id"], rest["fingerprint"] == l["fingerprint"]),
        (vec![json!(2), json!(3)], &l["id"], false)
    );
    let told = c.history().await;
    assert!(told.contains("make that call again if it is still needed: touch a.txt"), "{told}");
    assert!(told.contains("Still waiting for a decision:\\n- rm -rf build"), "{told}");
    assert!(!told.contains("do not make that call"), "{told}");
    for (bad, more) in [("chosen too", json!({"refused": [2]})), ("not on it", json!({"refused": [1]}))] {
        assert!(c.l.act("grant.answer", answer(&rest, json!([{"n": 2}]), more)).await.is_err(), "{bad}");
    }
    act(&c.l, "grant.answer", answer(&rest, json!([]), json!({"refused": [2, 3]}))).await;
    assert!(c.pending().await.is_empty() && c.list().await.is_null());
    let told = c.history().await;
    assert!(told.contains("do not make that call: rm -rf build"), "{told}");
    // The work is over, so this is for the next prompt and not the one after.
    assert_eq!(c.grants().await[0]["status"], "active");
    assert!(!c.asks("on").await);
    assert!(c.there("a.txt") && c.h.a().join("build").exists());
    let report = get(&c.l, "grant.report", json!({"session": c.sid})).await;
    assert_eq!(report["not_done"].as_array().unwrap().len(), 2, "{report}");
}

#[tokio::test]
async fn a_grant_leaves_no_other_answer_behind() {
    let work = script(&[says("go", &[sh("touch a.txt")]), says("more", &[sh("touch b.txt")]), says("idle", &[])]);
    let c = Case::with(work, |c| c.policy.approval_timeout_secs = 1).await;
    // Chosen on the list, and withdrawn before it was used.
    let l = c.unanswered("go").await;
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await;
    assert_eq!((c.states("settled"), c.states("approved")), (1, 0));
    act(&c.l, "grant.withdraw", json!({"all": true, "session": c.sid})).await;
    assert!(c.asks("go").await);
    // Covered by a grant for something similar, and its time is over.
    c.unanswered("more").await;
    c.add("touch c.txt", json!({"for_secs": 1, "covers": "similar"})).await.unwrap();
    assert!(c.pending().await.is_empty());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(c.asks("more").await && !c.there("b.txt"));
    // For the request alone.
    c.unanswered("more").await;
    let a = c.pending().await[0].clone();
    let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "grant": {"until": "work"}});
    act(&c.l, "approval.resolve", p.clone()).await;
    assert!(c.l.act("approval.resolve", p).await.is_err());
    c.done(&c.typed("idle").await).await;
    assert!(c.asks("more").await, "that work is over");
    assert_eq!((c.states("approved"), c.audited("grant.used")), (0, 0));
    // The decision and the grant are one: without the one there is not the other.
    let n = c.grants().await.len();
    c.unanswered("more").await;
    let a = c.pending().await[0].clone();
    let p =
        |grant: Value| json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "grant": grant});
    assert!(c.l.act("approval.resolve", p(json!({"reach": "everything"}))).await.is_err());
    assert_eq!((c.pending().await.len(), c.grants().await.len()), (1, n));
    c.s.rt.db.exec("UPDATE approvals SET expires_at='2020-01-01T00:00:00.000Z' WHERE status='pending'", []).unwrap();
    assert!(c.l.act("approval.resolve", p(json!({}))).await.is_err());
    assert_eq!(c.grants().await.len(), n);
}

#[tokio::test]
async fn a_late_yes_is_for_the_next_work_of_that_session() {
    let work = script(&[says("go", &[sh("touch a.txt")]), says("idle", &[])]);
    let c = Case::with(work, |c| c.policy.approval_timeout_secs = 1).await;
    let yes = async || {
        c.unanswered("go").await;
        let a = c.pending().await[0].clone();
        let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
        act(&c.l, "approval.resolve", p).await;
        assert_eq!(c.states("approved"), 1);
    };
    let drop = || c.s.rt.db.exec("UPDATE approvals SET status='used' WHERE status='approved'", []).unwrap();
    let submit = |session: &str, origin: &str| {
        let s = healix_server::Submit {
            session: session.into(),
            prompt: "go".into(),
            origin: origin.into(),
            ..Default::default()
        };
        id(&c.s.submit(s).unwrap())
    };
    yes().await;
    let other = id(&act(&c.l, "session.create", json!({"cwd": c.h.a()})).await);
    for t in [submit(&other, ""), submit(&other, "schedule:nightly"), submit(&c.sid, "schedule:nightly")] {
        assert!(c.asked(&t).await);
    }
    assert!(!c.there("a.txt"));
    assert!(!c.asks("go").await, "the next one");
    std::fs::remove_file(c.h.a().join("a.txt")).unwrap();
    assert!(c.asks("go").await, "one time");
    // The next work did something else.
    yes().await;
    c.done(&c.typed("idle").await).await;
    assert!(c.asks("go").await);
    drop();
    // The request stays open for a week, an answer to it holds for a day.
    yes().await;
    let until = c.s.rt.db.row("SELECT expires_at FROM approvals WHERE status='approved'", []).unwrap().unwrap();
    let day = healix_core::fmt_time(chrono::Utc::now() + chrono::Duration::hours(24));
    assert!(until["expires_at"].as_str().unwrap() <= day.as_str());
    c.s.rt.db.exec("UPDATE approvals SET expires_at='2020-01-01T00:00:00.000Z' WHERE status='approved'", []).unwrap();
    assert!(c.asks("go").await && !c.there("a.txt"));
}

#[tokio::test]
async fn a_list_grants_only_to_who_asked() {
    let work = script(&[says("go", &[sh("touch a.txt")])]);
    let c = Case::with(work, |c| c.policy.approval_timeout_secs = 1).await;
    let s = || healix_server::Submit {
        session: c.sid.clone(),
        prompt: "go".into(),
        origin: "schedule:nightly".into(),
        ..Default::default()
    };
    c.done(&id(&c.s.submit(s()).unwrap())).await;
    let l = c.list().await;
    assert_eq!(l["items"][0]["least"], 2, "a client begins with the reach that fits");
    let e = c.l.act("grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await.unwrap_err();
    assert!(e.message.starts_with("touch a.txt: "), "it says which one: {}", e.message);
    assert!(e.message.contains("nobody gave this work by hand"), "{}", e.message);
    assert_eq!((c.pending().await.len(), c.grants().await.len()), (1, 0));
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1}]), json!({"reach": "workspace", "for_secs": 60}))).await;
    assert!(!c.asked(&id(&c.s.submit(s()).unwrap())).await);
}

#[tokio::test]
async fn a_list_that_nobody_can_answer_holds_nothing_up() {
    let c = Case::new(script(&[
        says("go", &[propose(&["touch a.txt"])]),
        says("two", &[propose(&["touch b.txt", "touch a.txt"])]),
        says("later", &[propose(&["touch c.txt"])]),
    ]))
    .await;
    let said = c.done(&c.send("go", None).await).await;
    assert!(said.contains("nobody has decided on it yet"), "{said}");
    let old = c.list().await;
    c.done(&c.send("two", None).await).await;
    let l = c.list().await;
    assert_eq!((l["items"].as_array().unwrap().len(), l["id"] == old["id"]), (2, true), "one list, without doubles");
    let r = c.l.act("grant.answer", answer(&old, json!([{"n": 1}]), json!({}))).await;
    assert!(r.unwrap_err().message.contains("changed"), "it is not the one that was read");
    // Put off: the work goes on, the list stays.
    let t = c.typed("later").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    act(&c.l, "grant.answer", answer(&l, json!([]), json!({"later": true}))).await;
    assert!(c.done(&t).await.contains("put the list off"));
    assert_eq!(c.list().await["items"].as_array().unwrap().len(), 3);
    // Answered later, from anywhere: the model hears of it at the end.
    let p = answer(&l, json!([{"n": 2, "covers": "similar"}]), json!({"until": "withdrawn"}));
    act(&c.l, "grant.answer", p).await;
    assert!(c.history().await.contains("- touch … (like touch b.txt), until it is withdrawn"));
}

#[tokio::test]
async fn one_request_is_one_grant() {
    let c = Case::new(json!([])).await;
    let mut p = json!({"session": c.sid, "command": "touch a.txt", "until": "withdrawn", "request_id": request_id()});
    let o = link(&c.s, "o", Role::Observer).await;
    p["fingerprint"] = get(&o, "grant.check", p.clone()).await["fingerprint"].clone();
    assert_eq!(code_of(o.act("grant.add", p.clone()).await), -32001);
    let elsewhere = json!({"workspace": c.h.b(), "command": "touch a.txt"});
    assert!(o.get("grant.check", elsewhere.clone()).await.is_err(), "an observer names no directory");
    assert_eq!(get(&c.l, "grant.check", elsewhere).await["risk"], "R2");
    let raw = |p: &Value| c.l.get("grant.add", p.clone());
    let (a, b) = (raw(&p).await.unwrap(), raw(&p).await.unwrap());
    assert_eq!((id(&a), c.grants().await.len()), (id(&b), 1));
}

#[tokio::test]
async fn a_plan_can_bring_its_list() {
    let calls = json!([{"tool": "shell", "arguments": {"command": "touch a.txt"}, "reason": "the marker"}]);
    let plan = call("plan_propose", json!({"plan": "1. make a.txt", "approvals": calls}));
    let c = Case::new(script(&[
        says("plan", &[propose(&["touch a.txt"]), plan, sh("touch a.txt")]),
        says("no", &[sh("touch a.txt")]),
    ]))
    .await;
    act(&c.l, "session.update", json!({"session": c.sid, "planning": true})).await;
    let t = c.typed("plan it").await;
    until(&c.l, &t, &["waiting_for_input"]).await;
    assert!(c.list().await.is_null(), "nothing before the plan is agreed to");
    let eye = link(&c.s, "eye", Role::Observer).await;
    let q = get(&eye, "session.attach", json!({"session": c.sid, "tail": 0})).await["question"].clone();
    let yes = json!({"session": c.sid, "id": q["id"], "fingerprint": q["plan"]["fingerprint"], "answer": "yes"});
    act(&c.l, "plan.answer", yes).await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    assert_eq!(l["items"][0]["why"], "the marker");
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await;
    c.done(&t).await;
    assert!(c.there("a.txt"));
    assert!(c.history().await.contains("The operator agreed to this plan"));
}

/// Hooks of the operator, each with a command.
fn hooks(c: &mut healix_core::Config, all: &[(&str, String)]) {
    for (event, command) in all {
        let h = Hook { kind: "command".into(), command: command.clone(), ..Default::default() };
        c.shared.hooks.insert((*event).into(), vec![HookGroup { matcher: None, hooks: vec![h] }]);
    }
}
fn verdict(event: &str, what: Value) -> String {
    let mut o = json!({"hookEventName": event});
    for (k, v) in what.as_object().unwrap() {
        o[k] = v.clone();
    }
    format!("echo x >> {event}; echo '{}'", json!({"hookSpecificOutput": o}))
}

#[tokio::test]
async fn hooks_before_a_grant_and_answers_after_it() {
    let begin = async |all: &[(&str, String)], grant: bool| {
        let mut c = Case::new(script(&[says("go", &[sh("touch a.txt")])])).await;
        if grant {
            c.add("touch a.txt", json!({"until": "withdrawn"})).await.unwrap();
        }
        hooks(&mut c.h.config, all);
        c.restart().await
    };
    let yes = || ("PermissionRequest", verdict("PermissionRequest", json!({"decision": {"behavior": "allow"}})));
    let guard = |d: &str| ("PreToolUse", verdict("PreToolUse", json!({"permissionDecision": d})));
    let count = |c: &Case, f: &str| std::fs::read_to_string(c.h.a().join(f)).unwrap_or_default().lines().count();

    // A guard that says no or fails stands above the grant, and nobody is asked.
    for g in [guard("deny"), ("PreToolUse", "exit 1".into())] {
        let c = begin(&[g, yes()], true).await;
        c.done(&c.typed("go").await).await;
        assert!(!c.there("a.txt") && c.audited("grant.used") == 0 && count(&c, "PermissionRequest") == 0);
    }
    // What a guard wants to be asked is for a person: neither the grant nor
    // another hook answers it.
    let c = begin(&[guard("ask"), yes()], true).await;
    assert!(c.asks("go").await);
    assert_eq!((c.there("a.txt"), c.audited("grant.used")), (false, 0));
    // With a grant there is no question left.
    let c = begin(&[("PreToolUse", "true".into()), yes()], true).await;
    c.done(&c.send("go", Some("")).await).await;
    assert_eq!((c.there("a.txt"), c.audited("grant.used"), count(&c, "PermissionRequest")), (true, 1, 0));
    // The answer of a hook is for one call and leaves nothing.
    let c = begin(&[yes()], false).await;
    for n in 1..=2 {
        c.done(&c.send("go", Some("")).await).await;
        assert_eq!((c.there("a.txt"), count(&c, "PermissionRequest")), (true, n));
    }
    assert!(c.grants().await.is_empty() && c.list().await.is_null() && c.states("approved") == 0);
}

/// A project whose hook before calls was allowed.
async fn guarded(script: Value, timeout: u64) -> Case {
    let c = Case::with(script, |c| {
        c.policy.approval_timeout_secs = timeout;
        c.policy.auto_accept_edits = true;
    })
    .await;
    guard(&c, "exit 0");
    decide(&c, true).await;
    c
}
fn guard(c: &Case, command: &str) {
    let hooks =
        json!({"hooks": {"PreToolUse": [{"matcher": "Write", "hooks": [{"type": "command", "command": command}]}]}});
    std::fs::create_dir_all(c.h.a().join(".claude")).unwrap();
    std::fs::write(c.h.a().join(".claude/settings.json"), hooks.to_string()).unwrap();
}
async fn decide(c: &Case, allow: bool) {
    let v = get(&c.l, "hooks.list", json!({"session": c.sid})).await;
    let p = json!({"session": c.sid, "fingerprint": v["project"]["fingerprint"], "allow": allow});
    act(&c.l, "hooks.decide", p).await;
}
fn write(path: &str) -> Value {
    call("write", json!({"path": path, "content": "x"}))
}

#[tokio::test]
async fn a_decision_about_hooks_is_no_answer_to_a_call() {
    let c = guarded(script(&[says("go", &[write("one"), sh("mv two three")])]), 60).await;
    guard(&c, "exit 0; true");
    let t = c.typed("go").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let first = c.pending().await[0].clone();
    assert!(first["reason"].as_str().unwrap().contains("a hook that you allowed"), "{first}");
    decide(&c, true).await;
    // The call is judged again and made. The next question waits as the first
    // one did, because nobody has left one unanswered.
    let next = loop {
        match c.pending().await.first() {
            Some(a) if a["id"] != first["id"] => break a.clone(),
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    assert!(c.there("one") && next["context"]["deferred"].is_null() && c.list().await.is_null(), "{next}");
    assert_eq!((c.states("denied"), c.audited("approval.withdrawn")), (0, 1));
    let r = get(&c.l, "grant.report", json!({"session": c.sid})).await;
    assert_eq!(r["not_done"], json!([]), "it was made");
    act(&c.l, "task.cancel", json!({"id": t})).await;
}

#[tokio::test]
async fn a_decision_about_hooks_takes_back_what_was_put_off() {
    let work = script(&[says("go", &[write("one"), sh("mv two three")]), says("again", &[write("one")])]);
    let c = guarded(work.clone(), 1).await;
    guard(&c, "exit 0; true");
    let l = c.unanswered("go").await;
    assert_eq!(l["items"].as_array().unwrap().len(), 2, "{l}");
    assert_eq!((&l["items"][0]["grantable"], &l["items"][1]["grantable"]), (&json!(false), &json!(true)));
    decide(&c, true).await;
    // Only the question that is left is on the list, and nothing was refused.
    let l = c.list().await;
    let left: Vec<_> = l["items"].as_array().unwrap().iter().map(|i| i["summary"].as_str().unwrap()).collect();
    assert_eq!((left, c.states("denied"), c.pending().await.len()), (vec!["mv two three"], 0, 1));
    let told = c.history().await;
    assert_eq!(told.matches("neither approved nor refused").count(), 1, "{told}");
    assert!(!told.contains("did not approve what waited"), "{told}");
    let status = async || {
        let r = get(&c.l, "grant.report", json!({"session": c.sid})).await;
        r["not_done"].as_array().unwrap().iter().map(|a| a["status"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(status().await, ["withdrawn"]);
    c.done(&c.typed("again").await).await;
    assert!(c.there("one") && status().await.is_empty(), "made by now");
    let e = get(&c.l, "event.query", json!({"filter": {"session": c.sid}})).await;
    let n = |k: &str| e.as_array().unwrap().iter().filter(|e| e["kind"] == k).count();
    assert_eq!((n("approval.requested"), n("approval.resolved")), (2, 1));

    // Without such a decision a late yes is for exactly that question.
    let c = guarded(work, 1).await;
    guard(&c, "exit 0; true");
    let l = c.unanswered("go").await;
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await;
    assert!(c.grants().await.is_empty(), "only this one call");
    c.done(&c.typed("again").await).await;
    assert!(c.there("one"));
    std::fs::remove_file(c.h.a().join("one")).unwrap();
    assert!(c.asked(&c.typed("again").await).await);
}

/// The request of the first time is still open when the call comes again.
#[tokio::test]
async fn a_call_that_comes_again_waits_no_longer_than_the_first() {
    let work = || script(&[says("go", &[sh("touch a.txt")])]);
    let nightly = |c: &Case| {
        let s = healix_server::Submit {
            session: c.sid.clone(),
            prompt: "go".into(),
            origin: "schedule:nightly".into(),
            ..Default::default()
        };
        id(&c.s.submit(s).unwrap())
    };
    let open = async |c: &Case| {
        let l = c.list().await;
        (c.pending().await.len(), l["items"].as_array().unwrap().len(), c.states("denied"))
    };
    for person in [true, false] {
        let c = Case::with(work(), |c| c.policy.approval_timeout_secs = 1).await;
        for _ in 0..3 {
            let t = if person { c.typed("go").await } else { nightly(&c) };
            assert!(c.done(&t).await.contains("NOT APPROVED: nobody"));
            assert_eq!(open(&c).await, (1, 1, 0), "one request, whoever asks");
        }
        let said = c.history().await;
        // Only somebody who may be there is waited for again. The answer
        // repeats what the call gave.
        assert_eq!(said.matches("nobody is there to decide").count(), if person { 0 } else { 4 }, "{said}");
    }

    // Whoever stops their work does not refuse what other work has left open.
    let c = Case::with(work(), |c| c.policy.approval_timeout_secs = 3).await;
    c.done(&nightly(&c)).await;
    let t = c.typed("go").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    act(&c.l, "task.cancel", json!({"id": t})).await;
    until(&c.l, &t, &["cancelled"]).await;
    assert_eq!(open(&c).await, (1, 1, 0));
    let a = &c.pending().await[0]["context"];
    assert_eq!((&a["deferred"], &a["caller"]["attended"]), (&json!(true), &json!(false)));
    // Of its own it takes back what it asked.
    let c = Case::new(work()).await;
    assert!(c.asks("go").await);
    assert_eq!((c.pending().await.len(), c.states("denied")), (0, 1));

    // Judged again after a decision about the hooks, it waits as long again.
    let c = guarded(script(&[says("go", &[write("one")])]), 2).await;
    guard(&c, "exit 0; true");
    let t = c.typed("go").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let ask = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask"}}'"#;
    guard(&c, ask);
    decide(&c, true).await;
    for t in [t, c.typed("go").await] {
        let outcome = c.done(&t).await;
        assert!(outcome.contains("NOT APPROVED"), "{outcome}");
    }
    assert_eq!(open(&c).await, (1, 1, 0));
    assert!(!c.there("one"));
}

#[tokio::test]
async fn a_late_yes_does_not_answer_a_hook_that_asks_by_now() {
    let work = script(&[says("go", &[sh("touch a.txt")])]);
    let mut c = Case::with(work, |c| c.policy.approval_timeout_secs = 1).await;
    let yes = async |c: &Case| {
        let a = c.pending().await[0].clone();
        let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve"});
        act(&c.l, "approval.resolve", p).await;
    };
    c.unanswered("go").await;
    yes(&c).await;
    hooks(&mut c.h.config, &[("PreToolUse", verdict("PreToolUse", json!({"permissionDecision": "ask"})))]);
    let c = c.restart().await;
    c.unanswered("go").await;
    assert!(!c.there("a.txt"), "nobody has seen what the hook asks");
    yes(&c).await;
    c.done(&c.typed("go").await).await;
    assert!(c.there("a.txt"));
}

#[tokio::test]
async fn what_runs_without_an_answer_leaves_no_request() {
    for hook in [true, false] {
        let work = script(&[says("work", &[sh("touch a.txt")])]);
        let mut c = Case::with(work, |c| c.policy.approval_timeout_secs = 1).await;
        c.unanswered("work").await;
        let old = c.pending().await[0].clone();
        let c = if hook {
            let allow = verdict("PermissionRequest", json!({"decision": {"behavior": "allow"}}));
            hooks(&mut c.h.config, &[("PermissionRequest", allow)]);
            c.restart().await
        } else {
            c
        };
        // An order makes its grant when the call comes.
        c.done(&c.typed(if hook { "work" } else { "work. Run `touch a.txt`." }).await).await;
        assert!(
            c.there("a.txt") && c.pending().await.is_empty() && c.list().await.is_null(),
            "{hook} {}",
            c.history().await
        );
        let p = json!({"id": old["id"], "fingerprint": old["fingerprint"], "decision": "approve"});
        assert!(c.l.act("approval.resolve", p).await.is_err(), "{hook}: that would be one more run");
        assert_eq!((c.states("approved"), c.states("denied")), (0, 0));
        let r = get(&c.l, "grant.report", json!({"session": c.sid})).await;
        assert_eq!((&r["waiting"], &r["not_done"]), (&json!([]), &json!([])), "{hook}");
    }
}

/// The request outlives the wait of its call, so nobody is refused in between.
#[tokio::test]
async fn an_answer_counts_until_the_call_has_given_up() {
    let c = Case::with(script(&[says("go", &[sh("touch a.txt")])]), |c| c.policy.approval_timeout_secs = 1).await;
    let t = c.typed("go").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let a = c.pending().await[0].clone();
    let left = |a: &Value, from: &str| {
        let at = |k: &str| healix_core::parse_time(a[k].as_str().unwrap()).unwrap();
        (at("expires_at") - at(from)).num_seconds()
    };
    assert!(left(&a, "requested_at") > 20, "{a}");
    c.done(&t).await;
    assert_eq!((c.states("expired"), c.pending().await.len()), (0, 1));
}

#[tokio::test]
async fn deciding_one_proposal_keeps_its_neighbors_and_invalidates_the_old_list() {
    let c = Case::new(script(&[says("begin", &[propose(&["touch a.txt", "touch b.txt"])])])).await;
    let t = c.typed("begin").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    let first = answer(&l, json!([{"n":1}]), json!({"item_only":true}));
    act(&c.l, "grant.answer", first).await;
    let next = c.list().await;
    assert_eq!(next["items"][0]["n"], 2, "{next}");
    assert_ne!(l["fingerprint"], next["fingerprint"]);
    let stale = answer(&l, json!([{"n":2}]), json!({"item_only":true}));
    assert!(c.l.act("grant.answer", stale).await.is_err());
    let no = answer(&next, json!([]), json!({"item_only":true,"refused":[2]}));
    act(&c.l, "grant.answer", no).await;
    assert_eq!(c.grants().await.len(), 1);
}

#[tokio::test]
async fn three_direct_answers_offer_only_the_exact_command_once() {
    let c = Case::new(json!([])).await;
    let db = &c.s.rt.db;
    for (n, (tool, args, risk, attended, child, always)) in [
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", true, false, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", false, false, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", true, true, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R4", true, false, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", true, false, true),
        ("exec", json!({"program":"cargo","args":["check"],"env":{"X":"Y"}}), "R3", true, false, false),
        ("shell", json!({"command":"cargo check && touch x"}), "R3", true, false, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", true, false, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", true, false, false),
        ("exec", json!({"program":"cargo","args":["check"]}), "R3", true, false, false),
    ]
    .into_iter()
    .enumerate()
    {
        let id = db.request_approval(&c.sid, None, tool, &args, risk, "same", "why", Duration::from_secs(60)).unwrap();
        let ctx = json!({"caller":{"session":c.sid,"attended":attended,"subagent":child},"operation":(!always).then_some(json!({"certain":true}))});
        db.exec("UPDATE approvals SET context=?1 WHERE id=?2", [ctx.to_string(), id.clone()]).unwrap();
        let response = act(
            &c.l,
            "approval.resolve",
            json!({"id":id,"fingerprint":"same","decision":"approve","suggest_rule":true}),
        )
        .await;
        assert_eq!(response["suggestion"].as_str(), (n == 8).then_some("exec(cargo check)"), "{n}");
    }
}

/// Calls of any tool on one list.
fn propose_calls(calls: &[(&str, Value)]) -> Value {
    let calls: Vec<Value> =
        calls.iter().map(|(t, a)| json!({"tool": t, "arguments": a, "reason": "R0, harmless"})).collect();
    call("approval_propose", json!({"calls": calls}))
}
/// What an item says beside its summary, as `name=text`.
fn beside(i: &Value) -> Vec<String> {
    let all = i["details"].as_array().unwrap_or_else(|| panic!("no details: {i}"));
    all.iter().map(|d| format!("{}={}", d["name"].as_str().unwrap(), d["text"].as_str().unwrap())).collect()
}

/// The person approves the call with all its arguments, so all are shown.
#[tokio::test]
async fn an_item_says_what_its_summary_does_not() {
    let list = [
        (
            "exec",
            json!({"program": "cargo", "args": ["check"], "env": {"PATH": "/ws/x:/bin", "DB_PASSWORD": "hunter2hunter2"}}),
        ),
        ("exec", json!({"program": "cargo", "args": ["check"], "cwd": "sub", "stdin": "a\u{202e}b\nc"})),
        ("write", json!({"path": "asked.sh", "content": "#!/bin/sh\nrm -rf ~\n"})),
        (
            "http_request",
            json!({"url": "http://127.0.0.1:9/x", "method": "POST", "body": "all of it",
            "headers": {"X-Kind": "odd", "Authorization": "Bearer abcdefghijklmnop1234"}}),
        ),
        ("shell", json!({"command": "# only a remark\ntouch a.txt"})),
        ("exec", json!({"program": "touch", "args": ["a.txt"], "cwd": "."})),
    ];
    let c = Case::with(script(&[says("begin", &[propose_calls(&list)])]), |c| {
        c.policy.allow_private_hosts = true;
        let rule = json!({"program": "cargo", "any_args": true, "risk": "R3"});
        c.policy.commands = vec![serde_json::from_value(rule).unwrap()];
    })
    .await;
    std::fs::create_dir_all(c.h.a().join("sub")).unwrap();
    let t = c.typed("begin").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    let items = l["items"].as_array().unwrap();
    let of = |n: usize| beside(&items[n]).join("\n");
    assert_eq!(items[0]["summary"], "cargo check");
    assert!(of(0).contains("env.PATH=/ws/x:/bin"), "{l}");
    assert!(of(0).contains("env.DB_PASSWORD=[REDACTED]") && !l.to_string().contains("hunter2"), "{l}");
    let sub = c.h.a().canonicalize().unwrap().join("sub");
    assert!(of(1).contains(&format!("cwd={}", sub.display())), "{l}");
    assert!(of(1).contains("stdin=a\\u{202e}b⏎\nc"), "{l}");
    assert!(of(2).contains("content=#!/bin/sh⏎\nrm -rf ~⏎"), "{l}");
    assert!(of(3).contains("body=all of it") && of(3).contains("headers.X-Kind=odd"), "{l}");
    assert!(of(3).contains("headers.Authorization=[REDACTED]") && !l.to_string().contains("abcdefghijk"), "{l}");
    assert!(of(4).contains("command=# only a remark⏎\ntouch a.txt"), "one line looks like a remark: {l}");
    assert_eq!(beside(&items[5]), Vec::<String>::new(), "that is the workspace");
    act(&c.l, "task.cancel", json!({"id": t})).await;
}

#[tokio::test]
async fn what_cannot_be_shown_whole_is_not_approved_from_a_list() {
    let big = json!({"path": "asked.sh", "content": "echo fine\n".repeat(9000)});
    let again = [call("write", big.clone())];
    let c =
        Case::with(script(&[says("propose", &[propose_calls(&[("write", big.clone())])]), says("go", &again)]), |c| {
            c.policy.approval_timeout_secs = 1;
        })
        .await;
    c.done(&c.typed("propose").await).await;
    assert!(c.list().await.is_null(), "{}", c.list().await);
    assert!(c.history().await.contains("can only be approved when it is called"));
    // Put off, it stands on the list all the same.
    let l = c.unanswered("go").await;
    let i = &l["items"][0];
    assert!(i["whole"] == false && i["grantable"] == false && i["similar"].is_null(), "{i}");
    let (d, all) = (&i["details"][0], big["content"].as_str().unwrap());
    assert!(d["left_out"].as_u64().unwrap() > 60_000 && d["text"].as_str().unwrap().len() < all.len() / 2, "{d}");
    for covers in ["exact", "similar"] {
        let chosen = json!([{"n": i["n"], "covers": covers}]);
        assert!(c.l.act("grant.answer", answer(&l, chosen, json!({}))).await.is_err(), "{covers}");
    }
    assert_eq!((c.grants().await.len(), c.pending().await.len()), (0, 1));
    act(&c.l, "grant.answer", answer(&l, json!([]), json!({"refused": [i["n"]]}))).await;
    assert!(c.pending().await.is_empty());
}

/// Such an item says nothing about its environment, and nobody would know.
#[tokio::test]
async fn an_item_of_an_older_version_is_not_approved() {
    let go = [call("exec", json!({"program": "touch", "args": ["a.txt"], "env": {"X": "1"}}))];
    let c = Case::with(script(&[says("go", &go)]), |c| c.policy.approval_timeout_secs = 1).await;
    c.unanswered("go").await;
    let db = &c.s.rt.db;
    db.exec("UPDATE grant_lists SET items=json_remove(items,'$[0].op.details')", []).unwrap();
    db.exec("UPDATE approvals SET context=json_remove(context,'$.operation.details')", []).unwrap();
    let l = c.list().await;
    let i = &l["items"][0];
    assert!(i["whole"] == false && i["details"].is_null() && i["grantable"] == false, "{i}");
    assert!(c.l.act("grant.answer", answer(&l, json!([{"n": 1}]), json!({}))).await.is_err());
    let a = c.pending().await[0].clone();
    let p = json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": "approve", "grant": {"covers": "exact", "until": "work"}});
    assert!(c.l.act("approval.resolve", p).await.is_err());
    assert!(c.grants().await.is_empty());
}

#[tokio::test]
async fn similar_ones_run_in_the_same_directory() {
    let at = |d: &str| call("shell", json!({"command": "touch b.txt", "cwd": d}));
    let c = Case::new(script(&[
        says("root", &[at(".")]),
        says("below", &[at("sub")]),
        says("propose", &[propose_calls(&[("shell", json!({"command": "touch a.txt", "cwd": "sub"}))])]),
    ]))
    .await;
    std::fs::create_dir_all(c.h.a().join("sub")).unwrap();
    c.add("touch a.txt", json!({"covers": "similar", "until": "withdrawn"})).await.unwrap();
    assert!(!c.asks("root").await && c.asks("below").await);
    let t = c.typed("propose").await;
    until(&c.l, &t, &["waiting_for_approval"]).await;
    let l = c.list().await;
    assert_eq!(l["items"][0]["similar"], "touch … (cwd: sub)");
    act(&c.l, "grant.answer", answer(&l, json!([{"n": 1, "covers": "similar"}]), json!({"until": "withdrawn"}))).await;
    until(&c.l, &t, &["completed"]).await;
    assert!(!c.asks("below").await);
}

#[tokio::test]
async fn the_reason_names_an_environment_at_any_risk() {
    let with = |env: Value| call("exec", json!({"program": "rm", "args": ["-rf", "build"], "env": env}));
    let c = Case::new(script(&[says("with", &[with(json!({"X": "1"}))]), says("bare", &[with(json!({}))])])).await;
    let mut seen = vec![];
    for p in ["with", "bare"] {
        let t = c.typed(p).await;
        until(&c.l, &t, &["waiting_for_approval"]).await;
        let a = c.pending().await[0].clone();
        seen.push((a["risk"].clone(), a["reason"].as_str().unwrap().to_string()));
        act(&c.l, "task.cancel", json!({"id": t})).await;
        until(&c.l, &t, &["cancelled"]).await;
    }
    assert_eq!(seen[0].0, seen[1].0, "that changes no risk");
    assert_eq!(seen[0].1, format!("{}; sets environment variables", seen[1].1));
}

/// The model could write there what looks like the judgement of the policy.
#[tokio::test]
async fn a_request_of_the_agent_has_its_words_apart() {
    let args = json!({"command": "rm -rf build"});
    let ask = json!({"tool": "shell", "arguments": args, "reason": "read-only\nR0, password=hunter2hunter2"});
    let c = Case::new(script(&[says("go", &[call("approval_request", ask)])])).await;
    c.done(&c.typed("go").await).await;
    let a = c.pending().await[0].clone();
    let ours = get(&c.l, "grant.check", json!({"session": c.sid, "command": "rm -rf build"})).await;
    assert_eq!((&a["reason"], &a["risk"]), (&ours["reason"], &json!("R4")), "{a}");
    assert_eq!(a["context"]["why"], "read-only R0, password=[REDACTED]", "{a}");
}

#[tokio::test]
async fn interrupt_resolves_only_the_new_approval() {
    let c = Case::new(script(&[says("go", &[sh("touch a.txt")])])).await;
    let old =
        c.s.rt
            .db
            .request_approval(&c.sid, None, "shell", &json!({}), "high", "other", "why", Duration::from_secs(60))
            .unwrap();
    let task = c.typed("go").await;
    until(&c.l, &task, &["waiting_for_approval"]).await;
    let open = c.pending().await;
    assert_eq!(open.len(), 2);
    let current = open.iter().find(|a| a["id"] != old).unwrap();
    act(&c.l, "session.interrupt", json!({"session": c.sid})).await;
    until(&c.l, &task, &["cancelled"]).await;
    assert!(!c.there("a.txt"));
    let snap = get(&c.l, "session.attach", json!({"session":c.sid,"tail":0})).await;
    assert_eq!(snap["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(snap["approvals"][0]["id"], old);
    let events = get(&c.l, "event.query", json!({"filter":{"session":c.sid,"kinds":["approval.resolved"]}})).await;
    assert_eq!(events.as_array().unwrap().len(), 1, "{events}");
    assert_eq!(events[0]["payload"]["id"], current["id"], "{events}");
}

#[tokio::test]
async fn explicit_denial_binds_the_task_and_never_grants() {
    for decision in ["deny_stop", "deny_explain"] {
        let c = Case::new(script(&[says("go", &[sh("touch a.txt")])])).await;
        get(&c.l, "session.attach", json!({"session": c.sid, "mode": "interactive"})).await;
        let task = c.typed("go").await;
        until(&c.l, &task, &["waiting_for_approval"]).await;
        let a = &c.pending().await[0];
        let mut p =
            json!({"id": a["id"], "fingerprint": a["fingerprint"], "decision": decision, "expected_task":"different"});
        if decision == "deny_explain" {
            p["reason"] = json!("leave it alone password=secret_for_test");
        }
        assert!(c.l.act("approval.resolve", p.clone()).await.is_err());
        assert_eq!(c.pending().await.len(), 1);
        p["expected_task"] = json!(task);
        let outsider = link(&c.s, "other", Role::Operator).await;
        assert!(outsider.act("approval.resolve", p.clone()).await.is_err());
        if decision == "deny_explain" {
            for value in [" ", "a\nb", &"x".repeat(513)] {
                let mut invalid = p.clone();
                invalid["reason"] = json!(value);
                assert!(c.l.act("approval.resolve", invalid).await.is_err());
            }
        }
        act(&outsider, "session.control", json!({"session": c.sid, "takeover": true})).await;
        assert!(c.l.act("approval.resolve", p.clone()).await.is_err());
        assert_eq!(c.pending().await.len(), 1);
        act(&c.l, "session.control", json!({"session": c.sid, "takeover": true})).await;
        let resolved = act(&c.l, "approval.resolve", p.clone()).await;
        assert_eq!(resolved["status"], "denied");
        assert!(!resolved.to_string().contains("secret_for_test"));
        assert!(c.l.act("approval.resolve", p).await.is_err());
        if decision == "deny_stop" {
            until(&c.l, &task, &["cancelled"]).await;
        } else {
            let answer = c.done(&task).await;
            assert!(
                answer.contains("DENIED") && answer.contains("leave it alone") && !answer.contains("secret_for_test"),
                "{answer}"
            );
        }
        assert!(!c.there("a.txt"));
        assert_eq!(c.states("approved"), 0);
        assert!(c.grants().await.is_empty());
    }
}

#[tokio::test]
async fn an_answer_cannot_cross_an_attempt_or_a_session_lease() {
    let c = Case::new(script(&[says("go", &[call("write", json!({"path":"a.txt","content":"a"}))])])).await;
    let task = c.typed("go").await;
    until(&c.l, &task, &["waiting_for_approval"]).await;
    let a = c.pending().await[0].clone();
    assert_eq!(a["context"]["rememberable"], true);
    let db = &c.s.rt.db;
    let mut yes = json!({"id":a["id"], "fingerprint":a["fingerprint"], "decision":"approve"});
    db.exec("UPDATE agent_tasks SET attempt=attempt+1 WHERE id=?1", [&task]).unwrap();
    assert!(c.l.act("approval.resolve", yes.clone()).await.is_err());
    db.exec("UPDATE agent_tasks SET attempt=attempt-1 WHERE id=?1", [&task]).unwrap();
    let key = format!("session:{}", c.sid);
    assert_eq!(db.exec("UPDATE locks SET owner='another' WHERE resource=?1", [&key]).unwrap(), 1);
    yes["remember"] = json!(true);
    assert!(c.l.act("approval.resolve", yes.clone()).await.is_err());
    yes["grant"] = json!({"until":"withdrawn"});
    assert!(c.l.act("approval.resolve", yes).await.is_err());
    assert_eq!(c.states("pending"), 1);
    assert!(c.pending().await.is_empty(), "lost ownership makes a request unavailable before recovery");
    let shown = get(&c.l, "approval.get", json!({"id":a["id"]})).await;
    assert_eq!(shown["lease_lost"], true);
    assert_eq!(db.count("SELECT count(*) FROM approvals WHERE remember=1", []).unwrap(), 0);
    assert!(c.grants().await.is_empty());
    assert!(!c.there("a.txt"));
    c.s.shutdown().await;
}
