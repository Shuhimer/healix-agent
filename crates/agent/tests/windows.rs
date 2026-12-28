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

/// These shells are on every Windows, `pwsh` on most.
fn powershells() -> Vec<&'static str> {
    let found = ["powershell", "pwsh"].into_iter().filter(|s| Shell::select(s).is_ok()).collect::<Vec<_>>();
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
    std::fs::write(w.ws().join("e:more"), "x").unwrap();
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

/// If they are those of Git. Others ask, whatever they are.
#[tokio::test]
async fn programs_of_git_are_judged_like_elsewhere() {
    let mut w = work();
    let exec = |p: &str, a: &[&str]| ("exec", json!({"program": p, "args": a}));
    if of_git("mkdir").is_none() || of_git("touch").is_none() || of_git("rm").is_none() {
        for call in [exec("mkdir", &["a"]), exec("touch", &["a"]), exec("rm", &["mine.txt"])] {
            assert!(!matches!(w.decide(call.0, call.1), Decision::Allow));
        }
        return;
    }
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
