#![allow(dead_code)]
//! Drives the real executable with a scripted model.
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_healix");
pub const WAIT: Duration = Duration::from_secs(20);

pub const SCRIPT: &str = r###"[
 {"system":"You name conversations","text":"A titled talk"},
 {"when":"Compact this conversation","text":"MODEL SUMMARY"},
 {"when":"side note","text":"Both are done."},
 {"when":"slow","step":0,"text":"Working on it.\n","delay_ms":2500,"tool_calls":[{"name":"glob","arguments":{"pattern":"*"}}]},
 {"when":"slow","step":1,"delay_ms":2500,"text":"## Slow work is done"},
 {"when":"메모","step":0,"tool_calls":[{"name":"write","arguments":{"path":"메모.txt","content":"안녕하세요\n"}}]},
 {"when":"메모","step":1,"text":"메모.txt 파일을 만들었습니다."},
 {"when":"ask me","step":0,"tool_calls":[{"name":"ask_user","arguments":{"question":"Which color?","options":["red","blue"]}}]},
 {"when":"ask me","step":1,"text":"You said: {{last}}"},
 {"when":"","text":"Hello! I heard you."}
]"###;

/// Replaces `PATH` for every program started by the tests of this file.
pub static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// An installation of its own, removed at the end together with its daemon.
pub struct Env {
    pub dir: tempfile::TempDir,
}

impl Env {
    pub fn new() -> Self {
        Self::with("")
    }
    pub fn with(extra: &str) -> Self {
        let dir = tempfile::Builder::new().prefix("healix 한글 ").tempdir().unwrap();
        let e = Self { dir };
        std::fs::create_dir_all(e.home().join("config")).unwrap();
        std::fs::create_dir_all(e.work()).unwrap();
        let script = e.dir.path().join("script.json");
        std::fs::write(&script, SCRIPT).unwrap();
        let cfg = format!(
            "version = 1\n[model]\nprovider = 'mock'\nname = 'mock'\n[providers.mock]\nkind = 'mock'\nmodels = ['mock']\nscript = '{}'\n{extra}\n",
            script.display()
        );
        // Tests write what they need as TOML, which is shorter.
        let cfg = healix_core::Config::convert_toml(&cfg, &script).unwrap();
        std::fs::write(e.home().join("config/settings.json"), cfg.to_string()).unwrap();
        e
    }
    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    pub fn work(&self) -> PathBuf {
        self.dir.path().join("작업 dir")
    }
    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(args)
            .current_dir(self.work())
            .env("HEALIX_HOME", self.home())
            .env("LANG", "C.UTF-8")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null());
        if let Some(p) = PATH.get() {
            c.env("PATH", p);
        }
        c
    }
    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }
    /// Standard output of a command that must succeed.
    pub fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success(), "{args:?}: {:?}\n{out}\n{err}", o.status);
        out.into_owned()
    }
    pub fn json(&self, args: &[&str]) -> Value {
        let mut a = vec!["--json"];
        a.extend(args);
        let s = self.ok(&a);
        serde_json::from_str(&s).unwrap_or_else(|e| panic!("{args:?}: {e}: {s}"))
    }
    /// After a hard kill the endpoint can disappear before the database lock
    /// is released. Probe the same exclusive lock the next daemon will need.
    pub fn daemon_gone(&self) -> bool {
        let db = healix_core::Paths::under(&self.home()).database();
        self.run(&["daemon", "status"]).status.code() == Some(4)
            && healix_storage::LockedDatabase::acquire(&db).expect("probe daemon lock").is_some()
    }
    pub fn daemon(&self) -> &Self {
        self.ok(&["daemon", "start"]);
        self
    }
    pub fn wait_task(&self, id: &str, state: &str) -> Value {
        wait(&format!("task {id} {state}"), || Some(self.json(&["task", "show", id])).filter(|t| t["state"] == state))
    }
    pub fn tui(&self, args: &[&str]) -> Tui {
        Tui::spawn(&self.home(), &self.work(), args, 100, 30)
    }
}
impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.run(&["daemon", "stop"]);
    }
}

pub fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < WAIT, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// A terminal with the program in it.
pub struct Tui {
    parser: Arc<Mutex<vt100::Parser>>,
    /// All that the program has written.
    raw: Arc<Mutex<Vec<u8>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}

