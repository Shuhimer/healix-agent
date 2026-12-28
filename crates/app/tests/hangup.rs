//! The program ends with its terminal, wherever it waits for a key.
#![cfg(unix)]
mod common;
use common::*;
use portable_pty::{Child, CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Type `keys`, wait until `seen` is written, and close the terminal as a
/// window does. `None` if the program still runs a good while later.
fn close_at(e: &Env, args: &[&str], ready: &str, keys: &str, seen: &str) -> Option<Duration> {
    let pair = native_pty_system().openpty(PtySize { rows: 30, cols: 100, ..Default::default() }).unwrap();
    let mut c = CommandBuilder::new(BIN);
    c.args(args);
    c.cwd(e.work());
    c.env("HEALIX_HOME", e.home());
    c.env("LANG", "C.UTF-8");
    c.env("TERM", "xterm-256color");
    let mut child = Killed(pair.slave.spawn_command(c).unwrap());
    drop(pair.slave);
    let (mut reader, mut writer) = (pair.master.try_clone_reader().unwrap(), pair.master.take_writer().unwrap());
    let (ready, keys, seen) = (ready.to_string(), keys.to_string(), seen.to_string());
    let (tx, rx) = mpsc::channel();
    // Every copy of the terminal has to go, so this thread ends before.
    std::thread::spawn(move || {
        let mut screen = vt100::Parser::new(30.try_into().unwrap(), 100.try_into().unwrap(), 0);
        let mut until = |text: &str| {
            let mut b = [0; 8192];
            while !screen.screen().contents().contains(text) {
                let n = reader.read(&mut b).unwrap();
                screen.process(&b[..n]);
            }
        };
        until(&ready);
        if !keys.is_empty() {
            writer.write_all(keys.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            writer.write_all(b"\r").unwrap();
        }
        until(&seen);
        drop((reader, writer));
        tx.send(()).unwrap();
    });
    rx.recv_timeout(WAIT).expect("the text was never shown");
    // It waits for a key by now.
    std::thread::sleep(Duration::from_millis(300));
    drop(pair.master);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if child.0.try_wait().unwrap().is_some() {
            return Some(start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

struct Killed(Box<dyn Child + Send + Sync>);
impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_chat_ends_with_its_terminal() {
    let e = Env::new();
    assert!(close_at(&e, &[], "/help", "", "/help").is_some(), "the chat still runs");
}

/// While the model answers, and the work is in the daemon and goes on.
#[test]
fn work_in_the_daemon_goes_on_without_the_terminal() {
    let e = Env::new();
    e.daemon();
    assert!(close_at(&e, &[], "/help", "slow", "Working").is_some(), "the chat still runs");
    wait("the work to be completed", || {
        e.json(&["task", "list"]).as_array().unwrap().iter().find(|t| t["state"] == "completed").cloned()
    });
}

#[test]
fn a_list_in_the_chat_ends_with_the_terminal() {
    let e = Env::new();
    assert!(close_at(&e, &[], "/help", "/model", "Tab asks the services").is_some(), "the list of models still runs");
}

#[test]
fn the_list_of_sessions_ends_with_the_terminal() {
    let e = Env::new();
    e.daemon().ok(&["run", "hello"]);
    assert!(
        close_at(&e, &["--resume"], "This directory", "", "This directory").is_some(),
        "the list of sessions still runs"
    );
}

#[test]
fn the_dashboard_ends_with_its_terminal() {
    let e = Env::new();
    e.daemon();
    assert!(close_at(&e, &["dashboard"], "HEALIX", "", "HEALIX").is_some(), "the dashboard still runs");
}
