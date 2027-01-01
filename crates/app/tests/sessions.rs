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
    c.line("y");
    let s = c.wait("› 1. Yes");
    assert!(s.contains("3. No") && !e.work().join("메모.txt").exists(), "{s}");
    c.answer("y");
    c.wait("파일을 만들었습니다.");
    // It is still there as what it was.
    c.wait_until("the draft", |s| s.contains("› y"));
    c.send("\x15");
    assert_eq!(std::fs::read_to_string(e.work().join("메모.txt")).unwrap(), "안녕하세요\n");

    c.line("ask me");
    // The call is shown before the question is open.
    c.wait("› 1. red");
    c.send("\x1b[B");
    c.wait("› 2. blue");
    c.answer("");
    c.wait("You said:");
    assert!(c.screen().contains("blue"));

    c.line("slow work");
    c.wait("Esc interrupts");
    c.send("\x03");
    c.wait("■");
    c.wait_until("the end", |s| !s.contains("Esc interrupts"));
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
    // The model knows that this was no decision of a person.
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_string();
    let log = e.ok(&["session", "export", &id]);
    assert!(log.contains("NOT APPROVED: nobody can approve") && !log.contains("DENIED by the operator"), "{log}");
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
    a.wait("? keys");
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
    assert_eq!(e.json(&["config", "show"])["healix"]["execution"]["timeout_secs"], 77);
    for (k, v) in [("policy.profile", "god"), ("permissions.defaultMode", "god"), ("permissions.deny", "[\"Bash(x\"]")]
    {
        assert_eq!(e.run(&["config", "set", k, v]).status.code(), Some(1), "{k}");
    }
    e.ok(&["config", "set", "permissions.defaultMode", "plan"]);
    e.ok(&["config", "set", "permissions.allow", r#"["Bash(npm run *)"]"#]);
    let v = e.json(&["config", "show"]);
    assert_eq!(
        (&v["healix"]["policy"]["plan"], &v["healix"]["policy"]["profile"], &v["permissions"]["allow"][0]),
        (&json!(true), &json!("read_only"), &json!("Bash(npm run *)"))
    );
    let v = e.json(&["session", "create", "p"]);
    assert_eq!((&v["planning"], &v["permission_after"]), (&json!(true), &json!("read_only")), "no more than before");
    for told in [e.ok(&["config", "validate"]), e.json(&["doctor"]).to_string()] {
        assert!(told.contains("healix.policy.plan"), "{told}");
    }
    // Nor with a profile from before, which this mode overrode.
    e.ok(&["config", "set", "healix.policy.profile", "autonomous"]);
    assert_eq!(e.json(&["config", "show"])["healix"]["policy"]["profile"], "read_only");
    e.ok(&["config", "set", "healix.policy.plan", "true"]);
    assert_eq!(e.json(&["config", "show"])["healix"]["policy"]["profile"], "autonomous");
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
        let v = &e.json(&["config", "show"])["healix"];
        let p = &v["providers"][provider];
        assert_eq!((v["model"]["provider"].as_str(), p["kind"].as_str()), (Some(provider), Some(kind)));
        assert_eq!(p["api_key"].as_str(), key);
    }
    let ask = ["init", "--yes", "--force", "--provider", "openai", "--model", "m", "--policy", "plan"];
    assert!(e.ok(&ask).contains("begin with planning"));
    let v = &e.json(&["config", "show"])["healix"]["policy"];
    assert_eq!((&v["profile"], &v["plan"]), (&json!("interactive"), &json!(true)));
    // Only reading is not the same as planning, which a person can end.
    let ask = ["init", "--yes", "--force", "--provider", "openai", "--model", "m", "--policy", "read-only"];
    e.ok(&ask);
    let v = &e.json(&["config", "show"])["healix"]["policy"];
    assert_eq!((&v["profile"], &v["plan"]), (&json!("read_only"), &json!(false)));
    let b = e.dir.path().join("b.db");
    e.ok(&["data", "backup", &b.to_string_lossy()]);
    e.ok(&["data", "restore", &b.to_string_lossy()]);
    e.ok(&["data", "check"]);
}

