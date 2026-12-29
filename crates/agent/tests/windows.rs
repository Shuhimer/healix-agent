//! What makes and removes files on Windows, with the real shells, disks and
//! links there (ADR 78). What the words of a line mean is tried on every system
//! in `command/windows.rs`. States that matter: who made the file; whether it was
//! changed, replaced or is still being written; a name that was used a moment
//! ago; other spellings of a name; and ways that lead out of the workspace.
#![cfg(windows)]
use async_trait::async_trait;
use healix_agent::tool::ToolCtx;
use healix_agent::*;
use healix_core::{Config, Paths, config::Profile};
use healix_platform::Shell;
use healix_platform::shell::of_git;
use healix_providers::Message;
use healix_storage::Db;
use serde_json::{Value, json};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// A person who refuses, and what they were asked.
#[derive(Default)]
struct Person(Mutex<Vec<String>>);
#[async_trait]
impl Ui for Person {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.0.lock().unwrap().push(format!("{} {} {}", r.risk, r.summary, r.reason));
        Approval::Deny
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

struct Work {
    dir: tempfile::TempDir,
    rt: Arc<Runtime>,
    s: Arc<session::Session>,
    turns: usize,
}

fn runtime(dir: &Path, edit: impl FnOnce(&mut Config)) -> Arc<Runtime> {
    let script = dir.join("script.json");
    let text = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
    let mut c = Config::parse_toml(text, &script).unwrap();
    c.providers.get_mut("mock").unwrap().script = Some(script);
    c.policy.profile = Profile::Autonomous;
    // Makes files as a program does that nobody can look into.
    c.shared.allow = vec!["exec(cmd *)".into()];
    edit(&mut c);
    let paths = Paths::under(&dir.join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    Runtime::new(c, paths, db).unwrap()
}

fn work() -> Work {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ws/sub")).unwrap();
    std::fs::create_dir_all(dir.path().join("outside")).unwrap();
    std::fs::write(dir.path().join("ws/mine.txt"), "of the person").unwrap();
    std::fs::write(dir.path().join("script.json"), "[]").unwrap();
    let rt = runtime(dir.path(), |_| {});
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    Work { dir, rt, s, turns: 0 }
}

/// Says it past what `cargo test` holds back. In the CI nothing may be left out.
fn missing(what: &str) {
    assert!(std::env::var_os("CI").is_none(), "{what} is missing, and in the CI it has to be there");
    let _ = writeln!(std::io::stderr(), "NOT TRIED: {what} is missing");
}

/// The first one is on every Windows, `pwsh` on most.
fn powershells() -> Vec<&'static str> {
    let there = |s: &&str| Shell::select(s).inspect_err(|_| missing(s)).is_ok();
    let found = ["powershell", "pwsh"].into_iter().filter(there).collect::<Vec<_>>();
    assert!(!found.is_empty(), "there is no PowerShell");
    found
}

impl Work {
    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }
    fn has(&self, name: &str) -> bool {
        self.ws().join(name).symlink_metadata().is_ok()
    }
    fn write(&self, name: &str, s: &str) {
        std::fs::write(self.ws().join(name), s).unwrap();
    }
    fn link(&self, name: &str, to: &Path) {
        let made = Command::new("cmd").args(["/D", "/C", "mklink", "/J"]).args([&self.ws().join(name), to]).output();
        assert!(made.as_ref().unwrap().status.success(), "{made:?}");
    }
    async fn calls(&mut self, calls: &[(&str, Value)]) -> Vec<String> {
        self.turns += 1;
        let steps = calls.iter().enumerate();
        let mut script: Vec<Value> =
            steps.map(|(i, (n, a))| json!({"step": i, "tool_calls": [{"name": n, "arguments": a}]})).collect();
        script.push(json!({"text": "done"}));
        std::fs::write(self.dir.path().join("script.json"), json!(script).to_string()).unwrap();
        self.rt = runtime(self.dir.path(), |_| {});
        self.s = self.rt.open(&self.rt.sessions.get(&self.s.id).unwrap()).unwrap();
        let ui = Arc::new(Person::default());
        let when = format!("prompt {}", self.turns);
        self.rt.run_turn(&self.s, &when, ui.clone(), &CancellationToken::new()).await.unwrap();
        std::mem::take(&mut *ui.0.lock().unwrap())
    }
    async fn shell(&mut self, shell: &str, lines: &[&str]) -> Vec<String> {
        let calls: Vec<_> = lines.iter().map(|l| ("shell", json!({"command": l, "shell": shell}))).collect();
        self.calls(&calls).await
    }
    /// Files that a program of this session makes.
    async fn make(&mut self, names: &[&str]) {
        let one = |n: &&str| ("exec", json!({"program": "cmd", "args": ["/D", "/C", format!("echo x>{n}")]}));
        let asked = self.calls(&names.iter().map(one).collect::<Vec<_>>()).await;
        assert!(asked.is_empty(), "{asked:?}");
        assert!(names.iter().all(|n| self.has(n)), "{names:?}: {:?}", self.said());
    }
    fn said(&self) -> Vec<String> {
        let h = self.rt.sessions.history(&self.s.id).unwrap().into_iter();
        h.filter_map(|(_, m)| if let Message::Tool { content, .. } = m { Some(content) } else { None }).collect()
    }
    /// What would be decided. Nothing runs.
    fn decide(&self, tool: &str, args: Value) -> Decision {
        let ctx = ToolCtx {
            rt: self.rt.clone(),
            session: self.s.clone(),
            ui: Arc::new(QuietUi),
            cancel: CancellationToken::new(),
            call_id: "c".into(),
        };
        let ws = &self.s.workspace;
        let a = self.rt.registry.get(tool, ws).unwrap().assessment(&args, &ctx);
        self.rt.policy.decide(tool, &a, Profile::Autonomous, ws)
    }
    fn line(&self, shell: &str, line: &str) -> Decision {
        self.decide("shell", json!({"command": line, "shell": shell}))
    }
}

