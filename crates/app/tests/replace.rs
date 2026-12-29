//! An older daemon is replaced by the program that was updated, when nothing is
//! in progress. There is only one program to test with, so builds for tests can
//! be told to be another version (`HEALIX_TEST_VERSION`).
mod common;
use common::*;
use serde_json::Value;
use std::process::{Command, Output};

const OLD: &str = "0.0.1";

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}
/// Without what the computer of a developer or of CI says about updates.
fn cmd(e: &Env, version: &str, args: &[&str]) -> Command {
    let mut c = e.cmd(args);
    for v in ["CI", "DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
        c.env_remove(v);
    }
    if !version.is_empty() {
        c.env("HEALIX_TEST_VERSION", version);
    }
    c
}
fn old_daemon(e: &Env, version: &str) -> u64 {
    let o = cmd(e, version, &["daemon", "start"]).output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(alive(e)["version"], version);
    pid(e)
}
fn alive(e: &Env) -> Value {
    e.json(&["daemon", "status", "--alive"])
}
fn pid(e: &Env) -> u64 {
    alive(e)["pid"].as_u64().unwrap()
}
fn terminal(e: &Env, args: &[&str], more: &[(&str, &str)]) -> Tui {
    Tui::spawn_with(&e.home(), &e.work(), args, 110, 30, |c| {
        for v in ["CI", "DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
            c.env_remove(v);
        }
        more.iter().for_each(|(k, v)| c.env(k, v));
    })
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_conversation_brings_the_new_daemon_and_keeps_the_sessions() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    e.ok(&["run", "hello"]);
    let done = e.json(&["task", "list"])[0].clone();
    let kept = done["session"].as_str().unwrap();
    // What only looks, and scripts, change nothing.
    for args in [&["daemon", "status"][..], &["session", "list"], &["doctor"], &["run", "hello"]] {
        cmd(&e, "", args).output().unwrap();
        assert_eq!(pid(&e), old, "{args:?}");
    }
    let mut t = terminal(&e, &["resume", kept], &[]);
    t.wait(&format!("The daemon was replaced: {OLD} → "));
    let screen = t.wait("›");
    assert!(!screen.contains("daemon restart"), "{screen}");
    let v = alive(&e);
    assert!(v["pid"] != old && v["version"] != OLD, "{v}");
    t.line("and again");
    t.wait_until("an answer", |s| s.matches("Hello! I heard you.").count() >= 1);
    t.line("/exit");
    t.exit_code();
    assert_eq!(e.json(&["task", "show", done["id"].as_str().unwrap()])["state"], "completed");
    let info = e.json(&["daemon", "status"]);
    assert_eq!(info["safe_mode"], false);
    // It is not older now.
    let new = pid(&e);
    let mut t = terminal(&e, &["resume", kept], &[]);
    let screen = t.wait("›");
    assert!(!screen.contains("replaced"), "{screen}");
    t.line("/exit");
    t.exit_code();
    assert_eq!(pid(&e), new);
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_single_request_in_a_terminal_does_it_too() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    let mut t = terminal(&e, &["run", "hello"], &[]);
    t.wait("Hello! I heard you.");
    t.wait("The daemon was replaced");
    assert_eq!(t.exit_code(), 0);
    assert_ne!(pid(&e), old);
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn work_in_progress_keeps_the_old_daemon_until_later() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    let task = e.json(&["run", "--background", "slow work"]);
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(o.status.success() && text(&o).contains("daemon restart"), "{}", text(&o));
    assert!(text(&o).contains("because work is in progress"), "{}", text(&o));
    // The answer comes after the program has asked the daemon and was refused.
    let mut t = terminal(&e, &["run", "hello"], &[]);
    let screen = t.wait("Hello! I heard you.");
    assert!(!screen.contains("was replaced"), "{screen}");
    assert_eq!((t.exit_code(), pid(&e)), (0, old));
    let id = task["id"].as_str().unwrap();
    assert_eq!(e.wait_task(id, "completed")["attempt"], 1);
    // Its session may be held for a moment longer.
    let start = std::time::Instant::now();
    loop {
        let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
        if text(&o).contains("was replaced") {
            break;
        }
        assert!(start.elapsed().as_secs() < 60 && pid(&e) == old, "{}", text(&o));
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert_ne!(pid(&e), old);
    assert_eq!(e.json(&["task", "show", id])["attempt"], 1);
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn it_never_goes_back_and_can_be_switched_off() {
    let e = Env::new();
    let old = old_daemon(&e, "1.0.0-rc.2");
    let tries = |version: &str, more: &[(&str, &str)]| {
        let o = cmd(&e, version, &["daemon", "replace"]).envs(more.iter().copied()).output().unwrap();
        assert_eq!(pid(&e), old, "{version} {more:?}: {}", text(&o));
        text(&o)
    };
    for v in ["1.0.0-rc.2", "1.0.0-rc.1", "0.9.9"] {
        assert_eq!(tries(v, &[]), "", "{v}");
    }
    let hint = "daemon restart";
    for v in ["DISABLE_AUTOUPDATER", "DISABLE_UPDATES"] {
        assert!(tries("1.0.0", &[(v, "1")]).contains(hint), "{v}");
    }
    assert!(!tries("1.0.0", &[("HEALIX_AGENT_CHILD", "1")]).contains(hint), "the agent has no part in it");
    for (set, back) in [(["updates.replace_daemon", "false"], "true"), (["updates.mode", "off"], "ask")] {
        e.ok(&["config", "set", set[0], set[1]]);
        assert!(tries("1.0.0", &[]).contains(hint), "{set:?}");
        let mut t = terminal(&e, &[], &[("HEALIX_TEST_VERSION", "1.0.0")]);
        t.wait(hint);
        t.line("/exit");
        t.exit_code();
        assert_eq!(pid(&e), old);
        e.ok(&["config", "set", set[0], back]);
    }
    let o = cmd(&e, "1.0.0", &["daemon", "replace"]).output().unwrap();
    assert!(text(&o).contains("1.0.0-rc.2 → 1.0.0") && pid(&e) != old, "{}", text(&o));
}

/// Each start counts until the daemon has ended in order. Three that did not
/// would lead to safe mode.
#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_replacement_is_no_crash() {
    let e = Env::new();
    old_daemon(&e, "0.1.0");
    for v in ["0.2.0", "0.3.0", "0.4.0", "0.5.0", "0.6.0"] {
        let o = cmd(&e, v, &["daemon", "replace"]).output().unwrap();
        assert!(text(&o).contains(&format!("→ {v}")), "{}", text(&o));
        let v = e.json(&["daemon", "status"]);
        assert_eq!(v["safe_mode"], false, "{v}");
    }
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn several_at_once_end_with_one_daemon() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    let mut all: Vec<_> = (0..4).map(|_| cmd(&e, "", &["daemon", "replace"])).collect();
    // These find none for a moment, and are not to start one or work alone.
    all.extend((0..4).map(|_| cmd(&e, "", &["--json", "daemon", "status", "--alive"])));
    all.extend((0..4).map(|_| cmd(&e, "", &["session", "list"])));
    let all: Vec<_> = all
        .iter_mut()
        .map(|c| c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap())
        .collect();
    let said: Vec<_> = all.into_iter().map(|c| c.wait_with_output().unwrap()).collect();
    let done = said[..4].iter().filter(|o| text(o).contains("was replaced")).count();
    assert!(done <= 1, "{said:?}");
    assert!(said[..4].iter().chain(&said[8..]).all(|o| o.status.success()), "{said:?}");
    if done == 0 {
        // They kept each other from it.
        assert_eq!(pid(&e), old);
        assert!(text(&cmd(&e, "", &["daemon", "replace"]).output().unwrap()).contains("was replaced"));
    }
    let new = pid(&e);
    assert_ne!(new, old);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(pid(&e), new);
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_new_daemon_that_does_not_start_is_said_and_not_tried_again() {
    let e = Env::new();
    old_daemon(&e, OLD);
    let settings = e.home().join("config/settings.json");
    let good = std::fs::read(&settings).unwrap();
    let c = cmd(&e, "", &["daemon", "replace"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The old one has agreed and is ending; the new one reads this.
    let state = e.home().join("data/update.json");
    wait("it has begun", || std::fs::read_to_string(&state).ok().filter(|s| !s.contains("\"daemon\":\"\"")));
    std::fs::write(&settings, "{ broken").unwrap();
    let o = c.wait_with_output().unwrap();
    let said = text(&o);
    assert_eq!(o.status.code(), Some(4), "{said}");
    assert!(said.contains(OLD) && said.contains("No daemon runs now") && said.contains("daemon start"), "{said}");
    std::fs::write(&settings, good).unwrap();
    assert_eq!(e.run(&["daemon", "status"]).status.code(), Some(4));
    let old = old_daemon(&e, OLD);
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(text(&o).contains("daemon restart") && pid(&e) == old, "{}", text(&o));
    // The next version is another chance.
    let o = cmd(&e, "98.0.0", &["daemon", "replace"]).output().unwrap();
    assert!(text(&o).contains("→ 98.0.0"), "{}", text(&o));
}

/// The program that asked is killed after the old daemon has agreed.
#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn an_end_in_the_middle_leaves_no_daemon_and_nothing_to_repair() {
    let e = Env::new();
    old_daemon(&e, OLD);
    e.ok(&["run", "hello"]);
    let task = e.json(&["task", "list"])[0].clone();
    let mut c = cmd(&e, "", &["daemon", "replace"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    let state = e.home().join("data/update.json");
    wait("it has begun", || std::fs::read_to_string(&state).ok().filter(|s| !s.contains("\"daemon\":\"\"")));
    c.kill().unwrap();
    c.wait().unwrap();
    let lock = e.home().join("data/daemon.lock");
    wait("the old one is gone", || (!healix_platform::sys::FileLock::held(&lock)).then_some(()));
    assert_eq!(e.run(&["daemon", "status"]).status.code(), Some(4));
    e.daemon();
    let v = e.json(&["daemon", "status"]);
    assert!(v["safe_mode"] == false && v["version"] != OLD, "{v}");
    assert_eq!(e.json(&["task", "show", task["id"].as_str().unwrap()])["state"], "completed");
}

#[test]
fn a_daemon_that_somebody_else_runs_stays() {
    let e = Env::new();
    let mut c = cmd(&e, OLD, &["daemon", "run", "--foreground"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait("the daemon", || e.run(&["daemon", "status", "--alive"]).status.success().then_some(()));
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(text(&o).contains("daemon restart"), "{}", text(&o));
    assert_eq!(pid(&e), u64::from(c.id()));
    e.ok(&["daemon", "stop"]);
    assert!(c.wait().unwrap().success());
}

/// The system is not asked there who is at the other end, so nothing about the
/// variables is told and the daemon is not replaced.
#[cfg(windows)]
#[test]
fn on_windows_it_stays() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(o.status.success() && text(&o).contains("daemon restart"), "{}", text(&o));
    let mut t = terminal(&e, &["run", "hello"], &[]);
    t.wait("Hello! I heard you.");
    assert_eq!((t.exit_code(), pid(&e)), (0, old));
}

/// Without the key that the settings name, the new one could not work.
#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_daemon_that_has_a_key_that_is_not_here_stays() {
    let e = Env::with("[providers.other]\nkind = 'mock'\nmodels = ['x']\napi_key = 'env:HEALIX_TEST_SOME_KEY'\n");
    let o = cmd(&e, OLD, &["daemon", "start"]).env("HEALIX_TEST_SOME_KEY", "k-1234567").output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let old = pid(&e);
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(text(&o).contains("daemon restart") && pid(&e) == old, "{}", text(&o));
    let o = cmd(&e, "", &["daemon", "replace"]).env("HEALIX_TEST_SOME_KEY", "k-1234567").output().unwrap();
    assert!(text(&o).contains("was replaced"), "{}", text(&o));
}

/// The address says nothing about the directory.
#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_daemon_of_another_directory_stays() {
    let (e, other) = (Env::new(), Env::new());
    let socket = e.dir.path().join("s").display().to_string();
    let socket = if cfg!(windows) { format!(r"\\.\pipe\hx-test-{}", std::process::id()) } else { socket };
    let at = |e: &Env, version: &str, args: &[&str]| {
        let o = cmd(e, version, args).env("HEALIX_SOCKET", &socket).output().unwrap();
        assert!(o.status.success(), "{}", text(&o));
        text(&o)
    };
    at(&e, OLD, &["daemon", "start"]);
    let instance = || {
        let v: Value = serde_json::from_str(&at(&e, "", &["--json", "daemon", "status", "--alive"])).unwrap();
        v["instance_id"].clone()
    };
    let before = instance();
    let said = at(&other, "", &["daemon", "replace"]);
    assert!(said.contains("daemon restart"), "{said}");
    assert_eq!(instance(), before);
    assert!(!other.home().join("data/daemon.lock").exists(), "none was started for the other one");
    assert!(at(&e, "", &["daemon", "replace"]).contains("was replaced"));
    at(&e, "", &["daemon", "stop"]);
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn other_surroundings_keep_it() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    let settings = e.home().join("config/settings.json").display().to_string();
    let path = std::env::split_paths(&std::env::var_os("PATH").unwrap()).next().unwrap();
    for (k, v) in
        [("HEALIX_CONFIG", settings.as_str()), ("HTTPS_PROXY", "http://127.0.0.1:9"), ("PATH", path.to_str().unwrap())]
    {
        let o = cmd(&e, "", &["daemon", "replace"]).env(k, v).output().unwrap();
        assert!(o.status.success() && text(&o).contains("daemon restart"), "{k}: {}", text(&o));
        assert!(text(&o).contains(&format!("cannot be compared: {k}.")) && !text(&o).contains(v), "{}", text(&o));
        assert_eq!(pid(&e), old, "{k}");
    }
    // Not promised, and said so in the guide. The home is the same either way.
    let home = e.home().display().to_string();
    let mut c = cmd(&e, "", &["--home", &home, "--json", "daemon", "replace"]);
    let o = c.env_remove("HEALIX_HOME").env("SSH_AUTH_SOCK", "/x").env("LC_ALL", "C").output().unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v["replaced"] == true && pid(&e) != old, "{}", text(&o));
}

/// The version is installed and the person wants to work: that the daemon could
/// not be asked is no reason to fail.
#[test]
fn what_goes_wrong_before_it_is_touched_fails_nothing() {
    let e = Env::new();
    let old = old_daemon(&e, OLD);
    let lock = e.home().join("data/daemon-replace.lock");
    std::fs::create_dir(&lock).unwrap();
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(o.status.success() && text(&o).contains("daemon restart"), "{}", text(&o));
    let mut t = terminal(&e, &["run", "hello"], &[]);
    t.wait("Hello! I heard you.");
    assert_eq!((t.exit_code(), pid(&e)), (0, old));
}

#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_lost_answer_is_looked_into() {
    let e = Env::new();
    let o = cmd(&e, OLD, &["daemon", "start"]).env("HEALIX_TEST_NO_ANSWER", "1").output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let old = pid(&e);
    let o = cmd(&e, "", &["daemon", "replace"]).output().unwrap();
    assert!(o.status.success() && text(&o).contains("was replaced"), "{}", text(&o));
    assert_ne!(pid(&e), old);
}

/// Who comes meanwhile is told what it waits for, and does not work alone.
#[test]
#[cfg_attr(windows, ignore = "see on_windows_it_stays")]
fn a_slow_start_is_waited_for_and_no_failure() {
    let e = Env::new();
    let piped = std::process::Stdio::piped;
    old_daemon(&e, OLD);
    let mut first = cmd(&e, "", &["daemon", "replace"]);
    let first = first.env("HEALIX_TEST_SLOW_START", "8").stdout(piped()).stderr(piped()).spawn().unwrap();
    let state = e.home().join("data/update.json");
    wait("it has begun", || std::fs::read_to_string(&state).ok().filter(|s| !s.contains("\"daemon\":\"\"")));
    let o = cmd(&e, "", &["--json", "session", "list"]).output().unwrap();
    assert!(o.status.success() && String::from_utf8_lossy(&o.stderr).contains("is being replaced"), "{}", text(&o));
    serde_json::from_slice::<Value>(&o.stdout).unwrap();
    let o = first.wait_with_output().unwrap();
    assert!(text(&o).contains("is being replaced") && text(&o).contains("was replaced"), "{}", text(&o));

    // Longer than anybody waits.
    let slow = [("HEALIX_TEST_SLOW_START", "6"), ("HEALIX_TEST_REPLACE_SECS", "1")];
    let o = cmd(&e, "98.0.0", &["daemon", "replace"]).envs(slow).output().unwrap();
    assert_eq!(o.status.code(), Some(4), "{}", text(&o));
    assert!(text(&o).contains("still starting") && !text(&o).contains("No daemon runs"), "{}", text(&o));
    wait("it comes", || e.run(&["daemon", "status", "--alive"]).status.success().then_some(()));
    assert_eq!(alive(&e)["version"], "98.0.0");
    let o = cmd(&e, "98.1.0", &["daemon", "replace"]).output().unwrap();
    assert!(text(&o).contains("→ 98.1.0"), "{}", text(&o));
}

/// 0.1.6 and earlier do not know the request. They are asked nothing.
#[cfg(unix)]
#[test]
fn a_daemon_that_does_not_know_the_request_is_left_alone() {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};
    let e = Env::new();
    let socket = e.dir.path().join("s");
    let l = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let asked = Arc::new(Mutex::new(vec![]));
    let heard = asked.clone();
    let user = healix_platform::sys::username();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let (mut s, heard, user) = (s.unwrap(), heard.clone(), user.clone());
            std::thread::spawn(move || {
                for line in BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok) {
                    let r: Value = serde_json::from_str(&line).unwrap();
                    heard.lock().unwrap().push(r["method"].as_str().unwrap().to_string());
                    let hello = json!({"protocol": 1, "server_id": "srv_x", "instance_id": "run_x", "version": "0.0.6",
                        "role": "operator", "capabilities": ["sessions", "tasks"], "hostname": "h", "os": "linux",
                        "arch": "x", "user": user, "pid": 1, "started_at": "", "client_id": "c"});
                    let _ = writeln!(s, "{}", json!({"jsonrpc": "2.0", "id": r["id"], "result": hello}));
                }
            });
        }
    });
    let o = cmd(&e, "", &["daemon", "replace"]).env("HEALIX_SOCKET", &socket).output().unwrap();
    assert!(o.status.success() && text(&o).contains("daemon restart"), "{}", text(&o));
    let asked = asked.lock().unwrap().clone();
    assert!(asked.contains(&"hello".to_string()) && asked.iter().all(|m| m == "hello" || m == "ping"), "{asked:?}");
}
