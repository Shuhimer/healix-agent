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

fn sandbox_check(e: &Env, enabled: bool, optional: bool) {
    let config = e.home().join("config/settings.json");
    let input = json!({"sandbox":{"enabled":enabled,"failIfUnavailable":!optional}});
    std::fs::write(&config, input.to_string()).unwrap();
    let host = healix_platform::sandbox::support();
    let expected = enabled && host.is_ok();
    let o = e.run(&["doctor", "--for", "sandbox", "--json"]);
    assert_eq!(o.status.code(), Some(if expected { 0 } else { 1 }), "{o:?}");
    let r: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["for"], "sandbox");
    assert_eq!(r["ok"], expected, "{r}");
    let check = |name| r["checks"].as_array().unwrap().iter().find(|c| c["check"] == name).unwrap();
    let effective = check("sandbox");
    let platform = check("sandbox support");
    assert_eq!(platform["available"], host.is_ok());
    assert_eq!(platform["status"], if host.is_ok() { "ok" } else { "fail" });
    if let Ok(s) = host {
        assert_eq!(platform["means"], s.means);
        assert_eq!(platform["signals"], s.signals);
        assert_eq!(platform["devices"], s.devices);
    } else {
        assert!(platform["detail"].as_str().unwrap().contains("Linux"));
        assert!(platform.get("means").is_none());
    }
    let state = if !enabled {
        "off"
    } else if expected {
        "on"
    } else if optional {
        "without"
    } else {
        "refused"
    };
    assert_eq!(effective["state"], state);
    assert_eq!(effective["status"] == "fail", !expected);
    assert_eq!(std::fs::read_to_string(config).unwrap(), input.to_string());
}

#[test]
fn sandbox_readiness_distinguishes_local_support_from_enforcement() {
    let e = empty();
    sandbox_check(&e, false, false);
    sandbox_check(&e, true, false);
    sandbox_check(&e, true, true);
}

#[test]
fn ordinary_doctor_points_to_the_probe_without_requiring_a_sandbox() {
    let e = Env::with("[language]\ninterface='ko'");
    let report = e.json(&["doctor"]);
    let checks = report["checks"].as_array().unwrap();
    assert!(!checks.iter().any(|c| c["check"] == "sandbox support"));
    let off = checks.iter().find(|c| c["check"] == "sandbox").unwrap();
    assert_eq!(off["status"], "info");
    assert!(off["detail"].as_str().unwrap().contains("doctor --for sandbox"));
    let ko = e.ok(&["doctor"]);
    assert!(ko.contains("doctor --for sandbox") && ko.contains("샌드박스"), "{ko}");
}

#[test]
fn continuity_missing_model_explains_recovery_in_korean() {
    let e = empty();
    std::fs::write(e.home().join("config/settings.json"), r#"{"healix":{"language":{"interface":"ko"}}}"#).unwrap();
    for daemon in [false, true] {
        if daemon {
            e.daemon();
        }
        let o = e.run(&["run", "hello"]);
        let why = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(1));
        assert!(why.contains("모델이 없습니다") && why.contains("healix init"), "{why}");
        let o = e.run(&["--json", "run", "hello"]);
        assert!(String::from_utf8_lossy(&o.stdout).contains("No usable model"));
    }
}
