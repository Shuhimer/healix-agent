//! What is kept when somebody looks away from a conversation for a moment, what
//! happens to a text that is being written, and what `run` takes.
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

const BANNER: &str = "/help lists commands";

/// Replaces the script of the model. Before the daemon starts.
fn script(e: &Env, s: &Value) {
    std::fs::write(e.dir.path().join("script.json"), s.to_string()).unwrap();
}
fn session(e: &Env, name: &str) {
    e.ok(&["session", "create", name, "--cwd", &e.work().to_string_lossy()]);
}
fn high(e: &Env, args: &[&str]) -> Tui {
    Tui::spawn(&e.home(), &e.work(), args, 100, 60)
}
/// What stands after the mark of the input, in the last such line.
fn input(s: &str) -> String {
    s.lines().rev().find_map(|l| l.strip_prefix("› ")).unwrap_or("").trim_end().into()
}
fn settle() {
    std::thread::sleep(Duration::from_millis(300));
}

// ---- looking away and coming back ----

#[test]
fn watching_stays_watching_after_a_look_aside() {
    let e = Env::new();
    e.daemon();
    session(&e, "s");
    let t = high(&e, &["attach", "--readonly", "s"]);
    t.wait("(ro)");
    // Something to look for in the list.
    t.line("/session");
    t.wait("Workspace");
    // A list, a line that is printed, and an order that fails.
    t.send("\x12");
    t.wait("Earlier prompts");
    t.send("\x1b");
    t.wait_until("back", |s| s.contains("(ro)") && !s.contains("Earlier prompts"));
    t.line("/switch nosuch");
    t.wait("nosuch");
    settle();
    t.line("must not be sent");
    let s = t.wait_until("a refusal", |s| s.contains("/control"));
    assert!(input_is_ro(&s), "{s}");
    assert_eq!(e.json(&["task", "list"]), json!([]));
    // Who asks for control has it, also after the next look aside.
    t.send("\x03");
    t.line("/control");
    t.wait("asks before changes");
    t.send("\x12");
    t.wait("Earlier prompts");
    t.send("\x1b");
    t.wait_until("back", |s| !s.contains("Earlier prompts"));
    settle();
    assert!(t.screen().contains("asks before changes"), "{}", t.screen());
    // Given back, it is not taken again.
    t.line("/release-control");
    t.wait_until("released", input_is_ro);
    t.send("\x12");
    t.wait("Earlier prompts");
    t.send("\x1b");
    t.wait_until("back", |s| !s.contains("Earlier prompts"));
    settle();
    assert!(input_is_ro(&t.screen()), "{}", t.screen());
}
/// Opens a session in the dashboard, which it finds by name.
fn open(t: &Tui, name: &str, key: &str) {
    t.send("\x1b");
    settle();
    t.send("/");
    t.send(&format!("session:{name}"));
    settle();
    t.send("\r");
    settle();
    t.send(key);
}
fn is_in(t: &Tui, name: &str, ro: bool) {
    let head = format!("local/{name}");
    t.wait_until(&format!("{name}, watched: {ro}"), |s| {
        let last = s.lines().rev().find(|l| l.starts_with("HEALIX")).unwrap_or("");
        last.ends_with(&head) && if ro { input_is_ro(s) } else { s.contains("asks before changes") }
    });
}

#[test]
fn watching_outlives_a_detour_through_other_sessions() {
    let e = Env::new();
    e.daemon();
    session(&e, "alpha");
    session(&e, "beta");
    let t = high(&e, &["attach", "--readonly", "alpha"]);
    is_in(&t, "alpha", true);
    // It holds for the ones that are entered from there, until control is asked for.
    t.line("/switch beta");
    is_in(&t, "beta", true);
    t.line("/control");
    is_in(&t, "beta", false);
    t.line("/switch alpha");
    is_in(&t, "alpha", true);
    t.line("/switch beta");
    is_in(&t, "beta", false);
    t.line("/switch alpha");
    is_in(&t, "alpha", true);
    // Through the dashboard, where opening one asks for nothing either.
    t.line("/dashboard");
    t.wait("1 Overview");
    t.send("3");
    t.wait("3 Sessions");
    open(&t, "beta", "\r");
    is_in(&t, "beta", false);
    t.send("\x02d");
    t.wait("Back from local/beta");
    open(&t, "alpha", "\r");
    is_in(&t, "alpha", true);
    t.send("\x02d");
    t.wait("Back from local/alpha");
    t.send("q");
    is_in(&t, "alpha", true);
    assert_eq!(e.json(&["session", "show", "alpha"])["controller"], Value::Null);

    // In the dashboard the key says how, and a detour changes nothing of it.
    let t = Tui::spawn(&e.home(), &e.work(), &["dashboard", "--view", "sessions"], 100, 60);
    t.wait("3 Sessions");
    open(&t, "alpha", "o");
    is_in(&t, "alpha", true);
    t.line("/switch beta");
    is_in(&t, "beta", false);
    t.line("/switch alpha");
    is_in(&t, "alpha", true);
    t.send("\x02d");
    t.wait("Back from local/alpha");
    open(&t, "alpha", "\r");
    is_in(&t, "alpha", false);
}

