//! What people do besides prompting: updates, choosing sessions, their own
//! commands, servers for more tools, taking changes back.
mod common;
use common::*;
use serde_json::{Value, json};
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
    t.line("y");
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
