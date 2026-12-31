//! The launcher of the npm package, with stand-ins for npm and the program.
//! `cargo xtask test-npm` does it with the real ones.
#![cfg(unix)]
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Npm {
    dir: tempfile::TempDir,
    /// The real one, and where the launcher is told that it is.
    node: PathBuf,
    said: PathBuf,
}

fn script(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl Npm {
    /// Version 1.2.0 is installed. `install` is what npm does.
    fn new(install: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ask =
            Command::new("node").args(["-p", "process.execPath+'\\n'+process.platform+'-'+process.arch"]).output();
        let ask = ask.expect("NOT RUN: there is no Node.js on this computer");
        let ask = String::from_utf8(ask.stdout).unwrap();
        let (real, system) = ask.trim().split_once('\n').unwrap();
        // Beside the real one is the real npm. A copy does not run where its
        // libraries are looked for beside it, as with Homebrew.
        let (node, said) = (PathBuf::from(real), root.join("node/node"));
        std::fs::create_dir_all(root.join("prefix/bin")).unwrap();
        let package = root.join("prefix/lib/node_modules/@shuhimer/healix-agent");
        std::fs::create_dir_all(package.join("bin")).unwrap();
        let launcher = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/npm/healix.js");
        std::fs::copy(launcher, package.join("bin/healix.js")).unwrap();
        std::fs::write(package.join("package.json"), r#"{"version": "1.2.0", "optionalDependencies": {}}"#).unwrap();
        let program = package.join(format!("node_modules/@shuhimer/healix-agent-{system}/bin/healix"));
        // The first one leaves the request, all say what they were asked.
        script(
            &program,
            "echo \"ran $*\" >> \"$LOG\"\nif [ -e \"$ASK\" ]; then mv \"$ASK\" \"$HEALIX_NPM_REQUEST\"; eval \"$END\"; fi",
        );
        std::fs::copy(&program, program.with_extension("exe")).unwrap();
        script(&root.join("bin/npm"), &format!("echo \"npm $1 $(eval echo \\${{$#}})\" >> \"$LOG\"\n{install}"));
        Self { dir, node, said }
    }

    /// What ran after the program, and the exit status.
    fn run(&self, args: &[&str], request: &Value, end: &str, preload: Option<&str>) -> (Vec<String>, i32) {
        let root = self.dir.path().canonicalize().unwrap();
        let (log, ask, temp) = (root.join("log"), root.join("ask"), root.join("tmp"));
        let _ = std::fs::remove_file(&log);
        std::fs::create_dir_all(&temp).unwrap();
        std::fs::write(&ask, request.to_string()).unwrap();
        let mut c = Command::new(&self.node);
        let said = format!("process.execPath = {};\n{}", json!(self.said), preload.unwrap_or(""));
        std::fs::write(root.join("before.js"), said).unwrap();
        c.arg("-r").arg(root.join("before.js"));
        c.arg(root.join("prefix/lib/node_modules/@shuhimer/healix-agent/bin/healix.js")).args(args);
        c.env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display())).env("TMPDIR", &temp);
        // Node.js looks there where it takes the system for Windows.
        c.env("TEMP", &temp).env("TMP", &temp);
        c.env("LOG", &log).env("ASK", &ask).env("END", end).env_remove("HEALIX_NPM_TASK");
        let o = c.output().unwrap();
        let ran = std::fs::read_to_string(&log).unwrap();
        let mut ran = ran.lines().map(String::from);
        assert_eq!(ran.next().unwrap(), format!("ran {}", args.join(" ")), "{o:?}");
        assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0, "the request is left");
        (ran.collect(), o.status.code().unwrap())
    }
}

#[test]
fn only_newer_versions_and_known_ways_to_go_on_are_accepted() {
    let n = Npm::new("exit 0");
    let ask = |version: &str, then: Value| {
        let mut r = json!({"version": version, "wait": true});
        if !then.is_null() {
            r["then"] = then;
        }
        n.run(&["chat", "hello there"], &r, "exit 0", None)
    };
    let installs = |v: &str| format!("npm install @shuhimer/healix-agent@{v}");
    for v in ["1.2.1", "1.10.0", "2.0.0-rc.1"] {
        assert_eq!(ask(v, Value::Null), (vec![installs(v)], 0));
    }
    for v in ["1.2.0", "1.1.9", "0.99.0", "1.2.0-rc.9", "latest", "", "2.0.0 --registry=http://x", "https://x/y.tgz"] {
        assert_eq!(ask(v, Value::Null), (vec![], 0), "{v}");
        // The daemon was stopped for it.
        assert_eq!(ask(v, json!(["daemon", "start"])).0, ["ran daemon start"], "{v}");
    }
    for then in [
        json!(["daemon", "start"]),
        json!(["--home", "/a b", "daemon", "start"]),
        json!(["daemon", "replace"]),
        json!(["--home", "/a b", "daemon", "replace"]),
        json!(["--home", "/a b", "--json", "daemon", "replace"]),
        json!(["service", "start"]),
        json!(["service", "start", "--system"]),
        json!(["resume", "ses_1"]),
        json!(["--home", "/x", "--remote", "https://x", "resume", "ses_1"]),
        json!(["--standalone", "resume", "ses_1"]),
        json!(["version"]),
        json!(["chat", "hello there"]),
    ] {
        let line: Vec<_> = then.as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        assert_eq!(ask("1.3.0", then.clone()).0, [installs("1.3.0"), format!("ran {}", line.join(" "))]);
    }
    for then in [
        json!(["approval", "approve", "x"]),
        json!(["chat", "something else"]),
        json!(["--home", "/x", "config", "set", "a", "b"]),
        json!(["daemon", "start", "--more"]),
        json!(["daemon", "replace", "--more"]),
        json!(["--json", "daemon", "stop"]),
        json!(["--remote", "https://x", "daemon", "replace"]),
        json!(["--remote", "https://x", "daemon", "start"]),
        json!(["resume", "--permission"]),
        json!(["resume", "ses_1", "more"]),
        json!(["exec", "daemon start"]),
        json!([["daemon"], "start"]),
        json!("daemon start"),
        json!([]),
        Value::Bool(true),
    ] {
        assert_eq!(ask("1.3.0", then.clone()), (vec![], 0), "{then}");
    }
    for odd in [Value::Null, json!([]), json!("x"), json!({"version": ["2.0.0"], "wait": "x", "then": [1]})] {
        assert_eq!(n.run(&[], &odd, "exit 3", None), (vec![], 3), "{odd}");
    }
}