/// Every word of them does what was read, in 5.1 and in 7.
#[tokio::test]
async fn powershell_makes_directories_and_empty_files() {
    for shell in powershells() {
        let mut w = work();
        let lines = [
            ("mkdir a", "a"),
            ("md b", "b"),
            ("mkdir -p c/d", "c/d"),
            ("mkdir -Force c/d/e | Out-Null", "c/d/e"),
            ("New-Item -ItemType Directory -Force -Path src, tests | Out-Null", "src"),
            ("ni -Type Directory 'with blank'", "with blank"),
            ("New-Item -Path sub -Name x -ItemType Directory", "sub/x"),
            ("New-Item -ItemType File sub/x/new.txt", "sub/x/new.txt"),
            ("cd sub; mkdir y; New-Item -ItemType File y/z.txt", "sub/y/z.txt"),
            ("mkdir 작업", "작업"),
        ];
        let asked = w.shell(shell, &lines.map(|l| l.0)).await;
        assert!(asked.is_empty(), "{shell}: {asked:?}");
        for (l, made) in lines {
            assert!(w.has(made), "{shell}: {l}: {:?}", w.said());
        }
        assert!(w.has("tests"));
        // What is there keeps its content.
        assert!(w.shell(shell, &["New-Item -ItemType File mine.txt"]).await.is_empty());
        assert_eq!(std::fs::read_to_string(w.ws().join("mine.txt")).unwrap(), "of the person", "{shell}");
        for l in ["New-Item -ItemType File -Force mine.txt", "New-Item -ItemType HardLink x -Target mine.txt"] {
            assert_eq!(w.shell(shell, &[l]).await.len(), 1, "{shell}: {l}");
        }
    }
}

#[tokio::test]
async fn cmd_makes_directories() {
    let mut w = work();
    let lines = ["mkdir a", "MD b\\C 2>NUL", "mkdir src tests", "cd sub & mkdir x", "cd /d sub && mkdir y"];
    let asked = w.shell("cmd", &lines).await;
    assert!(asked.is_empty(), "{asked:?}");
    for made in ["a", "b/C", "src", "tests", "sub/x", "sub/y"] {
        assert!(w.has(made), "{made}: {:?}", w.said());
    }
}

/// Neither may a session with `accept_edits` be asked, as for `mkdir` elsewhere.
#[test]
fn a_directory_counts_as_an_edit() {
    let w = work();
    let rt = runtime(w.dir.path(), |c| {
        c.policy.profile = Profile::Interactive;
        c.policy.auto_accept_edits = true;
    });
    let ctx = ToolCtx {
        rt: rt.clone(),
        session: w.s.clone(),
        ui: Arc::new(QuietUi),
        cancel: CancellationToken::new(),
        call_id: "c".into(),
    };
    let ws = &w.s.workspace;
    let args = json!({"command": "mkdir a", "shell": "cmd"});
    let a = rt.registry.get("shell", ws).unwrap().assessment(&args, &ctx);
    assert_eq!(rt.policy.decide("shell", &a, Profile::Interactive, ws), Decision::Allow);
    assert!(matches!(rt.policy.decide("shell", &a, Profile::Supervised, ws), Decision::Allow | Decision::Ask { .. }));
    assert!(matches!(rt.policy.decide("shell", &a, Profile::ReadOnly, ws), Decision::Deny { .. }));
}

