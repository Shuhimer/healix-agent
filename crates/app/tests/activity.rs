//! The inspector owns navigation, never the draft or the running task.
mod common;
use common::*;

#[test]
fn inspect_and_return_to_an_unsent_draft() {
    let e = Env::new();
    let t = e.tui(&["--standalone"]);
    t.wait("? keys");
    t.send("unfinished");
    t.wait("unfinished");
    t.send("\x0f");
    t.wait("Activity");
    assert!(t.alternate());
    t.send("\r\x1b");
    t.wait("unfinished");
    assert!(!t.alternate());
}

#[test]
fn move_an_operator_command_from_the_inspector_and_stop_the_job() {
    let e = Env::new();
    let t = e.tui(&["--standalone"]);
    t.wait("? keys");
    t.line(if cfg!(windows) { "!ping -n 61 127.0.0.1" } else { "!sleep 60" });
    t.wait("Running");
    t.wait("Ctrl+O details");
    t.send("\x0f");
    t.wait("b background");
    t.send("b");
    t.wait_until("background job", |s| s.contains("proc_") && s.contains("x stop"));
    t.send("x");
    t.wait("y confirm");
    t.send("y");
    // The confirmation itself already hides "x stop". Sending Esc in
    // that frame can combine with the preceding y in a terminal input batch.
    t.wait_until("job stopped", |s| {
        !s.contains("x stop")
            && !s.contains("y confirm")
            && s.lines()
                .any(|line| line.contains("proc_") && (line.contains(" · Failed") || line.contains(" · Completed")))
    });
    // Check that the inspector still handles input after the process exits.
    // Wait for a fresh frame with the stopped job selected before leaving.
    t.send("\r");
    t.wait_until("selected stopped job", |s| {
        s.lines().any(|line| line.contains("> proc_") && (line.contains(" · Failed") || line.contains(" · Completed")))
    });
    t.send("\x1b");
    t.wait("? keys");
    assert!(!t.alternate());
}
