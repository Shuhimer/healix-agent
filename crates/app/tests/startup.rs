//! Starting a terminal near active work must be a choice.
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::process::Stdio;

const NEW: &str = "Start a new session";
const DAEMON: &str = "Connected to local daemon";

fn work(e: &Env) {
    std::fs::write(
        e.dir.path().join("script.json"),
        json!([
            {"system":"You name conversations","text":"A running task"},
            {"when":"build the project","until":"ready","text":"done"},
            {"when":"","text":"idle answer"}
        ])
        .to_string(),
    )
    .unwrap();
    e.daemon();
    e.ok(&["session", "create", "active", "--cwd", &e.work().to_string_lossy()]);
    e.ok(&["run", "--background", "--session", "active", "build the project"]);
    wait("a running session", || (e.json(&["session", "show", "active"])["state"] == "running").then_some(()));
}

#[test]
fn a_visitor_does_not_take_control_or_send_a_prompt() {
    let e = Env::new();
    work(&e);
    let owner = e.tui(&["attach", "active"]);
    owner.wait("/help lists commands");
    let before = e.json(&["session", "show", "active"]);
    let controller = before["controller"].as_str().unwrap();
    let t = e.tui(&[]);
    let s = t.wait(NEW);
    for part in [DAEMON, "active", "running", "build the project", "ago", controller, "Other directories"] {
        assert!(s.contains(part), "{part}: {s}");
    }
    assert_eq!(before["clients"], e.json(&["session", "show", "active"])["clients"]);
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 1);
    t.send("\x1b[B\r");
    t.wait("Read-only");
    t.line("must not run");
    t.wait("You are only watching");
    assert_eq!(e.json(&["task", "list"]).as_array().unwrap().len(), 1);
    assert_eq!(e.json(&["session", "show", "active"])["controller"], controller);
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn a_new_session_is_the_default_and_explicit_options_skip_the_menu() {
    let e = Env::new();
    work(&e);
    let t = e.tui(&[]);
    t.wait(NEW);
    t.send("\r");
    t.wait("/help lists commands");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2);
    assert_eq!(e.json(&["session", "show", "active"])["controller"], Value::Null);
    for args in [["-m", "mock"], ["-C", "."], ["--permission", "read_only"]] {
        let direct = e.tui(&args);
        let s = direct.wait("/help lists commands");
        assert!(s.contains(DAEMON) && !s.contains(NEW), "{s}");
    }
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn no_daemon_or_no_local_work_goes_straight_to_chat() {
    let e = Env::new();
    {
        let t = e.tui(&[]);
        let s = t.wait("/help lists commands");
        assert!(s.contains("Standalone mode") && !s.contains(NEW), "{s}");
    }
    e.daemon();
    let t = e.tui(&[]);
    let s = t.wait("/help lists commands");
    assert!(s.contains(DAEMON) && !s.contains(NEW), "{s}");
}

#[test]
fn redirected_input_never_sees_the_picker() {
    let e = Env::new();
    work(&e);
    let mut p = e.cmd(&[]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(b"idle prompt").unwrap();
    let output = p.wait_with_output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success() && text.contains("idle answer") && !text.contains(NEW), "{text}");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2);
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn a_setting_can_disable_the_picker() {
    let e = Env::with("[execution]\non_start = 'new'");
    work(&e);
    let t = e.tui(&[]);
    let s = t.wait("/help lists commands");
    assert!(s.contains(DAEMON) && !s.contains(NEW), "{s}");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2);
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn a_question_in_another_directory_is_an_explicit_choice() {
    let e = Env::new();
    e.daemon();
    let away = e.dir.path().join("other");
    std::fs::create_dir(&away).unwrap();
    let ask = |name: &str, path: &std::path::Path| {
        e.ok(&["session", "create", name, "--cwd", &path.to_string_lossy()]);
        let t = e.tui(&["attach", name]);
        t.wait("/help lists commands");
        t.line("ask me");
        t.wait("Which color?");
        t
    };
    let _there = ask("elsewhere", &away);
    let other = e.tui(&[]);
    let s = other.wait("/help lists commands");
    assert!(s.contains(DAEMON) && !s.contains(NEW), "{s}");
    let _here = ask("nearby", &e.work());
    let mut t = e.tui(&[]);
    let s = t.wait(NEW);
    assert!(s.contains("waiting for input") && s.contains("nearby") && !s.contains("elsewhere"), "{s}");
    t.send("\x1b[B\x1b[B\r");
    t.wait("elsewhere");
    t.send("\x1b");
    assert_eq!(t.exit_code(), 0);
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 3);
}

