//! Registration with the real service manager: systemd, launchd or the Windows
//! Service Control Manager. Needs root or an elevated prompt and changes the
//! machine, so it only runs where `HEALIX_TEST_DISPOSABLE=1` says that this is
//! fine. On macOS it tests the service of the user without root.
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
    let system = !cfg!(target_os = "macos") || healix_platform::sys::is_privileged();
    println!("measured: {} service", if system { "a machine-wide" } else { "a user's" });
    let service = |verb| if system { vec!["service", verb, "--system"] } else { vec!["service", verb] };
    // Uninstalled even if the test fails.
    struct Clean<'a>(&'a Env, Vec<&'a str>);
    impl Drop for Clean<'_> {
        fn drop(&mut self) {
            let _ = self.0.run(&self.1);
        }
    }
    let clean = Clean(&e, service("uninstall"));
    e.ok(&service("install"));
    wait("the service answers", || e.run(&["daemon", "status"]).status.success().then_some(()));
    let s = e.json(&service("status"));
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

    e.ok(&service("stop"));
    wait("stopped", || (!e.run(&["daemon", "status"]).status.success()).then_some(()));
    e.ok(&service("start"));
    wait("started", || e.run(&["daemon", "status"]).status.success().then_some(()));
    // Installing again is an upgrade, not an error.
    e.ok(&service("install"));
    #[cfg(target_os = "macos")]
    on_macos(&e, system, &service);
    drop(clean);
    let s: serde_json::Value =
        serde_json::from_slice(&e.run(&[vec!["--json"], service("status")].concat()).stdout).unwrap();
    assert_eq!(s["installed"], false, "{s}");
    // On macOS the purge above has deleted it.
    assert!(cfg!(target_os = "macos") || e.home().join("data/healix.db").exists(), "removal keeps the data");
}

/// What only launchd has: its files, repeated steps, a program that is replaced
/// while it runs, and removal with everything.
#[cfg(target_os = "macos")]
fn on_macos(e: &Env, system: bool, service: &dyn Fn(&'static str) -> Vec<&'static str>) {
    use std::os::unix::fs::MetadataExt;
    let pid = || e.json(&["daemon", "status"])["pid"].to_string();
    for verb in ["start", "stop", "stop", "start", "uninstall", "uninstall"] {
        e.ok(&service(verb));
    }
    assert!(!e.run(&["daemon", "status"]).status.success(), "uninstalling ends the daemon");
    assert!(e.home().join("data/healix.db").exists(), "removal keeps the data");

    // Installed from a copy, which an upgrade then replaces.
    let prefix = e.dir.path().join("내 programs");
    let exe = prefix.join("bin/healix");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::copy(BIN, &exe).unwrap();
    let ok = |c: &mut Command| {
        let o = c.env("HEALIX_HOME", e.home()).output().unwrap();
        assert!(o.status.success(), "{c:?}: {o:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    ok(Command::new(&exe).args(service("install")));
    wait("the copy answers", || e.run(&["daemon", "status"]).status.success().then_some(()));
    let old = pid();
    let new = exe.with_extension("new");
    std::fs::copy(BIN, &new).unwrap();
    std::fs::rename(&new, &exe).unwrap();
    ok(Command::new(&exe).args(service("install")));
    wait("the new one answers", || e.run(&["daemon", "status"]).status.success().then_some(()));
    assert_ne!(pid(), old);
    assert!(e.ok(&["session", "list"]).contains("kept"));

    let home = std::path::PathBuf::from(if system { "/".into() } else { std::env::var("HOME").unwrap() });
    let kind = if system { "LaunchDaemons" } else { "LaunchAgents" };
    let plist = home.join("Library").join(kind).join(format!("{}.plist", healix_core::brand::SERVICE_LABEL));
    ok(Command::new("/usr/bin/plutil").arg("-lint").arg(&plist));
    let m = plist.metadata().unwrap();
    assert_eq!(m.mode() & 0o777, 0o644);
    assert_eq!(m.uid() == 0, system);

    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/uninstall.sh");
    let mut c = Command::new("/bin/sh");
    c.arg(script).arg("--purge").arg("--prefix").arg(&prefix);
    println!("{}", ok(if system { c.arg("--system") } else { &mut c }));
    assert!(!plist.exists() && !exe.exists() && !e.home().exists());
}
