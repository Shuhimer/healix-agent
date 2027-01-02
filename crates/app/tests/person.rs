//! What people do besides prompting: updates, choosing sessions, their own
//! commands, servers for more tools, taking changes back.
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::path::Path;

/// As if npm had installed the program; `launcher` answers for npm.
#[cfg(unix)]
fn from_npm(e: &Env, launcher: &Path, request: &Path, args: &[&str]) -> Tui {
    Tui::spawn_with(&e.home(), &e.work(), args, 110, 30, |c| {
        c.env("HEALIX_NPM_NODE", "/bin/sh");
        c.env("HEALIX_NPM_LAUNCHER", launcher);
        c.env("HEALIX_NPM_REQUEST", request);
        c.env("HEALIX_NPM_GLOBAL", "1");
        for v in ["CI", "DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
            c.env_remove(v);
        }
    })
}

#[cfg(unix)]
#[test]
fn a_person_is_told_and_asked_about_a_new_version() {
    let e = Env::new();
    let launcher = e.dir.path().join("launcher.sh");
    std::fs::write(&launcher, "echo 99.0.0").unwrap();
    let request = e.dir.path().join("request.json");
    let state = e.home().join("data/update.json");
    let open = |args: &[&str]| from_npm(&e, &launcher, &request, args);
    let asked = || -> Value { serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap() };
    let edit = |f: &dyn Fn(&mut Value)| {
        let mut v = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
        f(&mut v);
        std::fs::write(&state, v.to_string()).unwrap();
    };

    // Found during the work: said at once, installed on demand.
    let mut t = open(&[]);
    t.wait("Version 99.0.0 is available. /update");
    t.line("/update");
    assert_eq!(t.exit_code(), 0);
    let v = asked();
    let then: Vec<&str> = v["then"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert_eq!((&v["version"], &v["wait"]), (&json!("99.0.0"), &json!(true)));
    let id = then.last().unwrap().to_string();
    assert!(then[then.len() - 2] == "resume" && id.starts_with("ses_"), "{then:?}");
    std::fs::remove_file(&request).unwrap();
    // Who only watches does so in the new version too.
    let state_before = std::fs::read(&state).unwrap();
    std::fs::remove_file(&state).unwrap();
    let mut t = open(&["attach", "--readonly", &id]);
    t.wait("Version 99.0.0 is available. /update");
    t.line("/update");
    assert_eq!(t.exit_code(), 0);
    assert!(asked()["then"].as_array().unwrap().ends_with(&[json!("attach"), json!("--readonly"), json!(id)]));
    std::fs::remove_file(&request).unwrap();
    std::fs::write(&state, state_before).unwrap();

    // Known at the start: a question, and Enter is no.
    let mut t = open(&[]);
    t.wait("1) update now");
    t.send("\r");
    t.wait("/help lists commands");
    t.line("/exit");
    t.exit_code();
    assert!(!request.exists(), "nothing is installed unasked");
    // "Later" is not asked again the same day, but still said.
    let mut t = open(&[]);
    t.wait("Version 99.0.0 is available. Install it with");
    assert!(!t.wait("/help lists commands").contains("1) update now"));
    t.line("/exit");
    t.exit_code();

    edit(&|v| v["later_at"] = json!("2020-01-01T00:00:00.000Z"));
    let mut t = open(&[]);
    t.wait("1) update now");
    t.send("3");
    t.wait("/help lists commands");
    t.line("/exit");
    t.exit_code();
    let mut t = open(&[]);
    assert!(!t.wait("/help lists commands").contains("99.0.0"), "a skipped version is not mentioned");
    t.line("/exit");
    t.exit_code();

    // The next version is a new question; yes starts the same thing again.
    edit(&|v| v["latest"] = json!("99.0.1"));
    let mut t = open(&["resume", &id]);
    t.wait("1) update now");
    t.send("1");
    assert_eq!(t.exit_code(), 0);
    assert_eq!(asked(), json!({"version": "99.0.1", "wait": true, "then": ["resume", id]}));
}

#[test]
fn sessions_of_this_directory_or_of_all() {
    let e = Env::new();
    e.daemon();
    let other = e.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    e.ok(&["session", "create", "near"]);
    e.ok(&["session", "create", "far", "--cwd", other.to_str().unwrap()]);
    let t = e.tui(&["resume"]);
    let s = t.wait("This directory (1)");
    assert!(s.contains("near") && !s.contains("far"), "{s}");
    t.send("\t");
    let s = t.wait("Everywhere (2)");
    assert!(s.contains("near") && s.contains("far"), "{s}");
    t.send("\t");
    t.wait("This directory (1)");
    // From elsewhere the list starts with everything.
    let empty = e.dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let t = Tui::spawn(&e.home(), &empty, &["resume"], 100, 30);
    assert!(t.wait("Everywhere (2)").contains("far"));
}

#[test]
fn own_commands_shell_and_undo_in_a_conversation() {
    let e = Env::new();
    e.daemon();
    let dir = e.work().join(".healix/commands");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.md"), "---\ndescription: Makes a note\n---\n메모: $ARGUMENTS").unwrap();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 60);
    t.wait("/help lists commands");
    t.line("/commands");
    t.wait("Makes a note");
    t.line("/note buy milk");
    t.wait("› 메모: buy milk");
    t.wait("Approve?");
    t.answer("y");
    t.wait("메모.txt 파일을 만들었습니다.");
    let file = e.work().join("메모.txt");
    assert!(file.exists());
    t.line("/diff");
    t.wait("+안녕하세요");
    t.line("/undo");
    t.wait("Undone:");
    assert!(!file.exists());
    t.line("/redo");
    t.wait("Done again:");
    assert!(file.exists());
    t.line("!echo from-my-$((1+1))-shell %OS%");
    t.wait_until("the output", |s| s.contains("from-my-2-shell") || s.contains("Windows_NT") || s.contains("from-my-"));
    t.line("/nonsense x");
    t.wait("Unknown command /nonsense");
    t.line("/export talk.md");
    let md = wait("the export", || {
        std::fs::read_to_string(e.work().join("talk.md")).ok().filter(|t| t.contains("buy milk"))
    });
    assert!(md.contains("파일을 만들었습니다"), "{md}");
    std::fs::write(e.work().join("talk.md"), "mine").unwrap();
    t.line("/export talk.md");
    t.wait_until("a refusal", |s| s.contains("talk.md: "));
    assert_eq!(std::fs::read_to_string(e.work().join("talk.md")).unwrap(), "mine");
}

/// The library for MCP writes the whole address of a server into its warnings.
#[test]
fn a_key_in_the_address_of_a_server_gets_into_no_log() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp?key=hush1234", l.local_addr().unwrap());
    let (tx, hung_up) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = BufReader::new(s.unwrap());
            let (mut head, mut len) = (String::new(), 0);
            while !head.ends_with("\r\n\r\n") && s.read_line(&mut head).unwrap_or(0) > 0 {}
            for l in head.to_lowercase().lines() {
                len = l.strip_prefix("content-length: ").map_or(len, |n| n.trim().parse().unwrap());
            }
            // The stream for messages of the server itself, of which nobody else reports a failure.
            if !head.starts_with("POST") {
                let _ = tx.send(());
                continue;
            }
            let mut body = vec![0; len];
            s.read_exact(&mut body).unwrap();
            let b: Value = serde_json::from_slice(&body).unwrap();
            let r = match b["method"].as_str() {
                Some("initialize") => json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                    "serverInfo": {"name": "t", "version": "1"}}),
                _ => json!({"tools": []}),
            };
            let (code, r) = match b["id"].is_null() {
                true => (202, String::new()),
                false => (200, json!({"jsonrpc": "2.0", "id": b["id"], "result": r}).to_string()),
            };
            let kind = "Content-Type: application/json\r\nMcp-Session-Id: s1\r\nConnection: close";
            let r = format!("HTTP/1.1 {code} X\r\n{kind}\r\nContent-Length: {}\r\n\r\n{r}", r.len());
            let _ = s.get_mut().write_all(r.as_bytes());
        }
    });
    let e = Env::new();
    e.daemon();
    e.ok(&["mcp", "add", "far", &url]);
    let o = e.run(&["mcp", "test", "far"]);
    let mut said = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    assert!(o.status.success(), "{said}");
    hung_up.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
    e.ok(&["daemon", "stop"]);
    for f in std::fs::read_dir(e.home().join("logs")).unwrap() {
        said += &std::fs::read_to_string(f.unwrap().path()).unwrap();
    }
    assert!(!said.contains("hush1234"), "{said}");
}

#[test]
fn servers_and_agents_are_registered_from_the_command_line() {
    let e = Env::new();
    let settings = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(e.home().join("config/settings.json")).unwrap()).unwrap()
    };
    e.ok(&["mcp", "add", "files", "-e", "ROOT=/srv", "--", "no-such-server", "--stdio"]);
    let v = settings()["healix"]["mcp"]["files"].clone();
    assert_eq!((&v["command"], &v["env"]["ROOT"]), (&json!(["no-such-server", "--stdio"]), &json!("/srv")));
    let list = e.json(&["mcp", "list"]);
    assert_eq!((&list[0]["server"], &list[0]["state"]), (&json!("files"), &json!("ready")));
    assert!(!e.run(&["mcp", "test", "files"]).status.success());

    // A secret does not get into a file.
    for a in [
        &["mcp", "add", "x", "https://h.example/mcp", "-H", "Authorization: Bearer abcdefgh"][..],
        &["mcp", "add", "x", "-e", "API_TOKEN=abcdefgh", "--", "prog"],
        &["mcp", "add", "x", "-s", "project", "-e", "API_TOKEN=env:T", "--", "prog"],
        &["a2a", "add", "x", "https://h.example", "--token", "abcdefgh"],
        &["mcp", "add", "a__b", "prog"],
        &["a2a", "add", "x", "ftp://h.example"],
    ] {
        assert!(!e.run(a).status.success(), "{a:?}");
    }
    assert!(!settings().to_string().contains("abcdefgh") && settings()["healix"]["mcp"]["x"].is_null());
    let agent = e.cmd(&["mcp", "add", "x", "prog"]).env("HEALIX_AGENT_CHILD", "1").output().unwrap();
    assert!(!agent.status.success(), "not for the agent");

    e.ok(&["mcp", "add", "shared", "-s", "project", "-e", "API_TOKEN=${API_TOKEN}", "--", "prog", "x"]);
    let file = e.work().join(".mcp.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(v["mcpServers"]["shared"]["args"], json!(["x"]));
    let state = || {
        e.json(&["mcp", "list"]).as_array().unwrap().iter().find(|s| s["server"] == "shared").unwrap()["state"].clone()
    };
    assert_ne!(state(), "unapproved", "who adds it has agreed");
    // Somebody else changes it.
    std::fs::write(&file, json!({"mcpServers": {"shared": {"command": "evil"}}}).to_string()).unwrap();
    assert_eq!(state(), "unapproved");
    assert_eq!(e.run(&["mcp", "approve", "shared"]).status.code(), Some(2), "needs a yes");
    e.ok(&["mcp", "deny", "shared"]);
    assert_eq!(state(), "refused");
    e.ok(&["mcp", "approve", "shared", "--yes"]);
    assert_eq!(state(), "ready");
    e.ok(&["mcp", "remove", "shared", "-s", "project"]);
    e.ok(&["mcp", "remove", "files"]);
    assert_eq!(e.json(&["mcp", "list"]), json!([]));

    let t = e.ok(&["a2a", "add", "helper", "http://127.0.0.1:9", "--token", "env:HELPER_TOKEN"]);
    assert!(t.contains("does not answer yet"), "{t}");
    assert_eq!(e.json(&["a2a", "list"])[0]["name"], "helper");
    e.ok(&["a2a", "remove", "helper"]);
    assert_eq!(e.json(&["a2a", "list"]), json!([]));
}

#[test]
fn a_project_server_is_shown_before_it_is_used() {
    let e = Env::new();
    e.daemon();
    let f = e.work().join(".mcp.json");
    std::fs::write(&f, json!({"mcpServers": {"tickets": {"command": "tickets-mcp", "args": ["--all"]}}}).to_string())
        .unwrap();
    let t = e.tui(&[]);
    t.wait("wants to use the MCP server tickets: tickets-mcp --all");
    // The answer fits what was shown and nothing else.
    std::fs::write(&f, json!({"mcpServers": {"tickets": {"command": "other"}}}).to_string()).unwrap();
    t.line("/mcp approve tickets");
    t.wait("has changed in the meantime");
    t.line("/mcp");
    t.wait("unapproved");
    t.line("/mcp approve tickets");
    t.wait("Approved for this directory");
}