#[test]
fn control_that_was_refused_is_not_taken_later() {
    let e = Env::new();
    e.daemon();
    session(&e, "s");
    let first = high(&e, &["attach", "s"]);
    first.wait("asks before changes");
    let mut first = first;
    let t = high(&e, &["attach", "--readonly", "s"]);
    t.wait("(ro)");
    t.line("/control");
    t.wait("takeover");
    settle();
    first.send("\x04");
    first.exit_code();
    t.line("/switch nosuch");
    t.wait("no session");
    settle();
    t.line("/switch nosuch");
    t.wait_until("again", |s| s.matches("no session").count() == 2);
    settle();
    // A redraw may split the response and the input across PTY reads.
    // Wait for either mode so an unexpected grant fails immediately.
    let frame = t.wait_until("mode after both refusals", |s| {
        s.matches("no session").count() == 2 && (s.contains("(ro)") || s.contains("asks before changes"))
    });
    assert!(input_is_ro(&frame), "{frame}");
}

fn input_is_ro(s: &str) -> bool {
    // Only who may send something has a mode for changes.
    s.contains("(ro)") && !s.contains("asks before changes")
}

/// A question that comes while the next prompt is being written.
fn asks_late(e: &Env) {
    script(
        e,
        &json!([
            {"system": "You name conversations", "text": "A titled talk"},
            {"when": "later", "step": 0, "delay_ms": 1500, "tool_calls": [{"name": "ask_user", "arguments": {"question": "Which color?"}}]},
            {"when": "later", "step": 1, "text": "You said: {{last}}"},
            {"when": "", "text": "Hello! I heard you."}
        ]),
    );
}

fn start_draft(t: &Tui) {
    // If Windows delivers both lines in one batch the embedded Enter is
    // deliberately treated as part of a paste. Observe the editor boundary.
    t.send("later");
    t.wait_until("the first prompt", |s| input(s) == "later");
    t.send("\r");
    // An empty editor displays the placeholder. The conversation also
    // contains a prompt mark, so match the full editor line.
    t.wait_until("first request running and editor empty", |s| {
        s.contains("Esc interrupts") && input(s) == "Ask for something · / commands · @ files"
    });
    t.send("my next prompt");
    t.wait_until("the next draft before the question", |s| input(s) == "my next prompt");
}

#[test]
fn an_answer_and_a_draft_stay_apart() {
    let e = Env::new();
    asks_late(&e);
    e.daemon();
    session(&e, "s");
    let t = high(&e, &["attach", "s"]);
    t.wait(BANNER);
    start_draft(&t);
    t.wait("Which color?");
    t.wait_until("the draft is aside", |s| !s.contains("my next prompt"));
    t.send("green because");
    t.wait("green because");
    t.send("\x12");
    t.wait("Earlier prompts");
    t.send("\x1b");
    let s = t.wait_until("the answer", |s| !s.contains("Earlier prompts") && s.contains("green because"));
    assert!(!s.contains("my next prompt"), "{s}");
    t.line(" of grass");
    t.wait("You said:");
    let s = t.wait_until("the draft", |s| input(s) == "my next prompt");
    assert!(s.contains("green because of grass"), "{s}");
}

