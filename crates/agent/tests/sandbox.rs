//! Commands of the agent in the sandbox, with real programs. Where a system
//! should have a sandbox and has none, these tests fail and say so.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::i18n::Said;
use healix_core::{Config, Paths, settings};
use healix_platform::ExecSpec;
use healix_providers::Message;
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

struct TestUi {
    answer: Approval,
    asked: Mutex<Vec<String>>,
}
#[async_trait]
impl Ui for TestUi {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.asked.lock().unwrap().push(format!("{} {}", r.risk, r.tool));
        self.answer
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    rt: Arc<Runtime>,
    ui: Arc<TestUi>,
}

/// Each command is a step of its own. `sandbox` and `own` are parts of the
/// settings of the person.
fn env(calls: &[Value], sandbox: Value, own: Value) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for d in ["ws", "other", "home"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    std::fs::write(root.join("other/file"), "PUBLIC").unwrap();
    std::fs::write(root.join("key"), "sk-FROM-FILE").unwrap();
    let mut script: Vec<Value> = calls.iter().enumerate().map(|(i, c)| json!({"step": i, "tool_calls": [c]})).collect();
    script.push(json!({"step": calls.len(), "text": "end"}));
    std::fs::write(root.join("script.json"), json!(script).to_string()).unwrap();
    let mut doc = json!({"model": "mock/m", "sandbox": sandbox, "healix": {"providers": {
        "mock": {"kind": "mock", "script": root.join("script.json")},
        "other": {"kind": "openai", "base_url": "http://127.0.0.1:9/v1", "api_key": format!("file:{}", root.join("key").display())}}}});
    for (k, v) in own.as_object().into_iter().flatten() {
        doc["healix"][k] = v.clone();
    }
    let paths = Paths::under(&root.join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.config_file(), doc.to_string()).unwrap();
    let c: Config = settings::parse(&doc.to_string(), &paths.config_file()).unwrap();
    assert_eq!(c.validate(), Vec::<String>::new());
    let db = Db::open(&paths.database()).unwrap();
    let ui = Arc::new(TestUi { answer: Approval::Once, asked: Default::default() });
    Env { rt: Runtime::new(c, paths, db).unwrap(), ui, root, _dir: dir }
}
fn sh(c: &str) -> Value {
    // On Windows whatever is there; only `echo` is used.
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    json!({"name": "shell", "arguments": {"command": c, "shell": shell}})
}
fn on() -> Value {
    json!({"enabled": true})
}
#[cfg(unix)]
fn needed() {
    if let Err(e) = healix_platform::sandbox::support() {
        panic!("NOT RUN: there is no sandbox on this computer: {e}");
    }
}

impl Env {
    fn ws(&self) -> PathBuf {
        self.root.join("ws")
    }
    fn session(&self, dir: &Path) -> Arc<session::Session> {
        self.rt.create_session("chat", dir).unwrap()
    }
    /// The results of all calls.
    async fn go_in(&self, dir: &Path) -> Vec<String> {
        let s = self.session(dir);
        self.rt.run_turn(&s, "go", self.ui.clone(), &CancellationToken::new()).await.unwrap();
        let h = self.rt.sessions.history(&s.id).unwrap();
        h.into_iter()
            .filter_map(|(_, m)| if let Message::Tool { content, .. } = m { Some(content) } else { None })
            .collect()
    }
    async fn go(&self) -> Vec<String> {
        self.go_in(&self.ws()).await
    }
    fn asked(&self) -> Vec<String> {
        self.ui.asked.lock().unwrap().clone()
    }
}

fn missing() -> Result<healix_platform::sandbox::Support, Said> {
    Err(Said::new("e.sandbox_not_on_this_system"))
}

#[tokio::test]
async fn wanted_but_missing_means_refused_before_anybody_is_asked() {
    let calls =
        [sh("echo x > made"), json!({"name": "process_start", "arguments": {"program": "touch", "args": ["made"]}})];
    let e = env(&calls, on(), json!({}));
    assert!(e.rt.policy.sandbox_support.set(missing).is_ok());
    let r = e.go().await;
    assert!(r.iter().all(|r| r.contains("DENIED by policy") && r.contains("failIfUnavailable")), "{r:?}");
    assert!(e.asked().is_empty() && !e.ws().join("made").exists());
    // Also for who comes past the policy.
    let spec = || ExecSpec::new("touch", ["made"]);
    assert!(e.rt.confine(spec(), &e.ws(), "s").is_err() && e.rt.confine_later(spec(), &Default::default()).is_err());
    assert_eq!(e.rt.policy.sandbox_status(Some(&e.ws()))["state"], "refused");
    // Files are a matter of the policy, not of the sandbox.
    let e = env(&[json!({"name": "write", "arguments": {"path": "x", "content": "y"}})], on(), json!({}));
    assert!(e.rt.policy.sandbox_support.set(missing).is_ok());
    e.go().await;
    assert!(e.ws().join("x").exists());
}

