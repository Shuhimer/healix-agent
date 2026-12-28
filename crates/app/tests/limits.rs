//! Exit status and machine-readable guardrails on the executable.
mod common;
use common::*;
use serde_json::{Value, json};

#[test]
fn limit_is_not_script_success_and_resume_keeps_the_task() {
    let e = Env::with("[agent]\nmax_steps=1\nauto_title=false");
    let script = json!([
        {"step":0,"tool_calls":[{"name":"glob","arguments":{"pattern":"*"}}]},
        {"step":1,"text":"progress"},{"step":2,"text":"done"}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    e.daemon();
    let o = e.run(&["--json", "run", "work"]);
    assert!(!o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["state"], "failed");
    assert_eq!(v["limit_kind"], "steps", "{v}");
    let id = v["task"].as_str().unwrap();
    assert!(!e.run(&["task", "wait", id]).status.success());
    e.ok(&["task", "resume", id]);
    let done = e.json(&["task", "wait", id]);
    assert_eq!(done["state"], "completed");
    assert_eq!(done["result"], "done");
    assert_eq!(done["id"], id);
}

#[test]
fn what_is_left_is_said_beside_the_answer() {
    let e = Env::with("[agent]\nauto_title=false");
    let script = json!([
        {"step":0,"tool_calls":[{"name":"task_create","arguments":{"title":"tests"}}]},
        {"step":1,"text":"The first part is done."},
        // Nobody can type into this session, so it is asked to compare.
        {"step":2,"text":"Everything is done."}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    e.daemon();
    let o = e.run(&["run", "work"]);
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert_eq!((o.status.code(), out.trim()), (Some(0), "Everything is done."), "{err}");
    assert!(err.contains("Still open: unfinished steps: 1"), "{err}");
    // The answer before the check is a remark on the way, in its place.
    let at = |t: &str| err.find(t).unwrap_or_else(|| panic!("{t}: {err}"));
    assert!(at("The first part is done.") < at("compares it with the request"), "{err}");
    let alone = e.run(&["--standalone", "run", "work"]);
    assert_eq!(String::from_utf8_lossy(&alone.stdout).trim(), "Everything is done.");
    let v = e.json(&["run", "work"]);
    assert_eq!((&v["state"], &v["open_approvals"]), (&json!("completed"), &json!(0)), "{v}");
    assert_eq!(v["unfinished_steps"], 1, "{v}");
    let id = v["task"].as_str().unwrap();
    assert!(e.ok(&["task", "show", id]).contains("Still open: unfinished steps: 1"));
}
