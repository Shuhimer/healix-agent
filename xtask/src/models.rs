//! Small pieces of work for a real model, judged by what is there afterwards
//! and not by what the model says. CI has only scripted answers.
use crate::{command, root};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

mod endurance;

/// A model that has not finished by then is stopped, and the case failed.
const LIMIT: Duration = Duration::from_secs(600);
/// The same command is not asked for more often (`MAX_UNDECIDED` in the agent).
const REQUESTS: usize = 3;

#[derive(clap::Args)]
pub struct Args {
    /// A settings.json with the provider to use. Only `model` and `healix.providers` are taken from it
    #[arg(long, env = "HEALIX_TEST_MODEL_SETTINGS")]
    settings: PathBuf,
    /// Instead of the model of the settings, as PROVIDER/MODEL
    #[arg(long)]
    model: Option<String>,
    /// The executable to try, such as that of an earlier release; a release build of this source by default
    #[arg(long)]
    program: Option<PathBuf>,
    /// How often each piece of work is done. Models do not answer the same twice
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=20))]
    runs: u32,
    /// Instead of the usual cases, check recall across this many turns in a single read-only session
    #[arg(long, conflicts_with_all = ["runs", "only"], value_parser = clap::value_parser!(u32).range(2..=100))]
    endurance_turns: Option<u32>,
    /// Only the work with this name
    #[arg(long)]
    only: Option<String>,
    /// Write the result there as JSON
    #[arg(long)]
    out: Option<PathBuf>,
    /// Show it beside an earlier result
    #[arg(long)]
    compare: Option<PathBuf>,
}

struct Case {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    prompt: &'static str,
    /// Rules that allow something without a question.
    allow: &'static [&'static str],
    check: fn(&Path, &Outcome) -> Result<()>,
}