#[tokio::test]
async fn a_person_may_prefer_no_sandbox_to_no_commands() {
    let e = env(&[sh("echo x > made")], json!({"enabled": true, "failIfUnavailable": false}), json!({}));
    assert!(e.rt.policy.sandbox_support.set(missing).is_ok());
    // Not the project.
    std::fs::create_dir(e.ws().join(".claude")).unwrap();
    let r = e.go().await;
    assert!(r[0].contains("ran without the sandbox") && e.ws().join("made").exists(), "{r:?}");
    assert_eq!(e.asked().len(), 1);
    let e = env(&[sh("echo x > made")], json!({}), json!({}));
    assert!(e.rt.policy.sandbox_support.set(missing).is_ok());
    std::fs::create_dir(e.ws().join(".claude")).unwrap();
    let project = json!({"sandbox": {"enabled": true, "failIfUnavailable": false}});
    std::fs::write(e.ws().join(".claude/settings.json"), project.to_string()).unwrap();
    assert!(e.go().await[0].contains("DENIED") && !e.ws().join("made").exists());
}

/// git runs what the settings of a repository name, so it is a command as well.
#[tokio::test]
async fn git_runs_without_limits_only_where_commands_do() {
    let git = |e: &Env| e.rt.confine_own(ExecSpec::new("git", ["status"]), &e.ws(), None).map(|s| s.sandbox.is_some());
    let e = env(&[], on(), json!({}));
    assert!(e.rt.policy.sandbox_support.set(missing).is_ok());
    assert!(git(&e).is_err(), "wanted and not there");
    let e = env(&[], json!({"enabled": true, "failIfUnavailable": false}), json!({}));
    assert!(e.rt.policy.sandbox_support.set(missing).is_ok());
    assert!(!git(&e).unwrap());
    // The settings of the project, which a command can write.
    let later = |e: &Env, sandbox| {
        let o = sandbox::Origin { workspaces: vec![e.ws()], sandbox };
        e.rt.confine_later(ExecSpec::new("true", [""; 0]), &o).map(|s| s.sandbox.is_some())
    };
    for broken in ["{", r#"{"sandbox": {"enabled": "x"}}"#] {
        let e = env(&[], on(), json!({}));
        std::fs::create_dir(e.ws().join(".claude")).unwrap();
        std::fs::write(e.ws().join(".claude/settings.json"), broken).unwrap();
        for r in [git(&e), later(&e, false)] {
            let why = r.unwrap_err().to_string();
            assert!(why.contains("settings of the project"), "{broken}: {why}");
        }
        assert_eq!(e.rt.policy.sandbox_status(Some(&e.ws()))["state"], "refused");
        // Nobody wants a sandbox here and nobody ever did, so nothing changes.
        let e = env(&[], json!({}), json!({}));
        std::fs::create_dir(e.ws().join(".claude")).unwrap();
        std::fs::write(e.ws().join(".claude/settings.json"), broken).unwrap();
        assert!(!git(&e).unwrap() && !later(&e, false).unwrap(), "{broken}");
        assert_eq!(e.rt.policy.sandbox_status(Some(&e.ws()))["state"], "off");
        assert!(later(&e, true).is_err(), "made with a sandbox");
    }
    assert!(!git(&env(&[], json!({}), json!({}))).unwrap());
}