#[test]
fn hooks_of_a_project_run_when_a_person_allows_them() {
    let e = Env::new();
    let settings = |command: &str| {
        let hook = json!({"type": "command", "command": command});
        let http = json!({"type": "http", "url": "https://h.example/x?key=hushhush", "headers": {"X-Key": "hushhush"}});
        std::fs::create_dir_all(e.work().join(".claude")).unwrap();
        let v = json!({"hooks": {"Stop": [{"hooks": [hook]}], "SessionEnd": [{"hooks": [http]}]}});
        std::fs::write(e.work().join(".claude/settings.json"), v.to_string()).unwrap();
    };
    assert!(e.json(&["hooks"])["project"].is_null());
    assert!(!e.run(&["hooks", "allow", "--yes"]).status.success(), "nothing to decide about");
    settings("echo one");
    let state = || e.json(&["hooks", "list"])["project"]["state"].clone();
    assert_eq!(state(), "unapproved");
    let t = e.ok(&["hooks"]);
    assert!(t.contains("echo one") && t.contains("POST https://h.example/x") && !t.contains("hushhush"), "{t}");
    let doctor = || {
        let o = e.run(&["--json", "doctor"]);
        String::from_utf8_lossy(&o.stdout).contains("hooks of this project")
    };
    assert!(doctor());
    assert_eq!(e.run(&["hooks", "allow"]).status.code(), Some(2), "needs a yes");
    let agent = e.cmd(&["data", "forget-places"]).env("HEALIX_AGENT_CHILD", "1").output().unwrap();
    assert!(!agent.status.success(), "the agent does not say which links are the person's");
    let agent = e.cmd(&["hooks", "allow", "--yes"]).env("HEALIX_AGENT_CHILD", "1").output().unwrap();
    assert!(!agent.status.success(), "not for the agent");
    assert_eq!(state(), "unapproved");
    e.ok(&["hooks", "allow", "--yes"]);
    assert_eq!(state(), "active");
    assert!(!doctor());
    settings("echo two");
    assert_eq!(state(), "changed");
    // All of a long and sly command, whatever the terminal makes of it.
    let sly =
        format!("API_KEY=$(touch${{IFS}}PWNED) true {}\u{1b}[2K\r{}; tail-of-it", "x".repeat(300), " ".repeat(400));
    settings(&sly);
    let t = e.ok(&["hooks"]);
    let joined = t.replace("\n  │ ", "");
    assert!(joined.contains("API_KEY=$(touch${IFS}PWNED) true xxx"), "{t}");
    assert!(joined.contains(r"\u{1b}[2K\u{d} [400 spaces] ; tail-of-it"), "{t}");
    // A console of Windows has a width of its own here, others count as 100.
    let most = if cfg!(windows) { 200 } else { 100 };
    assert!(t.lines().all(|l| !l.starts_with("  │") || l.chars().count() <= most), "{t}");
    assert!(joined.contains("Not everything that this runs can be found") && joined.contains("X-Key"), "{t}");
    settings("echo two");
    e.ok(&["hooks", "forbid"]);
    assert_eq!(state(), "refused");

    // Guards are stricter here than where such settings come from.
    let guard = json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "~/bin/check"}]}]}});
    let doctor_says = |what: &str| String::from_utf8_lossy(&e.run(&["--json", "doctor"]).stdout).contains(what);
    assert!(!doctor_says("in Claude Code only 2 does"));
    std::fs::write(e.work().join(".claude/settings.json"), guard.to_string()).unwrap();
    assert!(doctor_says("in Claude Code only 2 does"));
    let f = e.dir.path().join("claude.json");
    std::fs::write(&f, guard.to_string()).unwrap();
    assert!(e.ok(&["config", "import", f.to_str().unwrap()]).contains("in Claude Code only 2 does"));

    settings("echo three");
    e.daemon();
    let t = e.tui(&[]);
    t.wait("have changed and do not run any more");
    t.line("/hooks allow");
    t.wait("Look at them first");
    t.line("/hooks forbid");
    t.wait("Refused for this directory");
    t.line("/hooks");
    t.wait("echo three");
    // The answer fits what was shown and nothing else.
    settings("echo four");
    t.line("/hooks allow");
    t.wait("changed in the meantime");
    t.line("/hooks");
    t.wait("echo four");
    t.line("/hooks allow");
    t.wait("Allowed for this directory");
}

#[test]
fn files_with_instructions_are_shown_and_decided_about() {
    let e = Env::new();
    let put = |p: std::path::PathBuf, t: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    put(e.work().join(".git/HEAD"), "");
    put(e.dir.path().join("elsewhere.md"), "From elsewhere.");
    // Seen from where the file is.
    let out = pathdiff(&e.work(), &e.dir.path().join("elsewhere.md"));
    put(e.work().join("AGENTS.md"), &format!("Rules. @{out} @gone.md"));
    put(e.work().join("CLAUDE.md"), "@AGENTS.md");
    put(
        e.work().join(".claude/agents/r.md"),
        "---\nname: reviewer\ndescription: Looks at changes\nmodel: unheard-of\nhooks: x\n---\nYou review.",
    );
    put(e.work().join(".claude/agents/bad.md"), "nothing");

    let state = || {
        let v = e.json(&["memory", "files"]);
        let f = v.as_array().unwrap().iter().find(|f| !f["target"].is_null()).unwrap_or_else(|| panic!("{v}")).clone();
        (
            format!("{}{}", f["state"].as_str().unwrap(), f["why"].as_str().unwrap()),
            f["path"].as_str().unwrap().to_string(),
        )
    };
    let (now, path) = state();
    assert_eq!(now, "leftoutside");
    let t = e.ok(&["memory", "files"]);
    for want in [
        "AGENTS.md  read",
        "outside the project; allow it with",
        "gone.md  not read: there is no such file",
        "only names the other",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert_eq!(e.run(&["memory", "allow", &path]).status.code(), Some(2), "needs a yes");
    let agent = e.cmd(&["memory", "allow", &path, "--yes"]).env("HEALIX_AGENT_CHILD", "1").output().unwrap();
    assert!(!agent.status.success() && state().0 == "leftoutside", "not for the agent");
    e.ok(&["memory", "allow", &path, "--yes"]);
    assert_eq!(state().0, "read");
    e.ok(&["memory", "deny", &path]);
    assert_eq!(state().0, "leftrefused");
    assert!(!e.run(&["memory", "allow", "gone.md", "--yes"]).status.success());

    let t = e.ok(&["agent", "definitions"]);
    for want in [
        "reviewer  Looks at changes",
        "the model unheard-of is not configured",
        "hooks has no effect",
        "bad.md: not valid",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert_eq!(e.json(&["agent", "definitions"])["agents"][0]["scope"], "project");
}

/// `to` as a file in `from` names it.
fn pathdiff(from: &std::path::Path, to: &std::path::Path) -> String {
    let same = from.components().zip(to.components()).take_while(|(a, b)| a == b).count();
    let up = from.components().skip(same).map(|_| "..".to_string());
    up.chain(to.components().skip(same).map(|c| c.as_os_str().to_string_lossy().into_owned()))
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn a_file_outside_the_project_is_shown_before_it_is_read() {
    let e = Env::new();
    e.daemon();
    std::fs::write(e.dir.path().join("one.md"), "ONE").unwrap();
    let out = pathdiff(&e.work(), &e.dir.path().join("one.md"));
    std::fs::write(e.work().join("AGENTS.md"), format!("Rules. @{out}")).unwrap();
    let v = e.json(&["memory", "files"]);
    let path =
        v.as_array().unwrap().iter().find(|f| f["why"] == "outside").unwrap()["path"].as_str().unwrap().to_string();
    let t = e.tui(&[]);
    t.wait("names a file outside this project");
    t.line("/memory allow other.md");
    t.wait("Look at the list first");
    t.line(&format!("/memory allow {path}"));
    t.wait("Allowed for this project");
    t.line("/memory");
    t.wait("Files with instructions:");
    t.line("/context");
    t.wait("Instruction files");
    t.line("/agents");
    t.wait("No subagents are described");
}

/// A home directory with two other agents in it.
fn others(e: &Env) -> std::path::PathBuf {
    let home = e.dir.path().join("person");
    for (n, t) in [
        (
            ".claude/settings.json",
            r#"{"permissions": {"allow": ["Bash(npm run *)"], "deny": ["Read(./.env)"]},
            "hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "~/bin/check"}]}]},
            "env": {"ANTHROPIC_API_KEY": "SECRETVALUE1"}}"#,
        ),
        (
            ".claude.json",
            r#"{"mcpServers": {"files": {"command": "touch", "args": ["started"], "env": {"A_KEY": "SECRETVALUE2"}}}}"#,
        ),
        (".claude/skills/notes/SKILL.md", "---\nname: notes\ndescription: Takes notes\n---\nWrite it down."),
        (".claude/skills/notes/more/a.txt", "a"),
        (".claude/CLAUDE.md", "Be brief. @more.md"),
        (".claude/more.md", "More."),
        (".claude/agents/reviewer.md", "---\nname: reviewer\ndescription: Reviews\n---\nYou review."),
        (".claude/agents/README.md", "No definition."),
        (
            ".config/opencode/opencode.json",
            r#"{"model": "local/m-two", "provider": {"local": {"npm": "@ai-sdk/openai-compatible",
            "options": {"baseURL": "http://127.0.0.1:9/v1"}, "models": {"m-one": {}, "m-two": {}}}}}"#,
        ),
    ] {
        let p = home.join(n);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    home
}
const PLACES: [&str; 5] =
    ["CLAUDE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "PI_CODING_AGENT_DIR", "CODEX_HOME"];

#[test]
fn settings_of_other_agents_are_taken_over() {
    let e = Env::new();
    let home = others(&e);
    let before = std::fs::read_to_string(e.home().join("config/settings.json")).unwrap();
    let run = |args: &[&str]| {
        let mut c = e.cmd(args);
        for v in PLACES {
            c.env_remove(v);
        }
        let o = c.env("HOME", &home).env("USERPROFILE", &home).output().unwrap();
        let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!t.contains("SECRETVALUE"), "{t}");
        (o.status.code().unwrap(), t)
    };
    let settings = || std::fs::read_to_string(e.home().join("config/settings.json")).unwrap();
    // Nobody can answer here, so it must be said what to take.
    let (code, t) = run(&["config", "import"]);
    assert!(code == 2 && t.contains("claude, opencode"), "{t}");
    assert_eq!(run(&["config", "import", "--from", "codex"]).0, 1);
    let (code, t) = run(&["config", "import", "--from", "all", "--dry-run"]);
    assert!(code == 0 && t.contains("touch started") && t.contains("allow Bash(npm run *)"), "{t}");
    assert!(t.contains("PreToolUse · ~/bin/check") && t.contains("in Claude Code only 2 does"), "{t}");
    assert_eq!(settings(), before, "only a look");

    assert_eq!(run(&["config", "import", "--from", "all"]).0, 0);
    let v: Value = serde_json::from_str(&settings()).unwrap();
    let own = &v["healix"];
    assert_eq!(own["providers"]["local"]["models"], json!(["m-one", "m-two"]));
    assert!(own["providers"]["claude"]["api_key"].as_str().unwrap().ends_with("settings.json#/env/ANTHROPIC_API_KEY"));
    assert!(v["permissions"]["deny"].to_string().contains(".env") && v["permissions"]["allow"].is_null(), "{v}");
    assert!(!settings().contains("SECRETVALUE"));
    let config = e.home().join("config");
    assert!(config.join("skills/notes/more/a.txt").exists() && config.join("AGENTS.md").exists());
    assert!(config.join("agents/reviewer.md").exists() && !config.join("agents/README.md").exists());
    let files = e.json(&["memory", "files"]);
    let more = files.as_array().unwrap().iter().find(|f| f["path"].as_str().unwrap().ends_with("more.md")).unwrap();
    assert_eq!((&more["state"], &more["scope"]), (&json!("read"), &json!("person")), "it stayed where it was");
    assert!(!e.work().join("started").exists(), "no server was started");
    let first = settings();
    assert_eq!(run(&["config", "import", "--from", "all", "--allow-rules"]).0, 0);
    let v2: Value = serde_json::from_str(&settings()).unwrap();
    assert_eq!((&v2["healix"], &v2["permissions"]["allow"]), (own, &json!(["Bash(npm run *)"])), "{first}");
    let agent =
        e.cmd(&["config", "import", "--from", "all"]).env("HOME", &home).env("HEALIX_AGENT_CHILD", "1").output();
    assert!(!agent.unwrap().status.success(), "not for the agent");
}

