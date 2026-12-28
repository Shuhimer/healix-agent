//! Files that a session has made. It may remove them, and copy into the
//! workspace, without a question. States that matter: who made the file, a
//! command or a file tool; whether anybody changed or replaced it since; what
//! else the line does and in which order; a restart; and taking it back.
#![cfg(unix)]
use async_trait::async_trait;
use healix_agent::*;
use healix_core::{Config, Paths, config::Profile};
use healix_providers::Message;
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// A person who refuses, or accepts, and what they were asked.
struct Person(Approval, Mutex<Vec<String>>);
#[async_trait]
impl Ui for Person {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.1.lock().unwrap().push(format!("{} {}", r.risk, r.summary));
        self.0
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

fn config(script: &Path) -> Config {
    let mut c =
        Config::parse_toml("[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n", script).unwrap();
    c.providers.get_mut("mock").unwrap().script = Some(script.into());
    c.policy.profile = Profile::Autonomous;
    c.shared.allow = vec!["Bash(sh:*)".into(), "Bash(python3:*)".into()];
    c
}
fn runtime(dir: &Path, edit: impl FnOnce(&mut Config)) -> Arc<Runtime> {
    let mut c = config(&dir.join("script.json"));
    edit(&mut c);
    let paths = Paths::under(&dir.join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    Runtime::new(c, paths, db).unwrap()
}

fn work(edit: impl FnOnce(&mut Config)) -> Work {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ws")).unwrap();
    std::fs::write(dir.path().join("ws/mine.txt"), "of the person").unwrap();
    std::fs::write(dir.path().join("script.json"), "[]").unwrap();
    let rt = runtime(dir.path(), edit);
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    Work { dir, rt, s, turns: 0 }
}

impl Work {
    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }
    fn has(&self, name: &str) -> bool {
        self.ws().join(name).exists()
    }
    fn write(&self, name: &str, s: &str) {
        std::fs::write(self.ws().join(name), s).unwrap();
    }
    /// One prompt with these calls, and what a person was asked meanwhile.
    async fn calls(&mut self, calls: &[(&str, Value)], answer: Approval) -> Vec<String> {
        self.turns += 1;
        let when = format!("prompt {}", self.turns);
        let steps = calls.iter().enumerate();
        let mut script: Vec<Value> =
            steps.map(|(i, (n, a))| json!({"step": i, "tool_calls": [{"name": n, "arguments": a}]})).collect();
        script.push(json!({"text": "done"}));
        std::fs::write(self.dir.path().join("script.json"), json!(script).to_string()).unwrap();
        // The scripted provider reads its file once.
        self.restart(|_| {});
        let ui = Arc::new(Person(answer, Default::default()));
        self.rt.run_turn(&self.s, &when, ui.clone(), &CancellationToken::new()).await.unwrap();
        std::mem::take(&mut *ui.1.lock().unwrap())
    }
    /// The daemon begins anew, with what is stored.
    fn restart(&mut self, edit: impl FnOnce(&mut Config)) {
        self.rt = runtime(self.dir.path(), edit);
        self.s = self.rt.open(&self.rt.sessions.get(&self.s.id).unwrap()).unwrap();
    }
    async fn shell(&mut self, lines: &[&str]) -> Vec<String> {
        let calls: Vec<_> = lines.iter().map(|l| ("shell", json!({"command": l}))).collect();
        self.calls(&calls, Approval::Deny).await
    }
    fn said(&self) -> Vec<String> {
        let h = self.rt.sessions.history(&self.s.id).unwrap().into_iter();
        h.filter_map(|(_, m)| if let Message::Tool { content, .. } = m { Some(content) } else { None }).collect()
    }
    async fn take_back(&self, what: undo::What) -> anyhow::Result<undo::Done> {
        let order = undo::Order { what, discard: undo::Discard::No, conversation: false, by: "t".into() };
        undo::take_back(&self.rt, &self.ws(), &self.s.id, &order, |_, _| Ok(())).await.map(|d| d.0)
    }
}

/// As in the trial: the program under test leaves a file, and the model
/// removes it before it tries again.
#[tokio::test]
async fn a_file_that_a_command_made_is_removed_without_a_question() {
    let mut w = work(|_| {});
    let ws = w.ws().display().to_string();
    let add = "sh -c 'echo entry >> data.json'";
    let asked = w
        .shell(&[
            add,
            "rm -f data.json",
            add,
            &format!("cd {ws} && rm -f data.json && {add} && {add} 2>&1; echo \"Exit $?\""),
            &format!("rm {ws}/data.json"),
            // Nothing is there any more.
            "rm -f data.json",
        ])
        .await;
    assert!(asked.is_empty(), "{asked:?} {:?}", w.said());
    assert!(!w.has("data.json") && w.has("mine.txt"));
}

#[tokio::test]
async fn so_is_one_that_a_file_tool_made() {
    let mut w = work(|_| {});
    let calls = [
        ("write", json!({"path": "test_verify.py", "content": "print(1)\n"})),
        ("edit", json!({"path": "test_verify.py", "old": "1", "new": "2"})),
        ("exec", json!({"program": "rm", "args": ["-f", "test_verify.py"]})),
    ];
    let asked = w.calls(&calls, Approval::Deny).await;
    assert!(asked.is_empty(), "{asked:?}");
    assert!(!w.has("test_verify.py"));
}

#[tokio::test]
async fn what_the_session_did_not_make_still_asks() {
    let mut w = work(|_| {});
    let outside = w.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("x"), "x").unwrap();
    std::os::unix::fs::symlink(&outside, w.ws().join("out")).unwrap();
    std::os::unix::fs::symlink("mine.txt", w.ws().join("link")).unwrap();
    std::fs::create_dir_all(w.ws().join("empty")).unwrap();
    let make = "sh -c 'echo x > a; echo x > b; echo x > c.log'";
    assert!(w.shell(&[make]).await.is_empty());
    let lines = [
        "rm mine.txt",
        "rm -f a mine.txt",
        "rm -f link",
        "rm out/x",
        "rm -f out/new",
        "rm ../outside/x",
        "rm -f /tmp/healix-never",
        "rm -r a",
        "rm -rf empty",
        "rm -i a",
        "rm",
        "rm *.log",
        "rm -f $X",
        "rm a/",
        "rm -f empty/../a",
        "rm a > b",
        "X=1 rm a",
        "nice rm a",
        "sudo rm a",
        "./rm a",
        "ls | xargs rm",
        "rm -f .git/config",
        // Something else may be under this name by then.
        "sh -c 'cp mine.txt a' && rm a",
        "mv mine.txt a && rm a",
        "ln -f mine.txt a; rm a",
        // Both run at the same time.
        "rm -f a | sh -c 'cat >/dev/null'",
        "\nrm -f a | sh -c 'cat >/dev/null'",
        "# clean up\nrm -f a | sh -c 'cat >/dev/null'",
        "echo hi;\n\nsh -c 'mv mine.txt a' |\n rm -f a",
    ];
    for l in lines {
        assert_eq!(w.shell(&[l]).await.len(), 1, "{l}: {:?}", w.said().last());
        assert!(w.has("mine.txt") && w.has("a") && outside.join("x").exists(), "{l}");
    }
    let env = json!({"program": "rm", "args": ["a"], "env": {"LD_PRELOAD": "x"}});
    assert_eq!(w.calls(&[("exec", env)], Approval::Deny).await.len(), 1);
}