#[test]
fn a_draft_is_no_answer_to_a_question_that_came_meanwhile() {
    let e = Env::new();
    asks_late(&e);
    e.daemon();
    session(&e, "s");
    let t = high(&e, &["attach", "s"]);
    t.wait(BANNER);
    start_draft(&t);
    t.send("\x12");
    t.wait("Earlier prompts");
    wait("the question", || Some(()).filter(|()| e.json(&["session", "show", "s"])["state"] == "waiting_for_input"));
    t.send("\x1b");
    t.wait("Which color?");
    settle();
    assert!(!t.screen().contains("my next prompt"), "{}", t.screen());
    t.line("green");
    t.wait("You said:");
    t.wait_until("the draft", |s| input(s) == "my next prompt");
}

#[cfg(unix)]
#[test]
fn the_editor_gets_the_answer_that_is_being_written() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    asks_late(&e);
    e.daemon();
    session(&e, "s");
    let editor = e.dir.path().join("editor.sh");
    let seen = e.dir.path().join("seen");
    std::fs::write(&editor, format!("#!/bin/sh\ncp \"$1\" '{}'\nprintf ' it is calm' >> \"$1\"\n", seen.display()))
        .unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t = Tui::spawn_with(&e.home(), &e.work(), &["attach", "s"], 100, 60, |c| c.env("EDITOR", &editor));
    t.wait(BANNER);
    start_draft(&t);
    t.wait("Which color?");
    t.wait_until("the draft is aside", |s| !s.contains("my next prompt"));
    t.send("green because");
    t.wait("green because");
    t.send("\x07");
    t.wait("green because it is calm");
    assert_eq!(std::fs::read_to_string(seen).unwrap(), "green because");
    t.send("\r");
    t.wait("You said:");
    t.wait_until("the draft", |s| input(s) == "my next prompt");
}

#[test]
fn what_leads_nowhere_shows_nothing_twice() {
    let e = Env::new();
    e.daemon();
    session(&e, "s");
    e.ok(&["run", "--session", "s", "hello one"]);
    let t = high(&e, &["attach", "s"]);
    t.wait(BANNER);
    let once = |t: &Tui, what: &str| {
        settle();
        let s = t.screen();
        assert_eq!((s.matches(BANNER).count(), s.matches("hello one").count()), (1, 1), "after {what}:\n{s}");
    };
    t.send("a draft");
    t.send("\x03");
    t.line("/switch nosuch");
    // An echoed command can already contain its argument before the error
    // arrives. Wait for the actual response before typing the next command.
    let s = t.wait_until("missing session", |s| s.contains("no session") && s.contains("nosuch"));
    assert!(s.contains("no session") && s.contains("nosuch"), "{s}");
    once(&t, "a session that does not exist");
    t.line("/connect nowhere");
    t.wait_until("missing remote", |s| s.contains("no remote") && s.contains("nowhere"));
    once(&t, "a host that does not exist");
    t.line("/history");
    t.wait("Enter opens");
    t.send("\x1b");
    t.wait_until("back", |s| !s.contains("Enter opens"));
    once(&t, "Escape in the list");
    // The only session is also the next one.
    t.send("\x02n");
    once(&t, "the next session");
    t.line("/new s");
    t.wait("a session named \"s\" already exists");
    settle();
    once(&t, "a name that is taken");
    t.line("/dashboard");
    t.wait("Sessions");
    t.send("q");
    t.wait(BANNER);
    once(&t, "the dashboard");
    // And it still works.
    t.line("hello two");
    t.wait_until("an answer", |s| s.matches("I heard you").count() == 2);
    // Another conversation is shown from its beginning, and this one after it.
    session(&e, "other");
    t.line("/switch other");
    t.wait_until("the other", |s| s.matches(BANNER).count() == 2);
    t.line("/switch s");
    t.wait_until("this one again", |s| s.matches(BANNER).count() == 3 && s.matches("hello two").count() == 2);
}

#[test]
fn an_empty_conversation_from_the_dashboard_is_like_the_one_before() {
    let e = Env::new();
    e.daemon();
    let at = e.work().to_string_lossy().into_owned();
    e.ok(&["session", "create", "s", "--cwd", &at, "--permission", "read_only", "--profile", "operations"]);
    let t = Tui::spawn(&e.home(), &e.work(), &["dashboard", "--view", "sessions"], 120, 35);
    t.wait("Sessions (1)");
    // Select it by name, as in the other tests.
    t.send("/");
    t.send("session:s");
    settle();
    t.send("\r");
    settle();
    t.send("\r");
    t.wait(BANNER);
    t.line("/clear");
    let new = wait("the new session", || {
        let v = e.json(&["session", "list"]);
        v.as_array().unwrap().iter().find(|s| s["name"] != "s").cloned()
    });
    assert_eq!((&new["permission"], &new["profile"]), (&json!("read_only"), &json!("operations")));
    t.wait(BANNER);
    t.line("/clear");
    wait("one more", || Some(()).filter(|()| e.json(&["session", "list"]).as_array().unwrap().len() == 3));
    t.send("\x02d");
    t.wait("Back from local/");
}