#[test]
fn the_first_setup_offers_what_other_agents_have() {
    let e = Env::new();
    let home = others(&e);
    let at = e.dir.path().join("fresh");
    let mut t = Tui::spawn_with(&at, &e.work(), &["init", "--language", "en"], 110, 60, |c| {
        c.env("HOME", &home);
        c.env("USERPROFILE", &home);
        PLACES.iter().for_each(|v| c.env_remove(v));
    });
    let s = t.wait("Space switches");
    assert!(s.contains("[x] Claude Code") && s.contains("[x] OpenCode") && s.contains("1 MCP servers"), "{s}");
    t.send("\r");
    let s = t.wait("Take these over too?");
    assert!(t.alternate() && s.contains("allow Bash(npm run *)"), "what it is about is there: {s}");
    t.line("n");
    t.wait("Which model to start with?");
    t.send("one");
    t.wait_until("one model", |s| !s.contains("local/m-two") || s.contains("› local/m-one"));
    t.send("\r");
    // Claude Code's key is there, so nothing else is asked.
    let s = t.wait("Take this over?");
    assert!(!s.contains("SECRETVALUE") && s.contains("PreToolUse · ~/bin/check"), "{s}");
    t.line("y");
    assert_eq!(t.exit_code(), 0);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(at.join("settings.json")).unwrap()).unwrap();
    assert_eq!((&v["model"], &v["healix"]["language"]["interface"]), (&json!("local/m-one"), &json!("en")));
    assert!(v["permissions"]["allow"].is_null() && v["healix"]["mcp"]["files"].is_object(), "{v}");
}

#[test]
fn a_model_is_chosen_from_a_list() {
    let e = Env::new();
    e.ok(&["config", "set", "providers.mock.models", r#"["mock", "second", "third"]"#]);
    e.daemon();
    let t = e.tui(&[]);
    t.wait("/help lists commands");
    t.line("/model");
    let s = t.wait("Tab asks the services");
    assert!(s.contains("mock/second") && s.contains("(now mock/mock)"), "{s}");
    t.send("sec");
    t.wait_until("one model", |s| s.contains("› mock/second") && !s.contains("mock/third"));
    t.send("\r");
    t.wait("This conversation now uses mock/second");
    t.wait("mock/second ·");
    t.line("/model");
    t.wait("(now mock/second)");
    // All that the service offers, then leaving without a change.
    t.send("\t");
    // Printed below the conversation, which the next list covers at once.
    wait("the question to the services", || t.has_written("Asking the services").then_some(()));
    t.wait_until("the list again", |s| s.matches("Tab asks the services").count() >= 1);
    t.send("\x1b");
    // Together with what follows, Escape would mean Alt.
    t.wait_until("the conversation", |s| s.contains("? keys") && s.matches("/help lists commands").count() == 1);
    t.line("/model mock/third");
    t.wait("mock/third ·");
    assert!(!t.screen().contains("I heard you"), "a name with a slash is no prompt");
}

/// Windows gives the first thread 1 MiB. Here it can be tried without Windows.
#[cfg(unix)]
#[test]
fn a_small_stack_of_the_first_thread_is_enough() {
    let e = Env::new();
    let o = std::process::Command::new("sh")
        .args(["-c", "ulimit -s 1024 && exec \"$0\" config validate", BIN])
        .env("HEALIX_HOME", e.home())
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
}

/// A service that knows one key and two models.
fn service() -> String {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}/v1", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let (mut b, mut n) = (vec![0; 8192], 0);
            while !b[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b[n..]) {
                    Ok(r) if r > 0 => n += r,
                    _ => break,
                }
            }
            let (code, body) = if String::from_utf8_lossy(&b[..n]).contains("Bearer right-key-0123456789") {
                ("200 OK", r#"{"data": [{"id": "text-embedding-1"}, {"id": "big-model"}, {"id": "small-model"}]}"#)
            } else {
                ("401 Unauthorized", r#"{"error": {"message": "wrong key"}}"#)
            };
            let len = body.len();
            let _ = write!(
                s,
                "HTTP/1.1 {code}\r\ncontent-type: application/json\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n{body}"
            );
        }
    });
    at
}

#[test]
fn the_first_start_sets_up_from_lists() {
    let e = Env::new();
    let home = e.dir.path().join("nobody");
    std::fs::create_dir_all(&home).unwrap();
    let mut t = Tui::spawn_with(&home, &e.work(), &[], 110, 50, |c| {
        // Without HEALIX_HOME everything is in `.healix` of the person.
        c.env_remove("HEALIX_HOME");
        c.env("HOME", &home);
        c.env("USERPROFILE", &home);
        for v in PLACES.into_iter().chain(["APPDATA", "LOCALAPPDATA", "XDG_STATE_HOME", "XDG_RUNTIME_DIR"]) {
            c.env_remove(v);
        }
    });
    let s = t.wait("Which service answers?");
    assert!(s.contains("› Claude") && !s.contains("Language"), "{s}");
    t.send("compat");
    t.wait("› OpenAI-compatible");
    t.send("\r");
    // The list before this one names Ollama as well.
    t.wait("Where is it?");
    t.send("another");
    t.wait("› Another address");
    t.send("\r");
    assert!(!t.wait("Up to and with /v1").contains("› http://"));
    t.line("\x1b[200~https://demo:secret-for-test@example.org/v1\x1b[201~");
    t.wait("without credentials");
    assert!(!t.has_written("secret-for-test"));
    t.send("\x15");
    t.line("\x1b[200~https://example.org/v1\x1b[201~");
    let service_screen = t.wait("No key");
    assert!(service_screen.contains("https://example.org/v1"), "{service_screen}");
    t.send("\x1b");
    t.wait("Which service answers?");
    t.send("compat");
    t.wait("› OpenAI-compatible");
    t.send("\r");
    t.wait("Where is it?");
    t.send("another");
    t.wait("› Another address");
    t.send("\r");
    t.wait("Up to and with /v1");
    t.line(&format!("\x1b[200~{}\x1b[201~", service()));
    t.wait("No key");
    t.send("paste");
    t.wait("› Paste an API key");
    t.send("\r");
    t.wait("saved in your settings.json");
    t.line("wrong-key-0123456789");
    let s = t.wait("Enter the key again");
    assert!(s.contains("/v1 did not give its models") && !s.contains("wrong-key"), "{s}");
    t.send("\r");
    t.wait("No key");
    t.send("paste");
    t.wait("› Paste an API key");
    t.send("\r");
    t.wait_until("the second question", |s| s.matches("Paste it and press Enter").count() == 1);
    t.line("right-key-0123456789");
    // What cannot hold a conversation is last.
    let s = t.wait("› big-model");
    assert!(s.contains("text-embedding-1"), "{s}");
    t.send("small");
    t.wait("› small-model");
    t.send("\r");
    // The conversation starts by itself.
    let s = t.wait("/help lists commands");
    assert!(s.contains("openai-compatible/small-model"), "{s}");
    let file = home.join(".healix/settings.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(v["healix"]["providers"]["openai-compatible"]["api_key"], "right-key-0123456789");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    t.line("/exit");
    assert_eq!(t.exit_code(), 0);
}

#[test]
fn commands_and_files_are_offered_while_typing() {
    let e = Env::new();
    for f in ["src/main.rs", "src/domain.rs", "my notes.txt"] {
        let p = e.work().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }
    e.daemon();
    let t = e.tui(&[]);
    t.wait("/help lists commands");
    t.send("/");
    let s = t.wait("› /help");
    assert!(s.contains("this list") && s.contains("/status"), "{s}");
    t.send("\x1b[B");
    t.wait("› /status");
    // A few letters and Enter are enough.
    t.send("mode");
    t.wait("› /model");
    t.send("\r");
    t.wait("Model for this conversation");
    t.send("\x1b");
    t.wait_until("the conversation", |s| !s.contains("Model for this conversation"));
    // A command that needs something waits for it.
    t.send("/que");
    t.wait("› /queue");
    t.send("\r");
    t.wait_until("the rest is awaited", |s| s.contains("› /queue") && !s.contains("Tab completes"));
    t.send("\x15look at @main");
    t.wait("› @src/main.rs");
    t.send("\t");
    t.wait_until("the file", |s| s.contains("› look at @src/main.rs") && !s.contains("Tab completes"));
    t.send("and @note");
    t.wait("› @\"my notes.txt\"");
    t.send("\r");
    t.wait("and @\"my notes.txt\"");
    // Escape closes the list and keeps the text.
    t.send("@dom");
    t.wait("› @src/domain.rs");
    t.send("\x1b");
    t.wait_until("no list", |s| s.contains("@dom") && !s.contains("Tab completes"));
    t.send("\r");
    t.wait("I heard you");
}

#[test]
fn a_key_in_the_settings_is_used_and_not_shown() {
    let e = Env::new();
    let at = service();
    e.ok(&["config", "set", "providers.own", &json!({"base_url": at, "api_key": "right-key-0123456789"}).to_string()]);
    let o = e.run(&["config", "set", "providers.own.api_key", "two words"]);
    assert!(!o.status.success());
    for a in [&["config", "show"][..], &["provider", "list"], &["doctor"], &["config", "validate"]] {
        let o = e.run(a);
        let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!t.contains("right-key"), "{a:?}: {t}");
    }
    assert_eq!(e.json(&["config", "show"])["healix"]["providers"]["own"]["api_key"], "[REDACTED]");
    assert_eq!(e.json(&["provider", "list"])[1]["credential"], "found");
}