#[test]
fn an_explicit_preference_preserves_automatic_continuation() {
    let e = Env::with("[execution]\nauto_resume_session = true");
    work(&e);
    let t = e.tui(&[]);
    let s = t.wait("/help lists commands");
    assert!(s.contains(DAEMON) && s.contains("local/active") && !s.contains(NEW), "{s}");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 1);
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn joining_keeps_the_selected_busy_behavior() {
    for (setting, message) in
        [("join", "Reaches the agent at its next step"), ("queue", "Queued behind the current task")]
    {
        let e = Env::with(&format!("[execution]\nwhile_busy = '{setting}'"));
        work(&e);
        let t = e.tui(&[]);
        t.wait(NEW);
        t.send("\x1b[B\r");
        t.wait("/help lists commands");
        t.line("please check this too");
        t.wait(message);
        assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 1);
        std::fs::write(e.dir.path().join("ready"), "").unwrap();
    }
}

#[test]
fn always_new_overrides_automatic_continuation() {
    let e = Env::with("[execution]\non_start = 'new'\nauto_resume_session = true");
    work(&e);
    let t = e.tui(&[]);
    let s = t.wait("/help lists commands");
    assert!(s.contains(DAEMON) && !s.contains(NEW) && !s.contains("local/active"), "{s}");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2);
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn an_empty_daemon_needs_no_choice() {
    let e = Env::new();
    e.daemon();
    assert_eq!(e.json(&["session", "list"]), json!([]));
    let t = e.tui(&[]);
    let s = t.wait("/help lists commands");
    assert!(s.contains(DAEMON) && !s.contains(NEW), "{s}");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 1);
}

#[test]
fn a_configured_dashboard_wins_over_the_startup_preference() {
    let e =
        Env::with("[dashboard]\nstartup_dashboard = true\n[execution]\non_start = 'new'\nauto_resume_session = true");
    work(&e);
    let t = e.tui(&[]);
    t.wait("1 Overview");
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 1);
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}

