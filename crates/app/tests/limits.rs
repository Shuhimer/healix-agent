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

#[test]
fn empty_answer_from_a_compatible_server_is_not_script_success() {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let e = Env::with(&format!(
        "[agent]\nauto_title=false\n[providers.local]\nkind='openai_compatible'\nbase_url='http://{}/v1'\nmodels=['test']",
        listener.local_addr().unwrap()
    ));
    let server = std::thread::spawn(move || {
        let mut s = BufReader::new(listener.accept().unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(s.read_line(&mut head).unwrap() > 0);
        }
        let len = head.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length: ")?.parse().ok()).unwrap();
        s.read_exact(&mut vec![0; len]).unwrap();
        let body = "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        write!(s.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    let out = e.run(&["--standalone", "--json", "run", "-m", "local/test", "hello"]);
    let task: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(task["steps"], 1, "{task}");
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(1), "{task}");
    assert_eq!(task["state"], "failed");
    assert_eq!(task["error"], "The model returned no answer.");
    assert_eq!(task["empty_answer"], true);
}

#[test]
fn empty_answer_preserves_tool_work_and_does_not_repeat_it() {
    let e = Env::with("[agent]\nauto_title=false");
    let script = json!([
        {"when":"nothing","text":"   "},
        {"step":0,"tool_calls":[{"name":"glob","arguments":{"pattern":"*"}}]},
        {"when":"short","step":1,"text":"OK"},
        {"step":1,"text":""}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    let run = |prompt: &str| e.run(&["--standalone", "run", prompt]);
    let plain = run("nothing");
    assert_eq!(plain.status.code(), Some(1), "{plain:?}");
    assert!(String::from_utf8_lossy(&plain.stderr).contains("The model returned no answer."));
    let tools = run("look");
    assert!(tools.status.success());
    assert!(String::from_utf8_lossy(&tools.stderr).contains("The model returned no final answer"), "{tools:?}");
    let task = e.json(&["--standalone", "run", "look"]);
    assert_eq!(task["steps"], 2);
    assert_eq!(task["result"], "");
    assert_eq!(task["empty_answer"], true);
    let stream = e.ok(&["--standalone", "run", "--stream", "--json", "look"]);
    let events: Vec<Value> = stream.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(events.iter().filter(|e| e["kind"] == "tool.started").count(), 1);
    assert!(events.iter().any(|e| e["kind"] == "task.completed" && e["payload"]["empty_answer"] == true));
    assert_eq!(events.last().unwrap()["empty_answer"], true);
    let short = e.json(&["--standalone", "run", "short"]);
    assert_eq!(short["result"], "OK");
    assert_ne!(short["empty_answer"], true);
}
