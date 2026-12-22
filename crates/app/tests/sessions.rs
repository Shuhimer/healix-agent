//! The daemon, command line and interactive client, as a person uses them.
mod common;
use common::*;
use serde_json::json;

#[test]
fn background_work_survives_detach_and_daemon_restart() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "백엔드"]);
    e.ok(&["session", "create", "ops", "--profile", "operations"]);
    let t = e.json(&["run", "--session", "백엔드", "--background", "slow work"]);
    let id = t["id"].as_str().unwrap();

    let mut c = e.tui(&["attach", "백엔드"]);
    c.wait("slow work");
    c.wait("Working on it.");
    c.send("\x02d");
    assert_eq!(c.exit_code(), 0);
    // ConPTY may deliver the last text after the program has ended.
    c.wait("Work continues in the background");
    assert_eq!(e.json(&["task", "show", id])["state"], "running");

    // A restart in the middle: the finished step is kept, the rest is redone.
    e.ok(&["daemon", "restart"]);
    let done = e.wait_task(id, "completed");
    assert_eq!(done["result"], "## Slow work is done");
    let c = e.tui(&["attach", "백엔드"]);
    let s = c.wait("Slow work is done");
    assert_eq!(s.matches("› slow work").count(), 1, "the prompt was not submitted again:\n{s}");
    // The other session was not touched.
    assert_eq!(e.json(&["session", "show", "ops"])["tasks_total"].as_u64().unwrap_or(0), 0);
}

#[test]
fn the_same_through_a_transport() {
    let e = Env::new();
    e.daemon();
    let home = e.home();
    let cmd = format!("'{}' --home '{}' bridge --stdio", BIN, home.display());
    e.ok(&["remote", "add", "far", "--command", &cmd, "--environment", "production"]);
    assert_eq!(e.json(&["remote", "test", "far"])["ok"], true);
    e.ok(&["-r", "far", "session", "create", "job", "--cwd", &e.work().to_string_lossy()]);
    let t = e.json(&["-r", "far", "run", "--session", "job", "--background", "slow work"]);
    let mut c = e.tui(&["attach", "-r", "far", "job"]);
    c.wait("far/job");
    c.wait("[PRODUCTION]");
    c.send("\x02d");
    c.exit_code();
    c.wait("attach --remote far job");
    e.wait_task(t["id"].as_str().unwrap(), "completed");
}

#[test]
fn conversation_with_approval_question_and_korean() {
    let e = Env::new();
    e.daemon();
    let mut c = e.tui(&[]);
    c.wait("›");
    c.line("메모 파일을 만들어줘");
    c.wait("Approve?");
    // Typing that began before the request is no answer to it.
    c.line("x");
    c.wait("Answer y");
    assert!(!e.work().join("메모.txt").exists());
    c.line("y");
    c.wait("파일을 만들었습니다.");
    assert_eq!(std::fs::read_to_string(e.work().join("메모.txt")).unwrap(), "안녕하세요\n");

    c.line("ask me");
    c.wait("Which color?");
    c.line("2");
    c.wait("You said:");
    assert!(c.screen().contains("blue"));

    c.line("slow work");
    c.wait("Ctrl+C interrupts");
    c.send("\x03");
    c.wait("■");
    c.wait("idle");
    // Unknown commands are explained, known ones work.
    c.line("/nonsense");
    c.wait("Unknown command /nonsense");
    c.line("/rename 이름");
    c.line("/session");
    c.wait("이름");
    c.resize(60, 20);
    c.line("hello");
    c.wait("I heard you.");
    c.send("\x04");
    assert_eq!(c.exit_code(), 0);
}

#[test]
fn standalone_and_scripted_use() {
    let e = Env::new();
    // Answers on standard output, everything else on standard error.
    let o = e.run(&["run", "hello"]);
    assert_eq!((String::from_utf8_lossy(&o.stdout).trim(), o.status.code()), ("Hello! I heard you.", Some(0)));
    let v = e.json(&["run", "hello"]);
    assert_eq!((v["state"].clone(), v["result"].clone()), (json!("completed"), json!("Hello! I heard you.")));
    // Nobody can approve, so the change is declined and reported.
    let o = e.run(&["run", "메모"]);
    assert_eq!(o.status.code(), Some(3), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!e.work().join("메모.txt").exists());
    let o = e.run(&["run", "--background", "hello"]);
    assert_eq!(o.status.code(), Some(4));
    assert_eq!(e.run(&["run", ""]).status.code(), Some(2));
    assert_eq!(e.run(&["session", "show", "nope"]).status.code(), Some(1));
    assert!(e.json(&["session", "list"]).as_array().is_some_and(|a| !a.is_empty()));

    let c = e.tui(&["--standalone"]);
    c.wait("standalone/");
    c.line("hello");
    c.wait("I heard you.");
}

#[test]
fn one_controller_many_watchers() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "s"]);
    let a = e.tui(&["attach", "s"]);
    a.wait("idle");
    let b = e.tui(&["attach", "s"]);
    b.wait("Read-only");
    b.line("hello");
    b.wait("You are only watching");
    a.line("hello");
    a.wait("I heard you.");
    b.wait("I heard you.");
    b.send("\x03");
    b.line("/control");
    b.wait("takeover");
    b.line("/control takeover");
    a.wait("Another client took control");
    b.line("hello again");
    a.wait("› hello again");
    assert_eq!(
        e.json(&["clients"])
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["name"].as_str().unwrap().contains("terminal"))
            .count(),
        2
    );
}

#[test]
fn configuration_and_diagnosis() {
    let e = Env::new();
    e.ok(&["config", "validate"]);
    e.ok(&["config", "set", "execution.timeout_secs", "77"]);
    assert_eq!(e.json(&["config", "show"])["execution"]["timeout_secs"], 77);
    let o = e.run(&["config", "set", "policy.profile", "god"]);
    assert_eq!(o.status.code(), Some(1));
    e.ok(&["config", "validate"]);
    assert_eq!(e.json(&["doctor", "--online"])["ok"], true);
    assert_eq!(e.json(&["provider", "test"])[0]["ok"], true);
    assert!(e.ok(&["completions", "powershell"]).contains("healix"));
    let o = e.run(&["init", "--yes", "--provider", "openai", "--model", "m"]);
    assert_eq!(o.status.code(), Some(2), "an existing configuration is kept");
    for (provider, kind, key) in [
        ("openai-compatible", "openai_compatible", None),
        ("openai", "openai", Some("env:OPENAI_API_KEY")),
        ("claude", "anthropic", Some("env:ANTHROPIC_API_KEY")),
    ] {
        let mut a = vec!["init", "--yes", "--force", "--provider", provider, "--language", "ko"];
        assert_eq!(e.run(&a).status.code(), Some(2), "{provider}: no model is guessed");
        a.extend(["--model", "m"]);
        if key.is_none() {
            assert_eq!(e.run(&a).status.code(), Some(2), "nor an address");
            a.extend(["--base-url", "http://localhost:8000/v1"]);
        }
        e.ok(&a);
        let v = e.json(&["config", "show"]);
        let p = &v["providers"][provider];
        assert_eq!((v["model"]["provider"].as_str(), p["kind"].as_str()), (Some(provider), Some(kind)));
        assert_eq!(p["api_key"].as_str(), key);
    }
    let b = e.dir.path().join("b.db");
    e.ok(&["data", "backup", &b.to_string_lossy()]);
    e.ok(&["data", "restore", &b.to_string_lossy()]);
    e.ok(&["data", "check"]);
}
