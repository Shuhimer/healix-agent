//! Runs tests from one build of the whole workspace.
//!
//! `cargo test -p` selects other features of the dependencies than
//! `--workspace` does, and builds them once more for every such selection.
use crate::{command, root};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

/// Longer than any of the programs takes. CI would end the job without a word
/// about which test it was.
const LIMIT: Duration = Duration::from_secs(12 * 60);

struct Program {
    package: String,
    /// The crate itself, or a file in `tests`.
    unit: bool,
    name: String,
    exe: PathBuf,
    dir: PathBuf,
}

/// What to run of the programs that were built.
#[derive(Clone, Copy)]
pub enum Which<'a> {
    /// The tests inside of the crates.
    Units,
    /// The files in `tests` of all packages that this accepts.
    Files(fn(&str) -> bool),
    Unit(&'a str),
    File(&'a str, &'a str),
}

impl Which<'_> {
    fn takes(self, p: &Program) -> bool {
        match self {
            Self::Units => p.unit,
            Self::Files(f) => !p.unit && f(&p.package),
            Self::Unit(package) => p.unit && p.package == package,
            Self::File(package, name) => !p.unit && p.package == package && p.name == name,
        }
    }
}

fn program(m: &Value) -> Option<Program> {
    if m["reason"] != "compiler-artifact" || m["profile"]["test"] != true {
        return None;
    }
    // `path+file:///dir/name#0.1.0`, or `...#name@0.1.0` if the names differ.
    let (path, end) = m["package_id"].as_str()?.rsplit_once('#')?;
    let package = end.split_once('@').map_or_else(|| path.rsplit('/').next().unwrap_or(path), |(n, _)| n);
    Some(Program {
        package: package.into(),
        unit: !m["target"]["kind"].as_array()?.iter().any(|k| k == "test"),
        name: m["target"]["name"].as_str()?.into(),
        exe: m["executable"].as_str()?.into(),
        dir: Path::new(m["manifest_path"].as_str()?).parent()?.into(),
    })
}

fn built() -> Result<&'static [Program]> {
    static ALL: OnceLock<Vec<Program>> = OnceLock::new();
    if ALL.get().is_none() {
        let args = ["test", "--workspace", "--locked", "--no-run", "--message-format=json-render-diagnostics"];
        eprintln!("$ cargo {}", args.join(" "));
        let o = command("cargo").args(args).current_dir(root()).stderr(Stdio::inherit()).output()?;
        ensure!(o.status.success(), "the tests cannot be built");
        let lines = String::from_utf8(o.stdout)?;
        let all: Vec<_> =
            lines.lines().filter_map(|l| serde_json::from_str(l).ok()).filter_map(|m| program(&m)).collect();
        ensure!(!all.is_empty(), "cargo named no tests");
        let _ = ALL.set(all);
    }
    Ok(ALL.get().expect("set above"))
}

/// How many tests passed, by what the programs print at the end.
pub fn passed(out: &str) -> usize {
    out.lines()
        .filter_map(|l| l.strip_prefix("test result: "))
        .filter_map(|l| l.split(" passed").next()?.rsplit(' ').next()?.parse::<usize>().ok())
        .sum()
}

/// What a program printed, and how it ended. `None` if it had to be stopped.
fn run_for(c: &mut std::process::Command, limit: Duration) -> Result<(Option<ExitStatus>, String)> {
    let mut child = c.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
    let mut from = child.stdout.take().context("no output")?;
    let out = Arc::new(Mutex::new(vec![]));
    let (all, (done, ended)) = (out.clone(), mpsc::channel());
    std::thread::spawn(move || {
        let mut b = [0; 8192];
        while let Ok(n @ 1..) = from.read(&mut b) {
            all.lock().expect("nobody panics with it").extend(&b[..n]);
        }
        let _ = done.send(());
    });
    // The end of the output is the end of the program.
    let status = if ended.recv_timeout(limit).is_ok() {
        Some(child.wait()?)
    } else {
        // Something that it started may still hold its output.
        let s = child.try_wait()?;
        if s.is_none() {
            let _ = child.kill();
            child.wait()?;
        }
        None
    };
    let out = String::from_utf8_lossy(&out.lock().expect("nobody panics with it")).into_owned();
    Ok((status, out))
}

