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
    d.wait_until("the session", |s| s.contains("Working on it.") && s.contains("Esc interrupts"));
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
    d.wait_until("the reason", |s| s.contains("broken") && s.contains("no such h"));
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

/// A log line on a production host becomes an incident, the agent looks into
/// it and wants to change something, and a person decides that here.
#[test]
fn a_production_incident_is_handled_from_here() {
    let (a, b) = (Env::new(), Env::new());
    let conf = b.work().join("pool.conf");
    let script = serde_json::json!([
        {"when": "[conn-pool]", "step": 0, "text": "The pool is exhausted.\n",
         "tool_calls": [{"name": "write", "arguments": {"path": conf, "content": "size = 50\n"}}]},
        {"when": "[conn-pool]", "step": 1, "text": "The pool is larger now."},
        {"when": "", "text": "Hello"}
    ]);
    std::fs::write(b.dir.path().join("script.json"), script.to_string()).unwrap();
    let log = b.work().join("app.log");
    std::fs::write(&log, "started\n").unwrap();
    a.daemon();
    b.daemon();
    b.ok(&["monitor", "add", "app", "--log", log.to_str().unwrap(), "--interval", "1s", "--filter", "ERROR"]
        .into_iter()
        .chain(["--on-event", "investigate", "--severity", "P1"])
        .collect::<Vec<_>>());
    let bridge = format!("'{}' --home '{}' bridge --stdio", BIN, b.home().display());
    a.ok(&["remote", "add", "prod", "--command", &bridge, "--environment", "production"]);
    let mut d = open(&a, &["--view", "monitors"]);
    d.wait_until("the monitor", |s| s.contains("Hosts 2/2") && s.contains("Monitors (1)"));
    wait("the monitor has looked once", || {
        (!b.json(&["monitor", "show", "app"])["last_run_at"].is_null()).then_some(())
    });
    std::fs::write(&log, "started\nERROR [conn-pool] exhausted\n").unwrap();
    d.send("6");
    d.wait_until("the incident", |s| s.contains("Incidents (1)") && s.contains("prod"));
    d.send("7");
    d.wait("Approvals (1)");
    d.send("\r");
    let s = d.wait_until("the exact operation", |s| s.contains("pool.conf") && s.contains("Approve once"));
    assert!(s.contains("PRODUCTION") && s.contains("size = 50"), "{s}");
    d.send("\x1b[C");
    d.wait("Type “prod” to confirm");
    // Not without the name of the host.
    d.send("\r");
    d.wait("Not confirmed");
    assert!(!conf.exists());
    d.line("prod");
    wait("the approved change", || std::fs::read_to_string(&conf).ok().filter(|s| s == "size = 50\n"));
    d.wait("Approvals (0)");
    let id = b.json(&["incident", "list"])[0]["id"].as_str().unwrap().to_string();
    wait("findings", || {
        b.json(&["incident", "show", &id])["timeline"].to_string().contains("The pool is larger now").then_some(())
    });
    assert!(b.ok(&["--json", "audit"]).contains("approv"));
    d.send("q");
    assert_eq!(d.exit_code(), 0);
}