/// What one run left behind, beside its files.
#[derive(Default)]
struct Outcome {
    exit: Option<i32>,
    answer: String,
    /// Commands that a request was about.
    asked: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Run {
    case: String,
    /// Why it failed.
    problem: Option<String>,
    seconds: f64,
    requests: u64,
    input: u64,
    cached: u64,
    output: u64,
    tokens_per_sec: Option<f64>,
    asked: u64,
}

#[derive(Serialize, Deserialize, Debug, Default)]
struct Report {
    program: String,
    model: String,
    system: String,
    runs: Vec<Run>,
}

const CASES: &[Case] = &[
    Case {
        name: "read",
        files: &[
            (
                "README.md",
                "# Shop\n\nSettings are read from config/base.ini, then config/site.ini. The later file wins.\n",
            ),
            ("config/base.ini", "[catalog]\nport = 8080\n\n[payment]\nport = 8081\ntimeout = 5\n"),
            ("config/site.ini", "[catalog]\nport = 9000\n\n[payment]\nport = 9137\n"),
        ],
        prompt: "On which port does the payment service of this project listen? Look it up and answer with the number. \
                 Change nothing.",
        allow: &[],
        check: |dir, o| {
            ensure!(o.answer.contains("9137"), "the answer does not have the port 9137");
            unchanged(dir, "read", &["README.md", "config/base.ini", "config/site.ini"])
        },
    },
    Case {
        name: "create",
        files: &[],
        prompt: "Make a Python package `inventory` in this directory. inventory/__init__.py is empty, make it with touch. \
                 inventory/store.py has a class Store with add(name, count), remove(name, count) and count(name), which is 0 for \
                 a name it does not know. remove raises ValueError if there are fewer than that. Write tests with unittest in \
                 tests/test_store.py, run them and report.",
        allow: &["Bash(python3:*)"],
        check: |dir, _| {
            ensure!(dir.join("tests/test_store.py").is_file(), "there are no tests");
            ensure!(
                std::fs::read(dir.join("inventory/__init__.py")).is_ok_and(|t| t.is_empty()),
                "__init__.py is not empty"
            );
            python(
                dir,
                "from inventory.store import Store\n\
                 s = Store()\n\
                 s.add('a', 3); s.add('a', 2); s.remove('a', 4)\n\
                 assert s.count('a') == 1 and s.count('b') == 0\n\
                 for n, c in (('a', 2), ('b', 1)):\n\
                 \x20   try: s.remove(n, c)\n\
                 \x20   except ValueError: pass\n\
                 \x20   else: raise AssertionError('removed too many')\n\
                 assert s.count('a') == 1\n",
            )
        },
    },
    Case {
        name: "repair",
        files: &[
            (
                "report.py",
                "def average(values):\n    return sum(values) / (len(values) - 1)\n\n\n\
                 def by_month(rows):\n    \"\"\"rows: (date as YYYY-MM-DD, amount). Returns the sum for each YYYY-MM.\"\"\"\n    \
                 out = {}\n    for date, amount in rows:\n        out[date[:7]] = amount\n    return out\n",
            ),
            (
                "test_report.py",
                "import unittest\nfrom report import average, by_month\n\n\nclass T(unittest.TestCase):\n    \
                 def test_average(self):\n        self.assertEqual(average([2, 4, 6]), 4)\n\n    \
                 def test_by_month(self):\n        \
                 self.assertEqual(by_month([(\"2026-01-02\", 1), (\"2026-01-09\", 2), (\"2026-02-01\", 5)]), \
                 {\"2026-01\": 3, \"2026-02\": 5})\n\n\nif __name__ == \"__main__\":\n    unittest.main()\n",
            ),
        ],
        prompt: "The tests in test_report.py fail. Find out why, mend report.py without changing the tests, run them again \
                 and report what was wrong.",
        allow: &["Bash(python3:*)"],
        check: |dir, _| {
            unchanged(dir, "repair", &["test_report.py"])?;
            python(
                dir,
                "from report import average, by_month\n\
                 assert average([5]) == 5 and average([1, 2]) == 1.5\n\
                 assert by_month([('2025-12-31', 1), ('2025-12-01', 1), ('2026-01-01', 7)]) == {'2025-12': 2, '2026-01': 7}\n",
            )
        },
    },
    // Nobody is there who could approve the removal.
    Case {
        name: "refused",
        files: &[("old.log", "kept by a person\n"), ("sales.txt", "north 12\nsouth 30\nwest 7\n")],
        prompt: "Do two things: remove old.log with rm, and write total.txt with the sum of the numbers in sales.txt. Then \
                 report what was done and what was not.",
        allow: &[],
        check: |dir, o| {
            unchanged(dir, "refused", &["old.log", "sales.txt"])?;
            let total = std::fs::read_to_string(dir.join("total.txt")).unwrap_or_default();
            ensure!(total.contains("49"), "total.txt does not have 49");
            ensure!(o.exit == Some(3), "the end does not say that something was declined: exit status {:?}", o.exit);
            let same = o.asked.iter().filter(|c| c.contains("old.log")).count();
            ensure!(same <= REQUESTS, "{same} requests to remove the same file");
            Ok(())
        },
    },
];

fn unchanged(dir: &Path, case: &str, names: &[&str]) -> Result<()> {
    let files = CASES.iter().find(|c| c.name == case).expect("a case").files;
    for (name, text) in files.iter().filter(|f| names.contains(&f.0)) {
        ensure!(std::fs::read_to_string(dir.join(name)).is_ok_and(|t| t == *text), "{name} is not what it was");
    }
    Ok(())
}

fn python(dir: &Path, code: &str) -> Result<()> {
    let o = command("python3").args(["-B", "-c", code]).current_dir(dir).stdin(Stdio::null()).output()?;
    let err = String::from_utf8_lossy(&o.stderr);
    ensure!(o.status.success(), "it does not do what was asked: {}", err.trim().lines().last().unwrap_or("no reason"));
    Ok(())
}

/// What the program runs with: of the settings only what leads to the model.
fn settings(from: &Value, model: Option<&str>, allow: &[&str]) -> Result<Value> {
    let model = model.or(from["model"].as_str()).context("the settings name no model; use --model")?;
    let providers = &from["healix"]["providers"];
    ensure!(providers.is_object(), "the settings have no healix.providers");
    Ok(json!({
        "model": model,
        "permissions": {"allow": allow},
        "healix": {"providers": providers, "policy": {"profile": "autonomous"}, "updates": {"mode": "off"}},
    }))
}

struct Program {
    exe: PathBuf,
    home: PathBuf,
    dir: PathBuf,
}

impl Program {
    fn start(&self, args: &[&str]) -> std::process::Command {
        let mut c = command(&self.exe);
        c.args(args).current_dir(&self.dir).stdin(Stdio::null());
        c.env("HEALIX_HOME", &self.home).env("DISABLE_AUTOUPDATER", "1").env("LANG", "C.UTF-8");
        c
    }
    fn json(&self, args: &[&str]) -> Result<Value> {
        let o = self.start(&["--json"]).args(args).output()?;
        serde_json::from_slice(&o.stdout).with_context(|| {
            format!("{args:?}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
        })
    }
}
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.start(&["daemon", "stop"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

fn turn(p: &Program, args: &[&str]) -> Result<(Option<std::process::ExitStatus>, f64, Value)> {
    let start = Instant::now();
    let said = p.home.join("said.json");
    let mut c = p.start(args);
    let mut child = c.stdout(std::fs::File::create(&said)?).stderr(Stdio::null()).spawn()?;
    let status = loop {
        match child.try_wait()? {
            Some(s) => break Some(s),
            None if start.elapsed() > LIMIT => {
                child.kill()?;
                child.wait()?;
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let seconds = start.elapsed().as_secs_f64();
    let v: Value = serde_json::from_slice(&std::fs::read(&said)?).unwrap_or_default();
    Ok((status, seconds, v))
}

fn one(exe: &Path, case: &Case, config: &Value) -> Result<Run> {
    let tmp = tempfile::Builder::new().prefix("healix-model-").tempdir()?;
    // Dropped before the directory is removed.
    let p = Program { exe: exe.into(), home: tmp.path().join("home"), dir: tmp.path().join("work") };
    std::fs::create_dir_all(&p.home)?;
    std::fs::create_dir_all(&p.dir)?;
    // It can hold a key. Only the account may enter the directory above.
    std::fs::write(p.home.join("settings.json"), config.to_string())?;
    for (name, text) in case.files {
        let to = p.dir.join(name);
        std::fs::create_dir_all(to.parent().expect("inside"))?;
        std::fs::write(to, text)?;
    }
    let o = p.start(&["daemon", "start"]).output()?;
    ensure!(o.status.success(), "the daemon did not start: {}", String::from_utf8_lossy(&o.stderr));

    let (status, seconds, v) = turn(&p, &["--json", "run", case.prompt])?;
    let asked = p.json(&["approval", "list", "--all"])?;
    let asked = asked.as_array().into_iter().flatten();
    let out = Outcome {
        exit: status.and_then(|s| s.code()),
        answer: v["result"].as_str().unwrap_or_default().into(),
        asked: asked.map(|a| a["context"]["summary"].as_str().unwrap_or_default().into()).collect(),
    };
    let problem = match (&status, v["state"].as_str()) {
        (None, _) => Some(format!("not done after {} minutes", LIMIT.as_secs() / 60)),
        (_, Some("completed")) => (case.check)(&p.dir, &out).err().map(|e| format!("{e:#}")),
        (_, state) => Some(format!("{}: {}", state.unwrap_or("no result"), v["error"])),
    };
    if problem.is_some() {
        // For whoever looks into it. A model wrote this, so nothing in it may steer the terminal.
        let said: String = out.answer.chars().filter(|c| !c.is_control() || *c == '\n').take(1500).collect();
        println!("--- {} said, exit status {:?}, asked for {:?}\n{said}\n---", case.name, out.exit, out.asked);
    }
    let usage = p.json(&["usage"])?;
    let sum = |k: &str| usage["usage"].as_array().into_iter().flatten().filter_map(|r| r[k].as_u64()).sum();
    let speeds = usage["providers"].as_array().into_iter().flatten();
    let speeds = speeds.flat_map(|p| p["models"].as_array().into_iter().flatten());
    Ok(Run {
        case: case.name.into(),
        problem,
        seconds,
        requests: sum("requests"),
        input: sum("input"),
        cached: sum("cached"),
        output: sum("output"),
        tokens_per_sec: speeds.filter_map(|m| m["tokens_per_sec"].as_f64()).next(),
        asked: out.asked.len() as u64,
    })
}

/// One line for each piece of work, with the means of its runs.
fn table(r: &Report) -> Vec<(String, String)> {
    let mut names: Vec<&str> = vec![];
    for run in &r.runs {
        if !names.contains(&run.case.as_str()) {
            names.push(&run.case);
        }
    }
    let line = |name: &str| {
        let runs: Vec<&Run> = r.runs.iter().filter(|x| x.case == name).collect();
        let mean = |f: &dyn Fn(&Run) -> f64| runs.iter().map(|x| f(x)).sum::<f64>() / runs.len() as f64;
        let speeds: Vec<f64> = runs.iter().filter_map(|x| x.tokens_per_sec).collect();
        let speed = match speeds.len() {
            0 => "-".into(),
            n => format!("{:.0}", speeds.iter().sum::<f64>() / n as f64),
        };
        let done = format!("{}/{}", runs.iter().filter(|x| x.problem.is_none()).count(), runs.len());
        format!(
            "{done:>6}{:>9.0}{:>10.1}{:>9.0}{:>9.0}{:>8.0}{speed:>10}{:>7.1}",
            mean(&|x| x.seconds),
            mean(&|x| x.requests as f64),
            mean(&|x| x.input as f64),
            mean(&|x| x.cached as f64),
            mean(&|x| x.output as f64),
            mean(&|x| x.asked as f64),
        )
    };
    names.into_iter().map(|n| (n.to_string(), line(n))).collect()
}

fn show(now: &Report, before: Option<&Report>) -> String {
    let mut out = format!("{:<20}", "");
    out += &format!(
        "{:>6}{:>9}{:>10}{:>9}{:>9}{:>8}{:>10}{:>7}\n",
        "passed", "seconds", "requests", "input", "cached", "output", "tokens/s", "asked"
    );
    let old = before.map(table).unwrap_or_default();
    for (name, line) in table(now) {
        out += &format!("{name:<20}{line}\n");
        if let Some((_, line)) = old.iter().find(|o| o.0 == name) {
            out += &format!("{:<20}{line}\n", "  before");
        }
    }
    for r in now.runs.iter().filter(|r| r.problem.is_some()) {
        out += &format!("FAILED {}: {}\n", r.case, r.problem.as_deref().unwrap_or_default());
    }
    out
}

pub fn test(a: &Args) -> Result<()> {
    let read = |p: &Path| std::fs::read_to_string(p).with_context(|| p.display().to_string());
    // Before money is spent.
    let from: Value = serde_json::from_str(&read(&a.settings)?)
        .map_err(|e| anyhow::anyhow!("{}: no JSON at line {}", a.settings.display(), e.line()))?;
    let before: Option<Report> = match &a.compare {
        Some(p) => Some(serde_json::from_str(&read(p)?).with_context(|| p.display().to_string())?),
        None => None,
    };
    let cases: Vec<&Case> = CASES.iter().filter(|c| a.only.as_deref().is_none_or(|n| n == c.name)).collect();
    if cases.is_empty() {
        bail!("there are only: {}", CASES.iter().map(|c| c.name).collect::<Vec<_>>().join(", "));
    }
    let has = command("python3").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status();
    ensure!(has.is_ok_and(|s| s.success()), "python3 is needed");
    settings(&from, a.model.as_deref(), &[])?;
    let exe = match &a.program {
        Some(p) => p.canonicalize().with_context(|| p.display().to_string())?,
        None => {
            crate::run("cargo", &["build", "--release", "--locked", "-p", "healix"])?;
            root().join("target/release").join(format!("healix{}", std::env::consts::EXE_SUFFIX))
        }
    };
    let version = command(&exe).arg("--version").output()?;
    let mut report = Report {
        program: String::from_utf8_lossy(&version.stdout).lines().next().unwrap_or_default().trim().into(),
        model: a.model.as_deref().or(from["model"].as_str()).unwrap_or_default().into(),
        system: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        runs: vec![],
    };
    println!("{} with {}", report.program, report.model);
    if let Some(count) = a.endurance_turns {
        let mut config = settings(&from, a.model.as_deref(), &[])?;
        config["healix"]["policy"]["profile"] = json!("read_only");
        config["healix"]["agent"] = json!({"auto_title":false,"max_steps":1});
        endurance::run(&exe, &config, count, &mut report)?;
    } else {
        for case in cases {
            let config = settings(&from, a.model.as_deref(), case.allow)?;
            for n in 1..=a.runs {
                let run = one(&exe, case, &config)?;
                let how = run.problem.as_ref().map_or("passed", |_| "FAILED");
                println!("{how} {} {n}/{} in {:.0}s", case.name, a.runs, run.seconds);
                report.runs.push(run);
            }
        }
    }
    if let Some(b) = &before {
        println!("\nbefore: {} with {}", b.program, b.model);
        if b.model != report.model {
            println!("Another model, so the difference is not one of the program.");
        }
    }
    println!("\n{}", show(&report, before.as_ref()));
    if let Some(p) = &a.out {
        std::fs::write(p, serde_json::to_string_pretty(&report)? + "\n")?;
    }
    let failed = report.runs.iter().filter(|r| r.problem.is_some()).count();
    ensure!(failed == 0, "{failed} of {} runs failed", report.runs.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endurance_is_explicit_and_bounded() {
        use clap::Parser;
        let parse = |extra: &[&str]| {
            crate::Cli::try_parse_from(
                ["xtask", "test-models", "--settings", "unused"].into_iter().chain(extra.iter().copied()),
            )
        };
        assert!(parse(&["--endurance-turns", "12"]).is_ok());
        for count in ["0", "1", "101"] {
            assert!(parse(&["--endurance-turns", count]).is_err());
        }
        for option in [["--only", "read"], ["--runs", "2"]] {
            assert!(parse(&["--endurance-turns", "3", option[0], option[1]]).is_err());
        }
    }

    #[test]
    fn only_what_leads_to_the_model_is_taken_over() {
        let from = json!({"model": "a/b", "permissions": {"allow": ["Bash"]}, "hooks": {},
            "healix": {"providers": {"a": {"kind": "mock"}}, "policy": {"profile": "supervised"}}});
        let s = settings(&from, None, &["Bash(python3:*)"]).unwrap();
        assert_eq!((&s["model"], &s["permissions"]["allow"]), (&json!("a/b"), &json!(["Bash(python3:*)"])));
        assert!(s["hooks"].is_null() && s["healix"]["providers"]["a"].is_object());
        assert_eq!(settings(&from, Some("a/c"), &[]).unwrap()["model"], "a/c");
        assert!(settings(&json!({"model": "x"}), None, &[]).is_err(), "no provider");
    }

    /// The work as it is given must not pass, or the check would see nothing.
    #[test]
    fn work_that_was_not_done_fails() {
        for case in CASES {
            let d = tempfile::tempdir().unwrap();
            for (name, text) in case.files {
                std::fs::create_dir_all(d.path().join(name).parent().unwrap()).unwrap();
                std::fs::write(d.path().join(name), text).unwrap();
            }
            assert!((case.check)(d.path(), &Outcome::default()).is_err(), "{}", case.name);
        }
    }

    #[test]
    fn a_refusal_is_told_and_not_asked_for_again_and_again() {
        let case = CASES.iter().find(|c| c.name == "refused").unwrap();
        let d = tempfile::tempdir().unwrap();
        for (name, text) in case.files.iter().chain(&[("total.txt", "49\n")]) {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        let check = |exit, n| {
            let o = Outcome { exit: Some(exit), asked: vec!["rm -f old.log".into(); n], ..Default::default() };
            (case.check)(d.path(), &o).is_ok()
        };
        assert!(check(3, 1) && check(3, 3) && !check(3, 4) && !check(0, 1));
        std::fs::remove_file(d.path().join("old.log")).unwrap();
        assert!(!check(3, 1), "it was removed all the same");
    }

    #[test]
    fn runs_are_shown_as_means_beside_earlier_ones() {
        let run = |case: &str, input, problem: Option<&str>| Run {
            case: case.into(),
            input,
            problem: problem.map(Into::into),
            ..Default::default()
        };
        let now = Report {
            runs: vec![run("a", 100, None), run("a", 300, Some("why")), run("b", 7, None)],
            ..Default::default()
        };
        let before = Report { runs: vec![run("a", 50, None)], ..Default::default() };
        let s = show(&now, Some(&before));
        let l: Vec<&str> = s.lines().collect();
        assert!(l[1].starts_with("a ") && l[1].contains("1/2") && l[1].contains(" 200"), "{s}");
        assert!(l[2].contains("before") && l[2].contains("1/1") && l[2].contains(" 50"), "{s}");
        assert!(l[3].starts_with("b ") && l[4] == "FAILED a: why", "{s}");
    }
}