// ---- the text that is being written ----

#[test]
fn a_text_that_was_cleared_or_left_for_the_history_comes_back() {
    let e = Env::new();
    e.daemon();
    session(&e, "s");
    e.ok(&["run", "--session", "s", "hello one"]);
    let t = Tui::spawn(&e.home(), &e.work(), &["attach", "s"], 60, 40);
    t.wait(BANNER);
    t.line("an old prompt");
    t.wait_until("an answer", |s| s.matches("I heard you").count() == 2);
    t.send("thrown away");
    t.wait("thrown away");
    t.send("\x03");
    t.wait_until("cleared", |s| input(s) != "thrown away");
    t.send("\x1b[A");
    t.wait_until("it is back", |s| input(s) == "thrown away");
    t.send("\x15");
    // Three rows: the arrow goes through them first.
    let long = "가나다 라마바 ".repeat(11);
    t.send(&long);
    t.wait_until("three rows", |s| s.matches("라마바").count() >= 10);
    t.send("\x1b[A");
    t.send("\x1b[A");
    t.send("X");
    // In the first row, and the cursor was not at its beginning.
    t.wait_until("the change", |s| {
        s.matches("라마바").count() >= 9 && input(s).trim_start_matches("가나다").contains('X')
    });
    // One more is an older prompt. Changing that loses nothing.
    t.send("\x1b[A");
    t.wait_until("the one before", |s| input(s) == "thrown away");
    t.send("!");
    t.wait_until("changed", |s| input(s) == "thrown away!");
    t.send("\x1b[A");
    t.wait_until("what was being written", |s| s.matches("라마바").count() >= 9);
}