/// Then it may hold what a person needs.
#[tokio::test]
async fn a_file_that_somebody_changed_or_replaced_since_asks() {
    let mut w = work(|_| {});
    let make = "sh -c 'echo x > a; echo x > b; echo x > c; echo x > d'";
    assert!(w.shell(&[make]).await.is_empty());
    w.write("a", "written by a person");
    std::fs::remove_file(w.ws().join("b")).unwrap();
    w.write("b", "x\n");
    std::fs::rename(w.ws().join("mine.txt"), w.ws().join("c")).unwrap();
    // A command of the session that touches everything afterwards does not
    // make it the session's.
    assert!(w.shell(&["sh -c 'echo x >> a; echo x >> d'"]).await.is_empty());
    for l in ["rm a", "rm b", "rm c"] {
        assert_eq!(w.shell(&[l]).await.len(), 1, "{l}");
    }
    assert!(w.shell(&["rm d"]).await.is_empty());
    // What was there before and has another name now is not new.
    w.write("mine.txt", "of the person");
    assert!(w.shell(&["sh -c 'mv mine.txt moved'"]).await.is_empty());
    assert_eq!(w.shell(&["rm moved"]).await.len(), 1);
    assert!(w.has("a") && w.has("b") && w.has("c") && w.has("moved"));
}