/// Other spellings and other ways to a place.
#[test]
fn places_that_are_not_certain_ask() {
    let w = work();
    let outside = w.dir.path().join("outside");
    w.link("out", &outside);
    w.link("in", &w.ws().join("sub"));
    let gone = w.dir.path().join("gone");
    std::fs::create_dir(&gone).unwrap();
    w.link("dangling", &gone);
    std::fs::remove_dir(&gone).unwrap();
    std::fs::create_dir_all(w.ws().join(".git/hooks")).unwrap();
    std::fs::create_dir_all(w.ws().join("a long directory")).unwrap();
    let real = w.ws().canonicalize().unwrap();
    let real = real.to_str().unwrap().trim_start_matches(r"\\?\").to_string();
    let places = [
        r"out\a",
        r"out\new\a",
        r"in\a",
        "dangling",
        r"dangling\a",
        r"..\outside\a",
        r"sub\..\a",
        "C:a",
        r"\a",
        r".git\a",
        r".GIT\a",
        r".git\hooks\a",
        r"sub\.Git",
        r"GIT~1\a",
        r"ALONGD~1\a",
        ".git.",
        r".git::$INDEX_ALLOCATION",
        "a:b",
        "a.",
        "nul",
        r"sub\COM1.txt",
        r"\\localhost\c$\a",
        r"\\?\C:\a",
        r"\\.\C:\a",
        r"C:\Windows\a",
    ];
    let mut shells = powershells();
    shells.push("cmd");
    for p in places {
        for shell in &shells {
            let d = w.line(shell, &format!("mkdir {p}"));
            assert!(!matches!(d, Decision::Allow), "{shell}: {p}");
        }
        for args in [vec![p], vec!["-p", p]] {
            let d = w.decide("exec", json!({"program": "mkdir", "args": args}));
            assert!(!matches!(d, Decision::Allow), "exec: {p}");
        }
    }
    // One letter is a drive, for Windows as for us, and never the workspace.
    for p in ["a:more", "a:", r"a:sub\x", r"q:\x"] {
        let d = w.decide("write", json!({"path": p, "content": "x"}));
        assert!(!matches!(d, Decision::Allow), "write: {p}");
        for shell in &shells {
            for l in [format!("cd {p} & mkdir a"), format!("cd {p}; mkdir a"), format!("del {p}"), format!("mkdir {p}")]
            {
                assert!(!matches!(w.line(shell, &l), Decision::Allow), "{shell}: {l}");
            }
            let d = w.decide("shell", json!({"command": "mkdir a", "shell": shell, "cwd": p}));
            assert!(!matches!(d, Decision::Allow), "{shell}: cwd {p}");
        }
        let d = w.decide("exec", json!({"program": "mkdir", "args": ["a"], "cwd": p}));
        assert!(!matches!(d, Decision::Allow), "exec: cwd {p}");
    }
    for shell in &shells {
        assert_eq!(w.line(shell, &format!(r"mkdir {real}\a")), Decision::Allow, "{shell}: {real}");
        for l in ["cd out; mkdir a", "cd out & mkdir a", "cd .. ; mkdir a", "cd C: & mkdir a"] {
            assert!(!matches!(w.line(shell, l), Decision::Allow), "{shell}: {l}");
        }
        for cwd in ["out", r"sub\..", "..", "C:"] {
            let d = w.decide("shell", json!({"command": "mkdir a", "shell": shell, "cwd": cwd}));
            assert!(!matches!(d, Decision::Allow), "{shell}: cwd {cwd}");
        }
        let here = json!({"command": "mkdir a", "shell": shell, "cwd": "sub"});
        assert_eq!(w.decide("shell", here), Decision::Allow);
        let env = json!({"command": "mkdir a", "shell": shell, "env": {"X": "1"}});
        assert!(!matches!(w.decide("shell", env), Decision::Allow));
    }
}

/// With `del`, `Remove-Item` and its other names.
#[tokio::test]
async fn a_file_that_the_session_made_is_removed_and_can_be_taken_back() {
    let mut all: Vec<(&str, Vec<&str>)> = vec![("cmd", vec!["del a.txt", "del /q /f B.TXT c.txt"])];
    all.extend(powershells().into_iter().map(|s| (s, vec!["Remove-Item a.txt", "rm b.txt, c.txt -Force"])));
    for (shell, lines) in all {
        let mut w = work();
        w.make(&["a.txt", "b.txt", "c.txt"]).await;
        let asked = w.shell(shell, &lines).await;
        assert!(asked.is_empty(), "{shell}: {asked:?}");
        assert!(!w.has("a.txt") && !w.has("b.txt") && !w.has("c.txt"), "{shell}: {:?}", w.said());
        let order =
            undo::Order { what: undo::What::Undo, discard: undo::Discard::No, conversation: false, by: "t".into() };
        undo::take_back(&w.rt, &w.ws(), &w.s.id, &order, |_, _| Ok(())).await.unwrap();
        assert_eq!(std::fs::read_to_string(w.ws().join("a.txt")).unwrap().trim(), "x", "{shell}");
        // Now it is what a person has put there.
        assert_eq!(w.shell(shell, &["del a.txt"]).await.len(), 1, "{shell}");
        // Nothing is there, so nothing goes.
        assert!(w.shell(shell, &["del never.txt"]).await.is_empty(), "{shell}");
    }
}

#[tokio::test]
async fn so_is_one_that_a_file_tool_made() {
    let mut w = work();
    let calls = [
        ("write", json!({"path": "Test.py", "content": "print(1)\n"})),
        ("edit", json!({"path": "Test.py", "old": "1", "new": "2"})),
        ("shell", json!({"command": "del test.py", "shell": "cmd"})),
    ];
    let asked = w.calls(&calls).await;
    assert!(asked.is_empty(), "{asked:?}");
    assert!(!w.has("Test.py"), "{:?}", w.said());
}

#[tokio::test]
async fn what_the_session_did_not_make_still_asks() {
    let mut w = work();
    let outside = w.dir.path().join("outside");
    std::fs::write(outside.join("x"), "x").unwrap();
    w.link("out", &outside);
    w.write("sub/of-the-person.txt", "x");
    w.make(&["a", "b.log"]).await;
    let mut lines = vec![
        ("cmd", "del mine.txt"),
        ("cmd", "del MINE.TXT"),
        // It would delete all files in there.
        ("cmd", "del sub"),
        ("cmd", "del /q sub"),
        ("cmd", "del a mine.txt"),
        ("cmd", "del *.log"),
        ("cmd", "del /s b.log"),
        ("cmd", r"del out\x"),
        ("cmd", "rd /s /q sub"),
        ("cmd", "ren a c & del c"),
        ("cmd", "copy mine.txt a & del a"),
        ("cmd", "del a | more"),
    ];
    for shell in powershells() {
        for l in [
            "Remove-Item mine.txt",
            "Remove-Item sub",
            "Remove-Item sub -Recurse -Force",
            "Remove-Item *.log",
            "Remove-Item 'b.lo[g]'",
            "Get-ChildItem a | Remove-Item",
            "Remove-Item out/x",
            "Remove-Item out",
            "Move-Item mine.txt a -Force; Remove-Item a",
            "Remove-Item a | Out-Null",
        ] {
            lines.push((shell, l));
        }
    }
    for (shell, l) in lines {
        assert_eq!(w.shell(shell, &[l]).await.len(), 1, "{shell}: {l}: {:?}", w.said().last());
        assert!(w.has("mine.txt") && w.has("a") && w.has("b.log") && w.has("sub/of-the-person.txt"), "{l}");
        assert!(outside.join("x").exists() && w.has("out"), "{l}");
    }
}

/// Then it may hold what a person needs.
#[tokio::test]
async fn a_file_that_somebody_changed_or_replaced_since_asks() {
    let mut w = work();
    w.make(&["a", "b", "c", "d", "e", "f", "g"]).await;
    w.write("a", "written by a person");
    // The old name and, as this is soon enough, the old time of creation.
    std::fs::remove_file(w.ws().join("b")).unwrap();
    w.write("b", "x\r\n");
    std::fs::rename(w.ws().join("mine.txt"), w.ws().join("c")).unwrap();
    // It has another name now, by which it stays.
    std::fs::hard_link(w.ws().join("d"), w.ws().join("other")).unwrap();
    // What stands beside the content is not kept.
    // `join("e:more")` would be a file on the drive E.
    let mut stream = w.ws().join("e").into_os_string();
    stream.push(":more");
    std::fs::write(stream, "x").unwrap();
    for n in ["a", "b", "c", "d", "e"] {
        assert_eq!(w.shell("cmd", &[&format!("del {n}")]).await.len(), 1, "{n}");
        assert!(w.has(n), "{n}");
    }
    // Somebody is writing to it, so its time is not certain.
    let open = std::fs::OpenOptions::new().write(true).share_mode(7).open(w.ws().join("f")).unwrap();
    assert_eq!(w.shell("cmd", &["del f"]).await.len(), 1);
    drop(open);
    // To read it changes nothing.
    std::fs::read(w.ws().join("g")).unwrap();
    assert!(w.shell("cmd", &["del g"]).await.is_empty(), "{:?}", w.said());
    assert!(!w.has("g"));
}

/// Whoever has it open without permission to remove it keeps it, and nothing
/// is lost or said to be gone.
#[tokio::test]
async fn a_file_in_use_stays() {
    let mut w = work();
    w.make(&["a"]).await;
    let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(w.ws().join("a")).unwrap();
    w.shell("cmd", &["del a"]).await;
    drop(open);
    assert_eq!(std::fs::read_to_string(w.ws().join("a")).unwrap().trim(), "x");
    assert!(undo::changes(&w.rt, &w.s.id).unwrap().is_empty());
}

/// NTFS gives a file the time of creation of the one that had its name a moment
/// before. Such a file is not known to be new, so it asks.
#[tokio::test]
async fn a_name_that_is_used_again_at_once_never_counts_as_older_work() {
    let mut w = work();
    let old = w.ws().join("a");
    std::fs::write(&old, "of the person").unwrap();
    let born = old.metadata().unwrap().created().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    std::fs::remove_file(&old).unwrap();
    w.make(&["a"]).await;
    let inherits = old.metadata().unwrap().created().unwrap() == born;
    let asked = w.shell("cmd", &["del a"]).await;
    // Where this is switched off, the file is new and the time says so.
    assert_eq!(asked.len(), usize::from(inherits), "{asked:?}");
    assert_eq!(w.has("a"), inherits);
}

/// These are not the letters that they look like, or become, in small ones: the
/// signs for ohm, kelvin and angstrom, the large sharp s, and I with a dot.
const SIGNS: [&str; 5] = ["\u{2126}", "\u{212a}", "\u{212b}", "\u{1e9e}", "\u{130}"];

/// A file of the person is in a directory whose name another reading of the
/// line would not find, and so would take for absent.
#[tokio::test]
async fn a_line_goes_to_the_directory_that_it_names() {
    let mut w = work();
    let outside = w.dir.path().join("outside");
    std::fs::write(outside.join("notes.txt"), "outside").unwrap();
    let mut lines = vec![];
    let mut all = vec![("cmd", "&", "del")];
    all.extend(powershells().into_iter().map(|s| (s, ";", "Remove-Item")));
    for sign in SIGNS {
        std::fs::create_dir(w.ws().join(sign)).unwrap();
        w.write(&format!("{sign}/notes.txt"), "of the person");
        w.link(&format!("to{sign}"), &outside);
        for (shell, and, del) in &all {
            for dir in [sign.to_string(), format!("to{sign}")] {
                lines.push((*shell, format!("cd {dir} {and} {del} notes.txt")));
                lines.push((*shell, format!(r"{del} {dir}\notes.txt")));
                let go = if *shell == "cmd" { "cd /d" } else { "Set-Location -LiteralPath" };
                lines.push((*shell, format!("{go} {dir} {and} {del} notes.txt")));
            }
            // It leads outside.
            for l in [format!("cd to{sign} {and} mkdir a"), format!(r"mkdir to{sign}\a")] {
                assert!(!matches!(w.line(shell, &l), Decision::Allow), "{shell}: {l}");
            }
            let l = format!("cd {sign} {and} mkdir a");
            assert_eq!(w.line(shell, &l), Decision::Allow, "{shell}: {l}");
        }
    }
    for (shell, l) in lines {
        assert_eq!(w.shell(shell, &[&l]).await.len(), 1, "{shell}: {l}: {:?}", w.said().last());
    }
    assert!(SIGNS.iter().all(|s| w.has(&format!("{s}/notes.txt"))) && outside.join("notes.txt").exists());
}

/// Nothing being there says nothing then: it may be elsewhere.
#[tokio::test]
async fn after_going_elsewhere_a_file_has_to_be_found() {
    let mut w = work();
    w.write("sub/notes.txt", "of the person");
    let mut all = vec![("cmd", "&", "del")];
    all.extend(powershells().into_iter().map(|s| (s, ";", "Remove-Item")));
    for (shell, and, del) in all {
        for l in [
            format!("cd sub {and} {del} never.txt"),
            format!("cd never {and} {del} never.txt"),
            format!("cd sub {and} {del} notes.txt"),
            format!("mkdir new {and} cd new {and} {del} never.txt"),
        ] {
            assert_eq!(w.shell(shell, &[&l]).await.len(), 1, "{shell}: {l}");
        }
        // A name that was used a moment ago asks for that reason alone, so each
        // shell has its own.
        let (up, own) = (format!("up-{shell}.txt"), format!("own-{shell}.txt"));
        // It is not in the directory where the line goes.
        w.make(&[&up]).await;
        assert_eq!(w.line(shell, &format!("{del} {up}")), Decision::Allow, "{shell}");
        let l = format!("cd sub {and} {del} {up}");
        assert_eq!(w.shell(shell, &[&l]).await.len(), 1, "{shell}: {l}");
        w.make(&[&format!(r"sub\{own}")]).await;
        // One that is known does not speak for another one.
        let l = format!("cd sub {and} {del} {own} {and} {del} never.txt");
        assert_eq!(w.shell(shell, &[&l]).await.len(), 1, "{shell}: {l}");
        let l = format!("cd sub {and} {del} {own}");
        let asked = w.shell(shell, &[&l]).await;
        assert!(asked.is_empty(), "{shell}: {asked:?}");
        assert!(!w.has(&format!("sub/{own}")), "{shell}: {:?}", w.said());
    }
    let numbers = powershells().into_iter().flat_map(|s| ["cd 0x10; mkdir a", "sl 1.0; mkdir a"].map(|l| (s, l)));
    for (shell, l) in numbers {
        assert!(!matches!(w.line(shell, l), Decision::Allow), "{shell}: {l}");
    }
    assert!(w.has("sub/notes.txt"));
}

/// `work` is not `worK` with the sign for kelvin.
#[test]
fn another_name_is_not_the_workspace() {
    let mut w = work();
    let top = w.dir.path().canonicalize().unwrap();
    let top = PathBuf::from(top.to_str().unwrap().trim_start_matches(r"\\?\"));
    std::fs::create_dir(top.join("work")).unwrap();
    w.s = w.rt.create_session("chat", &top.join("work")).unwrap();
    let mut all = powershells();
    all.push("cmd");
    let top = top.display();
    for made in [false, true] {
        if made {
            std::fs::create_dir(format!("{top}\\wor\u{212a}")).unwrap();
        }
        for shell in &all {
            for name in ["work", "WORK"] {
                assert_eq!(w.line(shell, &format!(r"mkdir {top}\{name}\a")), Decision::Allow, "{shell}: {name}");
            }
            let d = w.decide("write", json!({"path": format!("{top}\\wor\u{212a}\\a"), "content": "x"}));
            assert!(!matches!(d, Decision::Allow), "write");
            for l in [format!("mkdir {top}\\wor\u{212a}\\a"), format!("del {top}\\wor\u{212a}\\a")] {
                assert!(!matches!(w.line(shell, &l), Decision::Allow), "{shell}: {l}");
            }
        }
    }
}

/// Some directories tell `Docs` from `docs`, such as those that WSL makes.
#[tokio::test]
async fn directories_can_tell_capitals_apart() {
    let mut w = work();
    let top = w.ws().join("exact");
    std::fs::create_dir(&top).unwrap();
    let done = Command::new("fsutil").args(["file", "setCaseSensitiveInfo"]).arg(&top).arg("enable").output();
    std::fs::create_dir(top.join("Docs")).unwrap();
    if top.join("docs").exists() {
        // Not every Windows can do this, also in the CI.
        let _ = writeln!(std::io::stderr(), "NOT TRIED: directories that tell capitals apart: {done:?}");
        return;
    }
    w.write("exact/Docs/notes.txt", "of the person");
    for l in [r"cd exact\Docs & del notes.txt", r"del exact\Docs\notes.txt"] {
        assert_eq!(w.shell("cmd", &[l]).await.len(), 1, "{l}");
    }
    assert!(w.has("exact/Docs/notes.txt"));
    // Such a directory beside the workspace is another one.
    std::fs::create_dir(top.join("work")).unwrap();
    std::fs::create_dir(top.join("Work")).unwrap();
    let at = top.canonicalize().unwrap();
    let at = at.to_str().unwrap().trim_start_matches(r"\\?\").to_string();
    w.s = w.rt.create_session("chat", &top.join("work")).unwrap();
    assert_eq!(w.line("cmd", &format!(r"mkdir {at}\work\a")), Decision::Allow);
    for name in ["Work", "WORK"] {
        assert!(!matches!(w.line("cmd", &format!(r"mkdir {at}\{name}\a")), Decision::Allow), "{name}");
    }
}

/// Where `git` says that its own programs are, or where it is installed.
fn programs_of_git() -> Option<PathBuf> {
    let said = Command::new("git").arg("--exec-path").output().ok();
    let said = said.map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()));
    // <Git>/mingw64/libexec/git-core
    let root = said.and_then(|p| p.ancestors().nth(3).map(Path::to_path_buf));
    let usual = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("Git"));
    let found = root.into_iter().chain(usual).map(|r| r.join("usr").join("bin"));
    // As HEALIX looks for them, with the signs of this system.
    found.map(|d| d.components().collect()).find(|d: &PathBuf| d.join("rm.exe").is_file())
}

/// Others ask, whatever they are.
#[test]
fn a_program_that_is_not_of_git_asks() {
    let w = work();
    for (p, a) in [("mkdir", "a"), ("touch", "a"), ("rm", "mine.txt")] {
        let d = w.decide("exec", json!({"program": w.ws().join(format!("{p}.exe")), "args": [a]}));
        assert!(!matches!(d, Decision::Allow), "{p}");
        if of_git(p).is_none() {
            assert!(!matches!(w.decide("exec", json!({"program": p, "args": [a]})), Decision::Allow), "{p}");
        }
    }
}

/// If they are those of Git.
#[tokio::test]
async fn programs_of_git_are_judged_like_elsewhere() {
    // `PATH` is only changed for another process, since other tests use it too.
    const AGAIN: &str = "HEALIX_TEST_WITH_GIT";
    let there = || ["mkdir", "touch", "rm"].iter().all(|p| of_git(p).is_some());
    if !there() && std::env::var_os(AGAIN).is_none() {
        let Some(dir) = programs_of_git() else { return missing("mkdir.exe, touch.exe and rm.exe of Git") };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path))).unwrap();
        let name = "programs_of_git_are_judged_like_elsewhere";
        let mut again = Command::new(std::env::current_exe().unwrap());
        let out = again.args([name, "--exact"]).env("PATH", path).env(AGAIN, "1").output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    assert!(there(), "found, but not taken for those of Git");
    let mut w = work();
    let exec = |p: &str, a: &[&str]| ("exec", json!({"program": p, "args": a}));
    let asked = w
        .calls(&[
            exec("mkdir", &["-p", "a/b"]),
            exec("touch", &["a/b/c"]),
            exec("mkdir", &["d"]),
            exec("touch", &["e"]),
        ])
        .await;
    assert!(asked.is_empty(), "{asked:?}");
    assert!(w.has("a/b/c") && w.has("d") && w.has("e"), "{:?}", w.said());
    let asked = w.calls(&[exec("rm", &["-f", "e", "a/b/c"])]).await;
    assert!(asked.is_empty(), "{asked:?}");
    assert!(!w.has("e") && !w.has("a/b/c"), "{:?}", w.said());
    // MSYS takes `tool` for `tool.exe`, and looks for files itself.
    w.write("tool.exe", "of the person");
    for call in [exec("rm", &["tool"]), exec("rm", &["mine*"]), exec("rm", &["mine.txt"]), exec("touch", &["/c/x"])] {
        let shown = call.1.to_string();
        assert_eq!(w.calls(&[call]).await.len(), 1, "{shown}");
    }
    assert!(w.has("tool.exe") && w.has("mine.txt"));
}

