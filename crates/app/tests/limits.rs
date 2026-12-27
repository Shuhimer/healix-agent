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