#[test]
fn auto_approve_requires_a_person_and_defaults_to_cancel() {
    let e = Env::new();
    let out = e.run(&["--auto-approve"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
    e.daemon();
    let owner = e.tui(&["--auto-approve"]);
    owner.wait("Review auto-approval");
    owner.send("\r").wait("/help lists commands");
    let list = e.json(&["session", "list"]);
    let id = list[0]["id"].as_str().unwrap();
    assert!(list[0]["auto_approve"].is_null());
    owner.line("/permissions auto-approve").wait("Review auto-approval");
    owner.answer("\x1b[B").wait("[AUTO 0]");
    let dash = e.tui(&["dashboard", "--view", "sessions"]);
    dash.wait("[AUTO 0]");
    let observer = e.tui(&["attach", id, "--readonly"]);
    observer.wait("[AUTO 0]");
    observer.line("/permissions").wait("No recent decisions");
    let status = observer.wait("Waiting for foreground work");
    assert!(!status.contains("› /permissions normal"), "{status}");
    observer.send("\x1b[Z").wait("You are only watching");
    observer
        .line("/permissions normal")
        .wait_until("both changes refused", |s| s.matches("You are only watching").count() == 2);
    let scope = &e.json(&["session", "show", id])["auto_approve"];
    assert_eq!(scope["minutes"], 0);
    assert_eq!(scope["cargo"], false);
    assert_eq!(scope["node"], false);
    owner.line("/permissions normal").wait("Auto-approval off");
    observer.wait_until("revocation", |s| !s.contains("[AUTO 0]"));
    assert!(e.json(&["session", "show", id])["auto_approve"].is_null());
}

#[test]
fn shift_tab_activates_without_submitting_a_draft_and_revokes_the_scope() {
    let e = Env::new();
    e.daemon();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_owned();
    let info = || e.json(&["session", "show", &id]);
    t.send("unfinished prompt").wait("unfinished prompt");
    t.send("\x1b[Z").wait("accepts edits");
    let screen =
        t.send("\x1b[Z").wait_until("automatic mode", |s| s.contains("[AUTO 0]") || s.contains("Review auto-approval"));
    assert_eq!(info()["accept_edits"], true);
    assert_eq!(info()["planning"], false);
    assert!(screen.contains("[AUTO 0]"), "{screen}");
    assert!(!screen.contains("Review auto-approval"));
    t.wait("› unfinished prompt");
    let scope = info()["auto_approve"].clone();
    assert_eq!(scope["minutes"], 0);
    assert_eq!(scope["cargo"], false);
    assert_eq!(scope["node"], false);
    t.send("\x1b[Z")
        .wait_until("revoked with draft intact", |s| s.contains("› unfinished prompt") && !s.contains("[AUTO 0]"));
    assert!(info()["auto_approve"].is_null());
    t.wait("planning (Shift+Tab)");
    assert_eq!(info()["planning"], true);
    t.send("\x1b[Z").wait("asks before changes");
    assert_eq!(info()["permission"], "interactive");
    assert_eq!(info()["accept_edits"], false);
    assert!(e.json(&["task", "list"]).as_array().unwrap().is_empty());
}

#[test]
fn permissions_offers_the_review_and_never_enables_on_enter_alone() {
    let e = Env::new();
    e.daemon();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    t.line("/permissions").wait("› /permissions auto-approve");
    t.send("\r").wait("› Cancel");
    t.send("\r").wait("Auto-approval unchanged.");
    assert!(e.json(&["session", "list"])[0]["auto_approve"].is_null());
    t.line("/permissions").wait("› /permissions auto-approve");
    t.send("\r").wait("› Cancel");
    t.answer("\x1b[B").wait("[AUTO 0]");
    t.line("/permissions").wait("› /permissions normal");
    t.send("\r").wait_until("revoked", |s| !s.contains("[AUTO 0]") && s.contains("asks before changes"));
    assert!(e.json(&["session", "list"])[0]["auto_approve"].is_null());
}

#[test]
fn requested_review_can_still_be_cancelled_while_accepting_edits() {
    let e = Env::new();
    e.daemon();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_owned();
    let info = || e.json(&["session", "show", &id]);
    t.send("\x1b[Z").wait("accepts edits");
    t.line("/permissions auto-approve").wait("Review auto-approval");
    t.wait("› Cancel");
    t.wait("Accept edits stays on");
    assert!(info()["auto_approve"].is_null());
    t.send("\x1b").wait("Auto-approval unchanged.");
    assert_eq!(info()["accept_edits"], true);
    assert!(info()["auto_approve"].is_null());
}

#[test]
fn prepared_shortcut_is_not_consent_and_applies_once() {
    let e = Env::new();
    e.daemon();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    let id = e.json(&["session", "list"])[0]["id"].as_str().unwrap().to_owned();
    let scope = || e.json(&["session", "show", &id])["auto_approve"].clone();
    t.send("\x1b[Z").wait("accepts edits");
    t.line("/permissions shortcut").wait("Prepare Shift+Tab");
    t.send("r").wait("Refuse requests that would ask");
    t.answer("\x1b[B").wait("Shortcut ready");
    assert!(scope().is_null());
    t.send("\x1b[Z").wait("[AUTO 0]");
    assert_eq!(scope()["reject"], true);
    assert_eq!(scope()["minutes"], 0);
    t.line("/permissions normal").wait("Auto-approval off");
    t.send("\x1b[Z").wait_until("next activation", |s| s.contains("[AUTO 0]") && scope()["reject"] == false);
}

#[test]
fn continuity_prefers_running_work_over_a_newer_finished_chat() {
    let e = Env::new();
    work(&e);
    e.ok(&["run", "hello"]);
    let t = e.tui(&["-c"]);
    let s = t.wait("/help lists commands");
    assert!(s.contains("local/active"), "{s}");
    std::fs::write(e.dir.path().join("ready"), "").unwrap();
}
