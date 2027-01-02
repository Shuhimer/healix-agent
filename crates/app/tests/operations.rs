//! Operations through the real executable and its daemon.
mod common;
use common::*;
use serde_json::{Value, json};
use std::process::Command;
use std::time::{Duration, Instant};

fn list(e: &Env, args: &[&str]) -> Vec<Value> {
    e.json(args).as_array().cloned().unwrap_or_default()
}

/// End the daemon the hard way.
fn kill(e: &Env) {
    let pid = e.json(&["daemon", "status"])["pid"].as_u64().expect("pid").to_string();
    let ok = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).output()
    } else {
        Command::new("kill").args(["-9", &pid]).output()
    };
    assert!(ok.unwrap().status.success());
    wait("the daemon is gone", || (!e.run(&["daemon", "status"]).status.success()).then_some(()));
}

#[test]
fn a_probe_asks_only_whether_the_daemon_lives() {
    let e = Env::new();
    assert!(e.run(&["daemon", "start"]).status.success());
    let v = e.json(&["daemon", "status"]);
    assert_eq!((&v["running"], &v["healthy"]), (&json!(true), &json!(true)), "{v}");
    let report: serde_json::Value = serde_json::from_slice(&e.run(&["--json", "doctor"]).stdout).unwrap();
    assert!(
        report["checks"].as_array().unwrap().iter().any(|row| row["check"] == "writer" && row["pending_outcomes"] == 0)
    );
    assert_eq!(v["storage"]["pending_outcomes"], 0);
    assert_eq!(v["storage"]["oldest_pending_ms"], 0);
    assert_eq!(v["storage"]["recovery_required"], 0);
    assert!(v["storage"]["pressure"].is_string());
    assert!(v["storage"]["max_write_wait_us"].is_u64());
    let v = e.json(&["daemon", "status", "--alive"]);
    assert_eq!((&v["running"], v["pid"].is_u64()), (&json!(true), true), "{v}");
    assert!(v["healthy"].is_null() && v["resources"].is_null(), "nothing else was looked at: {v}");
    kill(&e);
    assert!(!e.run(&["daemon", "status", "--alive"]).status.success());
}

