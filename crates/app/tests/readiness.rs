//! Local readiness is specific to the job. Diagnostics must never start a daemon.
mod common;
use common::*;
use serde_json::{Value, json};

fn empty() -> Env {
    let e = Env::new();
    std::fs::write(e.home().join("config/settings.json"), "{}").unwrap();
    e
}

fn check(e: &Env, purpose: &str, expected: bool) {
    let o = e.run(&["doctor", "--for", purpose, "--json"]);
    let report: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["for"], purpose);
    assert_eq!(report["ok"], expected, "{report}");
    assert_eq!(o.status.code(), Some(if expected { 0 } else { 1 }));
}

#[test]
fn readiness_depends_on_the_requested_job() {
    let e = empty();
    let general = e.json(&["doctor"]);
    assert_eq!(general["ok"], true);
    assert!(general.get("for").is_none());
    for purpose in ["coding", "web", "monitoring", "daemon"] {
        check(&e, purpose, false);
    }
    e.daemon();
    check(&e, "monitoring", true);
    check(&e, "daemon", true);
    check(&e, "web", false);
    check(&e, "coding", false);
    let configured = Env::new();
    check(&configured, "coding", true);
    assert_eq!(configured.run(&["doctor", "--for", "other"]).status.code(), Some(2));
}

#[test]
fn missing_model_leaves_no_empty_sessions() {
    let e = empty();
    for daemon in [false, true] {
        if daemon {
            e.daemon();
        }
        for _ in 0..2 {
            let o = if daemon { e.run(&["run", "hello"]) } else { e.run(&["--standalone", "run", "hello"]) };
            assert_eq!(o.status.code(), Some(1), "{o:?}");
            assert!(String::from_utf8_lossy(&o.stderr).contains("healix init"));
        }
        assert_eq!(e.json(&["session", "list", "--all"]), json!([]));
    }
    e.ok(&["session", "create", "manual"]);
    assert_eq!(e.json(&["session", "list"])[0]["name"], "manual");
}

#[test]
fn run_checks_the_servers_model_instead_of_the_callers_file() {
    let e = Env::new();
    e.daemon();
    std::fs::write(e.home().join("config/settings.json"), "{}").unwrap();
    assert_eq!(e.json(&["run", "hello"])["state"], "completed");
}

#[test]
fn web_readiness_reports_the_daemon_listener() {
    let e = Env::with("[web]\nenabled=true\nport=0");
    check(&e, "web", false);
    e.daemon();
    check(&e, "web", true);
}