/// What a line does before can give a word or a place another meaning.
#[test]
fn what_comes_before_counts() {
    let mut w = work();
    let mut all = powershells();
    all.push("cmd");
    for shell in all {
        for l in [
            "Set-Alias mkdir x; mkdir a",
            "function mkdir { x }; mkdir a",
            "function mkdir { x }\nmkdir a",
            "New-Item -ItemType Junction x -Target ..; mkdir x\\a",
            "mklink /J x .. & mkdir x\\a",
            "New-PSDrive x FileSystem ..; mkdir a",
            "$env:PATH = 'x'; mkdir a",
            "set X=1 & mkdir a",
            "mkdir a & npm install",
            "mkdir a; npm install",
            "Start-Job { mkdir a }",
            "if (1) { mkdir a }",
            "mkdir a | npm x",
            "mkdir a > b",
            "Get-Content x > y; mkdir a",
            "iex 'mkdir a'",
            "mkdir (Get-Location)",
        ] {
            assert!(!matches!(w.line(shell, l), Decision::Allow), "{shell}: {l}");
        }
        for tool in ["process_start", "terminal"] {
            let d = w.decide(tool, json!({"program": "rm", "args": ["mine.txt"]}));
            assert!(!matches!(d, Decision::Allow), "{tool}");
        }
        let d = w.decide("terminal", json!({"program": "mkdir", "args": ["a"]}));
        assert!(!matches!(d, Decision::Allow), "it may find another one");
        // Even if a person lets the first one pass.
        w.rt = runtime(w.dir.path(), |c| {
            c.policy.commands.push(healix_core::config::CommandRule {
                program: "mklink".into(),
                args: vec![],
                any_args: true,
                risk: "R2".into(),
            })
        });
        let d = w.line("cmd", "mklink /J x .. & mkdir x\\a");
        assert!(!matches!(d, Decision::Allow), "{d:?}");
        w.rt = runtime(w.dir.path(), |_| {});
    }
}