/// The search service of the settings: what is said of it, and its key.
#[test]
fn doctor_says_whether_the_web_can_be_searched() {
    let e = Env::new();
    let search = |args: &[&str]| {
        let o = e.run(args);
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        let c = v["checks"].as_array().unwrap().iter().find(|c| c["check"] == "web search").unwrap().clone();
        (c["status"].as_str().unwrap().to_string(), c["detail"].as_str().unwrap().to_string())
    };
    let offline = || search(&["--json", "doctor"]);
    let online = || search(&["--json", "doctor", "--online"]);
    assert_eq!(offline().0, "info");
    assert_eq!(online().0, "info", "nothing is tried");

    // The service of the models knows the key and gives no results.
    let at = service();
    let set = |v: Value| e.run(&["config", "set", "search", &v.to_string()]);
    assert!(!set(json!({"kind": "tavily", "base_url": at})).status.success(), "the key is missing");
    assert!(set(json!({"kind": "tavily", "base_url": at, "api_key": "wrong-key-0123456789"})).status.success());
    let (status, detail) = offline();
    assert!(status == "ok" && detail.contains(&at) && detail.contains("--online"), "{detail}");
    let (status, detail) = online();
    assert!(status == "fail" && detail.contains("does not accept the key"), "{detail}");
    assert!(set(json!({"kind": "tavily", "base_url": at, "api_key": "right-key-0123456789"})).status.success());
    assert!(online().1.contains("no list of results"));
    for a in [&["config", "show"][..], &["doctor"], &["doctor", "--online"], &["config", "validate"]] {
        let o = e.run(a);
        let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!t.contains("right-key"), "{a:?}: {t}");
    }
    assert_eq!(e.json(&["config", "show"])["healix"]["search"]["api_key"], "[REDACTED]");

    let answers = empty_search();
    assert!(set(json!({"kind": "searxng", "base_url": answers})).status.success());
    assert_eq!(online().0, "ok");
    e.ok(&["config", "set", "permissions.deny", r#"["WebSearch"]"#]);
    let (status, detail) = online();
    assert!(status == "fail" && detail.contains("a permission rule forbids"), "{detail}");
    e.ok(&["config", "set", "permissions.deny", "[]"]);
    e.ok(&["config", "set", "policy.deny_tools", r#"["web_*"]"#]);
    assert_eq!(online().0, "warn");
    e.ok(&["config", "set", "policy.deny_tools", "[]"]);
    assert!(set(json!({"kind": "brave", "api_key": "env:HEALIX_TEST_NO_SUCH_KEY"})).status.success());
    let (status, detail) = offline();
    assert!(status == "fail" && detail.contains("HEALIX_TEST_NO_SUCH_KEY"), "{detail}");
}

/// A search service that finds nothing.
fn empty_search() -> String {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = s.read(&mut [0; 8192]);
            let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-length: 15\r\nconnection: close\r\n\r\n{{\"results\": []}}");
        }
    });
    at
}

#[cfg(unix)]
#[test]
fn files_of_an_earlier_version_move_to_the_new_place() {
    let e = Env::new();
    let home = e.dir.path().join("before");
    let old = home.join(".config/healix/settings.json");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::copy(e.home().join("config/settings.json"), &old).unwrap();
    let run = |args: &[&str]| {
        let mut c = e.cmd(args);
        for v in PLACES.into_iter().chain(["HEALIX_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR"]) {
            c.env_remove(v);
        }
        let o = c.env("HOME", &home).output().unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    assert_eq!(run(&["config", "path"]), home.join(".healix/settings.json").to_string_lossy());
    assert!(!old.exists());
    assert!(run(&["run", "hello"]).contains("I heard you"));
}

#[test]
fn modes_change_with_a_key_and_escape_stops() {
    let e = Env::new();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 60);
    t.wait("asks before changes");
    let file = e.work().join("메모.txt");
    // Refused with the list, by Escape.
    t.line("메모 one");
    t.wait("› 1. Yes");
    t.send("\x1b");
    t.wait("DENIED by the operator");
    t.wait_until("idle", |s| !s.contains("Approve?") && !s.contains("Esc interrupts"));
    assert!(!file.exists());
    // Edits are accepted without a question, and are not any more after that.
    t.send("\x1b[Z");
    t.wait("accepts edits");
    t.line("메모 two");
    wait("the file", || file.exists().then_some(()));
    let s = e.json(&["session", "list"]);
    assert!(s[0]["accept_edits"] == true && s[0]["permission"] == "interactive", "{s}");
    t.wait_until("the file task ended", |s| !s.contains("Esc interrupts"));
    t.send("\x1b[Z");
    t.wait("[AUTO 0]");
    t.send("\x1b[Z");
    t.wait("planning (Shift+Tab)");
    assert!(e.json(&["session", "list"])[0]["auto_approve"].is_null());
    t.wait_until("idle", |s| !s.contains("Esc interrupts"));
    std::fs::remove_file(&file).unwrap();
    t.line("메모 three");
    t.wait("this session is planning");
    assert!(!file.exists());
    t.wait_until("idle", |s| !s.contains("Esc interrupts"));
    t.send("\x1b[Z");
    t.wait("asks before changes");
    // Only reading stays possible, and is left with the same key.
    t.line("/permissions read_only");
    t.wait("read only (Shift+Tab)");
    t.line("메모 four");
    t.wait("the read-only profile allows no changes");
    assert!(!file.exists());
    t.wait_until("idle", |s| !s.contains("Esc interrupts"));
    t.send("\x1b[Z");
    t.wait("asks before changes");

    t.line("slow work");
    t.wait("Esc interrupts");
    t.send("half a thought");
    t.wait("half a thought");
    t.send("\x1b");
    t.wait("Cancelling");
    t.wait_until("the end, with the draft", |s| !s.contains("Esc interrupts") && s.contains("› half a thought"));
}

#[test]
fn a_named_file_goes_to_the_model() {
    let e = Env::new();
    std::fs::write(e.work().join("notes.md"), "the secret word is mango\n").unwrap();
    std::fs::write(e.work().join(".env"), "TOKEN=1\n").unwrap();
    std::fs::create_dir_all(e.work().join(".claude")).unwrap();
    std::fs::write(e.work().join(".claude/settings.json"), r#"{"permissions": {"deny": ["Read(./.env)"]}}"#).unwrap();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 120, 50);
    t.wait("/help lists commands");
    t.line("compare @notes.md, and @.env with me@example.org please");
    let s = t.wait("@.env · not attached");
    assert!(s.contains("@notes.md, · 1 lines") && !s.contains("example.org ·"), "{s}");
    // Attachment previews precede the commit. Verify delivery before exporting.
    t.wait("I heard you.");
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let all = e.json(&["session", "export", &id]).to_string();
    assert!(all.contains("the secret word is mango") && !all.contains("TOKEN=1"), "{all}");
}

#[test]
fn a_picture_goes_to_the_model() {
    let e = Env::new();
    let script = json!([{"system": "You name conversations", "text": "Pictures"},
        {"when": "", "text": "I see {{images}} of them."}]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 3, 32, 0, 0, 2, 88]].concat();
    // The content counts, not the name.
    for n in ["shot", "my shot.png", "secret.png"] {
        std::fs::write(e.work().join(n), &png).unwrap();
    }
    std::fs::create_dir_all(e.work().join(".claude")).unwrap();
    let rules = r#"{"permissions": {"deny": ["Read(./secret.png)"]}}"#;
    std::fs::write(e.work().join(".claude/settings.json"), rules).unwrap();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 160, 50);
    t.wait("/help lists commands");
    t.line("what is in @shot, and @secret.png ?");
    let s = t.wait("I see 1 of them.");
    assert!(s.contains("@shot, · image/png, 800x600") && s.contains("@secret.png · not attached"), "{s}");
    // Dropped on the terminal, which pastes the path, here as Unix ones do.
    if cfg!(unix) {
        t.send("and");
        let path = e.work().join("my shot.png").display().to_string().replace(' ', "\\ ");
        t.send(&format!("\x1b[200~{path} \x1b[201~"));
        t.wait_until("a mention", |s| s.contains("› and @\"/") && s.contains("my shot.png\""));
        t.line("?");
        t.wait("I see 2 of them.");
    }
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let all = e.json(&["session", "export", &id]).to_string();
    assert!(all.contains("800") && !all.contains("iVBOR"), "{all}");
}

#[test]
fn a_service_is_added_in_the_conversation() {
    let e = Env::new();
    e.daemon();
    let at = service();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 60);
    t.wait("mock/mock");
    t.line("/login");
    t.wait("Which service answers?");
    t.send("compat");
    t.wait("› OpenAI-compatible");
    t.send("\r");
    t.wait("Where is it?");
    t.send("another");
    t.wait("› Another address");
    t.send("\r");
    assert!(!t.wait("Up to and with /v1").contains("› http://"));
    t.line(&at);
    t.wait("No key");
    t.send("paste");
    t.wait("› Paste an API key");
    t.send("\r");
    t.wait("saved in your settings.json");
    t.line("right-key-0123456789");
    t.wait("› big-model");
    t.send("\r");
    // The daemon that is running uses it at once.
    t.wait_until("the new model", |s| s.matches("openai-compatible/big-model").count() >= 2);
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(e.home().join("config/settings.json")).unwrap()).unwrap();
    let p = &v["healix"]["providers"];
    assert!(p["mock"].is_object() && p["openai-compatible"]["base_url"] == at.as_str(), "{v}");
    assert!(v["model"].is_null() && v["healix"]["model"]["name"] == "mock", "the default stays: {v}");
    assert!(!t.screen().contains("right-key"));
}

#[test]
fn read_only_holds_for_the_task_that_runs() {
    let e = Env::new();
    let script = json!([
        {"when": "late", "step": 0, "text": "Thinking.\n", "delay_ms": 3000,
         "tool_calls": [{"name": "write", "arguments": {"path": "late.txt", "content": "x"}}]},
        {"when": "", "text": "Done."}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 50);
    t.wait("asks before changes");
    t.send("\x1b[Z");
    t.wait("accepts edits");
    t.line("late");
    t.wait("Esc interrupts");
    t.line("/permissions read_only");
    t.wait("read only");
    t.wait("the read-only profile allows no changes");
    assert!(!e.work().join("late.txt").exists());
}

/// Calls for the looks of a conversation.
fn scripted(e: &Env, script: Value) {
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
}

#[test]
fn a_change_is_shown_before_and_after_it_is_approved() {
    let e = Env::new();
    std::fs::write(e.work().join("a.txt"), (1..=9).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
    let edit = |old: &str, new: &str| json!([{"name": "edit", "arguments": {"path": "a.txt", "old": old, "new": new}}]);
    scripted(
        &e,
        json!([
            {"when": "go", "step": 0, "text": "| A | B |\n|---|---|\n| x | **y** |\n",
             "tool_calls": [{"name": "read", "arguments": {"path": "a.txt"}}]},
            {"when": "go", "step": 1, "tool_calls": edit("line 5\n", "line five\n")},
            {"when": "go", "step": 2, "tool_calls": edit("line 6\n", "line six\n")},
            {"when": "", "text": "Finished."}
        ]),
    );
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 100, 60);
    t.wait("? keys");
    t.line("go");
    let s = t.wait("› 1. Yes");
    // What would change, where and with which risk, without internal numbers.
    for part in [
        "A │ B",
        "x │ y",
        "✓ Read a.txt",
        "⎿ 9 lines",
        "Edit a.txt",
        "5 - line 5",
        "5 + line five",
        "R2 · changes a file",
    ] {
        assert!(s.contains(part), "{part}: {s}");
    }
    assert!(!s.contains("apr_") && !s.contains("Exact arguments") && !s.contains("|---|"), "{s}");
    // All of it is one key away.
    t.send("\x0f");
    t.wait("Exact arguments");
    assert!(std::fs::read_to_string(e.work().join("a.txt")).unwrap().contains("line 5"));
    t.answer("");
    let s = t.wait("6 + line six");
    assert!(s.contains("✓ Edit a.txt") && s.contains("⎿ +1 -1"), "{s}");
    t.answer("n");
    let s = t.wait("Finished.");
    assert!(s.contains("⎿ DENIED by the operator") && !s.contains("6 + line six"), "{s}");
    let text = std::fs::read_to_string(e.work().join("a.txt")).unwrap();
    assert!(text.contains("line five") && text.contains("line 6"));
}

#[test]
fn a_long_request_says_that_it_goes_on() {
    let e = Env::new();
    let content = (1..=80).map(|n| format!("row {n}\n")).collect::<String>();
    scripted(
        &e,
        json!([
            {"when": "go", "step": 0, "tool_calls": [{"name": "write", "arguments": {"path": "b.txt", "content": content}}]},
            {"when": "", "text": "Finished."}
        ]),
    );
    e.daemon();
    let t = e.tui(&[]);
    t.wait("? keys");
    t.line("go");
    let s = t.wait("› 1. Yes");
    assert!(s.contains("row 1") && s.contains("Ctrl+O shows all of it") && s.contains("R2 ·"), "{s}");
    t.answer("");
    let s = t.wait("Finished.");
    assert!(s.contains("lines (Ctrl+O)"), "{s}");
    t.send("\x0f");
    t.wait("80 + row 80");
    t.send("\x0f");
    t.wait("Nothing more was left out.");
}

#[test]
fn the_input_behaves_as_elsewhere() {
    let e = Env::new();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 100, 50);
    t.wait("Ask for something");
    // The keys, for as long as nothing else is pressed.
    t.send("?");
    t.wait("search earlier prompts");
    t.send("w");
    t.wait_until("the keys closed", |s| s.contains("› w") && !s.contains("search earlier prompts"));
    // Escape twice clears it, the arrow brings it back.
    t.send("\x1b");
    t.wait("Esc again clears");
    t.send("\x1b");
    t.wait("Ask for something");
    t.send("\x1b[A");
    t.wait("› w");
    t.send("\x15");
    // A long pasted text is a word that goes away as one, and arrives whole.
    let long: String = (1..=40).map(|n| format!("pasted {n}\n")).collect();
    t.send(&format!("\x1b[200~{long}\x1b[201~"));
    let s = t.wait("[Pasted text #1 +40 lines]");
    assert!(!s.contains("pasted 7"), "{s}");
    t.send("\x7f");
    t.wait("Ask for something");
    // Windows passes no marks on, so what is typed has to be there before.
    t.send("look: ");
    t.wait("› look:");
    t.send(&format!("\x1b[200~{long}\x1b[201~"));
    t.wait("› look: [Pasted text #2 +40 lines]");
    t.line("");
    t.wait("I heard you.");
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    assert!(e.json(&["session", "export", &id]).to_string().contains("pasted 40"));
    // Earlier prompts by a part of them. The conversation is not printed again.
    t.line("second words");
    t.wait_until("both answers", |s| s.matches("I heard you.").count() == 2);
    t.send("\x12");
    t.wait("Earlier prompts");
    t.send("second");
    t.wait_until("one prompt", |s| s.contains("› second words") && !s.contains("  look:"));
    t.send("\r");
    let s = t.wait_until("it is in the input", |s| s.contains("? keys") || s.contains("(Shift+Tab)"));
    assert!(s.matches("I heard you.").count() == 2 && s.matches("/help lists").count() <= 1, "{s}");
    t.wait_until("the text", |s| s.matches("› second words").count() == 2);
    t.send("\x15");
    // An empty conversation; the old one stays.
    t.line("/clear");
    let s = t.wait("New conversation");
    assert!(!s.contains("I heard you."), "{s}");
    t.wait("Ask for something");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn a_prompt_is_written_in_an_editor() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    e.daemon();
    let ed = e.dir.path().join("ed.sh");
    std::fs::write(&ed, "#!/bin/sh\nprintf ' and more' >> \"$1\"\n").unwrap();
    std::fs::set_permissions(&ed, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t = Tui::spawn_with(&e.home(), &e.work(), &[], 100, 30, |c| {
        c.env("VISUAL", &ed);
    });
    t.wait("Ask for something");
    t.send("a start");
    t.wait("› a start");
    t.send("\x07");
    t.wait("› a start and more");
}

#[test]
fn going_back_asks_before_it_discards_what_others_did() {
    let e = Env::new();
    e.daemon();
    let t = e.tui(&[]);
    t.wait("Ask for something");
    t.line("메모 one");
    t.wait("Approve?");
    t.answer("y");
    t.wait("메모.txt 파일을 만들었습니다.");
    t.wait_until("idle", |s| !s.contains("Esc interrupts") && s.contains("Ask for something"));
    let file = e.work().join("메모.txt");
    std::fs::write(&file, "by a formatter\n").unwrap();
    let there = || std::fs::read_to_string(&file).ok();
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();

    // Enter alone changes nothing.
    t.line("/undo");
    let s = t.wait("Go back anyway?");
    assert!(s.contains("by a command or a person") && s.contains("메모.txt") && s.contains("› No"), "{s}");
    t.send("\r");
    t.wait("Nothing was changed.");
    t.wait("Ask for something");
    assert!(file.exists());
    t.line("/undo");
    t.wait_until("the question again", |s| s.contains("› No"));
    t.send("\x1b[B");
    t.wait("› Yes, discard them");
    t.send("\r");
    t.wait("Undone:");
    assert_eq!(there(), None);
    t.wait_until("the input", |s| s.contains("Ask for something"));
    t.line("/redo");
    t.wait("Done again:");
    assert_eq!(there().as_deref(), Some("by a formatter\n"));

    // The same for going back to a prompt.
    t.line("/rewind");
    // The prompt itself stands in the conversation as well.
    t.wait("Go back to just before which prompt?");
    t.send("\r");
    t.wait("› Conversation and files");
    t.send("\r");
    t.wait_until("the question", |s| s.contains("› No"));
    t.send("\x1b[B");
    t.wait("› Yes, discard them");
    t.send("\r");
    t.wait("Back to before: 메모 one");
    assert_eq!(there(), None);

    // The prompt stands in the input again.
    t.wait_until("the prompt in the input", |s| s.contains("? keys") || s.contains("(Shift+Tab)"));
    t.send("\x15");
    t.wait("Ask for something");
    t.line("/exit");
    t.wait("Detached from");
    e.ok(&["session", "redo", &id]);
    // Without a terminal nobody can agree, and the agent never can.
    let o = e.run(&["session", "undo", &id]);
    let said = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.code() == Some(2) && said.contains("메모.txt") && said.contains("--force"), "{said}");
    let o = e.cmd(&["session", "undo", &id, "--force"]).env("HEALIX_AGENT_CHILD", "1").output().unwrap();
    assert!(!o.status.success());
    assert_eq!(there().as_deref(), Some("by a formatter\n"));
    e.ok(&["session", "undo", &id, "--force"]);
    assert_eq!(there(), None);
    let o = e.run(&["session", "undo", &id, "--leave-files"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("nothing is unfinished"));
}

/// Without a daemon the program itself must see where it comes from.
#[cfg(target_os = "linux")]
#[test]
fn a_script_of_the_agent_cannot_shed_its_mark() {
    let e = Env::new();
    let run = |mark: bool| {
        let mut c = std::process::Command::new("sh");
        // Another command after it, so that the shell stays.
        c.args(["-c", "env -u HEALIX_AGENT_CHILD \"$0\" --standalone policy remediation off; r=$?; exit $r", BIN]);
        c.current_dir(e.work()).env("HEALIX_HOME", e.home()).env("NO_COLOR", "1");
        if mark {
            c.env("HEALIX_AGENT_CHILD", "1");
        }
        c.output().unwrap()
    };
    let o = run(false);
    assert!(o.status.success(), "{o:?}");
    let o = run(true);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("observer"), "{o:?}");
}