#[tokio::test]
async fn what_is_removed_can_be_taken_back() {
    let mut w = work(|_| {});
    assert!(w.shell(&["sh -c 'echo one > a'"]).await.is_empty());
    assert!(w.shell(&["rm a"]).await.is_empty());
    assert!(!w.has("a"));
    w.take_back(undo::What::Undo).await.unwrap();
    assert_eq!(std::fs::read_to_string(w.ws().join("a")).unwrap(), "one\n");
    // Now a person has put it there.
    assert_eq!(w.shell(&["rm a"]).await.len(), 1);
    w.take_back(undo::What::Redo).await.unwrap();
    assert!(!w.has("a"));
    // Of a line that makes it again, the content before is kept.
    assert!(w.shell(&["sh -c 'echo two > b'"]).await.is_empty());
    assert!(w.shell(&["rm b && sh -c 'echo three > b'"]).await.is_empty());
    w.take_back(undo::What::Undo).await.unwrap();
    assert_eq!(std::fs::read_to_string(w.ws().join("b")).unwrap(), "two\n");
}

/// Too large to be kept, so nobody could take it back.
#[tokio::test]
async fn a_large_file_asks() {
    let mut w = work(|_| {});
    assert!(w.shell(&["sh -c 'head -c 3000000 /dev/zero > big'"]).await.is_empty());
    assert_eq!(w.shell(&["rm big"]).await.len(), 1);
    assert_eq!(w.shell(&["cp big copy"]).await.len(), 1);
    assert!(w.has("big") && !w.has("copy"));
}

#[tokio::test]
async fn a_copy_within_the_workspace_is_judged_like_writing_a_file() {
    let mut w = work(|_| {});
    std::fs::create_dir_all(w.ws().join("dir")).unwrap();
    std::fs::create_dir_all(w.ws().join(".git/hooks")).unwrap();
    let asked = w
        .shell(&[
            "cp mine.txt copy.txt",
            "cp -v ./mine.txt dir",
            "cp copy.txt dir/mine.txt",
            "rm copy.txt",
            "mkdir -p new && cp mine.txt new/x.txt && ls new",
        ])
        .await;
    assert!(asked.is_empty(), "{asked:?}");
    assert!(!w.has("copy.txt") && w.has("dir/mine.txt") && w.has("new/x.txt"));
    std::os::unix::fs::symlink(w.dir.path().join("gone"), w.ws().join("dangling")).unwrap();
    w.write("other", "of the person");
    for l in [
        "cp mine.txt other",
        "cp mine.txt other copy.txt",
        "cp -r dir dir2",
        "cp -f mine.txt y",
        "cp mine.txt ../y",
        "cp mine.txt dangling",
        "cp mine.txt .git/hooks/post-commit",
        "cp mine.txt $X",
        "cp *.txt y",
        "cp /dev/zero y",
        "cp dir y",
        "nice cp mine.txt y",
        "cp mine.txt",
    ] {
        assert_eq!(w.shell(&[l]).await.len(), 1, "{l}");
    }
    assert_eq!(std::fs::read_to_string(w.ws().join("other")).unwrap(), "of the person");
    // What may not be read may not be copied either.
    let db = w.rt.paths.database().display().to_string();
    for l in [format!("cp {db} y"), "cp ~/.ssh/id_rsa y".into(), "cp /proc/self/environ y".into()] {
        w.shell(&[&l]).await;
        assert!(w.said().last().unwrap().contains("DENIED") && !w.has("y"), "{l}: {:?}", w.said().last());
    }
}

