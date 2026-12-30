//! Model effort is a preference for this session, independent of permissions.
mod common;
use common::*;
use serde_json::json;

#[test]
fn effort_is_scoped_and_survives_a_restart() {
    let e = Env::new();
    e.daemon();
    let session = e.json(&["--effort", "xhigh", "session", "create", "deep"]);
    assert_eq!(session["effort"], "xhigh");
    assert_eq!(e.json(&["session", "create", "other"])["effort"], json!(null));
    let result = e.json(&["run", "--session", "deep", "--effort", "low", "hi"]);
    assert_eq!(result["state"], "completed");
    e.ok(&["daemon", "stop"]);
    e.daemon();
    assert_eq!(e.json(&["session", "show", "deep"])["effort"], "xhigh");
    assert_eq!(e.run(&["--effort", "unbounded", "run", "hi"]).status.code(), Some(2));
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2);
}

#[test]
fn picker_cancel_and_direct_choice_preserve_the_session() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "work"]);
    let t = Tui::spawn(&e.home(), &e.work(), &["attach", "work"], 100, 30);
    t.wait("›");
    t.line("/effort high");
    t.wait("Effort: high");
    t.line("/effort");
    t.wait("Enter apply");
    t.send("\x1b");
    t.wait("Shift+Tab");
    assert_eq!(e.json(&["session", "show", "work"])["effort"], "high");
    t.line("/effort");
    t.wait("Enter apply");
    t.send("\x1b[B");
    t.send("\r");
    wait("a choice in this session", || (e.json(&["session", "show", "work"])["effort"] == "xhigh").then_some(()));
    t.wait("Shift+Tab");
    t.line("/effort default");
    t.wait("Effort: default");
    assert_eq!(e.json(&["session", "show", "work"])["effort"], json!(null));
}
