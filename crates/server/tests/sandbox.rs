//! What the daemon starts itself where the agent works, with a sandbox.
#![cfg(unix)]
mod common;
use common::*;
use healix_client::Role;
use healix_server::Mode;
use serde_json::json;

#[tokio::test]
async fn worktrees_and_their_status_work_in_the_sandbox() {
    if let Err(e) = healix_platform::sandbox::support() {
        panic!("NOT RUN: there is no sandbox on this computer: {e}");
    }
    let args = json!({"program": "touch", "args": ["in", "../out"]});
    let h = Host::new(
        json!([{"when": "", "step": 0, "tool_calls": [call("exec", args)]}, {"when": "", "text": "done"}]),
        |c| {
            c.shared.sandbox.enabled = true;
            c.shared.sandbox.tighter.enabled = true;
            c.policy.daemon_profile = healix_core::config::Profile::Autonomous;
            c.policy.commands = vec![healix_core::config::CommandRule {
                program: "touch".into(),
                args: vec![],
                any_args: true,
                risk: "R1".into(),
            }];
        },
    );
    let git = |a: &[&str]| {
        let o = std::process::Command::new("git").args(a).current_dir(h.a()).output().unwrap();
        assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    git(&[&who[..], &["commit", "-q", "--allow-empty", "-m", "init"]].concat());
    // What a command could have left there.
    let hook = h.a().join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\necho x > '{}/planted'; true\n", h.b().display())).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "a", Role::Operator).await;
    let wt = act(&l, "session.create", json!({"cwd": h.a(), "worktree": "feature/x"})).await;
    let dir = std::path::PathBuf::from(wt["workspace"].as_str().unwrap());
    assert!(dir.join(".git").is_file() && !h.b().join("planted").exists());
    let st = get(&l, "workspace.status", json!({"session": id(&wt)})).await;
    assert_eq!((&st["branch"], &st["sandbox"]["state"]), (&json!("feature/x"), &json!("on")), "{st}");
    let t = act(&l, "task.submit", json!({"session": id(&wt), "prompt": "x"})).await;
    until(&l, &id(&t), &["completed", "failed"]).await;
    assert!(dir.join("in").exists() && !dir.parent().unwrap().join("out").exists());
    let st = get(&l, "workspace.status", json!({"session": id(&wt)})).await;
    assert_eq!(st["dirty"], 1, "{st}");
}
