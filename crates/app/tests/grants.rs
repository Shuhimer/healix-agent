//! Approval in advance as a person sees it: the list, the keys, what was
//! typed, and the commands.
#![cfg(unix)]
mod common;
use common::*;
use serde_json::{Value, json};
use std::time::Duration;

fn sh(command: &str) -> Value {
    json!([{"name": "shell", "arguments": {"command": command}}])
}
fn propose(commands: &[&str]) -> Value {
    let one = |c: &&str| json!({"tool": "shell", "arguments": {"command": c}, "reason": format!("needed: {c}")});
    json!([{"name": "approval_propose", "arguments": {"calls": commands.iter().map(one).collect::<Vec<_>>()}}])
}
fn env(steps: Value, extra: &str) -> Env {
    let e = Env::with(extra);
    std::fs::write(e.dir.path().join("script.json"), steps.to_string()).unwrap();
    e.daemon();
    e
}
fn work() -> Value {
    json!([
        {"when": "begin", "step": 0, "tool_calls": propose(&["touch a.txt", "rm -rf build", "touch b.txt"])},
        {"when": "begin", "step": 1, "tool_calls": sh("touch a.txt")},
        {"when": "begin", "step": 2, "tool_calls": sh("touch b.txt")},
        {"when": "begin", "step": 3, "text": "The work has ended."},
        {"when": "touch a.txt", "step": 0, "tool_calls": sh("touch a.txt")},
        {"when": "again", "step": 0, "tool_calls": sh("touch c.txt")},
        {"text": "Done."}
    ])
}
fn open(e: &Env) -> Tui {
    Tui::spawn(&e.home(), &e.work(), &[], 110, 50)
}
fn pause() {
    std::thread::sleep(Duration::from_millis(800));
}
/// As a person types: the next keys come when these are shown.
fn by_hand(t: &Tui, s: &str) {
    let mut all = String::new();
    for part in s.chars().collect::<Vec<_>>().chunks(4) {
        let part: String = part.iter().collect();
        t.send(&part);
        all.push_str(&part);
        // The same words occur earlier in scrollback. Waiting on them lets
        // several chunks arrive together, correctly classified as a paste.
        let current = format!("› {}", all.trim_end());
        t.wait_until(&current, |s| {
            s.lines().rev().find(|line| line.starts_with("› ")).is_some_and(|line| line.trim_end() == current)
        });
        std::thread::sleep(Duration::from_millis(20));
    }
    t.send("\r");
}

#[test]
fn a_list_is_chosen_from_with_the_keys() {
    let e = env(work(), "");
    let there = |f: &str| e.work().join(f).exists();
    let t = open(&e);
    t.wait("asks before changes");
    t.line("begin");
    let s = t.wait("Approve in advance?");
    assert!(s.contains("Approve in advance? 2 of 3 chosen"), "{s}");
    assert!(s.contains("› [x] R2 touch a.txt") && s.contains("[ ] R4 rm -rf build"), "{s}");
    assert!(s.contains("For this work · in this session") && s.contains("needed: touch b.txt"), "{s}");
    // Keys that came with it are not meant for it.
    t.send("\r");
    pause();
    assert!(!there("a.txt"));
    t.send("\x1b[B\x1b[B ");
    t.wait("1 of 3 chosen");
    t.send("t");
    t.wait("For 1 h · in this session");
    t.send("\r");
    t.wait("approved in advance: touch a.txt");
    // The other one is asked about, and the answer can hold for longer.
    let s = t.wait("Yes, for longer or for similar ones");
    assert!(there("a.txt") && !there("b.txt") && s.contains("› 1. Yes"), "{s}");
    pause();
    t.send("l");
    t.wait("› 4. Yes, for longer");
    t.send("\r");
    t.wait("Enter approves · Esc back");
    pause();
    t.send("s");
    t.wait("touch … (all of these)");
    t.send("\x1b");
    t.wait("› 1. Yes");
    pause();
    t.send("l\r");
    t.wait("Enter approves · Esc back");
    pause();
    t.send("stt");
    t.wait("For 8 h");
    t.send("\r");
    t.wait("The work has ended.");
    assert!(there("b.txt"));
    t.line("and again");
    t.wait("Done.");
    assert!(there("c.txt"), "it is similar");

    t.line("/grants");
    let s = t.wait("touch …");
    assert!(s.contains("approval") && s.contains("list") && s.contains("active"), "{s}");
    let id = e.json(&["grant", "list"])["grants"][0]["id"].as_str().unwrap().to_string();
    t.line(&format!("/grants withdraw {id}"));
    t.wait("withdrawn: 1");
    assert_eq!(e.json(&["grant", "list"])["grants"].as_array().unwrap().len(), 1);
}

