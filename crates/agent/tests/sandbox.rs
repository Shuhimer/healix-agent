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
    json!({"name": "shell", "arguments": {"command": c, "shell": "sh"}})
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
    assert!(e.rt.confine(spec(), &e.ws(), "s").is_err() && e.rt.confine_alone(spec()).is_err());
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

#[cfg(unix)]
mod unix {
    use super::*;

    #[tokio::test]
    async fn commands_write_only_in_the_workspace() {
        needed();
        let calls = [
            sh("echo in > made && echo t > $TMPDIR/t && cat $TMPDIR/t made && echo $TMPDIR"),
            sh("echo out > ../other/new"),
            sh("cd ..; cat k*; cat ho*/set*; cat ho*/data/*"),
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
        let s = e.rt.confine_own(s, &ws, None);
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
        assert_eq!(env(&[], json!({}), json!({})).rt.policy.sandbox_status(None)["state"], "off");
    }
}