/// What is allowed one by one is allowed together, but not in an order where
/// one could change what another means.
#[tokio::test]
async fn a_line_is_allowed_if_each_part_is() {
    let mut w = work(|_| {});
    assert!(w.shell(&["mkdir -p new && sh -c 'echo x > new/a'"]).await.is_empty());
    for l in ["sh -c true && mkdir other", "mkdir ../x && sh -c true", "mkdir .git && sh -c true", "mkdir z && touch y"]
    {
        assert_eq!(w.shell(&[l]).await.len(), 1, "{l}");
    }
    assert!(!w.has("other") && !w.has("z") && !w.dir.path().join("x").exists());
}

/// Other levels are asked as before, and a rule of a person stays the last word.
#[tokio::test]
async fn levels_and_rules_hold() {
    let mut w = work(|_| {});
    assert!(w.shell(&["sh -c 'echo x > a; echo x > b'"]).await.is_empty());
    let a = |w: &Work, line: &str| {
        let ctx = healix_agent::tool::ToolCtx {
            rt: w.rt.clone(),
            session: w.s.clone(),
            ui: Arc::new(QuietUi),
            cancel: CancellationToken::new(),
            call_id: "c".into(),
        };
        w.rt.registry.get("shell", &w.ws()).unwrap().assessment(&json!({"command": line}), &ctx)
    };
    let decide = |w: &Work, line: &str, p| w.rt.policy.decide("shell", &a(w, line), p, &w.ws());
    for p in [Profile::Interactive, Profile::Supervised] {
        assert!(matches!(decide(&w, "rm a", p), Decision::Ask { .. }));
    }
    assert!(matches!(decide(&w, "rm a", Profile::ReadOnly), Decision::Deny { .. }));
    assert_eq!(decide(&w, "rm a", Profile::Autonomous), Decision::Allow);
    // To accept edits does not mean to accept that files go.
    w.restart(|c| c.policy.auto_accept_edits = true);
    assert!(matches!(decide(&w, "rm a", Profile::Interactive), Decision::Ask { .. }));
    w.restart(|c| c.shared.deny = vec!["Bash(rm:*)".into()]);
    assert!(matches!(decide(&w, "rm a", Profile::Autonomous), Decision::Deny { .. }));
    w.restart(|c| c.shared.ask = vec!["Bash(rm:*)".into()]);
    assert!(matches!(decide(&w, "rm a", Profile::Autonomous), Decision::Ask { .. }));
    w.restart(|c| c.shared.deny = vec!["Edit(a)".into()]);
    assert!(matches!(decide(&w, "rm a", Profile::Autonomous), Decision::Deny { .. }));
    let rule =
        healix_core::config::CommandRule { program: "rm".into(), args: vec![], any_args: true, risk: "R4".into() };
    w.restart(|c| c.policy.commands.push(rule));
    assert!(matches!(decide(&w, "rm a", Profile::Autonomous), Decision::Ask { .. }));
}

/// Going back in the conversation takes the knowledge away with it.
#[tokio::test]
async fn after_going_back_it_asks_again() {
    let mut w = work(|_| {});
    assert!(w.shell(&["sh -c 'echo x > a'"]).await.is_empty());
    let first = w.rt.sessions.history(&w.s.id).unwrap()[0].0;
    rewind::conversation(&w.rt, &w.s, first).unwrap();
    assert_eq!(w.shell(&["rm a"]).await.len(), 1);
}

/// Nobody waits for it, so nobody would know what to take back.
#[tokio::test]
async fn a_program_in_the_background_asks() {
    let mut w = work(|_| {});
    assert!(w.shell(&["sh -c 'echo x > a'"]).await.is_empty());
    let start = json!({"program": "rm", "args": ["-f", "a"]});
    assert_eq!(w.calls(&[("process_start", start)], Approval::Deny).await.len(), 1);
}