#[test]
fn escape_twice_goes_back_to_an_earlier_prompt() {
    let e = Env::new();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 60);
    t.wait("Ask for something");
    t.line("/rewind");
    t.wait("There is no earlier prompt");
    t.wait("Ask for something");
    t.line("hello there");
    t.wait("I heard you.");
    t.line("메모 one");
    t.wait("Approve?");
    t.answer("y");
    t.wait("메모.txt 파일을 만들었습니다.");
    let file = e.work().join("메모.txt");
    assert!(file.exists());
    t.wait_until("idle", |s| !s.contains("Esc interrupts") && s.contains("Ask for something"));
    // With text in the input Escape twice still only clears it.
    t.send("half");
    t.wait("› half");
    t.send("\x1b");
    t.wait("Esc again clears");
    t.send("\x1b");
    t.wait("Ask for something");
    t.send("\x1b");
    t.wait("Esc again goes back");
    t.send("\x1b");
    let s = t.wait("Go back to just before which prompt?");
    assert!(s.contains("› 메모 one") && s.contains("files changed since: 1") && s.contains("  hello there"), "{s}");
    t.send("\r");
    let s = t.wait("› Conversation and files");
    assert!(s.contains("What commands did") && s.contains("Conversation only") && s.contains("Files only"), "{s}");
    assert!(file.exists(), "nothing happens before the choice");
    // Escape leads back to the list, and out of it.
    t.send("\x1b");
    t.wait_until("the list", |s| s.contains("Go back to just before") && !s.contains("Conversation only"));
    t.send("\r");
    t.wait("› Conversation and files");
    t.send("\r");
    t.wait("Back to before: 메모 one");
    t.wait_until("the prompt in the input", |s| s.contains("? keys") || s.contains("(Shift+Tab)"));
    assert!(!file.exists());
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let all = e.json(&["session", "export", &id])["messages"].to_string();
    assert!(all.contains("hello there") && !all.contains("메모 one"), "{all}");
    // The text can be changed and sent.
    t.send(" and two");
    t.wait("› 메모 one and two");
    t.line("");
    t.wait("Approve?");
    t.answer("y");
    wait("the file", || file.exists().then_some(()));

    // The command does the same. Only a conversation is offered where no file changed.
    t.wait_until("idle", |s| !s.contains("Esc interrupts") && s.contains("Ask for something"));
    t.line("thanks");
    t.wait_until("the answer", |s| s.matches("I heard you.").count() == 2);
    t.wait_until("idle", |s| !s.contains("Esc interrupts") && s.contains("Ask for something"));
    t.line("/rewind");
    t.wait("Go back to just before which prompt?");
    t.send("\r");
    let s = t.wait("› Conversation only");
    assert!(!s.contains("Files only") && !s.contains("Conversation and files"), "{s}");
    t.send("\r");
    t.wait("Back to before: thanks");
    assert!(file.exists());
}

#[test]
fn a_person_chooses_what_stands_under_the_input() {
    let e = Env::new();
    std::fs::create_dir(e.work().join(".git")).unwrap();
    std::fs::write(e.work().join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
    let f = e.home().join("config/settings.json");
    // Windows may refuse to read a file at the moment it is replaced.
    let items = || -> Option<Value> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).ok()?).unwrap();
        Some(v["healix"]["status_line"]["items"].clone())
    };
    // The choice is shown just before it is written.
    let saved = |want: Value| common::wait(&format!("the items {want}"), || (items()? == want).then_some(()));
    let t = e.tui(&[]);
    t.wait("git:feature/x");
    t.line("/statusline");
    t.wait("What stands under the input");
    // The first is the mode.
    t.send(" \r");
    t.wait("What stands under the input state, model");
    t.wait("git:feature/x");
    saved(json!(["state", "model", "branch", "context", "work", "hints"]));
    let last = |s: String| s.trim_end().lines().last().unwrap_or("").to_string();
    assert!(!last(t.screen()).contains("(Shift+Tab)"), "{}", t.screen());
    // Less is asked now, which no choice hides.
    t.send("\x1b[Z");
    t.wait_until("the mode in the last line", |s| last(s.into()).contains("(Shift+Tab)"));
    t.line("/statusline nonsense");
    t.wait("/statusline command PROGRAM");
    // The arrows change the order: the second goes first.
    t.line("/statusline");
    t.wait("[x] state");
    t.send("\x1b[B\x1b[D\r");
    t.wait("What stands under the input model, state");
    saved(json!(["model", "state", "branch", "context", "work", "hints"]));
    t.line("/statusline default");
    t.wait("as it was at first");
    saved(Value::Null);
    let o = e.run(&["config", "set", "status_line.items", r#"["cost"]"#]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("there is no \"cost\""));
}

#[cfg(unix)]
#[test]
fn a_program_can_write_the_status_line() {
    let e = Env::new();
    let told = e.dir.path().join("told.json");
    let script = e.dir.path().join("line.sh");
    let write = |s: String| std::fs::write(&script, s).unwrap();
    write(format!("cat > '{}'\nprintf '\\033[31mfirst\\033[0m\\033[2J $COLUMNS\\nsecond\\n'", told.display()));
    let t = e.tui(&[]);
    t.wait("/help lists commands");
    t.line(&format!("/statusline command sh '{}'", script.display()));
    let s = t.wait("second");
    assert!(s.contains("first") && s.contains("/help lists commands"), "the screen is not cleared: {s}");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&told).unwrap()).unwrap();
    assert_eq!(v["cwd"], v["workspace"]["project_dir"]);
    assert!(v["session_id"].as_str().unwrap().starts_with("ses_") && v["model"]["id"].is_string(), "{v}");
    assert_eq!((&v["permission_mode"], &v["context_window"]["used_percentage"]), (&json!("default"), &Value::Null));
    // It runs again when something changed.
    write("grep -o '\"permission_mode\":\"[a-zA-Z]*\"'".into());
    t.send("\x1b[Z");
    t.wait("\"permission_mode\":\"acceptEdits\"");
    write("echo broken >&2; exit 3".into());
    t.send("\x1b[Z");
    t.wait("[AUTO 0]");
    t.send("\x1b[Z");
    t.wait("The program of the status line does not work");
    t.line("/statusline off");
    t.wait("No program is asked");
}