#[test]
fn settings_are_taken_over_from_claude_code_and_from_before() {
    let e = Env::new();
    let theirs = e.dir.path().join("theirs.json");
    std::fs::write(
        &theirs,
        r#"{"model": "opus", "permissions": {"deny": ["Read(./.env)"]}, "env": {"A": "1", "X_API_KEY": "raw-value"}, "theme": "x"}"#,
    )
    .unwrap();
    let v = e.json(&["config", "import", &theirs.to_string_lossy()]);
    assert_eq!(v["left_out"].as_array().unwrap().len(), 3, "{v}");
    assert!(std::path::Path::new(v["kept"].as_str().unwrap()).exists());
    let f = e.home().join("config/settings.json");
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains("Read(./.env)") && !text.contains("raw-value"), "{text}");
    e.ok(&["config", "validate"]);

    // Where it comes from, a yes to a plan leads to work.
    let plan = e.dir.path().join("plan.json");
    std::fs::write(&plan, r#"{"permissions": {"defaultMode": "plan"}}"#).unwrap();
    let import = ["config", "import", &*plan.to_string_lossy()];
    let policy = || e.json(&["config", "show"])["healix"]["policy"].clone();
    assert!(e.ok(&import).contains("begin with planning"));
    assert_eq!((&policy()["plan"], &policy()["profile"]), (&json!(true), &json!("interactive")));
    // It was here already and may mean that nothing is ever changed.
    e.ok(&["config", "set", "healix.policy.plan", "null"]);
    assert_eq!(policy()["profile"], "read_only");
    assert!(!e.ok(&import).contains("begin with planning"));
    assert_eq!(policy()["profile"], "read_only");

    // Only a file of the old format: its policy is not dropped silently.
    std::fs::remove_file(&f).unwrap();
    std::fs::write(f.with_file_name("config.toml"), "version = 2\n[policy]\nprofile = 'read_only'\n").unwrap();
    let o = e.run(&["config", "show"]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("config import"));
    e.ok(&["config", "import"]);
    assert_eq!(e.json(&["config", "show"])["healix"]["policy"]["profile"], "read_only");
}

