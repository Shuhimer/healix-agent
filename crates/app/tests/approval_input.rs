//! A sentence at an approval must never become a permission.
mod common;
use common::*;
use std::{thread::sleep, time::Duration};

fn ask(e: &Env) -> Tui {
    let t = e.tui(&[]);
    t.wait("Ask for something");
    t.line("메모");
    t.wait("Deny with a reason");
    sleep(Duration::from_millis(800));
    t
}

fn draft(text: &str, ms: u64, paste: bool) {
    let e = Env::new();
    let t = ask(&e);
    if paste {
        t.send(&format!("\x1b[200~{text}\x1b[201~"));
    } else {
        for ch in text.chars() {
            t.send(&ch.to_string());
            sleep(Duration::from_millis(ms));
        }
    }
    t.send("\r");
    t.wait("Saved as draft");
    assert!(t.screen().contains("Approve?"));
    t.send("\x1b");
    t.wait_until("the complete draft", |s| !s.contains("Approve?") && s.contains(&format!("› {text}")));
    assert!(!e.work().join("메모.txt").exists());
}

#[test]
fn slow_sentence_is_not_an_approval() {
    draft("please use another name", 120, false);
}
#[test]
fn shortcuts_in_a_burst_are_a_draft() {
    draft("ya2l", 0, false);
}
#[test]
fn korean_shortcuts_in_a_sentence_are_a_draft() {
    draft("ㅛㅁ 다른 이름", 50, false);
}
#[test]
fn pasted_shortcut_is_a_draft() {
    draft("a", 0, true);
}
#[test]
fn reason_opens_on_the_letter_and_captures_the_rest() {
    let e = Env::new();
    let t = ask(&e);
    t.line("Ruse another name");
    t.wait("DENIED by the operator");
    t.wait("use another name");
    assert!(!e.work().join("메모.txt").exists());
}
#[test]
fn another_client_closes_the_reason_editor() {
    let e = Env::new();
    e.daemon();
    let t = ask(&e);
    t.send("r").wait("Reason for denial");
    t.send("not for the next prompt").wait("not for the next prompt");
    let rows = e.json(&["approval", "list"]);
    e.ok(&["approval", "deny", rows[0]["id"].as_str().unwrap()]);
    t.wait_until("reason dismissed", |s| {
        !s.contains("Reason for denial") && !s.contains("Approve?") && s.contains("? keys")
    });
    assert!(!t.screen().contains("not for the next prompt"));
    assert!(!e.work().join("메모.txt").exists());
}
#[test]
fn expired_approval_closes_the_reason_editor() {
    let e = Env::with("[policy]\napproval_timeout_secs = 4");
    let t = ask(&e);
    t.send("r").wait("Reason for denial");
    t.send("unfinished").wait("unfinished");
    t.wait_until("expired reason", |s| {
        !s.contains("Reason for denial") && !s.contains("Approve?") && s.contains("? keys")
    });
    assert!(!t.screen().contains("unfinished"));
    assert!(!e.work().join("메모.txt").exists());
}
#[test]
fn one_shortcut_and_enter_still_approve() {
    for key in ["y", "1", "ㅛ"] {
        let e = Env::new();
        let t = ask(&e);
        t.line(key);
        t.wait("파일을 만들었습니다.");
        assert!(e.work().join("메모.txt").exists());
    }
}
