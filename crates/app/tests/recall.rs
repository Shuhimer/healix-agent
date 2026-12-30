//! The input history lock is never part of task admission.
mod common;
use common::*;

#[test]
fn an_unavailable_history_writer_does_not_delay_the_prompt() {
    let e = Env::new();
    let t = e.tui(&["--standalone"]);
    t.wait("asks before changes");
    let paths = healix_core::Paths::under(&e.home());
    let file = healix_platform::sys::private_log(&paths.data_dir, "history.lock".as_ref(), true).unwrap();
    file.lock().unwrap();
    t.line("first");
    let screen = t.wait_until("answer before the lock budget expires", |s| {
        s.contains("I heard you") || s.contains("Could not save the prompt")
    });
    assert!(screen.contains("I heard you"), "{screen}");
    drop(file);
    wait("history was drained", || std::fs::read_to_string(paths.history()).ok().filter(|v| v.contains("first")));
}