/// The launcher of the npm package is played by a script.
#[cfg(unix)]
#[test]
fn updates_are_found_and_requested() {
    let e = Env::new();
    let launcher = e.dir.path().join("launcher.sh");
    let version = |v: &str| std::fs::write(&launcher, format!("test \"$HEALIX_NPM_TASK\" = view && echo {v}")).unwrap();
    let request = e.dir.path().join("request.json");
    let run = |args: &[&str], more: &[(&str, &str)]| {
        let mut c = e.cmd(args);
        c.env("HEALIX_NPM_NODE", "/bin/sh").env("HEALIX_NPM_LAUNCHER", &launcher).env("HEALIX_NPM_REQUEST", &request);
        c.env("HEALIX_NPM_GLOBAL", "1")
            .env_remove("CI")
            .env_remove("DISABLE_AUTOUPDATER")
            .env_remove("DISABLE_UPDATES")
            .envs(more.iter().copied());
        let o = c.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        (o.status.code(), text)
    };
    version("99.0.0");
    let (code, t) = run(&["update", "--check"], &[]);
    assert!(code == Some(0) && t.contains("99.0.0") && !request.exists(), "{t}");
    assert!(run(&["doctor"], &[]).1.contains("99.0.0 is available"));
    assert_eq!(run(&["update"], &[("DISABLE_UPDATES", "1")]).0, Some(1));
    assert_eq!(run(&["update"], &[("HEALIX_AGENT_CHILD", "1")]).0, Some(1), "not for the agent");
    assert_eq!(run(&["update"], &[("HEALIX_NPM_GLOBAL", "0")]).0, Some(1));
    assert!(!request.exists());
    assert_eq!(run(&["update"], &[]).0, Some(0));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
    assert_eq!((&v["version"], &v["wait"]), (&json!("99.0.0"), &json!(true)));
    std::fs::remove_file(&request).unwrap();
    for v in ["0.0.1", "--registry=http://x"] {
        version(v);
        run(&["update"], &[]);
        assert!(!request.exists(), "{v}");
    }
    // A daemon without a service is started again without one.
    version("99.0.0");
    e.daemon();
    // The new program looks whether anything is in progress then.
    let then = |more: &[(&str, &str)]| {
        let (code, t) = run(&["update"], more);
        assert_eq!(code, Some(0), "{t}");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
        std::fs::remove_file(&request).unwrap();
        (v["then"].clone(), t.contains("daemon restart"))
    };
    assert_eq!(then(&[]), (json!(["daemon", "replace"]), false));
    assert_eq!(then(&[("DISABLE_AUTOUPDATER", "1")]), (json!(null), true));
    assert_eq!(run(&["--json", "update"], &[]).0, Some(0));
    let asked = std::fs::read_to_string(&request).unwrap();
    std::fs::remove_file(&request).unwrap();
    assert!(asked.contains(r#""then":["--json","daemon","replace"]"#), "{asked}");
    let (code, t) = run(&["update", "--restart"], &[]);
    assert_eq!(code, Some(0), "{t}");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
    assert_eq!(v["then"], json!(["daemon", "start"]));
    assert!(!e.run(&["daemon", "status"]).status.success());
    assert_eq!(e.run(&["update"]).status.code(), Some(2), "not installed with npm");
}

#[cfg(unix)]
#[test]
fn a_new_version_is_installed_after_the_work() {
    let e = Env::new();
    e.ok(&["config", "set", "updates.mode", "auto"]);
    let launcher = e.dir.path().join("launcher.sh");
    std::fs::write(&launcher, "echo 99.0.0").unwrap();
    let request = e.dir.path().join("request.json");
    let open = || {
        Tui::spawn_with(&e.home(), &e.work(), &[], 100, 30, |c| {
            c.env("HEALIX_NPM_NODE", "/bin/sh");
            c.env("HEALIX_NPM_LAUNCHER", &launcher);
            c.env("HEALIX_NPM_REQUEST", &request);
            c.env("HEALIX_NPM_GLOBAL", "1");
            for v in ["CI", "DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
                c.env_remove(v);
            }
        })
    };
    let state = e.home().join("data/update.json");
    let mut t = open();
    t.wait("›");
    wait("the version is known", || std::fs::read_to_string(&state).ok().filter(|s| s.contains("99.0.0")));
    assert!(!request.exists(), "nothing happens during the work");
    t.line("/exit");
    t.exit_code();
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
    assert_eq!(v, json!({"version": "99.0.0", "wait": false}));
    std::fs::remove_file(&request).unwrap();

    // It did not help, and is not tried again at once.
    let mut t = open();
    t.wait("installing it did not work");
    t.wait("›");
    t.line("/exit");
    t.exit_code();
    assert!(!request.exists());

    e.ok(&["config", "set", "env.DISABLE_AUTOUPDATER", "1"]);
    std::fs::remove_file(&state).unwrap();
    let mut t = open();
    t.wait("›");
    t.line("/exit");
    t.exit_code();
    assert!(!state.exists() && !request.exists());
}

#[test]
fn text_during_work_goes_where_it_is_sent() {
    let e = Env::new();
    e.daemon();
    // Tall enough that nothing which is counted scrolls away.
    let mut c = Tui::spawn(&e.home(), &e.work(), &[], 100, 60);
    c.wait("›");
    c.line("slow work");
    c.wait("Working on it.");
    c.line("side note");
    c.wait("Reaches the agent at its next step");
    c.line("/queue the queued one");
    c.wait("Queued behind the current task");
    c.line("/branch in a copy");
    c.wait("Runs in session");
    // One answer for both, then the queued one.
    c.wait("Both are done.");
    c.wait("› the queued one");
    c.wait("Hello! I heard you.");
    let tasks = e.json(&["task", "list"]);
    let find = |p: &str| tasks.as_array().unwrap().iter().find(|t| t["prompt"] == p).cloned().unwrap();
    let first = find("slow work");
    assert_eq!(find("side note")["result"], format!("joined task {}", first["id"].as_str().unwrap()));
    assert_eq!(
        (&first["result"], &find("the queued one")["result"]),
        (&json!("Both are done."), &json!("Hello! I heard you."))
    );
    let v = e.json(&["session", "list"]);
    assert_eq!(v.as_array().unwrap().len(), 2, "{v}");

    c.line("slow work again");
    c.wait_until("the second start", |s| s.matches("Working on it.").count() == 2);
    c.line("/now what is urgent");
    c.wait_until("the urgent answer", |s| s.matches("Hello! I heard you.").count() == 2);
    c.send("\x02d");
    c.exit_code();
}

#[test]
fn earlier_sessions_are_continued_and_tidied() {
    let e = Env::new();
    e.daemon();
    for (name, prompt) in [("first", "hello one"), ("second", "hello two")] {
        e.ok(&["session", "create", name, "--cwd", &e.work().to_string_lossy()]);
        e.ok(&["run", "--session", name, prompt]);
    }
    wait("the title", || Some(()).filter(|()| e.json(&["session", "show", "first"])["title"] == "A titled talk"));
    let list = |all: bool| {
        let v = e.json(if all { &["session", "list", "--all"] } else { &["session", "list"] });
        v.as_array().unwrap().iter().map(|s| s["title"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let c = Tui::spawn(&e.home(), &e.work(), &["resume"], 100, 60);
    c.wait("Enter opens");
    c.send("first");
    c.wait_until("only one", |s| s.contains("first — ") && !s.contains("second — "));
    c.send("\x12");
    c.wait("New title:");
    c.send("\x15");
    c.line("서버 점검 기록");
    c.wait("first — 서버 점검 기록");
    c.send("\x02");
    c.wait("Copied into a new session");
    assert!(list(false).iter().any(|t| t == "서버 점검 기록 (branch)"), "{:?}", list(false));
    c.send("\x15second");
    c.wait_until("the other", |s| s.contains("› second — "));
    // Anything but yes keeps it.
    c.send("\x04");
    c.wait("for good?");
    c.line("n");
    c.wait("Enter opens");
    assert_eq!(list(false).len(), 3);
    c.send("\x04");
    c.wait("for good?");
    c.line("y");
    c.wait("Deleted");
    assert_eq!(list(true).len(), 2);
    c.send("\x15first");
    c.wait_until("first again", |s| s.contains("› first — "));
    c.line("");
    c.wait("hello one");
    c.wait("local/first");
    c.line("/history");
    c.wait("Enter opens");
    c.send("\x1b");
    // The same conversation goes on: nothing of it is printed again.
    let s = c.wait_until("back", |s| !s.contains("Enter opens") && s.contains("asks before changes"));
    assert_eq!((s.matches("local/first").count(), s.matches("› hello one").count()), (1, 1), "{s}");

    let c = e.tui(&["--resume", "first"]);
    c.wait("hello one");
    assert_eq!(e.run(&["resume"]).status.code(), Some(2), "needs a terminal");
    e.ok(&["session", "rename", "first", "two", "words"]);
    assert_eq!(e.json(&["session", "show", "first"])["title"], "two words");
    e.ok(&["session", "rename", "first", "one"]);
    assert_eq!(e.json(&["session", "show", "one"])["title"], "two words");
}

#[cfg(unix)]
#[test]
fn the_memory_is_edited_in_an_editor() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "s", "--cwd", &e.work().to_string_lossy()]);
    for n in 0..5 {
        e.ok(&["run", "--session", "s", &format!("prompt {n}")]);
    }
    let editor = e.dir.path().join("editor.sh");
    std::fs::write(
        &editor,
        "#!/bin/sh\nsed -i.bak 's/MODEL SUMMARY/MY OWN WORDS/; s/5432/5433/' \"$1\"; rm -f \"$1.bak\"\n",
    )
    .unwrap();
    std::process::Command::new("chmod").arg("755").arg(&editor).status().unwrap();
    let c = Tui::spawn_with(&e.home(), &e.work(), &["attach", "s"], 100, 60, |c| c.env("EDITOR", &editor));
    c.wait("›");
    c.line("/compact edit");
    c.wait("Saved.");
    let v = e.json(&["session", "summary", "s"])["summary"].to_string();
    assert!(v.contains("MY OWN WORDS") && !v.contains("MODEL SUMMARY"), "{v}");
    c.wait("›");
    c.line("/memory add the port is 5432");
    c.wait("mem_");
    let m = e.json(&["memory", "search", "port"]);
    c.line(&format!("/memory edit {}", m[0]["id"].as_str().unwrap()));
    c.wait_until("saved twice", |s| s.matches("Saved.").count() == 2);
    assert_eq!(e.json(&["memory", "search", "port"])[0]["content"], "the port is 5433");
    let mut c = c;
    c.send("\x02d");
    c.exit_code();
    std::fs::write(e.dir.path().join("new.md"), "from a file").unwrap();
    e.ok(&["session", "summary", "s", "--set", &e.dir.path().join("new.md").to_string_lossy()]);
    assert_eq!(e.json(&["session", "summary", "s"])["summary"], "from a file");
}

#[test]
fn conversation_storage_defaults_to_files_and_can_go_back() {
    let e = Env::new();
    e.ok(&["run", "hello"]);
    let dir = e.home().join("data/sessions");
    let files = || std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(files(), 1);
    assert_eq!(e.json(&["data", "check"])["ok"], true);
    let inline = ["data", "transcripts", "inline"];
    let n = e.json(&inline)["converted"].as_u64().unwrap();
    assert!(n >= 2);
    assert_eq!(files(), 0);
    assert_eq!(e.json(&["data", "transcripts", "files"])["converted"], n);
    assert_eq!(files(), 1);
    e.daemon();
    assert!(!e.run(&inline).status.success());
    assert_eq!(files(), 1);
}

#[test]
fn long_results_are_whole_in_scripts_but_short_in_lists() {
    let e = Env::new();
    let answer = json!({"글": "하나".repeat(180_000)}).to_string();
    std::fs::write(e.dir.path().join("script.json"), json!([{"text":answer}]).to_string()).unwrap();
    let run = e.json(&["--standalone", "run", "report"]);
    let id = run["task"].as_str().unwrap();
    let whole = |s: &str| {
        assert_eq!(s.len(), answer.len());
        assert!(s == answer);
    };
    whole(run["result"].as_str().unwrap());
    assert_eq!(run["result_truncated"], false);
    for command in ["show", "wait"] {
        let v = e.json(&["--standalone", "task", command, id]);
        assert_eq!(v["result_truncated"], false);
        whole(v["result"].as_str().unwrap());
    }
    let list = e.json(&["--standalone", "task", "list"]);
    assert_eq!(list[0]["result_truncated"], true);
    assert!(list[0]["result"].as_str().unwrap().len() < 4100);
    let plain = e.ok(&["--standalone", "run", "report"]);
    whole(plain.trim_end());
    let lines = e.ok(&["--standalone", "run", "--stream", "--json", "report"]);
    let summary: serde_json::Value = serde_json::from_str(lines.lines().last().unwrap()).unwrap();
    assert_eq!(summary["kind"], "run.result");
    assert_eq!(summary["result_truncated"], false);
    whole(summary["result"].as_str().unwrap());
}

#[test]
fn list_sessions_filters_before_the_limit() {
    let e = Env::new();
    e.ok(&["session", "create", "한글"]);
    e.ok(&["session", "create", "other"]);
    let list = e.json(&["session", "list", "--limit", "1", "--cwd", ".", "--search", "한"]);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["name"], "한글");
    assert_eq!(e.json(&["session", "list", "--running"]), json!([]));
}

#[test]
fn closed_stdout_preserves_daemon_status() {
    let e = Env::new();
    for running in [false, true] {
        if running {
            e.daemon();
        }
        for args in [&["daemon", "status"][..], &["daemon", "status", "--json"]] {
            let expected = e.run(args);
            assert_eq!(expected.status.success(), running);
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let out = e.cmd(args).stdout(writer).output().unwrap();
            assert_eq!(out.status.code(), expected.status.code(), "{out:?}");
            assert_eq!(out.stderr, expected.stderr, "{out:?}");
        }
    }
}

#[test]
fn transcript_checks_are_scriptable_and_do_not_create_missing_files() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "review"]);
    e.ok(&["run", "--session", "review", "hello"]);
    assert_eq!(e.json(&["session", "check", "review"])["ok"], true);
    let file = std::fs::read_dir(e.home().join("data/sessions")).unwrap().next().unwrap().unwrap().path();
    let saved = file.with_extension("saved");
    std::fs::rename(&file, &saved).unwrap();
    for action in ["check", "recover"] {
        let o = e.run(&["--json", "session", action, "review"]);
        assert_eq!(o.status.code(), Some(1));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["issue"], "transcript_missing");
        assert!(!file.exists());
    }
    std::fs::rename(&saved, &file).unwrap();
    assert_eq!(e.json(&["session", "recover", "review"])["ok"], true);
}