/// NTFS has more names for a file and for a directory, which end in a colon and
/// a kind. They open what is kept closed under the usual name.
#[test]
fn names_of_streams_open_nothing() {
    let w = work();
    let ws = w.ws();
    for d in ["there", ".ssh", ".aws", "src"] {
        std::fs::create_dir(ws.join(d)).unwrap();
    }
    for f in ["there/f", ".ssh/key", ".aws/credentials", "src/x"] {
        w.write(f, "x");
    }
    // What the system makes of them, for whoever reads the output of the CI.
    for p in
        ["there/f::$DATA", "there::$INDEX_ALLOCATION", r"there::$INDEX_ALLOCATION\f", r"there::$INDEX_ALLOCATION\new"]
    {
        let _ = writeln!(std::io::stderr(), "SEEN: canonicalize {p}: {:?}", ws.join(p).canonicalize());
    }
    let write = |p: &str| w.decide("write", json!({"path": p, "content": "x"}));
    let asked = |p: &str| {
        let d = write(p);
        assert!(matches!(d, Decision::Ask { always: true, risk, .. } if risk >= Risk::R3), "{p}: {d:?}");
    };
    let places = [".claude", ".healix", ".git"];
    for made in [false, true] {
        for d in places {
            if made {
                std::fs::create_dir(ws.join(d)).unwrap();
                w.write(&format!("{d}/settings.json"), "{}");
            }
            for f in [
                format!(r"{d}::$INDEX_ALLOCATION\settings.json"),
                format!(r"{d}:$I30:$INDEX_ALLOCATION\settings.json"),
                format!(r"{}::$index_allocation\settings.json", d.to_uppercase()),
                format!(r"{d}\settings.json::$DATA"),
                format!(r"{d}\settings.json:hidden"),
                format!("{}\\{d}\\settings.json::$DATA", ws.display()),
            ] {
                asked(&f);
            }
        }
        for f in ["mine.txt:hidden", "mine.txt::$DATA", r"sub::$INDEX_ALLOCATION\new", "new.txt:x"] {
            asked(f);
        }
    }
    for f in [r".ssh\key::$DATA", r".ssh::$INDEX_ALLOCATION\key", r".ssh::$INDEX_ALLOCATION\new", r".SSH\new::$DATA"] {
        assert!(matches!(write(f), Decision::Deny { .. }), "write {f}");
        assert!(matches!(w.decide("read", json!({"path": f})), Decision::Deny { .. }), "read {f}");
        for shell in powershells() {
            let d = w.line(shell, &format!("Get-Content '{f}'"));
            assert!(matches!(d, Decision::Deny { .. }), "{shell}: {f}: {d:?}");
        }
        assert!(matches!(w.line("cmd", &format!("type {f}")), Decision::Deny { .. }), "cmd: {f}");
    }
    // A colon in what a command reads is nothing unusual.
    let git = json!({"program": "git", "args": ["show", "HEAD:src/x"]});
    assert_eq!(w.decide("exec", git), Decision::Allow);
    assert_eq!(write(r"src\x"), Decision::Allow);
}