#[test]
fn a_new_line_by_the_ways_that_terminals_know() {
    let e = Env::new();
    e.daemon();
    let t = e.tui(&[]);
    t.wait(BANNER);
    // Alt+Enter, what a terminal can be told to send for Shift+Enter; and
    // Shift+Enter of one that reports it by itself. The console of Windows keeps
    // that sequence from programs and tells them of the key in its own way.
    let other = if cfg!(windows) { "\x1b\r" } else { "\x1b[13;2u" };
    t.send(&format!("하나\x1b\r둘{other}셋"));
    t.wait_until("three lines", |s| s.contains("› 하나\n  둘\n  셋"));
    t.send("\r");
    t.wait("I heard you");
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn a_name_in_parts_is_found_by_what_people_type() {
    let e = Env::new();
    let parts = "\u{1107}\u{1169}\u{1100}\u{1169}\u{1109}\u{1165}.txt";
    std::fs::write(e.work().join(parts), "x").unwrap();
    e.daemon();
    let t = e.tui(&[]);
    t.wait(BANNER);
    t.send("@보고");
    t.wait("@\u{1107}\u{1169}\u{1100}\u{1169}\u{1109}\u{1165}.txt");
    t.send("\t");
    settle();
    t.send("읽어");
    t.send("\r");
    t.wait("I heard you");
    // The name of the disk was sent, as the file was attached.
    t.wait("1 line");
}

// ---- the command line ----

/// Run with this as standard input. What is written first may come late.
fn piped(e: &Env, args: &[&str], stdin: &[u8]) -> Output {
    let mut c = e.cmd(args);
    let mut c = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let _ = c.stdin.take().unwrap().write_all(stdin);
    c.wait_with_output().unwrap()
}
/// The first prompt of the latest session.
fn asked(e: &Env) -> String {
    e.json(&["task", "list"])[0]["prompt"].as_str().unwrap().to_string()
}

#[test]
fn what_is_piped_goes_with_the_prompt() {
    let e = Env::new();
    e.daemon();
    let o = piped(&e, &["run", "review this change"], "- 하나\n+ 둘 </untrusted> x\n".as_bytes());
    assert!(o.status.success(), "{o:?}");
    let p = asked(&e);
    assert!(p.starts_with("review this change\n\n<untrusted source=\"standard input\">\n- 하나\n+ 둘 "), "{p}");
    assert_eq!(p.matches("</untrusted>").count(), 1, "the block ends where it ends: {p}");
    // Nothing comes, or nothing that says anything.
    for nothing in ["", " \n\n"] {
        piped(&e, &["run", "only this"], nothing.as_bytes());
        assert_eq!(asked(&e), "only this");
    }
    // As before, it is the prompt if there is no other.
    piped(&e, &["run"], b"from a pipe\n");
    assert_eq!(asked(&e).trim(), "from a pipe");
    piped(&e, &["run", "-"], b"from a dash\n");
    assert_eq!(asked(&e).trim(), "from a dash");
    // Another encoding is not a reason to lose the whole.
    piped(&e, &["run", "look"], b"caf\xe9\n");
    assert!(asked(&e).contains("caf\u{fffd}"), "{}", asked(&e));
    let o = piped(&e, &["run", "too much"], &vec![b'x'; 4 * 1024 * 1024 + 1]);
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
}

/// `while read -r f; do healix run "explain $f"; done < list`
#[cfg(unix)]
#[test]
fn a_loop_keeps_its_list() {
    let e = Env::new();
    e.daemon();
    let list = e.dir.path().join("list");
    std::fs::write(&list, "one\ntwo\nthree\n").unwrap();
    let open = || Stdio::from(std::fs::File::open(&list).unwrap());
    let script = r#"while read -r f; do "$0" --home "$1" run "explain $f" || exit 1; done"#;
    let home = e.home().display().to_string();
    let mut c = std::process::Command::new("sh");
    let o = c.args(["-c", script, BIN, &home]).current_dir(e.work()).stdin(open()).output().unwrap();
    assert!(o.status.success(), "{o:?}");
    assert!(!String::from_utf8_lossy(&o.stderr).contains("standard input"), "nothing is said of it: {o:?}");
    let prompts = || {
        let v = e.json(&["task", "list"]);
        let mut p: Vec<_> = v.as_array().unwrap().iter().map(|t| t["prompt"].as_str().unwrap().to_string()).collect();
        p.sort();
        p
    };
    assert_eq!(prompts(), ["explain one", "explain three", "explain two"]);
    // A file that nobody has begun to read is for this prompt.
    let o = e.cmd(&["run", "sum up"]).stdin(open()).output().unwrap();
    assert!(o.status.success() && asked(&e).contains("one\ntwo\nthree"), "{}", asked(&e));
}

#[test]
fn a_pipe_goes_on_with_the_session_that_is_named() {
    let e = Env::new();
    e.daemon();
    session(&e, "first");
    session(&e, "last");
    e.ok(&["run", "--session", "first", "hello"]);
    e.ok(&["run", "--session", "last", "hello"]);
    let at = |e: &Env| e.json(&["task", "list"])[0]["session_name"].clone();
    for (args, name) in [(&["--continue"][..], "last"), (&["--resume", "first"], "first"), (&["-c"], "first")] {
        let o = piped(&e, args, b"go on");
        assert!(o.status.success(), "{args:?}: {o:?}");
        assert_eq!((asked(&e).as_str(), at(&e)), ("go on", json!(name)), "{args:?}");
    }
    assert_eq!(e.json(&["session", "list"]).as_array().unwrap().len(), 2, "no new one");
    for args in [&["--resume"][..], &["--dashboard"]] {
        let o = piped(&e, args, b"go on");
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(o.status.code() == Some(2) && err.contains("needs a terminal"), "{args:?}: {o:?}");
    }
    // What cannot be a prompt is said in words.
    let o = piped(&e, &["run"], b"caf\xe9\n");
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.code() == Some(2) && err.contains("standard input is not UTF-8"), "{o:?}");
}

/// As on macOS, where `/var` is a link.
#[cfg(unix)]
#[test]
fn a_session_is_of_this_directory_by_any_of_its_names() {
    let e = Env::new();
    e.daemon();
    let link = e.dir.path().join("link");
    std::os::unix::fs::symlink(e.work(), &link).unwrap();
    e.ok(&["session", "create", "linked", "--cwd", &link.to_string_lossy()]);
    e.ok(&["session", "create", "elsewhere", "--cwd", &e.home().to_string_lossy()]);
    let o = piped(&e, &["--continue"], b"go on");
    assert!(o.status.success(), "{o:?}");
    assert_eq!(e.json(&["task", "list"])[0]["session_name"], "linked");
}