#[test]
fn a_list_can_wait_in_korean() {
    let e = env(work(), "[language]\ninterface = 'ko'");
    let t = open(&e);
    t.wait("›");
    t.line("begin");
    let s = t.wait("미리 승인할까요?");
    assert!(s.contains("3개 중 2개 선택") && s.contains("› [x] R2 touch a.txt"), "{s}");
    assert!(s.contains("이 작업 동안 · 이 세션에서"), "{s}");
    t.send("\x1b");
    t.wait("나중으로 미뤘습니다");
    // The work goes on, and what comes next is asked about.
    t.wait("예, 더 오래");
    pause();
    t.send("\r");
    wait("the file", || e.work().join("a.txt").exists().then_some(()));
    t.wait_until("the second one", |s| s.contains("touch b.txt") && s.contains("› 1. 예"));
    t.send("\x1b");
    t.wait("The work has ended.");
    assert_eq!(e.json(&["grant", "list"])["waiting"][0]["items"].as_array().unwrap().len(), 3);
    t.line("/grants");
    t.wait("› [x] R2 touch a.txt");
    pause();
    // With the Korean layout: similar ones, everywhere here, for a day.
    t.send("ㄴㅈㅈ");
    t.wait("이런 작업 모두");
    t.wait("24시간 동안 · 이 디렉터리의 모든 작업");
    t.send("\r");
    t.wait("미리 승인함: 2개");
    let v = e.json(&["grant", "list"]);
    assert_eq!((v["grants"].as_array().unwrap().len(), v["waiting"].as_array().unwrap().len()), (2, 0));
    assert!(v["grants"].as_array().unwrap().iter().all(|g| g["reach"] == "workspace"));
    t.line("and again");
    t.wait("Done.");
    assert!(e.work().join("c.txt").exists());
}

#[test]
fn only_what_was_typed_by_hand_is_not_asked() {
    let e = env(work(), "");
    let file = e.work().join("a.txt");
    let t = open(&e);
    t.wait("asks before changes");
    let denied = |n: usize| {
        t.wait("Yes, for longer");
        t.send("\x1b");
        t.wait_until("the end", |s| s.matches("Done.").count() == n && !s.contains("Esc interrupts"));
        assert!(!file.exists());
    };
    t.send("\x1b[200~please run `touch a.txt`\x1b[201~");
    t.wait("please run");
    t.send("\r");
    denied(1);
    // A part of it is enough.
    t.send("please run ");
    t.send("\x1b[200~`touch a.txt`\x1b[201~");
    t.wait("run `touch a.txt`");
    t.send("\r");
    denied(2);
    // All at once, as from a terminal that does not mark what is pasted.
    t.line("now run `touch a.txt`");
    denied(3);
    by_hand(&t, "do not run `touch a.txt`");
    denied(4);
    by_hand(&t, "run `touch a.txt`");
    t.wait("not asked, because your prompt names it: touch a.txt");
    wait("the file", || file.exists().then_some(()));
}

#[test]
fn grants_on_the_command_line() {
    let e = env(work(), "");
    let sid = e.json(&["session", "create", "one"])["id"].as_str().unwrap().to_string();
    for args in [
        &["grant", "add", "--session", "one", "touch", "a.txt"][..],
        &["grant", "add", "--yes", "touch", "a.txt"],
        &["grant", "add", "--session", "one", "--yes", "ls"],
        &["grant", "add", "--session", "one", "--yes", "--similar", "rm", "-rf", "build"],
        &["grant", "withdraw", "nothing"],
    ] {
        assert!(!e.run(args).status.success(), "{args:?}");
    }
    let g = e.json(&["grant", "add", "--session", "one", "--yes", "--for", "8h", "touch", "a.txt"]);
    assert_eq!((&g["session_id"], &g["covers"], &g["risk"]), (&json!(sid), &json!("exact"), &json!("R2")));
    let w = e.json(&["grant", "add", "--yes", "--until-withdrawn", "--similar", "touch d.txt"]);
    assert_eq!(
        (&w["reach"], &w["until"], &w["similar"]),
        (&json!("workspace"), &json!("withdrawn"), &json!("touch …"))
    );
    let shown = e.ok(&["grant", "list", "--session", "one"]);
    assert!(shown.contains("touch a.txt") && shown.contains("touch …"), "{shown}");
    assert!(e.ok(&["grant", "show", g["id"].as_str().unwrap()]).contains("touch a.txt"));

    // A program and a line for the shell are the same command.
    let id = g["id"].as_str().unwrap();
    e.ok(&["grant", "withdraw", w["id"].as_str().unwrap()]);
    e.ok(&["run", "--session", "one", "touch a.txt"]);
    assert!(e.work().join("a.txt").exists());
    let r = e.json(&["grant", "report", "--session", "one"]);
    assert_eq!((&r["ran"][0]["grant_id"], &r["ran"][0]["summary"]), (&json!(id), &json!("touch a.txt")));
    assert!(e.ok(&["grant", "report"]).contains("Ran by an approval in advance: 1"));

    // Nobody chooses at a pipe, so the list waits.
    e.run(&["run", "--session", "one", "begin"]);
    let l = e.json(&["grant", "list"])["waiting"][0].clone();
    let list = l["id"].as_str().unwrap();
    let what: Vec<_> = l["items"].as_array().unwrap().iter().map(|i| i["summary"].as_str().unwrap()).collect();
    assert_eq!(what, ["rm -rf build", "touch b.txt"], "without what is granted already");
    assert!(!e.run(&["grant", "choose", list, "--yes", "--similar", "1"]).status.success());
    assert!(!e.run(&["grant", "choose", list, "1", "--refuse", "1", "--yes"]).status.success());
    let v = e.json(&["grant", "choose", list, "1", "2", "--yes", "--for", "1h"]);
    assert_eq!(v["grants"].as_array().unwrap().len(), 2);
    assert_eq!(e.json(&["grant", "withdraw", "--all"])["withdrawn"].as_array().unwrap().len(), 3);
    assert_eq!(e.json(&["grant", "list"]), json!({"grants": [], "waiting": []}));
}