/// Run them one after the other, all also if one fails. Like cargo, a selected
/// file that does not exist is an error, and so is that nothing matched.
pub fn run(which: &[Which], args: &[&str]) -> Result<usize> {
    let start = Instant::now();
    let all = built()?;
    for w in which {
        ensure!(all.iter().any(|p| w.takes(p)), "there is no such test");
    }
    let (mut n, mut failed) = (0, vec![]);
    for p in all.iter().filter(|p| which.iter().any(|w| w.takes(p))) {
        let what = if p.unit { format!("{} (units)", p.package) } else { format!("{} {}", p.package, p.name) };
        eprintln!("  {what} {}", args.join(" "));
        let mut c = command(&p.exe);
        // What cargo sets, as far as a test looks at it.
        c.args(args).current_dir(&p.dir).env("CARGO_MANIFEST_DIR", &p.dir).env("CARGO_PKG_NAME", &p.package);
        let (status, out) = run_for(&mut c, LIMIT).with_context(|| p.exe.display().to_string())?;
        n += passed(&out);
        if !status.is_some_and(|s| s.success()) {
            print!("{out}");
            match status {
                Some(s) => println!("{what}: {s}"),
                None => println!(
                    "{what}: no end after {} minutes; the tests above are those that ended",
                    LIMIT.as_secs() / 60
                ),
            }
            failed.push(what);
        }
    }
    if !failed.is_empty() {
        bail!("tests failed: {}", failed.join(", "));
    }
    ensure!(n > 0, "no test matched: {}", args.join(" "));
    println!("{n} tests passed in {:.0}s", start.elapsed().as_secs_f32());
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_cargo_says_is_understood() {
        let m = |id: &str, kind: &str| {
            json!({"reason": "compiler-artifact", "package_id": id, "manifest_path": "/w/crates/app/Cargo.toml",
                "target": {"kind": [kind], "name": "sessions"}, "profile": {"test": true}, "executable": "/w/t/x"})
        };
        let p = program(&m("path+file:///w/crates/app#healix@0.1.4", "test")).unwrap();
        assert!(Which::File("healix", "sessions").takes(&p) && !Which::Units.takes(&p), "{}", p.package);
        assert!(Which::Files(|n| n == "healix").takes(&p) && !Which::File("healix-server", "sessions").takes(&p));
        assert_eq!((p.exe, p.dir), ("/w/t/x".into(), "/w/crates/app".into()));
        let p = program(&m("path+file:///w/xtask#0.1.4", "bin")).unwrap();
        assert!(Which::Unit("xtask").takes(&p) && !Which::File("xtask", "sessions").takes(&p));
        let mut lib = m("path+file:///w/xtask#0.1.4", "lib");
        lib["profile"]["test"] = json!(false);
        assert!(program(&lib).is_none() && program(&json!({"reason": "build-finished"})).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_hangs_is_stopped_and_what_it_said_is_kept() {
        let sh = |s: &str, limit| {
            let mut c = std::process::Command::new("sh");
            run_for(c.args(["-c", s]), Duration::from_millis(limit)).unwrap()
        };
        let start = Instant::now();
        assert_eq!(sh("echo one; exec sleep 60", 500), (None, "one\n".into()));
        assert!(start.elapsed() < Duration::from_secs(30));
        let (status, out) = sh("echo two; exit 3", 30_000);
        assert_eq!((status.unwrap().code(), out.as_str()), (Some(3), "two\n"));
    }

    #[test]
    fn results_are_added_up() {
        let line = |n: u32| format!("test result: ok. {n} passed; 0 failed; 1 ignored\n");
        assert_eq!(passed(&(line(3) + "test a ... ok\n" + &line(4))), 7);
        assert_eq!(passed("running 0 tests\n"), 0);
    }
}