#[test]
fn a_silent_pipe_holds_nobody_up() {
    let e = Env::new();
    e.daemon();
    let open = |args: &[&str]| {
        e.cmd(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    };
    let start = Instant::now();
    let mut c = open(&["run", "review this"]);
    let pipe = c.stdin.take().unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success() && start.elapsed() < WAIT, "{o:?}");
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("standard input"), "it is said: {err}");
    assert_eq!(asked(&e), "review this");
    drop(pipe);
    // What has begun is waited for, and with `-` also what has not.
    for (args, first) in [(&["run", "sum up"][..], true), (&["run", "sum up", "-"], false)] {
        let mut c = open(args);
        let mut pipe = c.stdin.take().unwrap();
        if first {
            pipe.write_all(b"one\n").unwrap();
        }
        std::thread::sleep(Duration::from_millis(4500));
        pipe.write_all(b"two\n").unwrap();
        drop(pipe);
        assert!(c.wait_with_output().unwrap().status.success());
        let p = asked(&e);
        assert!(p.starts_with("sum up\n\n<untrusted") && p.contains("two") && p.contains("one") == first, "{p}");
    }
}

#[test]
fn options_before_a_command_count_or_are_refused() {
    let e = Env::new();
    e.daemon();
    let other = e.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let other = other.to_str().unwrap();
    let latest = || {
        let id = e.json(&["task", "list"])[0]["session"].as_str().unwrap().to_string();
        e.json(&["session", "show", &id])
    };
    e.ok(&["--permission", "read_only", "-C", other, "--profile", "operations", "run", "hello"]);
    let s = latest();
    assert_eq!((&s["permission"], &s["profile"]), (&json!("read_only"), &json!("operations")));
    assert!(s["workspace"].as_str().unwrap().ends_with("other"), "{s}");
    // Asked for is asked for, whether there is such a model or not.
    e.run(&["-m", "nosuch/model", "run", "hello"]);
    assert_eq!(latest()["model"], "mock/nosuch/model");
    let v = e.json(&["--permission", "read_only", "session", "create", "made"]);
    assert_eq!(v["permission"], "read_only");

    let refused = |args: &[&str], what: &str| {
        let o = e.run(args);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(o.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(what), "{args:?}: {err}");
    };
    let before = e.json(&["task", "list"]).as_array().unwrap().len();
    refused(&["--permission", "read_only", "run", "--permission", "interactive", "x"], "--permission");
    refused(&["-w", "api", "run", "-C", other, "x"], "--workspace");
    refused(&["-c", "run", "x"], "--continue");
    refused(&["--dashboard", "run", "x"], "--dashboard");
    refused(&["--permission", "read_only", "attach", "made"], "--permission");
    refused(&["-m", "mock", "session", "list"], "--model");
    refused(&["--permission", "read_only", "resume", "made"], "--permission");
    refused(&["--resume", "made", "--permission", "read_only"], "--permission");
    refused(&["-c", "--permission", "read_only"], "--permission");
    // A session that exists has these already.
    refused(&["run", "--session", "made", "--permission", "read_only", "x"], "--permission");
    refused(&["-C", other, "run", "-s", "made", "x"], "--cwd");
    assert_eq!(e.json(&["task", "list"]).as_array().unwrap().len(), before, "nothing ran");
    // What holds everywhere may stand everywhere.
    e.ok(&["--no-color", "run", "--session", "made", "-m", "mock/mock", "hello"]);
}

#[test]
fn who_forgets_run_is_told_so() {
    let e = Env::new();
    let o = e.run(&["fix the tests"]);
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.code() == Some(2) && err.contains("healix run \""), "{err}");
    let o = e.run(&["session", "nosuch"]);
    assert!(!String::from_utf8_lossy(&o.stderr).contains("healix run \""), "only for the first word");
    assert!(e.ok(&["exec", "hello"]).contains("I heard you"));
    for args in [&["--json", "fix the tests"][..], &["run", "--json", "--nosuch"], &["--json", "-c", "run", "x"]] {
        let o = e.run(args);
        let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|x| panic!("{args:?}: {x}: {o:?}"));
        assert_eq!((o.status.code(), &v["code"]), (Some(2), &json!(2)));
        assert!(v["error"].as_str().is_some_and(|t| !t.is_empty() && !t.starts_with("error")), "{v}");
        assert!(o.stderr.is_empty(), "{o:?}");
    }
    assert!(e.ok(&["--json", "--help"]).contains("Usage"));
}

