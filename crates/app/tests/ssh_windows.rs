//! SSH with Windows on both ends: the system's `ssh.exe` and OpenSSH service.
//! Adds a key and a host key for this account and removes them again, so it
//! only runs where `HEALIX_TEST_DISPOSABLE=1` says that this is fine.
#![cfg(windows)]
mod common;
use common::*;
use std::process::Command;

fn ps(script: &str) -> String {
    let o = Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("$ErrorActionPreference='Stop'; {script}")])
        .output()
        .unwrap();
    assert!(o.status.success(), "{script}\n{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

struct Setup {
    dir: tempfile::TempDir,
    known: std::path::PathBuf,
    before: Option<String>,
}
impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key");
        let o = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f", key.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        ps(&format!(
            "Set-Service sshd -StartupType Manual; Start-Service sshd; \
             $f = \"$env:ProgramData\\ssh\\administrators_authorized_keys\"; \
             Copy-Item '{}.pub' $f -Force; \
             icacls $f /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F' | Out-Null",
            key.display()
        ));
        let known = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap()).join(".ssh").join("known_hosts");
        std::fs::create_dir_all(known.parent().unwrap()).unwrap();
        let before = std::fs::read_to_string(&known).ok();
        Self { dir, known, before }
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = match &self.before {
            Some(s) => std::fs::write(&self.known, s),
            None => std::fs::remove_file(&self.known),
        };
        ps("Remove-Item \"$env:ProgramData\\ssh\\administrators_authorized_keys\"; Stop-Service sshd");
    }
}

#[test]
#[ignore = "configures the OpenSSH service; run `cargo xtask test-remote` on a disposable machine"]
fn remote_work_on_a_windows_host() {
    assert_eq!(std::env::var("HEALIX_TEST_DISPOSABLE").as_deref(), Ok("1"), "set HEALIX_TEST_DISPOSABLE=1");
    let s = Setup::new();
    let (e, far) = (Env::new(), Env::new());
    let target = format!("{}@127.0.0.1", std::env::var("USERNAME").unwrap());
    let key = s.dir.path().join("key").display().to_string();
    let home = far.home().display().to_string();
    let add = |name: &str| {
        e.ok(&["remote", "add", name, "--ssh", &target, "--windows", "--identity-file", &key, "--executable", BIN])
    };
    add("win");
    e.ok(&["remote", "edit", "win", "--remote-home", &home]);
    let fails = |what: &str| {
        let o = e.run(&["remote", "test", "win"]);
        let m = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!o.status.success() && m.to_lowercase().contains(what), "{what}: {m}");
    };
    fails("host key");
    let keys = Command::new("ssh-keyscan").args(["-t", "ed25519", "127.0.0.1"]).output().unwrap().stdout;
    assert!(!keys.is_empty());
    std::fs::write(&s.known, keys).unwrap();
    // The daemon there is not started by asking for it.
    fails("daemon");
    far.daemon();
    assert_eq!(e.json(&["remote", "test", "win"])["ok"], true);
    e.ok(&["-r", "win", "session", "create", "원격", "--cwd", far.work().to_str().unwrap()]);
    let t = e.json(&["-r", "win", "run", "--session", "원격", "--background", "메모 slow"]);
    let id = t["id"].as_str().unwrap().to_string();
    let mut a = e.tui(&["attach", "-r", "win", "원격"]);
    a.wait("win/원격");
    a.send("\x02d");
    assert_eq!(a.exit_code(), 0);
    far.wait_task(&id, "completed");
    assert_eq!(e.json(&["-r", "win", "task", "show", &id])["state"], "completed");
}
