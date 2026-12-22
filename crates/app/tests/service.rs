//! Registration with the real service manager: systemd or the Windows Service
//! Control Manager. Needs root or an elevated prompt and changes the machine,
//! so it only runs where `HEALIX_TEST_DISPOSABLE=1` says that this is fine.
mod common;
use common::*;
use std::process::Command;

fn kill(pid: &str) {
    let k = if cfg!(windows) { vec!["taskkill", "/F", "/PID", pid] } else { vec!["kill", "-9", pid] };
    let o = Command::new(k[0]).args(&k[1..]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
#[ignore = "installs a service; run `cargo xtask test-service` on a disposable machine"]
fn the_service_manager_supervises_the_daemon() {
    assert_eq!(
        std::env::var("HEALIX_TEST_DISPOSABLE").as_deref(),
        Ok("1"),
        "set HEALIX_TEST_DISPOSABLE=1 on a disposable machine"
    );
    let e = Env::new();
    // Uninstalled even if the test fails.
    struct Clean<'a>(&'a Env);
    impl Drop for Clean<'_> {
        fn drop(&mut self) {
            let _ = self.0.run(&["service", "uninstall", "--system"]);
        }
    }
    let clean = Clean(&e);
    e.ok(&["service", "install", "--system"]);
    wait("the service answers", || e.run(&["daemon", "status"]).status.success().then_some(()));
    let s = e.json(&["service", "status", "--system"]);
    assert_eq!((&s["installed"], &s["running"]), (&true.into(), &true.into()), "{s}");
    e.ok(&["session", "create", "kept", "--cwd", e.work().to_str().unwrap()]);
    let t = e.json(&["run", "--session", "kept", "--background", "hello"]);
    e.wait_task(t["id"].as_str().unwrap(), "completed");

    // Killed: the manager starts it again, and nothing is lost.
    let old = e.json(&["daemon", "status"])["pid"].to_string();
    kill(&old);
    let new = wait("the manager restarts it", || {
        let o = e.run(&["--json", "daemon", "status"]);
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
        let p = v["pid"].to_string();
        (o.status.success() && p != old).then_some(p)
    });
    println!("measured: process {old} was replaced by {new}");
    assert!(e.ok(&["session", "list"]).contains("kept"));

    e.ok(&["service", "stop", "--system"]);
    wait("stopped", || (!e.run(&["daemon", "status"]).status.success()).then_some(()));
    e.ok(&["service", "start", "--system"]);
    wait("started", || e.run(&["daemon", "status"]).status.success().then_some(()));
    // Installing again is an upgrade, not an error.
    e.ok(&["service", "install", "--system"]);
    drop(clean);
    let s: serde_json::Value =
        serde_json::from_slice(&e.run(&["--json", "service", "status", "--system"]).stdout).unwrap();
    assert_eq!(s["installed"], false, "{s}");
    assert!(e.home().join("data/healix.db").exists(), "removal keeps the data");
}