impl Tui {
    pub fn spawn(home: &Path, cwd: &Path, args: &[&str], cols: u16, rows: u16) -> Self {
        Self::spawn_with(home, cwd, args, cols, rows, |_| {})
    }
    pub fn spawn_with(
        home: &Path,
        cwd: &Path,
        args: &[&str],
        cols: u16,
        rows: u16,
        edit: impl FnOnce(&mut CommandBuilder),
    ) -> Self {
        let pair = native_pty_system().openpty(PtySize { rows, cols, ..Default::default() }).unwrap();
        let mut c = CommandBuilder::new(BIN);
        c.args(args);
        c.cwd(cwd);
        c.env("HEALIX_HOME", home);
        c.env("LANG", "C.UTF-8");
        c.env("TERM", "xterm-256color");
        if let Some(p) = PATH.get() {
            c.env("PATH", p);
        }
        edit(&mut c);
        let child = pair.slave.spawn_command(c).unwrap();
        drop(pair.slave);
        let parser = Arc::new(Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 2000)));
        let writer = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let mut reader = pair.master.try_clone_reader().unwrap();
        let raw = Arc::new(Mutex::new(vec![]));
        let (p, w, all) = (parser.clone(), writer.clone(), raw.clone());
        std::thread::spawn(move || {
            let mut b = [0; 8192];
            while let Ok(n) = reader.read(&mut b)
                && n > 0
            {
                all.lock().unwrap().extend_from_slice(&b[..n]);
                p.lock().unwrap().process(&b[..n]);
                // ConPTY asks where the cursor is before it shows anything.
                if b[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = w.lock().unwrap().write_all(b"\x1b[1;1R");
                }
            }
        });
        Self { parser, raw, writer, master: pair.master, child }
    }
    pub fn screen(&self) -> String {
        self.parser.lock().unwrap().screen().contents()
    }
    pub fn has_written(&self, bytes: &str) -> bool {
        self.raw.lock().unwrap().windows(bytes.len()).any(|w| w == bytes.as_bytes())
    }
    pub fn wait(&self, text: &str) -> String {
        self.wait_until(text, |s| s.contains(text))
    }
    pub fn wait_until(&self, what: &str, f: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        loop {
            let s = self.screen();
            if f(&s) {
                return s;
            }
            assert!(start.elapsed() < WAIT, "never saw {what:?} on:\n{s}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn send(&self, s: &str) -> &Self {
        let mut w = self.writer.lock().unwrap();
        w.write_all(s.as_bytes()).unwrap();
        w.flush().unwrap();
        self
    }
    pub fn line(&self, s: &str) -> &Self {
        self.send(s);
        // Fast input may be taken for a paste by some terminals.
        std::thread::sleep(Duration::from_millis(80));
        self.send("\r")
    }
    /// Answer a list that has just appeared. Keys that follow it at once are
    /// taken for the end of what was being typed.
    pub fn answer(&self, s: &str) -> &Self {
        std::thread::sleep(Duration::from_millis(800));
        self.line(s)
    }
    pub fn resize(&self, cols: u16, rows: u16) {
        self.master.resize(PtySize { rows, cols, ..Default::default() }).unwrap();
        self.parser.lock().unwrap().screen_mut().set_size(nz(rows), nz(cols));
    }
    pub fn exit_code(&mut self) -> u32 {
        let start = Instant::now();
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s.exit_code();
            }
            assert!(start.elapsed() < WAIT, "still running:\n{}", self.screen());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn pid(&self) -> u32 {
        self.child.process_id().unwrap()
    }
    #[cfg(unix)]
    pub fn signal(&self, name: &str) {
        let pid = self.child.process_id().unwrap().to_string();
        assert!(Command::new("kill").args(["-s", name, &pid]).status().unwrap().success());
    }
    pub fn alternate(&self) -> bool {
        self.parser.lock().unwrap().screen().alternate_screen()
    }
}
impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
fn nz(n: u16) -> std::num::NonZeroU16 {
    n.try_into().unwrap()
}

/// Programs for the clipboard of Linux and macOS that keep it in files:
/// `kind` and `content`, and in `calls` what they were started with.
#[cfg(unix)]
pub fn clipboard(e: &Env) -> (std::path::PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;
    let d = e.dir.path().join("clip");
    std::fs::create_dir_all(d.join("bin")).unwrap();
    let copy = r#"cat > "$D/content.new"; mv "$D/content.new" "$D/content""#;
    let paste = r#"k=$(cat "$D/kind"); [ "$k" = hang ] && sleep 30; [ "$k" = slow ] && sleep 2 && k=picture"#;
    let wayland = r#"
        if [ "$1" = --list-types ]; then
            case $k in picture) echo image/png;; text) echo text/plain;; other) echo image/bmp;; *) exit 1;; esac
        else cat "$D/content"; fi"#;
    let mac = r#"printf '%s ' "$k"; case $k in picture|text) base64 < "$D/content" | tr -d '\n';; esac; echo"#;
    let scripts = [
        ("wl-copy", copy.to_string()),
        ("pbcopy", copy.to_string()),
        ("wl-paste", format!("{paste}\n{wayland}")),
        ("osascript", format!("{paste}\n{mac}")),
    ];
    for (name, body) in scripts {
        let p = d.join("bin").join(name);
        let at = d.display();
        let script = format!("#!/bin/sh\nD='{at}'\necho \"{name} $*\" >> \"$D/calls\"\n{body}\n");
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = PATH.get().cloned().unwrap_or_else(|| std::env::var("PATH").unwrap());
    let path = format!("{}:{path}", d.join("bin").display());
    (d, path)
}

/// A terminal on the desktop, or on a computer that was reached with SSH.
#[cfg(unix)]
pub fn with_clipboard(e: &Env, path: &str, ssh: bool, args: &[&str]) -> Tui {
    Tui::spawn_with(&e.home(), &e.work(), args, 110, 45, |c| {
        for v in ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY", "TMUX", "STY", "DISPLAY"] {
            c.env_remove(v);
        }
        c.env("PATH", path);
        c.env("WAYLAND_DISPLAY", "wayland-test");
        if ssh {
            c.env("SSH_TTY", "/dev/pts/9");
        }
    })
}