#[test]
fn the_daemon_is_started_again_whatever_happens_to_the_update() {
    let start = json!({"version": "1.3.0", "wait": true, "then": ["daemon", "start"]});
    let n = Npm::new("exit 1");
    let (ran, code) = n.run(&["update"], &start, "exit 0", None);
    assert_eq!((ran.last().unwrap().as_str(), ran.len(), code), ("ran daemon start", 2, 1));
    // The program ended in the middle: no update, but the daemon.
    let (ran, code) = n.run(&["update"], &start, "kill -INT $$", None);
    assert_eq!((ran, code), (vec!["ran daemon start".to_string()], 130));
    let resume = json!({"version": "1.3.0", "wait": true, "then": ["resume", "ses_1"]});
    assert_eq!(n.run(&["update"], &resume, "kill -INT $$", None), (vec![], 130));

    // As on Windows, where a program that runs cannot be replaced.
    let modules = n.dir.path().join("prefix/lib");
    std::fs::write(modules.join("healix.cmd"), "").unwrap();
    let windows = "const fs = require('fs'), open = fs.openSync;\
        Object.defineProperty(process, 'platform', {value: 'win32'});\
        fs.openSync = (p, ...a) => { if (`${p}`.endsWith('healix.exe')) throw new Error('EBUSY'); return open(p, ...a); };";
    let program = modules.join("node_modules/@shuhimer/healix-agent/node_modules/@shuhimer");
    let own = std::fs::read_dir(&program).unwrap().next().unwrap().unwrap().path();
    let cpu = own.file_name().unwrap().to_str().unwrap().rsplit('-').next().unwrap().to_string();
    std::fs::rename(&own, program.join(format!("healix-agent-win32-{cpu}"))).unwrap();
    let (ran, code) = n.run(&["update"], &start, "exit 0", Some(windows));
    assert_eq!((ran, code), (vec!["ran daemon start".to_string()], 1));
}

mod common;

#[test]
fn npm_job_stops_and_resumes_with_its_client() {
    use common::{BIN, Env, Tui};
    let e = Env::new();
    e.daemon();
    let n = Npm::new("exit 0");
    let package = n.dir.path().join("prefix/lib/node_modules/@shuhimer/healix-agent");
    let native = std::fs::read_dir(package.join("node_modules/@shuhimer"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("bin/healix");
    std::fs::remove_file(&native).unwrap();
    std::os::unix::fs::symlink(BIN, native).unwrap();
    let t = Tui::spawn_with(&e.home(), &e.work(), &["--norc", "--noprofile", "-i"], 110, 30, |c| {
        c.get_argv_mut()[0] = "/bin/bash".into();
        c.env("PS1", "ready> ");
        c.env("LC_ALL", "C");
        c.env("DISABLE_AUTOUPDATER", "1");
        c.env("LAUNCHER", package.join("bin/healix.js"));
    });
    t.wait("ready>");
    t.line("node \"$LAUNCHER\"");
    t.wait("? keys");
    t.send("draft-content").wait("draft-content");
    for _ in 0..3 {
        let before = t.written_count("Stopped");
        t.send("\x1a");
        t.wait_until("launcher stopped", |_| t.written_count("Stopped") > before);
        // Bash on macOS spells SIGSTOP as "Suspended (signal): 17" in jobs -l.
        let suspended = t.written_count("Suspended (signal): 17");
        let node = t.written_count("node \"$LAUNCHER\"");
        t.line("jobs -l");
        t.wait_until("shell reports stopped launcher", |_| {
            (t.written_count("Stopped") > before + 1 || t.written_count("Suspended (signal): 17") > suspended)
                && t.written_count("node \"$LAUNCHER\"") > node
        });
        let drafts = t.written_count("draft-content");
        t.line("fg");
        t.wait_until("draft restored", |_| t.written_count("draft-content") > drafts);
    }
    t.send("-after").wait("draft-content-after");
}