/// What a killed daemon leaves for a moment is no other daemon.
#[test]
fn a_daemon_waits_for_the_lock_of_one_that_is_gone() {
    let e = Env::new();
    let lock = e.home().join("data/daemon.lock");
    let take = || healix_platform::sys::FileLock::acquire(&lock).unwrap().expect("nobody has it");
    let left = take();
    let ends = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        drop(left);
    });
    e.daemon();
    ends.join().unwrap();
    // One that answers is refused at once.
    let start = Instant::now();
    let o = e.run(&["daemon", "run"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("another daemon already uses"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    e.ok(&["daemon", "stop"]);
    // Whoever keeps it is not pushed aside.
    let _kept = take();
    let o = e.run(&["daemon", "start"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("another daemon already uses"), "{err}");
}

#[test]
fn monitoring_survives_a_killed_daemon_and_ends_in_a_report() {
    let e = Env::new();
    let flag = e.dir.path().join("flag");
    let log = e.dir.path().join("앱.log");
    std::fs::write(&flag, "").unwrap();
    std::fs::write(&log, "").unwrap();
    // Defined without a daemon, run by the daemon.
    e.ok(&[
        "monitor",
        "add",
        "파일",
        "--log",
        log.to_str().unwrap(),
        "--interval",
        "1",
        "--filter",
        "ERROR",
        "--on-event",
        "incident",
        "--severity",
        "P1",
        "--service",
        "shop",
    ]);
    e.daemon();
    wait("first check", || list(&e, &["monitor", "list"]).into_iter().find(|m| m["health"] == "ok"));
    std::fs::write(&log, "ERROR payment 1 failed\n").unwrap();
    let i = wait("incident", || list(&e, &["incident", "list"]).pop());
    assert_eq!((i["severity"].as_str(), i["service"].as_str()), (Some("P1"), Some("shop")));
    let id = i["id"].as_str().unwrap();
    e.ok(&["incident", "acknowledge", id]);
    kill(&e);
    std::fs::write(&log, "ERROR payment 1 failed\nERROR 한글 while down\n").unwrap();
    e.daemon();
    wait("event from the gap", || {
        list(&e, &["monitor", "logs", "파일"])
            .into_iter()
            .find(|v| v["message"].as_str().unwrap().contains("while down"))
    });
    e.ok(&["incident", "resolve", id, "--note", "restarted", "--cause", "bad card reader"]);
    let v = e.json(&["incident", "show", id]);
    assert_eq!((v["status"].as_str(), v["root_cause"].as_str()), (Some("resolved"), Some("bad card reader")));
    let md = e.ok(&["report", "daily", "--language", "ko"]);
    assert!(md.starts_with("# 일간") && md.contains("ERROR payment"), "{md}");
    let shown = e.ok(&["report", "incident", id]);
    assert!(shown.contains("bad card reader"), "{shown}");
    e.ok(&["monitor", "disable", "파일"]);
    assert_eq!(list(&e, &["monitor", "list"])[0]["health"], "disabled");
    e.ok(&["monitor", "remove", "파일"]);
    assert!(!e.run(&["monitor", "show", "파일"]).status.success());
}

#[test]
fn scheduled_prompts_and_investigations_are_ordinary_sessions() {
    let e = Env::new();
    e.daemon();
    e.ok(&["schedule", "add", "greet", "--every", "1h", "--prompt", "인사해 줘", "--cwd", e.work().to_str().unwrap()]);
    e.ok(&["schedule", "run", "greet"]);
    let r = wait("run", || list(&e, &["schedule", "history", "greet"]).into_iter().find(|r| r["status"] != "running"));
    assert_eq!(r["status"], "completed", "{r}");
    let s = list(&e, &["session", "list"]);
    assert!(s.iter().any(|s| s["name"] == "schedule-greet" && s["profile"] != "autonomous"), "{s:?}");
    e.ok(&["incident", "create", "API errors", "--severity", "P2", "--service", "api"]);
    let id = list(&e, &["incident", "list"])[0]["id"].as_str().unwrap().to_string();
    e.ok(&["incident", "investigate", &id]);
    let i = wait("findings", || {
        Some(e.json(&["incident", "show", &id])).filter(|i| i["timeline"].to_string().contains("\"findings\""))
    });
    assert_eq!(i["status"], "investigating");
    let session = i["session_id"].as_str().unwrap();
    assert!(e.ok(&["session", "export", session]).contains("I heard you"));
}

fn project(e: &Env, v: &Value) {
    let workspace = v["workspace"].as_str().expect("a session folder");
    assert_eq!(std::fs::canonicalize(workspace).unwrap(), e.work().canonicalize().unwrap(), "{v}");
}

#[test]
fn local_schedule_runs_in_the_clients_project() {
    let e = Env::new();
    e.daemon();
    let added = e.ok(&["schedule", "add", "here", "--at", "1s", "--prompt", "hello"]);
    let session =
        wait("scheduled session", || list(&e, &["session", "list"]).into_iter().find(|s| s["name"] == "schedule-here"));
    project(&e, &session);
    for text in [added, e.ok(&["schedule", "list"]), e.ok(&["schedule", "show", "here"])] {
        assert!(text.contains("작업 dir"), "{text}");
    }
    std::fs::create_dir(e.work().join("nested")).unwrap();
    let add = e.json(&["schedule", "add", "relative", "--every", "1h", "--prompt", "hello", "-C", "nested"]);
    let folder = add["spec"]["action"]["cwd"].as_str().unwrap();
    assert!(std::path::Path::new(folder).is_absolute(), "{add}");
    assert_eq!(std::fs::canonicalize(folder).unwrap(), e.work().join("nested").canonicalize().unwrap());
    assert_eq!(e.json(&["schedule", "show", "relative"])["cwd"], folder);
    assert_eq!(list(&e, &["schedule", "list"]).iter().find(|s| s["name"] == "relative").unwrap()["cwd"], folder);
    e.ok(&["session", "create", "bound", "-C", "nested"]);
    let bound = e.json(&[
        "schedule",
        "add",
        "named",
        "--every",
        "1h",
        "--prompt",
        "hello",
        "--session",
        "bound",
        "-C",
        "elsewhere",
    ]);
    assert_eq!(std::fs::canonicalize(bound["cwd"].as_str().unwrap()).unwrap(), std::fs::canonicalize(folder).unwrap());
    assert!(bound["spec"]["action"]["cwd"].is_null());
}

#[test]
fn local_monitor_can_choose_an_investigation_folder() {
    let e = Env::new();
    std::fs::create_dir(e.work().join("sub")).unwrap();
    let m = e.json(&["--standalone", "monitor", "add", "cpu", "--resources", "--on-event", "investigate", "-C", "sub"]);
    let folder = std::path::Path::new(m["investigation_cwd"].as_str().unwrap());
    assert!(folder.is_absolute());
    assert_eq!(folder.canonicalize().unwrap(), e.work().join("sub").canonicalize().unwrap());
    assert!(m["spec"]["check"]["cwd"].is_null());
}

#[test]
fn local_monitor_investigates_in_the_clients_project() {
    let e = Env::new();
    e.daemon();
    let added = e.ok(&[
        "monitor",
        "add",
        "broken",
        "--on-event",
        "investigate",
        "--interval",
        "2s",
        "--failures",
        "1",
        "--command",
        BIN,
        "no-such-option",
    ]);
    let session = wait("incident session", || {
        let incident = list(&e, &["incident", "list"]).pop()?;
        let id = e.json(&["incident", "show", incident["id"].as_str()?])["session_id"].as_str()?.to_owned();
        Some(e.json(&["session", "show", &id]))
    });
    project(&e, &session);
    assert!(added.contains("작업 dir"), "{added}");
}

#[test]
fn local_schedule_reports_denied_actions_without_retry() {
    let e = Env::with("[policy]\ndeny_paths=['**/메모.txt']");
    e.daemon();
    e.ok(&[
        "schedule",
        "add",
        "no",
        "--every",
        "1h",
        "--prompt",
        "메모",
        "--retries",
        "1",
        "-C",
        e.work().to_str().unwrap(),
    ]);
    e.ok(&["schedule", "run", "no"]);
    let r = wait("run", || list(&e, &["schedule", "history", "no"]).into_iter().find(|r| r["status"] != "running"));
    assert_eq!(r["status"], "completed", "{r}");
    assert_eq!(r["attempt"], 1);
    assert!(!e.work().join("메모.txt").exists());
    let s = &list(&e, &["schedule", "list"])[0];
    assert_eq!(s["last_status"], "completed", "{s}");
    assert!(s["last_error"].is_null());
    assert_eq!(s["last_denied_count"], 1, "{s}");
    assert_eq!(r["denied_count"], 1, "{r}");
    for args in [&["schedule", "list"][..], &["schedule", "history", "no"], &["schedule", "show", "no"]] {
        let text = e.ok(args);
        assert!(text.to_ascii_lowercase().contains("denied") && text.contains('1'), "{text}");
    }
}

#[test]
fn definitions_from_files_and_wrong_use() {
    let e = Env::new();
    e.daemon();
    let f = e.dir.path().join("m.json");
    let spec = json!({"name": "disk", "check": {"type": "resources", "disk": 100.0}, "interval_secs": 60});
    std::fs::write(&f, spec.to_string()).unwrap();
    e.ok(&["monitor", "add", "disk", "--spec", f.to_str().unwrap()]);
    assert_eq!(e.json(&["monitor", "run", "disk"])["ok"], true);
    for bad in [
        &["monitor", "show", "none"][..],
        &["schedule", "add", "x", "--cron", "99 * * * *", "--report", "daily"],
        &["incident", "resolve", "nope"],
    ] {
        let o = e.run(bad);
        assert!(!o.status.success() && !o.stderr.is_empty(), "{bad:?}");
    }
}

#[test]
fn repeated_crashes_lead_to_safe_mode() {
    let e = Env::with("[daemon]\nsafe_mode_after = 2\n");
    for _ in 0..2 {
        e.daemon();
        let pid = e.json(&["daemon", "status"])["pid"].to_string();
        let k = if cfg!(windows) { vec!["taskkill", "/F", "/PID", &pid] } else { vec!["kill", "-9", &pid] };
        assert!(std::process::Command::new(k[0]).args(&k[1..]).output().unwrap().status.success());
        wait("gone", || (e.run(&["daemon", "status"]).status.code() == Some(4)).then_some(()));
    }
    e.daemon();
    // It answers, says what is wrong and starts nothing.
    let o = e.run(&["--json", "daemon", "status"]);
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((&v["safe_mode"], &v["healthy"]), (&true.into(), &false.into()), "{v}");
    e.ok(&["daemon", "status", "--alive"]);
    e.ok(&["session", "create", "s"]);
    let o = e.run(&["run", "--session", "s", "--background", "hello"]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("safe mode"));
    // An orderly restart is the way out.
    e.ok(&["daemon", "restart"]);
    let t = e.json(&["run", "--session", "s", "--background", "hello"]);
    e.wait_task(t["id"].as_str().unwrap(), "completed");
}

#[test]
fn repeated_crashes_preserve_receipts_and_committed_transcript_bytes() {
    use std::io::Write;
    let e = Env::with("[agent]\nauto_title=false");
    let answer = "로그 복구".repeat(600);
    std::fs::write(e.dir.path().join("script.json"), json!([{"when":"","text":answer}]).to_string()).unwrap();
    e.daemon();
    e.ok(&["session", "create", "recovery"]);
    let submit = |prompt: &str| {
        let run = e.json(&["run", "--session", "recovery", prompt]);
        assert_eq!(run["result"], answer);
        run["task"].as_str().unwrap().to_owned()
    };
    let mut receipts = vec![submit("first-request")];
    let dir = e.home().join("data/sessions");
    let file = std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .unwrap();
    for prompt in ["second-request", "third-request"] {
        kill(&e);
        let lock = e.home().join("data/daemon.lock");
        let guard = wait("exclusive access after exit", || healix_platform::sys::FileLock::acquire(&lock).unwrap());
        let before = std::fs::read(&file).unwrap();
        assert!(before.ends_with(b"\n"));
        // Simulate power loss after an incomplete UTF-8 append, before SQLite commit.
        let mut writer = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        writer.write_all(b"{\"partial\":\"\xea\xb0").unwrap();
        writer.sync_all().unwrap();
        drop(writer);
        drop(guard);
        e.daemon();
        for id in &receipts {
            let task = e.json(&["task", "show", id]);
            assert_eq!(task["state"], "completed");
            assert_eq!(task["result"], answer);
            assert_eq!(task["result_truncated"], false);
        }
        receipts.push(submit(prompt));
        let after = std::fs::read(&file).unwrap();
        assert!(after.starts_with(&before) && after.len() > before.len());
        assert!(after.ends_with(b"\n"));
        for line in std::str::from_utf8(&after).unwrap().lines() {
            let _: Value = serde_json::from_str(line).unwrap();
        }
        assert_eq!(list(&e, &["task", "list"]).len(), receipts.len());
    }
    // The export also names the current objective outside the transcript.
    let history = e.json(&["session", "export", "recovery"]);
    let messages = history["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 6);
    for (i, prompt) in ["first-request", "second-request", "third-request"].iter().enumerate() {
        assert_eq!(messages[2 * i]["role"], "user");
        assert_eq!(messages[2 * i]["text"], *prompt);
        assert_eq!(messages[2 * i + 1]["role"], "assistant");
        assert_eq!(messages[2 * i + 1]["text"], answer);
    }
}

#[test]
fn a_starting_daemon_waits_for_the_writer_before_claiming_readiness() {
    let e = Env::new();
    e.ok(&["session", "create", "before"]);
    let other = healix_storage::rusqlite::Connection::open(e.home().join("data/healix.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut child = e.cmd(&["daemon", "start"]).spawn().unwrap();
    let status = wait("the starting daemon", || {
        assert!(child.try_wait().unwrap().is_none());
        let out = e.run(&["--json", "daemon", "status", "--alive"]);
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        (value["starting"] == true).then_some((out.status, value))
    });
    assert!(!status.0.success());
    assert_eq!(status.1["running"], false);
    assert_eq!(status.1["ready"], false);
    other.execute_batch("ROLLBACK").unwrap();
    assert!(child.wait().unwrap().success());
    let v = e.json(&["daemon", "status"]);
    assert_eq!(v["ready"], true);
    assert_eq!(v["starting"], false);
    assert_eq!(v["healthy"], true);
}

// Run as a command in a temporary workspace, never in a normal test run.
#[test]
fn durable_child_probe() {
    if std::env::var_os("HEALIX_AGENT_CHILD").is_some() && std::path::Path::new("run-probe").exists() {
        std::fs::write("child-pid", std::process::id().to_string()).unwrap();
        for _ in 0..600 {
            if !std::path::Path::new("run-probe").exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn foreground_command_survives_killed_standalone() {
    interrupted_command(false);
}

#[test]
fn foreground_command_survives_killed_daemon() {
    interrupted_command(true);
}

fn interrupted_command(daemon: bool) {
    let e = Env::new();
    let helper = std::env::current_exe().unwrap();
    let script = json!([
        {"when":"probe","step":0,"tool_calls":[{"name":"exec","arguments":{
            "program":helper,"args":["--exact","durable_child_probe","DB_PASSWORD=fake-orphan-canary"]}}]},
        {"when":"","text":"Unexpected continuation"}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    std::fs::write(e.work().join("run-probe"), "").unwrap();
    e.ok(&["config", "set", "permissions.allow", r#"["exec"]"#]);
    let mut owner = if daemon {
        let owner = e.cmd(&["daemon", "run"]).spawn().unwrap();
        wait("ready", || e.run(&["daemon", "status"]).status.success().then_some(()));
        e.ok(&["run", "-C", e.work().to_str().unwrap(), "--background", "probe"]);
        owner
    } else {
        e.cmd(&["--standalone", "run", "probe"]).spawn().unwrap()
    };
    let pid: u32 = wait("child running", || {
        assert!(owner.try_wait().unwrap().is_none(), "owner exited early");
        std::fs::read_to_string(e.work().join("child-pid")).ok()?.parse().ok()
    });
    let identity = healix_platform::host::process_identity(pid).expect("child identity");
    let db = healix_storage::rusqlite::Connection::open(e.home().join("data/healix.db")).unwrap();
    let id: String = wait("command started", || {
        db.query_row("SELECT task_id FROM session_events WHERE kind='command.started'", [], |r| r.get(0)).ok()
    });
    owner.kill().unwrap();
    owner.wait().unwrap();
    if !daemon {
        // Move only the dead standalone owner's lease to its expiration.
        assert_eq!(db.execute("UPDATE locks SET expires_at='2000' WHERE resource LIKE 'session:%'", []).unwrap(), 1);
    }
    let alive = || healix_platform::host::process_identity(pid).as_ref() == Some(&identity);
    if cfg!(windows) {
        wait("Windows Job Object closed", || healix_platform::host::process_gone(pid).then_some(()));
    } else {
        assert!(alive(), "the child outlived its parent");
    }
    e.daemon();
    let t = e.wait_task(&id, "interrupted");
    assert_eq!(t["recovery"], "requires_verification");
    let c = &t["interrupted_commands"][0];
    assert_eq!(c["pid"], pid, "{t}");
    assert!(c["command"].as_str().unwrap().contains("operations"));
    assert!(c["command"].as_str().unwrap().contains("durable_child_probe"));
    assert!(!t.to_string().contains("fake-orphan-canary"));
    let shown = e.ok(&["task", "show", &id]);
    assert!(shown.contains(&pid.to_string()) && shown.contains("operations"), "{shown}");
    let stop = ["task", "stop-command", &id, c["id"].as_str().unwrap()];
    if cfg!(windows) {
        assert_ne!(c["state"], "running");
        assert!(!e.run(&stop).status.success());
    } else {
        assert_eq!(c["state"], "running");
        assert!(alive());
        assert!(!healix_platform::host::stop_verified(pid, "stale identity"));
        let origin = e.home().join("data/.command-origin");
        let original = std::fs::read(&origin).unwrap();
        std::fs::write(&origin, "0".repeat(64)).unwrap();
        assert_eq!(e.json(&["task", "show", &id])["interrupted_commands"][0]["state"], "unknown");
        assert!(!e.run(&stop).status.success());
        assert!(alive());
        std::fs::write(&origin, original).unwrap();
        assert!(!e.run(&["task", "stop-command", &id, "wrong"]).status.success());
        assert!(alive());
        e.ok(&stop);
        wait("explicit stop", || (!alive()).then_some(()));
        assert!(!e.run(&stop).status.success());
    }
    assert_eq!(e.json(&["task", "show", &id])["state"], "interrupted");
    assert_eq!(
        db.query_row("SELECT count(*) FROM tool_executions WHERE tool='exec'", [], |r| r.get::<_, u32>(0)).unwrap(),
        1
    );
}

#[cfg(unix)]
#[test]
fn shell_commands_survive_daemon_loss_across_exec() {
    for command in
        ["sleep 438; echo done", "python3 -c 'import time; time.sleep(438)'", "sleep 0.2; exec sleep 438", "sleep 438"]
    {
        let e = Env::new();
        let script = json!([
            {"when":"probe","step":0,"tool_calls":[{"name":"shell","arguments":{"command":command}}]},
            {"when":"","text":"Unexpected continuation"}
        ]);
        std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
        e.ok(&["config", "set", "permissions.allow", r#"["shell"]"#]);
        let mut owner = e.cmd(&["daemon", "run"]).spawn().unwrap();
        wait("ready", || e.run(&["daemon", "status"]).status.success().then_some(()));
        e.ok(&["run", "-C", e.work().to_str().unwrap(), "--background", "probe"]);
        let db = healix_storage::rusqlite::Connection::open(e.home().join("data/healix.db")).unwrap();
        if command.contains("exec sleep") {
            let approval: String = wait("explicit exec approval", || {
                db.query_row(
                    "SELECT json_extract(payload,'$.id') FROM session_events WHERE kind='approval.requested'",
                    [],
                    |r| r.get(0),
                )
                .ok()
            });
            e.ok(&["approval", "approve", &approval, "--yes"]);
        }
        let (task, pid): (String, u32) = wait(command, || {
            db.query_row(
                "SELECT task_id,json_extract(payload,'$.pid') FROM session_events WHERE kind='command.started'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
        });
        std::thread::sleep(Duration::from_millis(500));
        let identity = healix_platform::host::process_identity(pid).unwrap();
        owner.kill().unwrap();
        owner.wait().unwrap();
        e.daemon();
        let t = e.wait_task(&task, "interrupted");
        let c = &t["interrupted_commands"][0];
        let stopped = e.run(&["task", "stop-command", &task, c["id"].as_str().unwrap()]);
        if !stopped.status.success() {
            let _ = healix_platform::host::stop_verified(pid, &identity);
        }
        assert_eq!(c["pid"], pid);
        assert_eq!(c["state"], "running", "{command}, {identity}");
        assert!(stopped.status.success(), "{command}: {stopped:?}");
        wait("stopped", || healix_platform::host::process_identity(pid).is_none().then_some(()));
        assert!(!e.run(&["task", "stop-command", &task, c["id"].as_str().unwrap()]).status.success());
    }
}

#[cfg(unix)]
#[test]
fn a_background_shell_that_execs_can_still_be_identified() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let e = Env::new();
    e.ok(&["--standalone", "session", "create", "workspace"]);
    // Pause before exec so the database contains the original shell identity.
    let mut child = Command::new("/bin/sh")
        .args(["-c", "echo ready; read go; exec cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "ready");
    let pid = child.id();
    let identity = healix_platform::host::process_identity(pid).unwrap();
    let db = healix_storage::rusqlite::Connection::open(e.home().join("data/healix.db")).unwrap();
    for (id, saved) in [("own", identity.as_str()), ("stale", "123:other")] {
        db.execute(
            "INSERT INTO background_processes VALUES(?1,'workspace','cat',?2,?3,'running',NULL,'t',NULL)",
            healix_storage::rusqlite::params![id, pid, saved],
        )
        .unwrap();
    }
    writeln!(input, "go\nafter").unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "after");
    e.daemon();
    let state = |id: &str| {
        db.query_row("SELECT state FROM background_processes WHERE id=?1", [id], |r| r.get::<_, String>(0)).unwrap()
    };
    assert_eq!(state("stale"), "lost");
    assert_eq!(state("own"), "orphaned");
    drop(input);
    assert!(child.wait().unwrap().success());
    e.ok(&["daemon", "restart"]);
    assert_eq!(state("own"), "lost");
}
