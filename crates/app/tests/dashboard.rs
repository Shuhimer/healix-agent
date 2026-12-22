//! The dashboard in a real terminal, over real daemons.
mod common;
use common::*;
use std::time::Duration;

fn open(e: &Env, args: &[&str]) -> Tui {
    let mut a = vec!["dashboard"];
    a.extend(args);
    Tui::spawn(&e.home(), &e.work(), &a, 120, 35)
}

/// Create sessions, start work, attach with one key, come back, and the work goes on.
#[test]
fn attach_and_return_while_work_continues() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "백엔드"]);
    e.ok(&["session", "create", "ops"]);
    let t = e.json(&["run", "--session", "백엔드", "--background", "slow work"]);
    let id = t["id"].as_str().unwrap().to_string();
    let mut d = open(&e, &["--view", "sessions"]);
    d.wait_until("both sessions", |s| s.contains("백엔드") && s.contains("ops") && s.contains("running"));
    assert!(d.alternate());
    // Select it by name, so that the order does not matter.
    d.send("/");
    d.send("백엔드");
    d.wait("Sessions (1)");
    d.send("\r");
    std::thread::sleep(Duration::from_millis(150));
    d.send("\r");
    d.wait_until("the session", |s| s.contains("Working on it.") && s.contains("Enter sends"));
    assert!(!d.alternate());
    d.send("\x02d");
    d.wait("Back from local/백엔드");
    // The view, the filter and the selection are as they were.
    d.wait_until("the same view", |s| s.contains("/백엔드") && s.contains("Sessions (1)"));
    assert_eq!(e.json(&["task", "show", &id])["state"], "running");
    e.wait_task(&id, "completed");
    d.wait("task.completed");
    // A new task without attaching, in Korean.
    d.send("b");
    d.wait("Submit task");
    d.line("메모 남겨줘");
    d.wait("→ local/백엔드");
    d.wait("message.user");
    d.send("q");
    assert_eq!(d.exit_code(), 0);
    assert!(!d.alternate());
}

#[test]
fn several_hosts_and_a_broken_one() {
    let (a, b) = (Env::new(), Env::new());
    a.daemon();
    b.daemon();
    a.ok(&["session", "create", "backend"]);
    b.ok(&["session", "create", "backend"]);
    b.ok(&["run", "--session", "backend", "hello"]);
    let bridge = format!("'{}' --home '{}' bridge --stdio", BIN, b.home().display());
    a.ok(&["remote", "add", "far", "--command", &bridge, "--environment", "production"]);
    let fail = if cfg!(windows) {
        "cmd /c \"echo no such host 1>&2 & exit 1\""
    } else {
        "sh -c 'echo no such host >&2; exit 1'"
    };
    a.ok(&["remote", "add", "broken", "--command", fail]);
    let mut d = open(&a, &["--view", "sessions"]);
    d.wait_until("both hosts", |s| s.contains("Hosts 2/3") && s.contains("local") && s.contains("far"));
    d.send("/");
    d.send("host:far");
    d.wait("Sessions (1)");
    d.send("\r");
    std::thread::sleep(Duration::from_millis(150));
    d.send("\r");
    d.wait_until("the session", |s| s.contains("[PRODUCTION]") && s.contains("far ›"));
    d.send("\x02d");
    d.wait("Back from far/backend");
    // Stopping there needs the name of the host.
    d.send("x");
    d.wait("Type");
    d.send("\x1b");
    // Without a pause this would be Alt+2.
    d.wait_until("no dialog", |s| !s.contains("Type"));
    d.send("2");
    d.wait_until("the reason", |s| s.contains("broken") && s.contains("no such host"));
    // The far daemon goes away and comes back; the dashboard notices both.
    b.ok(&["daemon", "stop"]);
    d.wait("Hosts 1/3");
    b.ok(&["daemon", "start"]);
    d.wait("Hosts 2/3");
    d.send("q");
    assert_eq!(d.exit_code(), 0);
}

#[test]
fn read_only_is_enforced_by_the_daemon() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "s"]);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut d = open(&e, &["--view", "sessions", "--readonly"]);
    d.wait("READ-ONLY");
    d.wait("Sessions (1)");
    d.send("x");
    d.wait("read-only");
    d.send("\r");
    std::thread::sleep(Duration::from_millis(600));
    d.line("make changes");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(e.json(&["tasks"]).as_array().unwrap().len(), 0, "{}", d.screen());
    d.send("\x02d");
    d.wait("Back from");
    // The terminal is given back also when the program is told to end.
    #[cfg(unix)]
    {
        d.signal("TERM");
        d.exit_code();
        assert!(!d.alternate());
    }
}

#[test]
fn offline_contacts_nobody() {
    let e = Env::new();
    e.daemon();
    e.ok(&["session", "create", "s1"]);
    let mut d = open(&e, &["--view", "sessions"]);
    d.wait("Sessions (1)");
    d.send("q");
    d.exit_code();
    let mark = e.dir.path().join("contacted");
    e.ok(&[
        "remote",
        "add",
        "far",
        "--command",
        &format!("{} '{}'", if cfg!(windows) { "cmd /c mkdir" } else { "touch" }, mark.display()),
    ]);
    let mut d = open(&e, &["--view", "sessions", "--offline"]);
    d.wait_until("stored state", |s| s.contains("OFFLINE") && s.contains("~idle"));
    d.send("R");
    std::thread::sleep(Duration::from_millis(500));
    d.send("q");
    d.exit_code();
    assert!(!mark.exists());
}
