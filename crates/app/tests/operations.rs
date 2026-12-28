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
