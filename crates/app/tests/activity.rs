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