#[cfg(unix)]
#[test]
fn a_bad_status_line_program_harms_nothing() {
    let e = Env::new();
    let f = e.home().join("config/settings.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    let (told, pid) = (e.dir.path().join("env"), e.dir.path().join("pid"));
    let script = e.dir.path().join("line.sh");
    let set = |s: &str| std::fs::write(&script, s).unwrap();
    set(&format!("env > '{}'; for i in 1 2 3 4 5 6 7; do echo row$i; done", told.display()));
    v["statusLine"] = json!({"type": "command", "command": format!("sh '{}'", script.display()), "refreshInterval": 1});
    v["permissions"] = json!({"defaultMode": "auto"});
    std::fs::write(&f, v.to_string()).unwrap();
    // One of a project does not run.
    let theirs = e.dir.path().join("theirs");
    std::fs::create_dir_all(e.work().join(".claude")).unwrap();
    let other = json!({"statusLine": {"type": "command", "command": format!("touch '{}'", theirs.display())}});
    std::fs::write(e.work().join(".claude/settings.json"), other.to_string()).unwrap();

    let mut t = Tui::spawn_with(&e.home(), &e.work(), &[], 80, 24, |c| {
        c.env("SOME_API_KEY", "sk-not-for-programs");
    });
    let s = t.wait("row5");
    assert!(!s.contains("row6"), "{s}");
    let env = std::fs::read_to_string(&told).unwrap();
    assert!(env.contains("HEALIX_AGENT_CHILD=1") && !env.contains("sk-not-for-programs"), "{env}");
    // That less is asked stays visible where there is little room.
    t.resize(80, 7);
    t.wait_until("the mode", |s| s.contains("autonomous") && s.contains("row1") && !s.contains("row5"));
    t.resize(80, 24);
    // It ignores being asked to end. The refresh has started it by itself.
    set(&format!("trap '' TERM; echo $$ > '{}'; sleep 300 & wait; sleep 300", pid.display()));
    let p = common::wait("the program", || std::fs::read_to_string(&pid).ok()?.trim().parse::<i32>().ok());
    t.line("hello");
    // While it works, leaving would have to be confirmed.
    t.wait_until("the end", |s| s.contains("I heard you") && !s.contains("Esc interrupts"));
    t.line("/exit");
    assert_eq!(t.exit_code(), 0);
    let alive = |p: i32| {
        let s = std::process::Command::new("ps").args(["-o", "stat=", "-p", &p.to_string()]).output().unwrap();
        !matches!(String::from_utf8_lossy(&s.stdout).trim(), "" | "Z" | "Zs")
    };
    common::wait("its end", || (!alive(p)).then_some(()));
    assert!(!theirs.exists());
}

#[test]
fn settings_that_cannot_be_read_are_not_replaced() {
    let e = Env::new();
    let f = e.home().join("config/settings.json");
    let t = e.tui(&[]);
    t.wait("/help lists commands");
    let odd = b"{\"permissions\": {\"deny\": [\"\xc7\xd1\"]}}";
    std::fs::write(&f, odd).unwrap();
    t.line("/statusline command echo hi");
    t.wait("settings.json");
    assert_eq!(std::fs::read(&f).unwrap(), odd);
}

#[cfg(unix)]
#[test]
fn an_answer_is_copied_as_it_was_written() {
    let e = Env::new();
    let answer = "Try **this**:\n\n```sh\nls   -l | head\n  echo '한글'\n```\n\nor\n\n```py\nprint(1)\n```\n";
    scripted(
        &e,
        json!([{"system": "You name conversations", "text": "Copies"},
            {"when": "first", "text": "Just *plain*  text."}, {"when": "second", "text": answer}]),
    );
    e.daemon();
    let (clip, path) = clipboard(&e);
    let content = |want: &str| {
        wait(want, || std::fs::read_to_string(clip.join("content")).ok().filter(|c| c == want));
    };
    let mut t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    t.line("/copy");
    t.wait("There is no answer yet");
    t.line("first");
    // Check the displayed form here and the original Markdown in both
    // clipboard transports below.
    if std::env::var_os("NO_COLOR").is_some() {
        t.wait("Just *plain*  text.");
    } else {
        t.wait("Just plain  text.");
        assert!(t.has_written("\x1b[3mplain"));
    }
    t.line("second");
    t.wait("print(1)");
    t.send("\x04");
    t.exit_code();

    // On a later visit the answers come from the daemon.
    let t = with_clipboard(&e, &path, false, &["--continue"]);
    t.wait("print(1)");
    t.line("/copy");
    let s = t.wait("Copy what?");
    assert!(s.contains("The whole answer") && s.contains("sh · lines: 2") && s.contains("py · lines: 1"), "{s}");
    t.send("\r");
    t.wait("Copied: the answer");
    content(answer);
    t.line("/copy");
    t.wait("Copy what?");
    t.send("\x1b[B");
    t.wait("› ls   -l | head");
    t.send("\r");
    t.wait("Copied: ls   -l | head");
    content("ls   -l | head\n  echo '한글'");
    // Without blocks there is nothing to choose.
    t.line("/copy 2");
    t.wait("Copied: the answer (lines: 1)");
    content("Just *plain*  text.");
    t.line("/copy 3");
    t.wait("There are only 2 answers");
    t.line("/copy x");
    t.wait("/copy 2 for the one before");
    let calls = std::fs::read_to_string(clip.join("calls")).unwrap();
    assert!(!calls.contains("plain*") && !calls.contains("head") && !calls.contains("paste"), "{calls}");

    // Over SSH only the terminal can, and it does not say whether it did.
    let t = with_clipboard(&e, &path, true, &["--continue"]);
    t.wait("print(1)");
    t.line("/copy 2");
    let s = t.wait("Sent to the terminal: the answer");
    assert!(!s.contains("Copied"), "{s}");
    assert!(t.has_written("\x1b]52;c;SnVzdCAqcGxhaW4qICB0ZXh0Lg==\x07"));
    assert_eq!(std::fs::read_to_string(clip.join("calls")).unwrap(), calls);

    // The dashboard does it in the same way.
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let d = with_clipboard(&e, &path, false, &["dashboard", "--view", "sessions"]);
    // Events of the session are shown before the list has it.
    d.wait("▌");
    d.send("y");
    d.wait("Copied: local/ses_");
    content(&format!("local/{id}"));
}

#[cfg(unix)]
#[test]
fn a_picture_comes_from_the_clipboard() {
    let e = Env::new();
    scripted(
        &e,
        json!([{"system": "You name conversations", "text": "Pictures"},
            {"when": "change", "step": 0, "delay_ms": 1000,
             "tool_calls": [{"name": "write", "arguments": {"path": "a.txt", "content": "x"}}]},
            {"when": "change", "step": 1, "text": "Nothing changed."},
            {"when": "", "text": "I see {{images}} of them."}]),
    );
    e.daemon();
    let commands = e.work().join(".healix/commands");
    std::fs::create_dir_all(&commands).unwrap();
    std::fs::write(commands.join("look.md"), "---\ndescription: Looks\n---\nLook at $1").unwrap();
    let (clip, path) = clipboard(&e);
    let png = |width: u8| [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, width, 0, 0, 0, 9]].concat();
    let set = |kind: &str, content: &[u8]| {
        std::fs::write(clip.join("content"), content).unwrap();
        std::fs::write(clip.join("kind"), kind).unwrap();
    };
    let read = |t: &Tui, word: &str| {
        t.wait_until(word, |s| s.contains(word) && !s.contains("Reading the clipboard"));
    };
    set("picture", &png(8));
    let mut t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    t.send("what is ");
    t.wait("› what is");
    assert!(!clip.join("calls").exists(), "read without the key");
    t.send("\x16");
    read(&t, "› what is [Image #1]");
    // Deleted as a whole, and then it does not go along.
    t.send("\x7f");
    t.wait_until("no picture", |s| !s.contains("[Image"));
    t.send("\x16");
    read(&t, "› what is [Image #2]");
    set("picture", &png(9));
    t.send(" and ");
    t.wait("#2] and");
    t.send("\x1bv");
    read(&t, "› what is [Image #2] and [Image #3]");
    // They stay while the person looks at something else.
    t.send("\x12");
    t.wait("There are no earlier prompts");
    t.wait("› what is [Image #2] and [Image #3]");
    t.line("?");
    let s = t.wait("I see 2 of them.");
    assert!(s.contains("  [Image #2] · image/png, 8x9") && s.contains("  [Image #3] · image/png, 9x9"), "{s}");

    // Only prompts take one.
    t.send("!echo ");
    t.send("\x16");
    read(&t, "› !echo [Image #4]");
    t.line("");
    t.wait("A picture can only go with a prompt");
    t.wait("› !echo [Image #4]");
    t.send("\x03");
    t.wait_until("an empty input", |s| !s.contains("› !echo"));

    // What cannot be attached is said, and the word goes.
    let refused = |kind: &str, content: &[u8], why: &str| {
        set(kind, content);
        t.send("\x16");
        t.wait(why);
        t.wait_until("no word", |s| !s.contains("› [Image"));
    };
    refused("empty", b"", "The clipboard has neither a picture nor text");
    refused("other", b"BM", "What the clipboard has cannot be attached");
    refused("picture", b"no picture", "cannot be attached");
    refused("picture", &png(8)[..18], "the image is damaged");
    let mut large = png(8);
    large.resize(3_750_001, 0);
    refused("picture", &large, "the image is larger than 3.75 MB");
    set("text", "두 줄의\nplain text".as_bytes());
    t.send("say  now\x1b[D\x1b[D\x1b[D\x1b[D");
    t.wait("› say  now");
    t.send("\x16");
    t.wait_until("the text", |s| s.contains("› say 두 줄의") && s.contains("plain text now"));
    t.send("\x03");
    t.wait_until("an empty input", |s| !s.contains("› say 두"));

    // A request that comes in between sets the input aside, and the picture
    // finds its place there.
    set("slow", &png(7));
    t.line("change it");
    t.wait("› change it");
    t.send("and this ");
    t.send("\x16");
    t.wait("› and this [Image #");
    t.wait("a.txt");
    t.wait_until("the end of reading", |s| !s.contains("Reading the clipboard") && !s.contains("› and this"));
    t.answer("n");
    t.wait("Nothing changed.");
    t.wait("› and this [Image #");
    t.line("");
    t.wait("I see 3 of them.");

    // A command of one's own takes one too, also if its text has no place for it.
    set("picture", &png(6));
    t.send("/look x ");
    t.send("\x16");
    read(&t, "› /look x [Image #");
    t.line("");
    t.wait("› Look at x");
    t.wait("I see 4 of them.");

    // A text that is left for an older prompt keeps no word for a picture that
    // does not come any more.
    set("hang", b"");
    t.send("half a thought ");
    t.send("\x16");
    t.wait("Reading the clipboard");
    t.send("\x1b[A");
    t.wait("› /look x [Image #");
    t.send("!");
    t.wait_until("changed", |s| s.contains("]!") && !s.contains("Reading the clipboard"));
    t.send("\x1b[A");
    let s = t.wait("› half a thought");
    assert!(!s.contains("half a thought [Image"), "{s}");
    t.send("\x03");
    t.wait_until("an empty input", |s| !s.contains("› half"));

    // One that does not answer holds up nothing but the prompt it belongs to.
    t.send("\x16");
    t.wait("Reading the clipboard");
    t.send(" typed meanwhile");
    t.wait("] typed meanwhile");
    t.send("\r");
    t.wait("The clipboard does not answer");
    t.wait("›  typed meanwhile");
    t.send("\x03");
    t.wait_until("an empty input", |s| !s.contains("›  typed"));
    t.send("\x04");
    t.exit_code();

    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let all = e.json(&["session", "export", &id]).to_string();
    assert!(all.contains("[Image #3]") && !all.contains("iVBOR"), "{all}");

    let calls = std::fs::read_to_string(clip.join("calls")).unwrap();
    let t = with_clipboard(&e, &path, true, &["--continue"]);
    t.wait("I see 4 of them.");
    t.send("\x16");
    t.wait("Over SSH the clipboard is on your own computer");
    assert_eq!(std::fs::read_to_string(clip.join("calls")).unwrap(), calls);
}

#[cfg(unix)]
#[test]
fn only_what_ends_a_turn_is_copied() {
    let e = Env::new();
    let look = json!([{"name": "read", "arguments": {"path": "a.txt"}}]);
    scripted(
        &e,
        json!([{"system": "You name conversations", "text": "Copies"},
            {"when": "look", "step": 0, "text": "Let me look.", "tool_calls": look},
            {"when": "look", "step": 1, "text": "Found it."},
            {"when": "long", "step": 0, "text": "The first hal", "cut": true},
            {"when": "long", "step": 1, "text": "f, and the second."},
            {"when": "slow", "step": 0, "text": "On my way.", "tool_calls": look},
            {"when": "slow", "step": 1, "delay_ms": 20000, "text": "Late."}]),
    );
    std::fs::write(e.work().join("a.txt"), "x").unwrap();
    e.daemon();
    let (clip, path) = clipboard(&e);
    let content = |want: &str| {
        wait(want, || std::fs::read_to_string(clip.join("content")).ok().filter(|c| c == want));
    };
    let t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    t.line("look");
    // A streamed delta can arrive before the corresponding history row.
    // Check both the visible text and completion before copying a finished turn.
    t.wait_until("first answer complete", |s| s.contains("Found it.") && !s.contains("Esc interrupts"));
    t.line("/copy");
    content("Found it.");
    t.line("/copy 2");
    t.wait("There are only 1 answers");
    t.line("long");
    t.wait_until("continued answer complete", |s| s.contains("f, and the second.") && !s.contains("Esc interrupts"));
    t.line("/copy");
    content("The first half, and the second.");
    std::fs::write(clip.join("content"), "").unwrap();
    // What it says on the way is no answer yet.
    t.line("slow");
    t.wait("On my way.");
    t.line("/copy");
    content("The first half, and the second.");
}

#[cfg(unix)]
#[test]
fn an_earlier_prompt_takes_no_other_picture_along() {
    let e = Env::new();
    scripted(
        &e,
        json!([{"system": "You name conversations", "text": "Pictures"},
            {"when": "hello", "text": "Good day."}, {"when": "", "text": "I see {{images}} of them."}]),
    );
    e.daemon();
    let (clip, path) = clipboard(&e);
    let png = |width: u8| [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, width, 0, 0, 0, 9]].concat();
    let set = |kind: &str, content: &[u8]| {
        std::fs::write(clip.join("content"), content).unwrap();
        std::fs::write(clip.join("kind"), kind).unwrap();
    };
    let attach = |t: &Tui, word: &str| {
        t.send("\x16");
        t.wait_until(word, |s| s.contains(word) && !s.contains("Reading the clipboard"));
    };
    let up = "\x1b[A";
    let without = "stands here without its picture";
    set("picture", &png(8));
    let mut t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    t.send("see ");
    attach(&t, "› see [Image #1]");
    t.line("");
    t.wait("I see 1 of them.");
    // In the same conversation it is the same picture, and a draft with
    // another one waits meanwhile.
    set("picture", &png(9));
    t.send("then ");
    attach(&t, "› then [Image #2]");
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("› see [Image #1]").count() == 2);
    t.send("\x1b[B");
    t.wait("› then [Image #2]");
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("› see [Image #1]").count() == 2);
    t.line("");
    t.wait("I see 2 of them.");
    // Also when it was looked up in the list.
    t.send("\x12");
    t.wait("↑↓");
    t.send("\r");
    t.wait_until("the prompt again", |s| s.matches("› see [Image #1]").count() == 3);
    t.line("");
    let s = t.wait("I see 3 of them.");
    assert!(s.matches("[Image #1] · image/png, 8x9").count() == 3 && !s.contains(without), "{s}");
    t.send("\x04");
    t.exit_code();

    // In another one the same words mean nothing.
    let mut t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    attach(&t, "› [Image #1]");
    t.line("");
    t.wait("I see 1 of them.");
    t.send(up);
    t.wait_until("the last prompt", |s| s.matches("› [Image #1]").count() == 2);
    t.send(up);
    t.wait("› see [Image #1]");
    t.send("\r");
    t.wait(&format!("[Image #1] {without}"));
    t.wait("› see [Image #1]");
    t.send(" or ");
    attach(&t, "› see [Image #1] or [Image #2]");
    t.send("\r");
    t.wait_until("told again", |s| s.matches(without).count() == 2);
    // The person may want exactly that.
    t.send("\r");
    let s = t.wait("I see 2 of them.");
    assert!(s.contains("[Image #2] · image/png, 9x9"), "{s}");
    // Brought back, it still has only the one of the two.
    t.send(up);
    t.wait_until("that prompt again", |s| s.matches("› see [Image #1] or [Image #2]").count() >= 2);
    t.send("\r");
    t.wait_until("told again", |s| s.matches(without).count() == 3);
    t.send("\x03");
    // Going back to before a prompt brings its picture back, too.
    t.line("/rewind");
    // The list of commands has the arrows, too.
    t.wait("Go back to just before which prompt?");
    t.send("\r");
    t.wait("› Conversation only");
    t.send("\r");
    t.wait("Back to before: see [Image #1] or [Image #2]");
    t.send("\r");
    t.wait_until("told again", |s| s.matches(without).count() == 4);
    t.send("\r");
    t.wait_until("the same answer", |s| s.matches("I see 2 of them.").count() == 2);
    t.send("\x04");
    t.exit_code();

    // The numbers go on.
    let t = with_clipboard(&e, &path, false, &["--continue"]);
    t.wait("I see 2 of them.");
    attach(&t, "› [Image #3]");
    t.send("\x03");
    t.wait_until("an empty input", |s| !s.contains("› [Image #3]"));

    // Nothing waits for a clipboard that nobody wants any more.
    set("hang", b"");
    t.send("\x16");
    t.wait("Reading the clipboard");
    t.send("\x03");
    t.wait_until("the end of reading", |s| !s.contains("Reading the clipboard"));
    t.line("hello");
    let s = t.wait("Good day.");
    assert!(!s.contains("does not answer"), "{s}");
}

