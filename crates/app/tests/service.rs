//! Registration with the real service manager: systemd, launchd or the Windows
//! Service Control Manager. Needs root or an elevated prompt and changes the
//! machine, so it only runs where `HEALIX_TEST_DISPOSABLE=1` says that this is
//! fine. On macOS it tests the service of the user without root.
mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn kill(pid: &str) {
    let k = if cfg!(windows) { vec!["taskkill", "/F", "/PID", pid] } else { vec!["kill", "-9", pid] };
    let o = Command::new(k[0]).args(&k[1..]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// A copy that belongs to whoever runs this. On macOS `std::fs::copy` as root
/// keeps the owner.
fn copy_program(to: &Path) {
    std::fs::write(to, std::fs::read(BIN).unwrap()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// The program that is registered, with its service.
struct Service<'a> {
    e: &'a Env,
    exe: PathBuf,
    /// A copy that belongs to root, as a service of the machine must.
    own: Option<PathBuf>,
    system: bool,
}
impl<'a> Service<'a> {
    fn new(e: &'a Env) -> Self {
        let system = !cfg!(target_os = "macos") || healix_platform::sys::is_privileged();
        println!("measured: {} service", if system { "a machine-wide" } else { "a user's" });
        if !system || cfg!(windows) {
            return Self { e, exe: BIN.into(), own: None, system };
        }
        let dir = if cfg!(target_os = "macos") { "/Library" } else { "/var/lib" };
        let dir = Path::new(dir).join(format!("healix-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let exe = dir.join("bin/healix");
        copy_program(&exe);
        #[cfg(unix)]
        for p in [&dir, &dir.join("bin"), &exe] {
            std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        Self { e, exe, own: Some(dir), system }
    }
    fn run_as(&self, exe: &Path, args: &[&str]) -> Output {
        let mut c = Command::new(exe);
        c.args(args).current_dir(self.e.work()).env("HEALIX_HOME", self.e.home()).env("NO_COLOR", "1");
        if self.system {
            c.arg("--system");
        }
        c.stdin(std::process::Stdio::null()).output().unwrap()
    }
    fn run(&self, verb: &str) -> Output {
        self.run_as(&self.exe, &["--json", "service", verb])
    }
    fn ok(&self, verb: &str) {
        let o = self.run(verb);
        assert!(o.status.success(), "service {verb}: {o:?}");
    }
    fn status(&self) -> serde_json::Value {
        serde_json::from_slice(&self.run("status").stdout).unwrap()
    }
}
// Uninstalled even if the test fails.
impl Drop for Service<'_> {
    fn drop(&mut self) {
        let _ = self.run("uninstall");
        if let Some(d) = &self.own {
            let _ = std::fs::remove_dir_all(d);
        }
    }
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
    let service = Service::new(&e);
    let answers = || e.run(&["daemon", "status"]).status.success().then_some(());
    let pid = || e.json(&["daemon", "status"])["pid"].clone();
    if service.own.is_some() {
        // Root must not be made to run what others can replace.
        let loose = e.dir.path().join("healix");
        copy_program(&loose);
        // On macOS the temporary directory of root is closed to others.
        #[cfg(unix)]
        std::fs::set_permissions(&loose, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        let o = service.run_as(&loose, &["service", "install"]);
        assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("others than root"), "{o:?}");
        assert_eq!(service.status()["installed"], false);
    }
    // One directory, one daemon.
    e.ok(&["daemon", "start"]);
    let o = service.run("install");
    // With --json, errors are on the standard output.
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stdout).contains("daemon stop"), "{o:?}");
    assert_eq!(service.status()["installed"], false);
    assert!(!service.run_as(&service.exe, &["service", "status", "--daemon"]).status.success());
    e.ok(&["daemon", "stop"]);

    service.ok("install");
    wait("the service answers", answers);
    let s = service.status();
    assert_eq!((&s["installed"], &s["running"]), (&true.into(), &true.into()), "{s}");
    assert_eq!(s["pid"], pid());
    assert!(service.run_as(&service.exe, &["service", "status", "--daemon"]).status.success());
    e.ok(&["session", "create", "kept", "--cwd", e.work().to_str().unwrap()]);
    let t = e.json(&["run", "--session", "kept", "--background", "hello"]);
    e.wait_task(t["id"].as_str().unwrap(), "completed");

    // Killed: the manager starts it again, and nothing is lost.
    let old = pid().to_string();
    kill(&old);
    let new = wait("the manager restarts it", || {
        let o = e.run(&["--json", "daemon", "status"]);
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
        let p = v["pid"].to_string();
        (o.status.success() && p != old).then_some(p)
    });
    println!("measured: process {old} was replaced by {new}");
    assert!(e.ok(&["session", "list"]).contains("kept"));

    service.ok("stop");
    wait("stopped", || answers().is_none().then_some(()));
    service.ok("start");
    wait("started", answers);
    // Installing again is an upgrade, not an error.
    service.ok("install");
    wait("installed again", answers);
    #[cfg(target_os = "macos")]
    on_macos(&service);
    #[cfg(not(target_os = "macos"))]
    {
        service.ok("uninstall");
        assert!(e.home().join("data/healix.db").exists(), "removal keeps the data");
    }
    let s = service.status();
    assert_eq!(s["installed"], false, "{s}");
    if service.system {
        without_settings(&service);
    }
}

/// `service install --system` and nothing else: it runs in a directory of its
/// own, whoever installs it.
fn without_settings(service: &Service) {
    let home = if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramData").unwrap()).join("healix")
    } else {
        healix_platform::service::account(None).unwrap().0.join(".healix")
    };
    assert!(!home.exists(), "{} is in use; this test would change it", home.display());
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            // Windows may hold on to a file for a moment.
            for _ in 0..50 {
                if std::fs::remove_dir_all(&self.0).is_ok() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    let clean = Clean(home.clone());
    // Settings of whoever calls it, whose directory must not count.
    let run = |args: &[&str]| {
        let mut c = Command::new(&service.exe);
        c.args(args).env_remove("HEALIX_HOME").stdin(std::process::Stdio::null());
        c.output().unwrap()
    };
    let answers = || run(&["--home", home.to_str().unwrap(), "daemon", "status"]).status.success().then_some(());
    let ok = |args: &[&str]| {
        let o = run(args);
        assert!(o.status.success(), "{args:?}: {o:?}");
    };
    ok(&["service", "install", "--system"]);
    wait("a service without settings answers", answers);
    // The second time nothing is lost or made up.
    ok(&["service", "install", "--system"]);
    wait("it answers again", answers);
    assert!(home.join("data/healix.db").exists());

    // Restarted by the daemon's own command, it still belongs to the service.
    ok(&["--home", home.to_str().unwrap(), "daemon", "restart"]);
    let o = run(&["--json", "service", "status", "--system"]);
    let s: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(s["running"], true, "{s}");
    ok(&["--home", home.to_str().unwrap(), "service", "status", "--daemon", "--system"]);
    ok(&["service", "uninstall", "--system"]);
    assert!(answers().is_none());
    drop(clean);
}

/// What only launchd has: its files, repeated steps, stopping during work, a
/// program that is replaced while it runs, and removal with everything.
#[cfg(target_os = "macos")]
fn on_macos(service: &Service) {
    use std::os::unix::fs::MetadataExt;
    let e = service.e;
    let pid = || e.json(&["daemon", "status"])["pid"].to_string();
    let answers = || e.run(&["daemon", "status"]).status.success().then_some(());
    for verb in ["start", "stop", "stop", "start", "uninstall", "uninstall"] {
        service.ok(verb);
    }
    assert!(answers().is_none(), "uninstalling ends the daemon");
    assert!(e.home().join("data/healix.db").exists(), "removal keeps the data");
    service.ok("install");
    wait("installed anew", answers);

    // It has time to bring its work to an end, and goes on with it afterwards.
    let t = e.json(&["run", "--session", "kept", "--background", "slow"]);
    let id = t["id"].as_str().unwrap();
    e.wait_task(id, "running");
    service.ok("stop");
    assert!(answers().is_none());
    service.ok("start");
    wait("started after the interruption", answers);
    e.wait_task(id, "completed");

    // Installed from a prefix, where an upgrade then replaces the program.
    let ok = |c: &mut Command| {
        let o = c.env("HEALIX_HOME", e.home()).output().unwrap();
        assert!(o.status.success(), "{c:?}: {o:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let prefix = service.own.clone().unwrap_or_else(|| e.dir.path().join("내 programs"));
    let exe = prefix.join("bin/healix");
    let copy = || {
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let new = exe.with_extension("new");
        copy_program(&new);
        std::fs::rename(&new, &exe).unwrap();
        let o = service.run_as(&exe, &["service", "install"]);
        assert!(o.status.success(), "{o:?}");
        wait("the copy answers", answers);
        pid()
    };
    let first = copy();
    assert_ne!(first, copy());
    assert!(e.ok(&["session", "list"]).contains("kept"));

    let home = PathBuf::from(if service.system { "/".into() } else { std::env::var("HOME").unwrap() });
    let kind = if service.system { "LaunchDaemons" } else { "LaunchAgents" };
    let plist = home.join("Library").join(kind).join(format!("{}.plist", healix_core::brand::SERVICE_LABEL));
    ok(Command::new("/usr/bin/plutil").arg("-lint").arg(&plist));
    let m = plist.metadata().unwrap();
    assert_eq!(m.mode() & 0o777, 0o644);
    assert_eq!(m.uid() == 0, service.system);

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/uninstall.sh");
    let mut c = Command::new("/bin/sh");
    c.arg(script).arg("--purge").arg("--prefix").arg(&prefix);
    println!("{}", ok(if service.system { c.arg("--system") } else { &mut c }));
    assert!(!plist.exists() && !exe.exists() && !e.home().exists());
    // For the last questions of this test and for cleaning up.
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    copy_program(&exe);
}
