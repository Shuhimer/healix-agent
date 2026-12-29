//! Waiting for a receipt is separate from waiting for a model.
mod common;
use common::*;
use healix_storage::rusqlite::Connection;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn a_blocked_writer_reports_one_receipt_before_the_lock_clears() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "check"]);
    let db = Connection::open(e.home().join("data/healix.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut run = e
        .cmd(&["--json", "run", "--session", "check", "private prompt"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let err = run.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let lines = std::thread::spawn(move || {
        for line in BufReader::new(err).lines() {
            tx.send(line.unwrap()).unwrap();
        }
    });
    let note = rx.recv_timeout(Duration::from_secs(7));
    db.execute_batch("ROLLBACK").unwrap();
    let out = run.wait_with_output().unwrap();
    lines.join().unwrap();
    let note = note.expect("no feedback while SQLite was locked");
    assert!(note.contains("Waiting") && note.contains("task show tsk_") && !note.contains("private prompt"), "{note}");
    assert!(out.status.success());
    let task: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task["state"], "completed");
    assert!(note.contains(task["task"].as_str().unwrap()), "{note}");
    assert!(!rx.iter().any(|line| line.contains("Waiting")));
    let attachments: i64 = db
        .query_row("SELECT count(*) FROM session_events WHERE kind IN ('client.attached','client.detached')", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(attachments, 0);
    assert_eq!(e.json(&["task", "list"]).as_array().unwrap().len(), 1);
}