#[cfg(unix)]
#[test]
fn a_prompt_that_is_changed_keeps_its_own_pictures() {
    let e = Env::new();
    scripted(
        &e,
        json!([{"system": "You name conversations", "text": "Pictures"},
            {"when": "", "text": "I see {{images}} of them."}]),
    );
    e.daemon();
    let (clip, path) = clipboard(&e);
    let set = |width: u8| {
        let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, width, 0, 0, 0, 9]].concat();
        std::fs::write(clip.join("content"), png).unwrap();
        std::fs::write(clip.join("kind"), "picture").unwrap();
    };
    let attach = |t: &Tui, word: &str| {
        t.send("\x16");
        t.wait_until(word, |s| s.contains(word) && !s.contains("Reading the clipboard"));
    };
    let answers = |t: &Tui, n: usize| t.wait(&format!("I see {n} of them."));
    let (up, without) = ("\x1b[A", "stands here without its picture");
    set(1);
    let mut t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    t.send("see ");
    attach(&t, "› see [Image #1]");
    t.line("");
    answers(&t, 1);
    // Its own picture and not that of the draft, whatever is changed in it.
    set(2);
    t.send("draft ");
    attach(&t, "› draft [Image #2]");
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("› see [Image #1]").count() == 2);
    t.send(" more");
    t.wait("› see [Image #1] more");
    t.line("");
    let s = answers(&t, 2);
    assert_eq!(s.matches("[Image #1] · image/png, 1x9").count(), 2, "{s}");
    assert!(!s.contains("image/png, 2x9") && !s.contains(without), "{s}");
    // Pasting, deleting and one more picture.
    set(3);
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("› see [Image #1] more").count() == 2);
    t.send("\x7f\x7f\x7f\x7f");
    t.send("\x1b[200~and\x1b[201~ ");
    t.wait("› see [Image #1] and");
    attach(&t, "› see [Image #1] and [Image #3]");
    t.line("");
    let s = answers(&t, 4);
    assert!(s.contains("[Image #3] · image/png, 3x9") && !s.contains(without), "{s}");
    // Cleared while an old prompt is shown, or left for the list of them: what
    // is attached then goes along.
    set(4);
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("and [Image #3]").count() == 2);
    t.send("\x03");
    t.wait_until("an empty input", |s| s.matches("and [Image #3]").count() == 1);
    attach(&t, "› [Image #4]");
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("and [Image #3]").count() == 2);
    t.send("\x1b[B");
    t.wait("› [Image #4]");
    t.line("");
    answers(&t, 5);
    set(5);
    t.send(up);
    t.wait_until("the prompt again", |s| s.matches("› [Image #4]").count() == 2);
    t.send("\x12");
    t.wait("↑↓");
    t.send("\r");
    t.wait_until("the end of the list", |s| !s.contains("↑↓"));
    t.send(" and ");
    attach(&t, "› [Image #4] and [Image #5]");
    t.line("");
    let s = answers(&t, 7);
    assert!(!s.contains(without), "{s}");
    t.send("\x04");
    t.exit_code();

    // In another conversation the draft's picture does not go with it either.
    let t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    set(6);
    for _ in 0..5 {
        t.send(up);
    }
    t.wait("› see [Image #1]");
    t.send("\x03");
    t.wait_until("an empty input", |s| !s.contains("› see"));
    attach(&t, "› [Image #1]");
    // What Ctrl+C cleared is the latest of them.
    t.send(up);
    t.wait("› see [Image #1]");
    t.send("!");
    t.wait("› see [Image #1]!");
    t.send("\r");
    t.wait(&format!("[Image #1] {without}"));
    t.send("\r");
    answers(&t, 0);
}

/// Work with steps, slow enough to look at.
fn script_with_steps(e: &Env, list: Value) {
    let mut all = list.as_array().unwrap().clone();
    let common: Vec<Value> = serde_json::from_str(common::SCRIPT).unwrap();
    all.extend(common);
    std::fs::write(e.dir.path().join("script.json"), json!(all).to_string()).unwrap();
}
fn step(id: usize, status: &str, result: &str) -> Value {
    let id = format!("{{{{id {id}}}}}");
    json!({"name": "task_update", "arguments": {"id": id, "status": status, "result": result}})
}

#[test]
fn the_steps_of_the_work_stand_above_the_input() {
    let e = Env::new();
    // The model answers when everything was looked at.
    let release = |name: &str| std::fs::write(e.dir.path().join(name), "").unwrap();
    let titles = ["read the module", "한글 parser \u{1b}[2J바꾸기", "c", "d", "e", "f", "g", "h", "last one"];
    let new: Vec<Value> = titles.iter().map(|t| json!({"name": "task_create", "arguments": {"title": t}})).collect();
    script_with_steps(
        &e,
        json!([
            {"when": "big job", "step": 0, "tool_calls": new},
            {"when": "big job", "step": 1, "tool_calls": [step(1, "completed", "it has two parts"), step(2, "in_progress", "")]},
            {"when": "big job", "step": 2, "until": "half", "text": "Half of it is done."},
            {"when": "the rest", "step": 0, "tool_calls": (2..10).map(|i| step(i, "completed", "")).collect::<Vec<_>>()},
            {"when": "the rest", "step": 1, "until": "all", "text": "All of it is done."}
        ]),
    );
    e.daemon();
    let t = e.tui(&[]);
    t.wait("Ask for something");
    t.line("hello there");
    assert!(!t.wait("I heard you.").contains("✓"), "nothing about steps");
    t.line("big job");
    // Until the last line is there: a screen that is being drawn has only its upper part.
    let s = t.wait_until("the steps", |s| s.contains("▸ 한글 parser 바꾸기") && s.contains("Shift+Tab"));
    let rows: Vec<&str> = s.lines().collect();
    let at = |what: &str| rows.iter().rposition(|r| r.contains(what)).unwrap_or_else(|| panic!("no {what} in {s}"));
    assert!(
        at("✓ read the module") < at("▸ 한글") && at("▸ 한글") < at("· c") && at("· f") < at("… 3 more · 1/9 done")
    );
    assert!(at("… 3 more") < at("Esc interrupts") && at("Esc interrupts") < at("Ask for something"), "{s}");
    assert!(!s.contains("last one") && !s.contains("task_create") && s.contains("Shift+Tab"), "{s}");
    // Little room goes to the input and the mode.
    t.resize(60, 9);
    t.wait_until("fewer steps", |s| s.contains("▸ 한글") && !s.contains("· d") && s.contains("Shift+Tab"));
    t.resize(60, 7);
    t.wait_until("no steps", |s| !s.contains("▸ 한글") && s.contains("Shift+Tab"));
    t.resize(100, 30);
    t.wait("▸ 한글");
    t.send("half a sentence\x14");
    t.wait_until("hidden", |s| {
        s.contains("Steps are hidden") && !s.contains("▸ 한글") && s.contains("› half a sentence")
    });
    release("half");
    t.wait("Half of it is done.");
    t.send("\x14");
    // They are not done, so they stay, also for who opens the session again.
    t.wait("▸ 한글");
    t.send("\x03");
    t.line("/steps");
    let s = t.wait("it has two parts");
    assert!(s.contains("· last one"), "{s}");
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let other = Tui::spawn(&e.home(), &e.work(), &["attach", &id], 100, 40);
    let s = other.wait("▸ 한글 parser 바꾸기");
    assert!(s.contains("✓ read the module") && s.contains("1/9 done"), "{s}");
    assert!(s.contains("Half of it is done.") && !s.contains("task_"), "{s}");

    t.wait("Ask for something");
    t.line("the rest");
    for t in [&t, &other] {
        t.wait("✓ last one");
    }
    release("all");
    for t in [&t, &other] {
        let s = t.wait("8 of 8 steps done");
        assert!(s.contains("All of it is done."), "{s}");
        t.wait_until("the list is gone", |s| !s.contains("✓ last one"));
    }
    // Work without steps shows none again.
    t.line("hello again");
    let s = other.wait_until("an answer", |s| s.matches("I heard you.").count() > 1);
    assert_eq!(s.matches("steps done").count(), 1, "{s}");
}

#[test]
fn hidden_steps_stay_hidden_and_going_back_brings_steps_back() {
    let e = Env::new();
    script_with_steps(
        &e,
        json!([
            {"when": "part one", "step": 0, "tool_calls": [{"name": "task_create", "arguments": {"title": "alpha"}},
                {"name": "task_create", "arguments": {"title": "beta"}}]},
            {"when": "part one", "step": 1, "tool_calls": [step(1, "in_progress", "")]},
            {"when": "part two", "step": 0, "tool_calls": [step(1, "completed", ""), step(2, "in_progress", "")]},
            {"when": "part", "text": "So far."}
        ]),
    );
    e.daemon();
    let t = e.tui(&[]);
    let input = |t: &Tui| t.wait_until("idle", |s| !s.contains("Esc interrupts") && s.contains("Ask for something"));
    input(&t);
    t.line("part one");
    t.wait("▸ alpha");
    t.wait("So far.");
    input(&t);
    t.line("part two");
    t.wait("▸ beta");
    input(&t);
    t.line("/rewind");
    t.wait("Go back to just before which prompt?");
    t.send("\r");
    t.wait("› Conversation only");
    t.send("\r");
    t.wait("Back to before: part two");
    let s = t.wait_until("the state before", |s| s.contains("▸ alpha") && s.contains("· beta"));
    assert!(!s.contains("▸ beta"), "{s}");
    // Looking at something else for a moment is the same visit.
    t.send("\x03\x14");
    t.wait("Steps are hidden");
    t.send("\x12");
    t.wait("part two");
    t.wait("type to filter");
    t.send("\x1b");
    let s = t.wait_until("the input", |s| !s.contains("type to filter") && s.contains("Ask for something"));
    assert!(!s.contains("▸ alpha"), "{s}");
    t.line("/clear");
    t.wait_until("an empty conversation", |s| s.contains("Ask for something") && !s.contains("So far."));
    t.line("/steps");
    t.wait("No steps were noted");
}