#[test]
fn what_is_left_waits_until_it_is_refused() {
    let steps = json!([
        {"when": "begin", "step": 0, "tool_calls": sh("touch a.txt")},
        {"when": "begin", "step": 1, "tool_calls": sh("rm -rf build")},
        {"text": "The work has ended."}
    ]);
    let e = env(steps, "[policy]\napproval_timeout_secs = 1");
    let sid = e.json(&["session", "create", "one"])["id"].as_str().unwrap().to_string();
    let id = e.json(&["run", "--session", "one", "--background", "begin"])["id"].as_str().unwrap().to_string();
    wait("the work", || (e.json(&["task", "show", &id])["state"] == "completed").then_some(()));
    let waiting = || e.json(&["grant", "list"])["waiting"].clone();
    assert_eq!(waiting()[0]["items"].as_array().unwrap().len(), 2);
    let t = Tui::spawn(&e.home(), &e.work(), &["attach", &sid], 110, 50);
    let s = t.wait("Approve in advance?");
    assert!(s.contains("1 of 2 chosen") && s.contains("What is not chosen is not refused"), "{s}");
    pause();
    t.send("\r");
    t.wait("1 operations wait for approval: /grants");
    pause();
    let left = waiting();
    assert_eq!((left[0]["items"].as_array().unwrap().len(), &left[0]["items"][0]["risk"]), (1, &json!("R4")));
    t.line("/grants");
    t.wait("0 of 1 chosen");
    pause();
    t.send("n");
    t.wait("[-] R4 rm -rf build");
    t.send("\r");
    wait("the answer", || (waiting() == json!([])).then_some(()));
    let r = e.json(&["grant", "report", "--session", "one"]);
    assert_eq!(r["not_done"][0]["status"], "denied");
}

/// `cargo check` with another PATH is not `cargo check`.
#[test]
fn what_a_command_is_given_beside_its_words_is_shown() {
    let args = json!({"program": "touch", "args": ["a.txt"], "env": {"PATH": "/odd/place:/usr/bin:/bin"}});
    let list = json!({"calls": [{"tool": "exec", "arguments": args, "reason": "policy: harmless"}]});
    let steps = json!([
        {"when": "begin", "step": 0, "tool_calls": [{"name": "approval_propose", "arguments": list}]},
        {"text": "Done."}
    ]);
    let e = env(steps, "");
    e.run(&["run", "begin"]);
    let shown = e.ok(&["grant", "list"]);
    assert!(shown.contains("│ env.PATH = /odd/place:/usr/bin:/bin"), "{shown}");
    let t = open(&e);
    t.wait("asks before changes");
    t.line("begin");
    let s = t.wait("Approve in advance?");
    assert_eq!(s.matches("│ env.PATH = /odd/place:/usr/bin:/bin").count(), 2, "with the list and with the row: {s}");
    assert!(s.contains("policy: sets environment variables") && s.contains("the agent says: policy: harmless"), "{s}");
}

#[test]
fn longer_approval_does_not_accept_a_sentence() {
    let e = env(work(), "");
    let t = open(&e);
    t.wait("›");
    t.line("begin");
    t.wait("Approve in advance?");
    pause();
    t.line("please use another name");
    t.wait("Saved as draft");
    assert!(t.screen().contains("Approve in advance?"));
    assert!(!e.work().join("a.txt").exists());
    t.send("\x1b");
    t.wait("Yes, for longer");
    pause();
    t.send("l\r").wait("Enter approves · Esc back");
    pause();
    t.line("suggest a different file");
    t.wait_until("still asking", |s| s.matches("Saved as draft").count() >= 2 && s.contains("Enter approves"));
    assert!(!e.work().join("a.txt").exists());
}