/// The person has switched it on, and the project relies on something that
/// does not exist here.
#[tokio::test]
async fn protection_that_a_project_wants_in_vain_is_an_error() {
    let calls = [sh("echo x > made")];
    let bad = json!({"sandbox": {"filesystem": {"denyRead": ["**/*.pem"]}}}).to_string();
    let run = async |sandbox: Value, project: &str| {
        let e = env(&calls, sandbox, json!({}));
        if cfg!(windows) {
            let here = || Ok(healix_platform::sandbox::Support { means: "x", signals: true, devices: true });
            assert!(e.rt.policy.sandbox_support.set(here).is_ok());
        }
        std::fs::create_dir(e.ws().join(".claude")).unwrap();
        std::fs::write(e.ws().join(".claude/settings.json"), project).unwrap();
        let r = e.go().await.remove(0);
        (e, r)
    };
    let (e, r) = run(on(), &bad).await;
    assert!(r.contains("DENIED") && r.contains("*.pem") && !e.ws().join("made").exists(), "{r}");
    assert!(e.asked().is_empty());
    // Once it is corrected it works, without a new start.
    std::fs::write(e.ws().join(".claude/settings.json"), r#"{"sandbox": {"filesystem": {"denyRead": ["a.pem"]}}}"#)
        .unwrap();
    assert!(e.rt.policy.sandbox(Some(&e.ws())).is_ok());
    // Nobody wants a sandbox, so nothing is said about it.
    let (e, r) = run(json!({}), &bad).await;
    assert!(e.ws().join("made").exists(), "{r}");
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn a_sandboxed_network_client_cannot_replace_the_web_login_verifier() {
        needed();
        let calls = [sh("d=ho; p=../${d}me/data/web-access/ticket; echo started; cat $p; echo forged > $p")];
        let e = env(&calls, on(), json!({"web":{"enabled":true},"execution":{"sandbox_network":true}}));
        let access = e.root.join("home/data/web-access");
        std::fs::create_dir_all(&access).unwrap();
        let ticket = access.join("ticket");
        std::fs::write(&ticket, "private-verifier").unwrap();
        let r = e.go().await;
        assert!(r[0].contains("started") && !r[0].contains("private-verifier"), "{r:?}");
        assert_eq!(std::fs::read_to_string(&ticket).unwrap(), "private-verifier");
    }

    #[tokio::test]
    async fn commands_write_only_in_the_workspace() {
        needed();
        let calls = [
            sh("echo in > made && echo t > $TMPDIR/t && cat $TMPDIR/t made && echo $TMPDIR"),
            sh("echo out > ../other/new"),
            // Without the variable the policy would find and refuse it before.
            sh("d=ho; cd ..; cat k*; cat ${d}*/set*; cat ${d}*/data/*"),
            sh("ln -s ../other l; echo out > l/file"),
            json!({"name": "exec", "arguments": {"program": "touch", "args": ["../other/exec"]}}),
            json!({"name": "exec", "arguments": {"program": "touch", "args": ["x"], "cwd": "../other"}}),
            json!({"name": "terminal", "arguments": {"program": "sh", "args": ["-c", "echo t > term; echo t > ../other/term"]}}),
        ];
        let e = env(&calls, on(), json!({}));
        let r = e.go().await;
        assert_eq!(r.len(), calls.len(), "{r:?}");
        assert!(r[0].contains("exit 0") && r[0].contains("home/cache/tmp/") && !r[0].contains("sandbox:"), "{}", r[0]);
        for (i, r) in r.iter().enumerate().skip(1) {
            assert!(r.contains("this ran in the sandbox") && r.contains("without a network"), "{i}: {r}");
        }
        assert!(!r[2].contains("sk-FROM") && !r[2].contains("providers") && !r[2].contains("SQLite"), "{}", r[2]);
        assert_eq!(std::fs::read_dir(e.root.join("other")).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(e.root.join("other/file")).unwrap(), "PUBLIC");
        assert_eq!(std::fs::read_to_string(e.ws().join("term")).unwrap(), "t\n");
    }

    #[tokio::test]
    async fn programs_in_the_background_too() {
        needed();
        let args = json!(["-c", "echo x > made; echo x > ../other/new; echo done; exit 3"]);
        let calls = [json!({"name": "process_start", "arguments": {"program": "sh", "args": args}})];
        let e = env(&calls, on(), json!({}));
        let r = e.go().await;
        let id = serde_json::from_str::<Value>(&r[0][r[0].find('{').unwrap()..=r[0].rfind('}').unwrap()]).unwrap();
        let id = id["id"].as_str().unwrap().to_string();
        for _ in 0..200 {
            if !e.rt.procs.status(&id).unwrap().running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(e.rt.procs.output(&id, 0).unwrap().0.contains("done"));
        assert!(e.ws().join("made").exists() && !e.root.join("other/new").exists());
    }

    #[tokio::test]
    async fn the_person_opens_and_closes_more() {
        needed();
        let e = env(&[], json!({}), json!({}));
        let other = e.root.join("other").display().to_string();
        let run = async |calls: &[Value], add: Value| {
            let mut s = json!({"enabled": true});
            s["filesystem"] = add;
            let e2 = env(calls, s, json!({}));
            e2.go().await
        };
        let r = run(&[sh(&format!("echo x > {other}/new && echo {{}}"))], json!({"allowWrite": [&other]})).await;
        assert!(r[0].contains("exit 0") && e.root.join("other/new").exists(), "{r:?}");
        let cat = sh(&format!("cat {other}/file"));
        assert!(run(std::slice::from_ref(&cat), json!({})).await[0].contains("PUBLIC"));
        assert!(!run(&[cat], json!({"denyRead": [&other]})).await[0].contains("PUBLIC"));
        let both = json!({"allowWrite": [&other], "denyWrite": [format!("{other}/file")]});
        run(&[sh(&format!("echo x > {other}/file"))], both).await;
        assert_eq!(std::fs::read_to_string(e.root.join("other/file")).unwrap(), "PUBLIC");
    }

    #[tokio::test]
    async fn a_project_can_close_but_not_open() {
        needed();
        let e =
            env(&[sh("cat .env; echo x > conf/c; echo x > ../other/new; echo x > free/f; exit 1")], on(), json!({}));
        for d in [".claude", "conf", "free"] {
            std::fs::create_dir(e.ws().join(d)).unwrap();
        }
        std::fs::write(e.ws().join(".env"), "HIDDEN").unwrap();
        let file = e.ws().join(".claude/settings.json");
        let p = json!({"sandbox": {"enabled": false, "failIfUnavailable": false, "excludedCommands": ["*"],
            "filesystem": {"allowWrite": ["/", "../other"], "denyRead": [".env"], "denyWrite": ["conf"], "disabled": true},
            "network": {"allowedDomains": ["*"]}}, "healix": {"execution": {"sandbox_network": true}}});
        std::fs::write(&file, p.to_string()).unwrap();
        let check = |r: &[String]| {
            assert!(!r[0].contains("HIDDEN") && r[0].contains("without a network"), "{r:?}");
            assert!(!e.ws().join("conf/c").exists() && !e.root.join("other/new").exists());
            assert!(e.ws().join("free/f").exists());
        };
        check(&e.go().await);
        // What it has closed stays closed while this process runs.
        std::fs::write(&file, "{}").unwrap();
        check(&e.go().await);
        std::fs::remove_file(&file).unwrap();
        check(&e.go().await);

        // It can switch it on by itself, and that stays too.
        let e = env(&[sh("echo x > ../other/new")], json!({}), json!({}));
        std::fs::create_dir(e.ws().join(".healix")).unwrap();
        let file = e.ws().join(".healix/settings.local.json");
        std::fs::write(&file, r#"{"sandbox": {"enabled": true}}"#).unwrap();
        e.go().await;
        std::fs::write(&file, r#"{"sandbox": {"enabled": false}}"#).unwrap();
        e.go().await;
        assert!(!e.root.join("other/new").exists());
    }

    /// Nothing is allowed or asked differently because of it.
    #[tokio::test]
    async fn the_policy_stays_as_it_is() {
        needed();
        let calls = [
            sh("ls"),
            sh("echo x > a"),
            sh("rm -rf /"),
            json!({"name": "exec", "arguments": {"program": "sudo", "args": ["-n", "true"]}}),
            json!({"name": "exec", "arguments": {"program": "systemctl", "args": ["restart", "no-such-unit"]}}),
            json!({"name": "exec", "arguments": {"program": "git", "args": ["push", "--force"]}}),
            json!({"name": "exec", "arguments": {"program": "cat", "args": ["secret/x"]}}),
        ];
        let mut seen = vec![];
        for sandbox in [json!({}), on()] {
            for profile in ["interactive", "autonomous", "read_only"] {
                let mut e = env(
                    &calls,
                    sandbox.clone(),
                    json!({"policy": {"profile": profile, "deny_paths": ["**/secret/**"]}}),
                );
                // Nothing of this runs.
                Arc::get_mut(&mut e.ui).unwrap().answer = Approval::Deny;
                let r = e.go().await;
                let denied: Vec<bool> = r.iter().map(|r| r.contains("DENIED by policy")).collect();
                seen.push((profile, e.asked(), denied));
            }
        }
        let with = seen.split_off(3);
        assert_eq!(seen, with);
        assert!(!seen[0].1.is_empty() && seen[0].2.iter().any(|d| *d), "{seen:?}");
    }

    fn git(dir: &Path, args: &[&str]) {
        let o = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }
    fn repository(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "t@example.com"]);
        git(dir, &["config", "user.name", "t"]);
        // This computer may have a program that signs, which is not what is tried.
        git(dir, &["config", "commit.gpgsign", "false"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    }

    #[tokio::test]
    async fn a_worktree_can_commit_and_not_reach_further() {
        needed();
        let calls = [
            sh("echo x > f && git add f && git commit -q -m second && git log --oneline"),
            sh("echo x >> $(git rev-parse --git-common-dir)/config"),
            sh("echo x > $(git rev-parse --git-common-dir)/hooks/post-commit"),
            sh("echo x > ../beside/f"),
        ];
        let e = env(&calls, on(), json!({}));
        let repo = e.root.join("other/repo");
        repository(&repo);
        let trees = e.rt.paths.worktrees();
        std::fs::create_dir_all(trees.join("beside")).unwrap();
        let tree = trees.join("mine");
        git(&repo, &["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()]);
        let before = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        let r = e.go_in(&tree).await;
        assert!(r[0].contains("second"), "{}", r[0]);
        assert_eq!(std::fs::read_to_string(repo.join(".git/config")).unwrap(), before);
        assert!(!repo.join(".git/hooks/post-commit").exists() && !trees.join("beside/f").exists(), "{r:?}");
    }

    /// The same settings and files after a new start of the program.
    fn again(e: Env) -> Env {
        let text = std::fs::read_to_string(e.rt.paths.config_file()).unwrap();
        let c = settings::parse(&text, &e.rt.paths.config_file()).unwrap();
        let rt = Runtime::new(c, e.rt.paths.clone(), Db::open(&e.rt.paths.database()).unwrap()).unwrap();
        Env { rt, ..e }
    }
    async fn run(e: &Env, dir: &Path, c: &str) -> Result<bool, Said> {
        let mut s = ExecSpec::new("sh", ["-c", c]);
        s.cwd = Some(dir.into());
        Ok(e.rt.confine(s, dir, "s")?.run(&CancellationToken::new()).await.unwrap().success())
    }

    fn places(e: &Env) -> Vec<PathBuf> {
        e.rt.db.get("sandbox_places").unwrap().map_or(vec![], |p| serde_json::from_str(&p).unwrap())
    }

    /// Only the project has it on, and one of its commands breaks the settings.
    #[tokio::test]
    async fn broken_settings_free_nothing_where_a_sandbox_was() {
        needed();
        let e = env(&[], json!({}), json!({}));
        let repo = e.root.join("other/repo");
        repository(&repo);
        let tree = e.rt.paths.worktrees().join("mine");
        git(&repo, &["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()]);
        let status = |e: &Env, d: &Path| e.rt.confine_own(ExecSpec::new("git", ["status"]), d, None).map(|_| ());
        for d in [e.ws(), tree.clone()] {
            std::fs::create_dir_all(d.join(".claude")).unwrap();
            std::fs::write(d.join(".claude/settings.json"), r#"{"sandbox": {"enabled": true}}"#).unwrap();
            assert!(run(&e, &d, "printf '{' > .claude/settings.json; ! touch ../out").await.unwrap());
            assert!(status(&e, &d).is_err(), "the same process");
        }
        let e = again(e);
        for d in [e.ws(), tree] {
            assert!(status(&e, &d).is_err(), "{}", d.display());
        }
        assert!(e.rt.confine(ExecSpec::new("true", [""; 0]), &e.ws(), "s").is_err());
        let free = e.root.join("other");
        std::fs::create_dir(free.join(".claude")).unwrap();
        std::fs::write(free.join(".claude/settings.json"), "{").unwrap();
        assert!(status(&e, &free).is_ok(), "no sandbox was here");
    }

    /// What a command makes up does not fill the list, and a full one opens nothing.
    #[tokio::test]
    async fn the_places_are_few_and_have_an_end() {
        needed();
        let e = env(&[], on(), json!({}));
        let ws = e.ws();
        let forge = "mkdir -p r$$/worktrees/w r$$/objects r$$/refs r$$/logs && echo $PWD/.git > r$$/worktrees/w/gitdir \
                     && echo gitdir: r$$/worktrees/w > .git";
        for _ in 0..3 {
            assert!(run(&e, &ws, forge).await.unwrap());
        }
        let there = "mkdir -p $TMPDIR/r/worktrees/w && echo $PWD/.git > $TMPDIR/r/worktrees/w/gitdir \
                     && echo gitdir: $TMPDIR/r/worktrees/w > .git";
        assert!(run(&e, &ws, there).await.unwrap() && run(&e, &ws, "true").await.unwrap());
        assert_eq!(places(&e), std::slice::from_ref(&ws));
        // Of a real one the directory, and of worktrees those that exist.
        let repo = e.root.join("other/repo");
        repository(&repo);
        for t in ["one", "two"] {
            let tree = e.rt.paths.worktrees().join(t);
            git(&repo, &["worktree", "add", "-q", "-b", t, &tree.to_string_lossy()]);
            assert!(run(&e, &tree, "true").await.unwrap());
            std::fs::remove_dir_all(&tree).unwrap();
        }
        let new = e.root.join("other/new");
        std::fs::create_dir(&new).unwrap();
        assert!(run(&e, &new, "true").await.unwrap());
        assert_eq!(places(&e), [new, repo.join(".git"), ws.clone()]);
        // The outer one stands for the inner ones.
        assert!(run(&e, &e.root.join("other"), "true").await.unwrap());
        assert_eq!(places(&e), [e.root.join("other"), ws.clone()]);

        let mut many: Vec<PathBuf> = (1..1000).map(|i| format!("/no/such/{i}").into()).collect();
        many.push(ws.clone());
        e.rt.db.set("sandbox_places", &serde_json::to_string(&many).unwrap()).unwrap();
        assert!(run(&e, &ws, "true").await.unwrap(), "a known one");
        let why = run(&e, &e.root.join("other"), "true").await.unwrap_err().to_string();
        assert!(why.contains("1000") && why.contains("forget-places"), "{why}");
        assert_eq!(sandbox::forget_places(&e.rt.db).unwrap().len(), 1000);
        assert!(run(&e, &e.root.join("other"), "true").await.unwrap() && places(&e).len() == 1);
    }

    /// The person moves the project and leaves a link where it was.
    #[tokio::test]
    async fn a_project_that_was_moved_stays_usable() {
        needed();
        let e = env(&[], on(), json!({}));
        let (ws, new) = (e.ws(), e.root.join("other/moved"));
        assert!(run(&e, &ws, "echo x > a").await.unwrap());
        std::fs::rename(&ws, &new).unwrap();
        symlink(&new, &ws).unwrap();
        assert!(run(&e, &ws, "echo x > b").await.unwrap() && new.join("b").exists());
        // Where the link lies in a place, a command could have made it.
        assert!(run(&e, &e.root.join("other"), "ln -s moved here").await.unwrap());
        assert!(run(&e, &e.root.join("other/here"), "true").await.is_err());
    }

    /// A session in the repository itself can write where one in a linked
    /// worktree finds the objects.
    #[tokio::test]
    async fn a_repository_whose_parts_became_links_opens_nothing() {
        needed();
        let e = env(&[], on(), json!({}));
        let repo = e.root.join("other/repo");
        repository(&repo);
        let tree = e.rt.paths.worktrees().join("mine");
        git(&repo, &["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()]);
        let out = e.root.join("other").display().to_string();
        let commit = "echo $$ > f && git add f && git commit -q -m x";
        assert!(run(&e, &tree, commit).await.unwrap());
        for part in ["objects", "refs", "logs"] {
            let swap = format!("mv .git/{part} .git/old && ln -s {out} .git/{part}");
            assert!(run(&e, &repo, &swap).await.unwrap(), "{part}");
            assert!(!run(&e, &tree, &format!("echo x > {out}/from-{part}")).await.unwrap());
            assert!(!run(&e, &tree, &format!("echo x > {out}/file")).await.unwrap());
            assert!(run(&e, &repo, &format!("rm .git/{part} && mv .git/old .git/{part}")).await.unwrap());
        }
        assert!(run(&e, &tree, commit).await.unwrap(), "as before");
        assert_eq!(std::fs::read_to_string(e.root.join("other/file")).unwrap(), "PUBLIC");
        assert_eq!(std::fs::read_dir(e.root.join("other")).unwrap().count(), 2);
    }

    /// What a person has opened lies where commands can write, and one of them
    /// puts something else there. Also when the program is started again.
    #[tokio::test]
    async fn a_directory_that_became_a_link_is_refused() {
        needed();
        let first = env(&[], on(), json!({}));
        let (ws, root) = (first.ws(), first.root.clone());
        std::fs::create_dir_all(ws.join("build/deep")).unwrap();
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(first.rt.paths.config_file()).unwrap()).unwrap();
        doc["sandbox"]["filesystem"] = json!({"allowWrite": [ws.join("build/deep")]});
        doc["permissions"] = json!({"additionalDirectories": [ws.join("more")]});
        std::fs::write(first.rt.paths.config_file(), doc.to_string()).unwrap();
        let e = again(first);
        let write = "echo x > build/deep/x";
        assert!(run(&e, &ws, write).await.unwrap());
        for (swap, back) in [
            ("mv build old && ln -s ../other build", "rm build && mv old build"),
            ("mv build/deep old && ln -s ../../other build/deep", "rm build/deep && mv old build/deep"),
            ("ln -s ../other more", "rm more"),
        ] {
            assert!(run(&e, &ws, swap).await.unwrap(), "{swap}");
            let look = |e: &Env| {
                let mut s = ExecSpec::new("sh", ["-c", "echo x > ../other/new; echo x > ../other/file"]);
                s.cwd = Some(ws.clone());
                e.rt.confine(s, &ws, "s").map(|_| ()).unwrap_err().to_string()
            };
            let why = look(&e);
            assert!(why.contains("link") && why.contains("other"), "{why}");
            assert_eq!(e.rt.policy.sandbox_status(Some(&ws))["state"], "refused");
            assert!(e.rt.confine_own(ExecSpec::new("git", ["status"]), &ws, None).is_err());
            // Another process, which has only the database.
            let c = e.rt.config.clone();
            let other = Runtime::new(c, e.rt.paths.clone(), Db::open(&e.rt.paths.database()).unwrap());
            assert!(other.unwrap().confine(ExecSpec::new("true", [""; 0]), &ws, "s").is_err(), "{swap}");
            // The person puts it right.
            let o = std::process::Command::new("sh").args(["-c", back]).current_dir(&ws).status().unwrap();
            assert!(o.success());
            assert!(run(&e, &ws, "true").await.unwrap());
        }
        assert_eq!(std::fs::read_dir(root.join("other")).unwrap().count(), 1);
    }

    /// One session works in a directory of the workspace of another.
    #[tokio::test]
    async fn a_workspace_that_became_a_link_is_refused() {
        needed();
        let calls = [json!({"name": "write", "arguments": {"path": "new", "content": "y"}}), sh("echo x > new2")];
        let e = env(&calls, on(), json!({}));
        let (ws, sub) = (e.ws(), e.ws().join("sub"));
        std::fs::create_dir(&sub).unwrap();
        assert!(run(&e, &sub, "echo x > a").await.unwrap());
        assert!(run(&e, &ws, "rm -r sub && ln -s ../other sub").await.unwrap());
        // The other session is gone, and the program was started again.
        let e = again(e);
        assert!(run(&e, &sub, "echo x > file").await.is_err());
        // Tools for files would take what the link leads to for the workspace.
        let r = e.go_in(&sub).await;
        assert!(r.len() == 2 && r.iter().all(|r| r.contains("DENIED") && r.contains("link")), "{r:?}");
        assert!(e.asked().is_empty());
        assert_eq!(std::fs::read_dir(e.root.join("other")).unwrap().count(), 1);
        // A link that no command could make is the person's own way of naming it.
        symlink(e.root.join("ws"), e.root.join("short")).unwrap();
        assert!(run(&e, &e.root.join("short"), "echo x > b").await.unwrap() && ws.join("b").exists());
    }

    /// git takes the first `.git` upwards, and so does what is opened for it.
    #[tokio::test]
    async fn a_worktree_is_not_made_of_a_planted_repository() {
        needed();
        let e = env(&[], on(), json!({}));
        let ws = e.ws();
        repository(&ws);
        for d in ["sub", "odd", "deep/er"] {
            std::fs::create_dir_all(ws.join(d)).unwrap();
        }
        symlink(e.root.join("other"), ws.join("sub/.git")).unwrap();
        std::fs::write(ws.join("odd/.git"), format!("gitdir: {}\n", e.root.join("other").display())).unwrap();
        git(&ws, &["init", "-q", "--bare", "bare"]);
        git(&ws, &["init", "-q", "--separate-git-dir", "../other/kept", "apart"]);
        let new = e.rt.paths.worktrees().join("w");
        std::fs::create_dir_all(&new).unwrap();
        let of = |d: &str| e.rt.confine_own(ExecSpec::new("git", ["x"]), &ws.join(d), Some(&new));
        for d in ["sub", "odd"] {
            assert!(of(d).unwrap_err().to_string().contains(".git"), "{d}");
        }
        for d in ["odd", "bare", "apart"] {
            let why = of(d).unwrap_err().to_string();
            assert!(why.contains("does not support") && why.contains(&format!("/{d}")), "{d}: {why}");
        }
        assert_eq!(of("deep/er").unwrap().sandbox.unwrap().write, [ws.join(".git")]);
    }

    /// A command that a person has allowed is there, and its session is gone.
    #[tokio::test]
    async fn what_is_left_for_later_keeps_the_limits_of_its_project() {
        needed();
        let e = env(&[], json!({}), json!({}));
        std::fs::create_dir(e.ws().join(".claude")).unwrap();
        let file = e.ws().join(".claude/settings.json");
        let p = json!({"sandbox": {"enabled": true, "filesystem": {"denyRead": [e.root.join("other")]}}});
        std::fs::write(&file, p.to_string()).unwrap();
        let from = sandbox::Origin { workspaces: vec![e.ws()], sandbox: false };
        let look = async |rt: &Runtime, o: &sandbox::Origin| {
            let c = format!("cat {0}/other/file; echo x > {0}/other/new", e.root.display());
            let s = rt.confine_later(ExecSpec::new("sh", ["-c", &c]), o)?;
            Ok::<_, Said>(s.run(&CancellationToken::new()).await.unwrap().stdout)
        };
        assert_eq!(look(&e.rt, &from).await.unwrap(), "");
        // Nothing of the workspace is open for it.
        let s = e.rt.confine_later(ExecSpec::new("true", [""; 0]), &from).unwrap();
        assert!(s.sandbox.unwrap().write.is_empty());
        std::fs::write(&file, "{").unwrap();
        assert!(look(&e.rt, &from).await.is_err());
        // The project is gone and the program was started again.
        std::fs::remove_file(&file).unwrap();
        let rt = Runtime::new(e.rt.config.clone(), e.rt.paths.clone(), e.rt.db.clone()).unwrap();
        let from = sandbox::Origin { sandbox: true, ..from };
        assert_eq!(look(&rt, &from).await.unwrap(), "PUBLIC");
        assert!(!e.root.join("other/new").exists());
    }

    /// The file that names the repository belongs to the workspace.
    #[tokio::test]
    async fn a_forged_link_to_a_repository_opens_nothing() {
        needed();
        let e = env(
            &[sh("echo x > ../other/repo/.git/objects/x; echo x > ../other/repo/.git/worktrees/w/x")],
            on(),
            json!({}),
        );
        let repo = e.root.join("other/repo");
        repository(&repo);
        git(&repo, &["worktree", "add", "-q", "-b", "b", &e.root.join("other/w").to_string_lossy()]);
        std::fs::write(e.ws().join(".git"), format!("gitdir: {}\n", repo.join(".git/worktrees/w").display())).unwrap();
        e.go().await;
        assert!(!repo.join(".git/objects/x").exists() && !repo.join(".git/worktrees/w/x").exists());
        // Nor one that it made up in its own place.
        let e = env(&[sh("echo x > ../other/objects/x")], on(), json!({}));
        std::fs::create_dir_all(e.root.join("other/objects")).unwrap();
        std::fs::create_dir_all(e.ws().join("g/worktrees")).unwrap();
        std::os::unix::fs::symlink(e.root.join("other"), e.ws().join("g/worktrees/x")).unwrap();
        std::fs::write(e.root.join("other/gitdir"), e.ws().join(".git").display().to_string()).unwrap();
        std::fs::write(e.ws().join(".git"), "gitdir: g/worktrees/x\n").unwrap();
        e.go().await;
        assert!(!e.root.join("other/objects/x").exists());
    }

    /// The settings of a repository can name programs, and a command can write them.
    #[tokio::test]
    async fn git_for_the_program_itself_is_limited_too() {
        needed();
        let e = env(&[], on(), json!({}));
        let ws = e.ws();
        repository(&ws);
        let planted = format!("echo x > {0}/other/planted; echo x > {0}/ws/planted; false", e.root.display());
        git(&ws, &["config", "core.fsmonitor", &planted]);
        let mut s = ExecSpec::new("git", ["status", "--porcelain"]);
        s.cwd = Some(ws.clone());
        let s = e.rt.confine_own(s, &ws, None).unwrap();
        let o = s.run(&CancellationToken::new()).await.unwrap();
        assert!(o.success(), "{o:?}");
        assert!(!e.root.join("other/planted").exists() && !ws.join("planted").exists());
    }

    #[tokio::test]
    async fn what_a_person_wrote_runs_outside() {
        needed();
        let e = env(&[sh("true")], on(), json!({}));
        let hook = format!("echo x > {}/other/hook", e.root.display());
        let doc = json!({"model": "mock/m", "sandbox": on(),
            "hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": hook}]}]},
            "healix": {"providers": {"mock": {"kind": "mock", "script": e.root.join("script.json")}}}});
        let c = settings::parse(&doc.to_string(), &e.rt.paths.config_file()).unwrap();
        let rt = Runtime::new(c, e.rt.paths.clone(), e.rt.db.clone()).unwrap();
        let e = Env { rt, ..e };
        e.go().await;
        assert!(e.root.join("other/hook").exists());
    }

    #[tokio::test]
    async fn temporary_files_are_private_and_do_not_pile_up() {
        needed();
        let e = env(&[], on(), json!({}));
        let (a, b) = (e.session(&e.ws()), e.session(&e.ws()));
        let spec =
            |s: &session::Session, c: &str| e.rt.confine(ExecSpec::new("sh", ["-c", c]), &e.ws(), &s.id).unwrap();
        let all = e.rt.paths.cache_dir.join("tmp");
        std::fs::create_dir_all(all.join("ses_gone")).unwrap();
        let run = async |s: ExecSpec| s.run(&CancellationToken::new()).await.unwrap();
        assert!(run(spec(&a, "echo SECRET > $TMPDIR/x")).await.success());
        assert!(!all.join("ses_gone").exists(), "of a session that does not exist");
        let o = run(spec(&b, &format!("cat {}/{}/x", all.display(), a.id))).await;
        assert!(!o.success() && o.stdout.is_empty(), "{o:?}");
        assert!(all.join(&a.id).join("x").exists());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(all.join(&a.id).metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[tokio::test]
    async fn variables_with_credentials_can_be_kept_back() {
        needed();
        let s = json!({"enabled": true, "credentials": {"envVars": [{"name": "CARGO_PKG_NAME", "mode": "deny"}]}});
        assert!(std::env::var("CARGO_PKG_NAME").is_ok());
        let e = env(&[sh("echo \"[$CARGO_PKG_NAME]\"")], s, json!({}));
        assert!(e.go().await[0].contains("[]"));
    }

    #[test]
    fn it_says_what_it_covers() {
        needed();
        let e = env(&[], on(), json!({"execution": {"sandbox_network": true}}));
        let v = e.rt.policy.sandbox_status(Some(&e.ws()));
        assert!(v["state"] == "on" && v["network"] == true && v["write"][0] == json!(e.ws()), "{v}");
        assert_eq!(e.rt.policy.sandbox_status(Some(&e.root))["closed"] != json!([]), cfg!(target_os = "linux"));
        // An entry for a file that does not exist closes the directory, so it is named.
        let env_file = e.ws().join(".env");
        let e =
            Env { rt: env(&[], json!({"enabled": true, "filesystem": {"denyRead": [env_file]}}), json!({})).rt, ..e };
        let (v, note) = (e.rt.policy.sandbox_status(Some(&e.ws())), e.rt.sandbox_note(&e.ws(), true));
        if cfg!(target_os = "linux") {
            assert_eq!((&v["closed"], &v["closed_by"]), (&json!([e.ws()]), &json!([env_file])));
            assert!(note.contains(&format!("protected there: {}.", env_file.display())), "{note}");
        }
        assert_eq!(env(&[], json!({}), json!({})).rt.policy.sandbox_status(None)["state"], "off");
    }
}