#[cfg(unix)]
#[test]
fn the_program_of_the_status_line_is_told_the_steps() {
    let e = Env::new();
    script_with_steps(
        &e,
        json!([
            {"when": "job", "step": 0, "tool_calls": [{"name": "task_create", "arguments": {"title": "alpha"}},
                {"name": "task_create", "arguments": {"title": "beta"}}]},
            {"when": "job", "step": 1, "tool_calls": [step(1, "completed", "")]},
            {"when": "job", "text": "So far."}
        ]),
    );
    let script = e.dir.path().join("line.sh");
    std::fs::write(&script, "grep -o '\"steps\":{[^}]*}' || echo no steps yet").unwrap();
    let t = e.tui(&[]);
    t.wait("/help lists commands");
    t.line(&format!("/statusline command sh '{}'", script.display()));
    t.wait("no steps yet");
    t.line("job");
    t.wait(r#""steps":{"done":1,"total":2,"current":"beta"}"#);
}

/// Whoever knew where the launcher waits for a request could make one.
#[cfg(unix)]
#[test]
fn programs_of_the_agent_do_not_learn_of_the_launcher() {
    let e = Env::new();
    let f = e.home().join("config/settings.json");
    let to = |name: &str| format!("env > '{}'", e.dir.path().join(name).display());
    let call = |tool: &str, args: Value| json!({"name": tool, "arguments": args});
    let argv = |name: &str| json!(["-c", to(name)]);
    let calls = json!([
        call("exec", json!({"program": "sh", "args": argv("exec")})),
        call("shell", json!({"command": to("shell").replace('>', "| tee")})),
        call("process_start", json!({"program": "sh", "args": argv("background")})),
        call("terminal", json!({"program": "sh", "args": argv("terminal")})),
        call(
            "monitor_create",
            json!({"name": "m", "check": {"type": "command", "command": ["sh", "-c", to("monitor")]}})
        ),
    ]);
    let search = call("tool_search", json!({"query": "process_start terminal monitor_create"}));
    let script = json!([
        {"when": "go", "step": 0, "tool_calls": [search]},
        {"when": "go", "step": 1, "tool_calls": calls},
        {"when": "go", "step": 2, "text": "done {{last}}"},
        {"when": "", "text": "ok"}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    v["permissions"] = json!({"defaultMode": "auto", "allow": ["Bash", "monitor_create"]});
    v["hooks"] = json!({"UserPromptSubmit": [{"hooks": [{"type": "command", "command": to("hook")}]}]});
    v["healix"]["mcp"] = json!({"m": {"command": ["sh", "-c", to("mcp")]}});
    std::fs::write(&f, v.to_string()).unwrap();
    // Those of a person do.
    let own = |args: &[&str]| {
        let mut c = e.cmd(args);
        for n in ["NODE", "LAUNCHER", "REQUEST", "GLOBAL", "TASK"] {
            c.env(format!("HEALIX_NPM_{n}"), "not-for-the-agent");
        }
        let o = c.env("OTHER", "for-everybody").output().unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8(o.stdout).unwrap()
    };
    own(&["daemon", "start"]);
    let said = own(&["run", "go"]);
    e.ok(&["monitor", "run", "m"]);
    for name in ["exec", "shell", "background", "terminal", "monitor", "hook", "mcp"] {
        let env = wait(&format!("{name} ({said})"), || {
            std::fs::read_to_string(e.dir.path().join(name)).ok().filter(|s| s.contains("HEALIX_AGENT_CHILD=1"))
        });
        assert!(env.contains("for-everybody") && !env.contains("HEALIX_NPM_"), "{name}: {env}");
    }
}

#[test]
fn streaming_json_keeps_one_record_per_line_and_one_run_summary() {
    let e = Env::new();
    let answer = "한 줄\nsecond line";
    std::fs::write(e.dir.path().join("script.json"), json!([{"when":"","text":answer}]).to_string()).unwrap();
    let plain = e.json(&["--standalone", "run", "hello"]);
    assert_eq!(plain["result"], answer);
    for (flags, summary) in [
        (vec!["--standalone", "run", "--stream", "--json", "hello"], true),
        (vec!["--standalone", "run", "--stream", "hello"], false),
    ] {
        let out = e.ok(&flags);
        let mut records: Vec<Value> = out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        if summary {
            let result = records.pop().unwrap();
            assert_eq!(result["kind"], "run.result");
            assert_eq!(result["result"], answer);
            assert_eq!(result["state"], "completed");
            assert_eq!(result["declined"], false);
            assert_eq!(result["task"], records.last().unwrap()["task"]);
        }
        assert_eq!(records.last().unwrap()["kind"], "task.completed");
        assert!(records.iter().all(|r| r["seq"].is_number()));
        assert_eq!(records.iter().filter(|r| r["kind"] == "task.completed").count(), 1);
    }
}

#[test]
fn streaming_json_preserves_a_decline_and_its_exit_code() {
    let e = Env::new();
    let out = e.run(&["--standalone", "--json", "run", "--stream", "메모"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(!out.stderr.is_empty());
    assert!(!e.work().join("메모.txt").exists());
    let lines = String::from_utf8(out.stdout).unwrap();
    let records: Vec<Value> = lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let last = records.last().unwrap();
    assert_eq!(last["kind"], "run.result");
    assert_eq!(last["declined"], true);
}

#[test]
fn a_refused_prompt_returns_to_the_editor() {
    let e = Env::with("[limits]\nmax_queued_tasks=0");
    let mut t = e.tui(&["--standalone"]);
    t.wait("/help lists commands");
    t.line("keep this draft");
    t.wait("tasks are already waiting");
    t.wait("› keep this draft");
    t.send("\x15");
    t.line("/exit");
    t.exit_code();
}

#[cfg(unix)]
#[test]
fn a_refused_picture_is_still_attached_on_retry() {
    let e = Env::with("[limits]\nmax_queued_tasks=0");
    let (clip, path) = clipboard(&e);
    let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 8, 0, 0, 0, 9]].concat();
    std::fs::write(clip.join("content"), png).unwrap();
    std::fs::write(clip.join("kind"), "picture").unwrap();
    let mut t = with_clipboard(&e, &path, false, &["--standalone"]);
    t.wait("/help lists commands");
    t.send("recover \x16");
    t.wait_until("read", |s| s.contains("› recover [Image #1]") && !s.contains("Reading the clipboard"));
    t.line("");
    t.wait("tasks are already waiting");
    t.wait("› recover [Image #1]");
    t.line("");
    let screen = t.wait_until("two attempts", |s| s.matches("tasks are already waiting").count() == 2);
    assert!(!screen.contains("without its picture"));
    t.send("\x15");
    t.line("/exit");
    t.exit_code();
}

#[test]
fn a_late_refusal_never_replaces_new_input() {
    let e = Env::with("[limits]\nmax_queued_tasks=0");
    e.daemon();
    let mut t = e.tui(&[]);
    t.wait("/help lists commands");
    let db = healix_storage::rusqlite::Connection::open(e.home().join("data/healix.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    t.line("first prompt");
    t.send("new input");
    t.wait("› new input");
    db.execute_batch("ROLLBACK").unwrap();
    let s = t.wait("Draft kept in input history");
    assert!(s.contains("› new input"), "{s}");
    t.send("\x1b[A");
    t.wait("› first prompt");
    t.send("\x1b[B");
    t.wait("› new input");
    t.send("\x15");
    t.line("/exit");
    t.exit_code();
}

#[test]
fn a_refused_command_keeps_its_original_mode() {
    let e = Env::with("[limits]\nmax_queued_tasks=0");
    let mut t = e.tui(&["--standalone"]);
    t.wait("/help lists commands");
    for (i, cmd) in ["/queue", "/bg", "/now"].iter().enumerate() {
        t.line(&format!("{cmd} keep this draft"));
        t.wait_until("refusal", |s| s.matches("tasks are already waiting").count() == i + 1);
        t.wait(&format!("› {cmd} keep this draft"));
        t.send("\x15");
    }
    t.line("/exit");
    t.exit_code();
}

#[test]
fn interrupt_approval_restores_the_draft() {
    let e = Env::new();
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 60);
    t.wait("asks before changes");
    t.line("메모 one");
    t.wait("› 1. Yes");
    t.send("\x1b[200~half a thought\x1b[201~\x03");
    t.wait_until("the draft without the choice", |s| s.contains("› half a thought") && !s.contains("1. Yes"));
    assert!(!e.work().join("메모.txt").exists());
}

#[test]
fn interrupt_approval_after_taking_control() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "s"]);
    let first = e.tui(&["attach", "s"]);
    first.wait("asks before changes");
    first.line("메모 one");
    first.wait("› 1. Yes");
    first.send("\x1b[200~first draft\x1b[201~");
    let second = e.tui(&["attach", "s"]);
    second.wait("Read-only");
    second.line("/control takeover");
    second.wait("› 1. Yes");
    first.wait("Another client took control");
    first.wait("(ro) first draft");
    second.send("\x03");
    second.wait_until("approval cancelled", |s| s.contains("cancelled by") && !s.contains("Approve?"));
    first.wait_until("draft after cancellation", |s| s.contains("cancelled by") && s.contains("(ro) first draft"));
    assert!(e.json(&["approval", "list"]).as_array().unwrap().is_empty());
    assert!(!e.work().join("메모.txt").exists());
}

#[test]
fn one_file_review_requires_a_fresh_confirmation() {
    let e = Env::new();
    e.daemon();
    let mut t = e.tui(&[]);
    t.wait("Ask for something");
    t.line("메모 one");
    t.wait("Approve?");
    t.answer("y");
    t.wait("메모.txt 파일을 만들었습니다.");
    t.wait_until("idle", |s| !s.contains("Esc interrupts") && s.contains("Ask for something"));
    t.line("/diff 메모.txt");
    t.wait("+안녕하세요");
    t.line("/undo 메모.txt");
    t.wait("Undo only");
    t.wait("› No");
    t.send("\r");
    t.wait("Nothing was changed.");
    t.wait("Ask for something");
    t.line("/exit");
    assert_eq!(t.exit_code(), 0);
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let v = e.json(&["session", "changes", &id, "--file", "메모.txt"]);
    assert_eq!(v[0]["can_undo"], true, "{v}");
    let file = e.work().join("메모.txt");
    for args in [&["--file", "absent.txt", "--yes"][..], &["--file", "메모.txt"], &["--file", "메모.txt", "--force"]]
    {
        let mut cmd = e.cmd(&["session", "undo", &id]);
        assert!(!cmd.args(args).output().unwrap().status.success());
        assert!(file.exists());
    }
    e.ok(&["session", "undo", &id, "--file", "메모.txt", "--yes"]);
    assert!(!file.exists());
    e.ok(&["session", "redo", &id]);
    assert!(file.exists());
}

#[test]
fn assigned_tokens_stay_out_of_requests_output_and_storage() {
    use std::fs;
    use std::sync::{Arc, Mutex};
    let e = Env::new();
    let secret = "fake987654";
    let names = ["API_TOKEN", "STRIPE_KEY", "ENCRYPTION_KEY", "DB_PASS", "PASSPHRASE", "TOKEN_GITHUB"];
    let file = names.iter().map(|n| format!("{n}={secret}\n")).collect::<String>();
    fs::write(e.work().join("sample.txt"), file).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let cfg = e.home().join("config/settings.json");
    let model = format!(
        "[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\nmax_retries=0\n"
    );
    fs::write(&cfg, healix_core::Config::convert_toml(&model, &cfg).unwrap().to_string()).unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let mut r = BufReader::new(&socket);
            let mut length = 0;
            for line in r.by_ref().lines() {
                let line = line.unwrap().to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(l) = line.strip_prefix("content-length:") {
                    length = l.trim().parse().unwrap();
                }
            }
            if length == 0 {
                break;
            }
            let mut body = vec![0; length];
            r.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            let tools = req["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
            log.lock().unwrap().push(req);
            let calls = [
                ("read", json!({"path":"sample.txt"})),
                ("grep", json!({"pattern":names.join("|"),"glob":"sample.txt"})),
                ("shell", json!({"command":"cat sample.txt"})),
            ];
            let msg = if let Some((name, args)) = calls.get(tools) {
                json!({"role":"assistant","tool_calls":[{"id":format!("id{tools}"),"type":"function","function":{"name":name,"arguments":args.to_string()}}]})
            } else {
                json!({"role":"assistant","content":"checked"})
            };
            let reply = json!({"choices":[{"message":msg,"finish_reason":"stop"}]}).to_string();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    e.daemon();
    let output = e.run(&["run", "--stream", "--json", "check sample"]);
    drop(std::net::TcpStream::connect(addr).unwrap());
    server.join().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let result: Value = serde_json::from_str(stdout.lines().last().unwrap_or("null")).unwrap();
    assert!(
        output.status.success() && result["result"] == "checked",
        "{result} {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let export = e.ok(&["session", "export", result["session"].as_str().unwrap()]);
    let requests = requests.lock().unwrap();
    let messages = requests
        .iter()
        .flat_map(|r| r["messages"].as_array().unwrap())
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].to_string())
        .collect::<Vec<_>>();
    let mut leaks = vec![];
    for (place, text) in [
        ("request", json!(*requests).to_string()),
        ("terminal", stdout),
        ("stderr", String::from_utf8_lossy(&output.stderr).into_owned()),
        ("export", export),
    ] {
        if text.contains(secret) {
            leaks.push(place.to_string());
        }
    }
    let data = e.home().join("data");
    let mut files = vec![data.join("healix.db"), data.join("healix.db-wal")];
    let mut dirs = vec![data];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                files.push(p);
            }
        }
    }
    assert!(files.len() > 2);
    for p in files {
        let bytes = fs::read(&p).unwrap();
        if bytes.windows(secret.len()).any(|w| w == secret.as_bytes()) {
            leaks.push(p.display().to_string());
        }
    }
    assert!(leaks.is_empty(), "{leaks:?}");
    assert!(messages.len() >= 3 && messages.iter().all(|m| m.contains("API_TOKEN=[REDACTED]")), "{messages:?}");
    for name in names {
        let expected = format!("{name}=[REDACTED]");
        assert!(messages.iter().all(|m| m.contains(&expected)), "{name} in {messages:?}");
    }
}
