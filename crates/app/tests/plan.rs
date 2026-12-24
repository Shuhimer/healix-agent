//! Planning as a person sees it: `/plan`, the key, the plan and the answer.
mod common;
use common::*;
use serde_json::{Value, json};

const PLAN: &str = "## Steps\n\n1. create `note.txt`\n2. read it again\n\nThe last line of the plan.";

fn plans(steps: Value) -> Env {
    let e = Env::new();
    std::fs::write(e.dir.path().join("script.json"), steps.to_string()).unwrap();
    e.daemon();
    e
}
fn propose(plan: &str) -> Value {
    json!([{"name": "plan_propose", "arguments": {"plan": plan}}])
}
fn write() -> Value {
    json!([{"name": "write", "arguments": {"path": "note.txt", "content": "hi\n"}}])
}
fn usual() -> Env {
    plans(json!([
        {"when": "make", "step": 0, "tool_calls": propose(PLAN)},
        {"when": "make", "step": 1, "tool_calls": write()},
        {"when": "make", "step": 2, "text": "The work has ended."},
        {"when": "late", "step": 0, "delay_ms": 3000, "tool_calls": write()},
        {"text": "Done."}
    ]))
}
fn session(e: &Env) -> Value {
    e.json(&["session", "list"])[0].clone()
}
fn idle(t: &Tui) {
    t.wait_until("idle", |s| !s.contains("Esc interrupts"));
}

#[test]
fn a_plan_is_read_answered_and_carried_out() {
    let e = usual();
    let file = e.work().join("note.txt");
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 60);
    t.wait("asks before changes");
    t.line("/plan");
    t.wait("planning (Shift+Tab)");
    t.line("/plan make a note");
    let s = t.wait("Yes, and ask before changes");
    let (_, after) = s.split_once("The last line of the plan.").unwrap();
    assert!(after.contains(&format!("The plan above has {} lines.", PLAN.lines().count())), "{s}");
    assert!(s.contains("create note.txt") && s.contains("The last line of the plan."), "the whole plan: {s}");
    assert!(
        s.contains("› 2. Yes, and ask") && s.contains("1. Yes, and accept edits") && s.contains("3. No, keep"),
        "{s}"
    );

    // What somebody types who means yes does not agree, and is no wish.
    t.answer("yes");
    t.wait("Choose from the list");
    assert_eq!(session(&e)["planning"], true);
    // Any other text says what should be different.
    t.line("use another name");
    t.wait("Not agreed, planning goes on: use another name");
    t.wait("this session is planning");
    idle(&t);
    assert!(!file.exists());

    // Escape is no.
    t.line("make it");
    t.wait("› 2. Yes, and ask");
    t.send("\x1b");
    t.wait_until("the end", |s| !s.contains("› 2. Yes") && !s.contains("Esc interrupts"));
    assert!(session(&e)["planning"] == true && !file.exists());

    // Yes, and each change is asked about as before.
    t.line("make it");
    t.wait("› 2. Yes, and ask");
    t.answer("");
    t.wait("The plan was agreed to");
    t.wait("› 1. Yes");
    t.wait("Approve?");
    assert!(!file.exists());
    t.send("\x1b");
    t.wait("DENIED by the operator");
    idle(&t);
    t.wait("asks before changes");

    // Yes, and edits are accepted, which is chosen by itself.
    t.line("/plan make it");
    t.wait("› 2. Yes, and ask");
    std::thread::sleep(std::time::Duration::from_millis(800));
    t.send("1");
    t.wait("› 1. Yes, and accept edits");
    t.send("\r");
    t.wait("and edits are accepted");
    wait("the file", || file.exists().then_some(()));
    t.wait("accepts edits");
    let v = session(&e);
    assert_eq!(
        (&v["planning"], &v["permission"], &v["accept_edits"]),
        (&json!(false), &json!("interactive"), &json!(true))
    );
}

#[test]
fn the_key_starts_and_ends_planning_and_a_plan_waits_for_its_reader() {
    let e = usual();
    let file = e.work().join("note.txt");
    let mut t = Tui::spawn(&e.home(), &e.work(), &[], 110, 50);
    t.wait("asks before changes");
    t.send("\x1b[Z");
    t.wait("accepts edits");
    // It reaches the task that runs.
    t.line("late");
    t.wait("Esc interrupts");
    t.send("\x1b[Z");
    t.wait("planning (Shift+Tab)");
    t.wait("this session is planning");
    idle(&t);
    assert!(!file.exists());

    // The person leaves with the plan open, and finds it again.
    t.line("make a note");
    t.wait("› 2. Yes, and ask");
    t.send("\x04");
    assert_eq!(t.exit_code(), 0);
    let id = session(&e)["id"].as_str().unwrap().to_string();
    assert_eq!(session(&e)["state"], "waiting_for_input");
    let t = Tui::spawn(&e.home(), &e.work(), &["attach", &id], 110, 50);
    let s = t.wait("› 2. Yes, and ask");
    assert!(s.contains("The last line of the plan."), "{s}");
    // Leaving with the key closes the plan and permits no more than asking.
    t.send("\x1b[Z");
    t.wait("Planning was ended without deciding on the plan");
    t.wait("Approve?");
    t.send("\x1b");
    t.wait("DENIED by the operator");
    t.wait("asks before changes");
    assert!(!file.exists());
    // Another conversation at the same place plans on.
    idle(&t);
    t.line("/plan");
    t.wait("planning (Shift+Tab)");
    t.line("/clear");
    t.wait("New conversation");
    t.wait("planning (Shift+Tab)");
    t.line("/permissions");
    t.wait("plan → interactive");
}