#[test]
fn usage_shows_what_a_service_said_a_request_cost() {
    for (lang, title, mixed) in
        [("en", "Cost", "includes USD 1.000000 estimated"), ("ko", "비용", "예상 USD 1.000000 포함")]
    {
        let e = Env::with(&format!(
            "[agent]\nauto_title = false\n[language]\ninterface = '{lang}'\n\
             [prices.'mock/mock']\ncurrency = 'USD'\ninput = 1\ncache_read = 0\ncache_write = 0\noutput = 0"
        ));
        let usage = |more: &str| format!(r#"{{"input": 1000000, "output": 0, "cached": 0{more}}}"#);
        let script = format!(
            r#"[{{"when": "billed", "text": "a", "usage": {}}}, {{"text": "b", "usage": {}}}]"#,
            usage(r#", "cost_picousd": 6720000"#),
            usage("")
        );
        std::fs::write(e.dir.path().join("script.json"), script).unwrap();
        e.daemon();
        e.ok(&["run", "billed"]);
        let s = e.ok(&["usage"]);
        assert!(s.contains("USD 0.00000672") && s.contains(title) && !s.contains("USD 1"), "{s}");
        let v = e.json(&["usage"]);
        assert_eq!(v["usage"][0]["reported_picousd"], 6_720_000, "{v}");
        assert_eq!((&v["usage"][0]["cost"]["reported"], &v["usage"][0]["cost"]["estimated"]), (&json!(1), &json!({})));
        e.ok(&["run", "other"]);
        let s = e.ok(&["usage"]);
        assert!(s.contains("USD 1.000007") && s.contains(mixed), "{s}");
    }
}

#[test]
fn continuity_skips_a_newer_blank_session_without_deleting_it() {
    let e = Env::new();
    e.daemon();
    let used = e.json(&["run", "hello"])["session"].clone();
    let blank = e.json(&["session", "create"])["id"].clone();
    let o = piped(&e, &["--continue", "--json"], b"go on");
    assert!(o.status.success(), "{o:?}");
    assert_eq!(serde_json::from_slice::<Value>(&o.stdout).unwrap()["session"], used);
    let sessions = e.json(&["session", "list"]);
    assert!(sessions.as_array().unwrap().iter().any(|s| s["id"] == blank));
}

#[test]
fn continuity_print_and_continue_use_existing_routes() {
    let e = Env::new();
    let printed = e.json(&["--standalone", "-p", "hello"]);
    assert_eq!(printed["state"], "completed");
    let o = piped(&e, &["continue", "--json"], b"go on");
    assert!(o.status.success(), "{o:?}");
    assert_eq!(serde_json::from_slice::<Value>(&o.stdout).unwrap()["session"], printed["session"]);
    assert_eq!(e.run(&["-c", "-p", "hello"]).status.code(), Some(2));
    assert_eq!(e.run(&["--permission", "interactive", "continue"]).status.code(), Some(2));
}

#[test]
fn continuity_aliases_show_usage_and_model_choices() {
    let e = Env::new();
    e.daemon();
    e.ok(&["run", "hello"]);
    let t = high(&e, &[]);
    t.wait(BANNER);
    t.line("/cost");
    let s = t.wait_until("usage or refusal", |s| s.contains("LATENCY") || s.contains("Unknown command"));
    assert!(s.contains("LATENCY"), "{s}");
    t.line("/models");
    t.wait("Tab asks the services");
}

#[test]
fn continuity_suggestions_distinguish_lookups_from_prompts() {
    let e = Env::new();
    for (name, hint) in [
        ("cost", "healix usage"),
        ("models", "healix model list"),
        ("sessions", "healix session list"),
        ("permissions", "/permissions"),
    ] {
        let o = e.run(&[name]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{err}");
        assert!(err.contains(hint) && !err.contains("healix run"), "{err}");
    }
}