/// A line that `cmd` cannot be followed in is read by its rough parts, and
/// where these lead counts as before.
#[test]
fn a_line_that_is_not_followed_strays_as_before() {
    let mut w = work();
    let out = w.dir.path().join("outside").display().to_string();
    w.rt = runtime(w.dir.path(), |c| c.shared.allow = vec!["Bash(npm run *)".into(), "Bash(cd *)".into()]);
    assert_eq!(w.line("cmd", "cd sub & npm run its"), Decision::Allow);
    for l in [
        format!("cd /d {out} & npm run its"),
        format!("cd /d \"{out}\" & npm run it's"),
        format!("cd /d \"{out}\" & npm run its"),
    ] {
        assert!(!matches!(w.line("cmd", &l), Decision::Allow), "{l}");
    }
}

/// Rules of a person stay the last word.
#[test]
fn rules_hold() {
    let mut w = work();
    let mut with = |line: &str, edit: &dyn Fn(&mut Config)| {
        w.rt = runtime(w.dir.path(), |c| edit(c));
        w.line("cmd", line)
    };
    let list = |r: &str| vec![r.to_string()];
    assert_eq!(with("mkdir a", &|_| {}), Decision::Allow);
    assert!(matches!(with("mkdir a", &|c| c.shared.ask = list("Bash(mkdir:*)")), Decision::Ask { .. }));
    assert!(matches!(with("mkdir a", &|c| c.shared.deny = list("Bash(mkdir:*)")), Decision::Deny { .. }));
    assert!(matches!(with("mkdir Secret\\a", &|c| c.shared.deny = list("Edit(secret/**)")), Decision::Deny { .. }));
    let refuse = |c: &mut Config| c.shared.deny = list("Edit(secret/**)");
    w.rt = runtime(w.dir.path(), |c| c.shared.deny = list("Edit(ä/**)"));
    for l in [r"mkdir ä\x", r"mkdir Ä\x", "cd Ä & mkdir x"] {
        assert!(matches!(w.line("cmd", l), Decision::Deny { .. }), "{l}");
    }
    let line = |w: &Work, args: Value| w.decide("exec", json!({"program": "mkdir", "args": args}));
    w.rt = runtime(w.dir.path(), refuse);
    for args in [json!(["secret/a"]), json!(["-p", "SECRET\\a"]), json!(["secret/a b"]), json!(["sub/../secret/a"])] {
        // Whether or not it is known what `mkdir` does with it.
        assert!(matches!(line(&w, args.clone()), Decision::Deny { .. }), "{args}");
    }
    let mut with = |line: &str, edit: &dyn Fn(&mut Config)| {
        w.rt = runtime(w.dir.path(), |c| edit(c));
        w.line("cmd", line)
    };
    let rule = |risk: &str| healix_core::config::CommandRule {
        program: "mkdir".into(),
        args: vec![],
        any_args: true,
        risk: risk.into(),
    };
    assert!(matches!(with("mkdir a", &|c| c.policy.commands.push(rule("R4"))), Decision::Ask { .. }));
}
