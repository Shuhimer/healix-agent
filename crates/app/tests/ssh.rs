//! Remote work through a real OpenSSH client and server on this machine.
//!
//! Needs `ssh`, `sshd` and `ssh-keygen`, so it runs only when asked for:
//! `cargo xtask test-remote`.
#![cfg(unix)]
mod common;
use common::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

struct Sshd {
    dir: tempfile::TempDir,
    port: u16,
    child: Option<Child>,
}

fn run(program: &str, args: &[&str]) {
    let o = Command::new(program).args(args).output().unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(o.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

impl Sshd {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("hxssh").tempdir().unwrap();
        let f = |n: &str| dir.path().join(n).display().to_string();
        for k in ["host", "user", "stranger"] {
            run("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", &f(k)]);
        }
        std::fs::copy(f("user.pub"), f("authorized")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let cfg = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nPidFile none\nStrictModes no\nUsePAM no\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitRootLogin yes\n",
            f("host"),
            f("authorized")
        );
        std::fs::write(f("sshd_config"), cfg).unwrap();
        // The person's own SSH files stay untouched: this `ssh` reads only ours.
        std::fs::write(f("ssh_config"), format!("Host *\n  UserKnownHostsFile {}\n  GlobalKnownHostsFile /dev/null\n  IdentityAgent none\n  IdentitiesOnly yes\n", f("known"))).unwrap();
        std::fs::create_dir(f("bin")).unwrap();
        let ssh = which("ssh");
        std::fs::write(f("bin/ssh"), format!("#!/bin/sh\nexec {} -F {} \"$@\"\n", ssh.display(), f("ssh_config")))
            .unwrap();
        std::fs::set_permissions(f("bin/ssh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        PATH.set(format!("{}:{}", f("bin"), std::env::var("PATH").unwrap())).unwrap();
        let mut s = Self { dir, port, child: None };
        s.start();
        s
    }
    fn file(&self, n: &str) -> String {
        self.dir.path().join(n).display().to_string()
    }
    fn start(&mut self) {
        let _ = std::fs::create_dir("/run/sshd");
        let c = Command::new(which("sshd"))
            .args(["-D", "-e", "-f", &self.file("sshd_config")])
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.child = Some(c);
        wait("sshd listens", || std::net::TcpStream::connect(("127.0.0.1", self.port)).ok());
    }
    /// Cut every connection, and refuse new ones until `start`.
    fn cut(&mut self) {
        let mut c = self.child.take().unwrap();
        // How many processes serve one connection depends on version and account.
        for p in descendants(c.id()) {
            let name = std::fs::read_to_string(format!("/proc/{p}/comm")).unwrap_or_default();
            if name.starts_with("sshd") {
                let _ = Command::new("kill").args(["-9", &p.to_string()]).stderr(Stdio::null()).status();
            }
        }
        c.kill().unwrap();
        c.wait().unwrap();
        wait("the port is closed", || std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err().then_some(()));
    }
    fn trust(&self) {
        let key = std::fs::read_to_string(self.file("host.pub")).unwrap();
        std::fs::write(self.file("known"), format!("[127.0.0.1]:{} {key}", self.port)).unwrap();
    }
}
impl Drop for Sshd {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn descendants(pid: u32) -> Vec<u32> {
    let o = Command::new("pgrep").args(["-P", &pid.to_string()]).output().unwrap();
    let mut v: Vec<u32> = String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.parse().ok()).collect();
    for c in v.clone() {
        v.extend(descendants(c));
    }
    v
}

fn which(p: &str) -> PathBuf {
    let dirs = format!("{}:/usr/sbin:/usr/local/sbin", std::env::var("PATH").unwrap());
    dirs.split(':')
        .map(|d| Path::new(d).join(p))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{p} is not installed"))
}

fn add(e: &Env, name: &str, s: &Sshd, key: &str, home: &Path) {
    let target = format!("{}@127.0.0.1:{}", whoami(), s.port);
    let (key, home) = (s.file(key), home.display().to_string());
    e.ok(&[
        "remote",
        "add",
        name,
        "--ssh",
        &target,
        "--identity-file",
        &key,
        "--executable",
        BIN,
        "--remote-home",
        &home,
    ]);
}
fn whoami() -> String {
    String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap().trim().into()
}
fn error(e: &Env, args: &[&str]) -> String {
    let o = e.run(args);
    assert!(!o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stdout));
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
#[ignore = "needs an OpenSSH server; run `cargo xtask test-remote`"]
fn remote_work_over_ssh() {
    let mut s = Sshd::new();
    let (here, there) = (Env::new(), Env::new());
    add(&here, "box", &s, "user", &there.home());

    // An unknown host is refused, not trusted.
    let m = error(&here, &["remote", "test", "box"]);
    assert!(m.to_lowercase().contains("host key"), "{m}");
    s.trust();
    // The daemon of another host is not started without being asked to.
    let m = error(&here, &["remote", "test", "box"]);
    assert!(m.contains("daemon"), "{m}");
    assert!(!there.run(&["daemon", "status"]).status.success());
    there.daemon();
    assert_eq!(here.json(&["remote", "test", "box"])["ok"], true);
    add(&here, "denied", &s, "stranger", &there.home());
    let m = error(&here, &["remote", "test", "denied"]);
    assert!(m.contains("denied"), "{m}");

    // Work over there, watched from here.
    let dir = there.work().display().to_string();
    here.ok(&["-r", "box", "session", "create", "원격", "--cwd", &dir]);
    let t = here.json(&["-r", "box", "run", "--session", "원격", "--background", "slow work"]);
    let id = t["id"].as_str().unwrap();
    let mut c = here.tui(&["attach", "-r", "box", "원격"]);
    c.wait("box/원격");
    c.wait("Working on it.");

    // The network fails in the middle. The work does not notice.
    s.cut();
    c.wait_until("the loss is shown", |t| {
        t.to_lowercase().contains("reconnect") || t.to_lowercase().contains("disconnected")
    });
    there.wait_task(id, "completed");
    s.start();
    let shown = c.wait("Slow work is done");
    assert_eq!(shown.matches("› slow work").count(), 1, "{shown}");
    assert_eq!(shown.matches("Slow work is done").count(), 1, "{shown}");
    assert_eq!(there.json(&["task", "list"]).as_array().unwrap().len(), 1, "nothing was submitted twice");
    // The connection is usable again.
    c.line("hello");
    c.wait("I heard you.");
    c.send("\x02d");
    assert_eq!(c.exit_code(), 0);

    // The clipboard is the one here, and a picture from it gets there.
    let (clip, path) = clipboard(&here);
    let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 8, 0, 0, 0, 9]].concat();
    std::fs::write(clip.join("kind"), "picture").unwrap();
    std::fs::write(clip.join("content"), png).unwrap();
    let mut c = with_clipboard(&here, &path, false, &["attach", "-r", "box", "원격"]);
    c.wait("I heard you.");
    c.send("hello ");
    c.send("\x16");
    c.wait_until("the picture", |s| s.contains("› hello [Image #1]") && !s.contains("Reading the clipboard"));
    c.line("");
    c.wait("  [Image #1] · image/png, 8x9");
    c.wait_until("the answer", |s| s.matches("I heard you.").count() == 2);
    c.line("/copy");
    c.wait("Copied: the answer");
    wait("the copy", || std::fs::read_to_string(clip.join("content")).ok().filter(|t| t.contains("I heard you.")));
    c.send("\x02d");
    assert_eq!(c.exit_code(), 0);

    // The dashboard shows both, and says so when one is gone.
    here.daemon();
    let d = here.tui(&["dashboard"]);
    // The third host is the one that refuses the key.
    d.wait("│ 2/3");
    d.wait("원격");
    s.cut();
    d.wait("│ 1/3");
    s.start();
    d.wait("│ 2/3");

    // Another installation behind the same address is not taken for the known one.
    let other = Env::new();
    other.daemon();
    let cfg = here.home().join("config/settings.json");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let swapped = text.replace(&there.home().display().to_string(), &other.home().display().to_string());
    assert_ne!(text, swapped);
    std::fs::write(&cfg, swapped).unwrap();
    let m = error(&here, &["-r", "box", "session", "list"]);
    assert!(m.contains("identity") || m.contains("different"), "{m}");
}
