//! Hours in minutes: work, monitors, clients that come and go, and a daemon
//! that is killed now and then. `cargo xtask soak --seconds 3600` for longer.
mod common;
use common::*;
use serde_json::Value;
use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn pid(e: &Env) -> String {
    e.json(&["daemon", "status"])["pid"].to_string()
}

#[test]
#[ignore = "long; run `cargo xtask soak`"]
fn soak() {
    let secs: u64 = std::env::var("HEALIX_SOAK_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    // A daemon that lives a few seconds cannot show a leak.
    let killing = std::env::var("HEALIX_SOAK_KILLS").as_deref() != Ok("0");
    let e = Env::with("[limits]\nmax_sessions = 100\n");
    e.daemon();
    let log = e.dir.path().join("app.log");
    std::fs::write(&log, "").unwrap();
    e.ok(&[
        "monitor",
        "add",
        "log",
        "--log",
        log.to_str().unwrap(),
        "--interval",
        "1s",
        "--on-event",
        "record",
        "--cooldown",
        "1h",
    ]);
    for n in 0..20 {
        e.ok(&[
            "monitor",
            "add",
            &format!("dead{n}"),
            "--tcp",
            "127.0.0.1:1",
            "--interval",
            "1s",
            "--on-event",
            "record",
        ]);
    }
    e.ok(&["schedule", "add", "tick", "--every", "5s", "--prompt", "hello"]);
    for n in 0..10 {
        e.ok(&["session", "create", &format!("s{n}")]);
    }
    let rss = || e.json(&["daemon", "status"])["resources"]["daemon"]["rss_mb"].as_f64().unwrap_or(0.0);
    let start = Instant::now();
    let (mut sent, mut kills, mut lines) = (BTreeMap::new(), 0u32, 0u32);
    let (mut early, mut late) = (0.0f64, 0.0f64);
    let mut round = 0u32;
    while start.elapsed() < Duration::from_secs(secs) {
        round += 1;
        for n in 0..5 {
            let s = format!("s{}", (round + n) % 10);
            let t = e.json(&["run", "--session", &s, "--background", &format!("round {round} job {n}")]);
            sent.insert(t["id"].as_str().unwrap().to_string(), ());
        }
        lines += 1;
        // A letter per line, because numbers do not distinguish events.
        let mark: String = lines.to_string().chars().map(|c| (b'a' + c as u8 - b'0') as char).collect();
        // Appended, as programs do: an emptied file is rightly read again from its start.
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        std::io::Write::write_all(&mut f, format!("event {mark}\n").as_bytes()).unwrap();
        // A watcher that leaves without a word.
        let mut w = e
            .cmd(&["attach", "s1", "--readonly", "--follow"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        w.kill().unwrap();
        w.wait().unwrap();
        if killing && round.is_multiple_of(15) {
            let p = pid(&e);
            let kill = if cfg!(windows) { vec!["taskkill", "/F", "/PID", &p] } else { vec!["kill", "-9", &p] };
            assert!(Command::new(kill[0]).args(&kill[1..]).output().unwrap().status.success());
            kills += 1;
            wait("gone", || (!e.run(&["daemon", "status"]).status.success()).then_some(()));
            // Three crashes within ten minutes would rightly lead to safe mode.
            if kills.is_multiple_of(2) {
                e.ok(&["daemon", "start"]);
                e.ok(&["daemon", "restart"]);
            } else {
                e.ok(&["daemon", "start"]);
            }
        }
        let m = rss();
        if start.elapsed() < Duration::from_secs(secs / 4) { early = early.max(m) } else { late = late.max(m) }
    }
    // Every accepted task ran to its end, and none twice.
    let tasks = wait("all tasks end", || {
        let t = e.json(&["task", "list", "--limit", "10000"]);
        let t: Vec<Value> = t.as_array().unwrap().iter().filter(|t| t["origin"] == "operator").cloned().collect();
        t.iter().all(|t| ["completed", "interrupted", "failed"].contains(&t["state"].as_str().unwrap())).then_some(t)
    });
    assert_eq!(tasks.len(), sent.len());
    let done = tasks.iter().filter(|t| t["state"] == "completed").count();
    // Each line is an event of its own, or counted where a flood is summed up.
    let mut seen = (0, 0);
    let end = Instant::now() + Duration::from_secs(20);
    while seen.0 + seen.1 < u64::from(lines) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(300));
        let l = e.json(&["monitor", "logs", "log", "--limit", "5000"]);
        let events = l.as_array().unwrap().iter().filter(|e| e["kind"] == "line").count() as u64;
        seen = (events, e.json(&["monitor", "show", "log"])["state"]["summed_up_total"].as_u64().unwrap_or(0));
    }
    println!(
        "measured: {}s, {round} rounds, {} tasks ({done} completed), {kills} kills, {lines} log lines -> {} events and {} summed up, resident memory {early:.0} MiB in the first quarter, {late:.0} MiB later",
        start.elapsed().as_secs(),
        tasks.len(),
        seen.0,
        seen.1
    );
    assert_eq!(seen.0 + seen.1, u64::from(lines));
    assert_eq!(done, tasks.len(), "{:?}", tasks.iter().filter(|t| t["state"] != "completed").collect::<Vec<_>>());
    assert!(late < early * 1.5 + 20.0, "memory grew from {early} to {late} MiB");
}