#[test]
fn without_a_person_the_plan_is_what_comes_out() {
    let e = usual();
    let f = e.home().join("config/settings.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    v["permissions"] = json!({"defaultMode": "plan"});
    // Without the other key the settings permit only reading, as they always did.
    std::fs::write(&f, v.to_string()).unwrap();
    e.ok(&["daemon", "stop"]);
    assert_eq!(e.ok(&["run", "make a note"]).trim(), PLAN);
    e.daemon();
    let r = e.json(&["run", "make a note"]);
    assert_eq!((&r["state"], &r["result"]), (&json!("completed"), &json!(PLAN)));
    assert!(!e.work().join("note.txt").exists());
    assert_eq!(session(&e)["planning"], true);
    // A conversation begins with planning too.
    let t = e.tui(&[]);
    t.wait("planning (Shift+Tab)");
}

#[test]
fn enter_for_a_text_that_was_being_written_agrees_to_nothing() {
    let e = plans(json!([
        {"when": "make", "step": 0, "delay_ms": 6000, "tool_calls": propose(PLAN)},
        {"when": "make", "step": 1, "tool_calls": write()},
        {"text": "Done."}
    ]));
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 50);
    t.wait("asks before changes");
    t.line("/plan make a note");
    t.wait("Esc interrupts");
    t.send("please rename nothing");
    t.wait("please rename nothing");
    t.wait("› 3. No, keep planning");
    // Longer than keys are ignored for.
    std::thread::sleep(std::time::Duration::from_millis(800));
    t.send("\r");
    t.wait("Not agreed, planning goes on");
    let s = t.wait("› please rename nothing");
    idle(&t);
    assert!(session(&e)["planning"] == true && !e.work().join("note.txt").exists(), "{s}");
}

#[test]
fn an_open_plan_is_shown_though_its_event_is_not() {
    let e = usual();
    let id = e.json(&["session", "create", "p"])["id"].as_str().unwrap().to_string();
    let mut t = Tui::spawn(&e.home(), &e.work(), &["attach", &id], 110, 50);
    t.wait("asks before changes");
    t.line("/plan make a note");
    t.wait("› 2. Yes, and ask");
    t.send("\x04");
    assert_eq!(t.exit_code(), 0);
    let t = Tui::spawn(&e.home(), &e.work(), &["attach", &id, "--tail", "1"], 110, 50);
    let s = t.wait("› 2. Yes, and ask");
    assert_eq!(s.matches("The last line of the plan.").count(), 1, "{s}");
}

#[test]
fn settings_that_only_read_say_what_to_change() {
    let e = usual();
    e.ok(&["config", "set", "permissions.defaultMode", "plan"]);
    e.ok(&["daemon", "stop"]);
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 110, 50);
    t.wait("planning (Shift+Tab)");
    t.line("make a note");
    let s = t.wait("Yes, but the session stays read only");
    assert!(s.contains("the settings permit only reading") && s.contains("healix.policy.plan to true"), "{s}");
}

#[cfg(unix)]
#[test]
fn a_picture_goes_along_with_what_is_to_be_planned() {
    let e = plans(json!([{"when": "", "text": "I see {{images}} of them."}]));
    let f = e.home().join("config/settings.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    for p in v["healix"]["providers"].as_object_mut().unwrap().values_mut() {
        p["supports_images"] = json!(true);
    }
    std::fs::write(&f, v.to_string()).unwrap();
    let (clip, path) = clipboard(&e);
    let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 8, 0, 0, 0, 9]].concat();
    std::fs::write(clip.join("content"), png).unwrap();
    // Enter comes before the picture is there.
    std::fs::write(clip.join("kind"), "slow").unwrap();
    let t = with_clipboard(&e, &path, false, &[]);
    t.wait("/help lists commands");
    t.send("/plan rebuild ");
    t.wait("/plan rebuild");
    t.send("\x16");
    t.wait("/plan rebuild [Image #1]");
    t.send("\r");
    t.wait("I see 1 of them.");
    assert_eq!(session(&e)["planning"], true);
}