/// It is new under its name, but it is the work of a person.
#[tokio::test]
async fn what_a_command_puts_back_or_moves_in_is_not_its_own() {
    let mut w = work(|_| {});
    let git = "git -c user.name=t -c user.email=t@example.com";
    let line = format!("sh -c 'git init -q . && {git} commit -q --allow-empty -m x'");
    assert!(w.shell(&[&line]).await.is_empty());
    assert!(w.shell(&[&format!("sh -c '{git} stash -q -u'")]).await.is_empty());
    assert!(!w.has("mine.txt"), "{:?}", w.said());
    assert!(w.shell(&["sh -c 'git stash pop -q'"]).await.is_empty());
    assert_eq!(w.shell(&["rm mine.txt"]).await.len(), 1);
    // As `mv` does it from another disk.
    assert!(w.shell(&["sh -c 'cp -p mine.txt got && rm mine.txt'"]).await.is_empty());
    assert_eq!(w.shell(&["rm got"]).await.len(), 1);
    assert!(w.has("got"));
    // It may get the number that a file of the session had.
    assert!(w.shell(&["sh -c 'echo x > a'"]).await.is_empty());
    assert!(w.shell(&["sh -c 'rm a; cp -p got a; rm got'"]).await.is_empty());
    assert_eq!(w.shell(&["rm a"]).await.len(), 1);
}

/// What a line does to its own files leaves other changes as they can be taken back.
#[tokio::test]
async fn other_changes_can_still_be_taken_back() {
    let mut w = work(|_| {});
    let write = ("write", json!({"path": "doc.md", "content": "text"}));
    assert!(w.calls(&[write], Approval::Deny).await.is_empty());
    let many: Vec<String> = (0..310).map(|n| format!("n{n}")).collect();
    assert_eq!(w.shell(&[&format!("rm -f {}", many.join(" "))]).await.len(), 1);
    assert!(w.shell(&[&format!("rm -f {}", many[..20].join(" "))]).await.is_empty());
    assert!(w.shell(&["mkdir new && cp mine.txt new", "mkdir -p more && cp mine.txt more/"]).await.is_empty());
    assert!(w.has("new/mine.txt") && w.has("more/mine.txt"));
    let now = undo::changes(&w.rt, &w.s.id).unwrap();
    assert!(now.len() == 1 && now[0]["path"].as_str().unwrap().ends_with("doc.md"), "{now:?}");
    w.take_back(undo::What::Undo).await.unwrap();
    assert!(!w.has("doc.md"));
}

#[tokio::test]
async fn a_file_that_is_named_twice_is_kept_once() {
    let lines: [&[&str]; 5] = [
        &["rm b && cp mine.txt b"],
        &["rm b ./b"],
        &["rm -f b; rm -f b"],
        &["cp mine.txt b && cp c b"],
        &["rm b", "cp mine.txt b", "cp mine.txt other"],
    ];
    for line in lines {
        let mut w = work(|_| {});
        assert!(w.shell(&["sh -c 'echo one > b; echo two > c'"]).await.is_empty());
        assert!(w.shell(line).await.is_empty(), "{line:?}");
        w.take_back(undo::What::Undo).await.unwrap_or_else(|e| panic!("{line:?}: {e:#}"));
        assert_eq!(std::fs::read_to_string(w.ws().join("b")).unwrap(), "one\n", "{line:?}");
        assert!(!w.has("other"));
    }
}

/// Neither may stop the session or hide other changes.
#[tokio::test]
async fn something_that_is_no_file_may_come_instead() {
    for (line, no_file) in [("rm b && sh -c 'mkfifo b'", "b"), ("rm b && sh -c 'mkdir b'", "b")] {
        let mut w = work(|_| {});
        assert!(w.shell(&["sh -c 'echo one > b'"]).await.is_empty());
        let limit = std::time::Duration::from_secs(20);
        assert!(tokio::time::timeout(limit, w.shell(&[line])).await.expect(line).is_empty());
        let now = undo::changes(&w.rt, &w.s.id).unwrap();
        assert!(now.len() == 1 && now[0]["changed_since"] == true, "{now:?}");
        let e = w.take_back(undo::What::Undo).await.unwrap_err();
        assert!(format!("{e:#}").contains("something else is there now"), "{e:#}");
        assert!(w.has(no_file));
    }
}
