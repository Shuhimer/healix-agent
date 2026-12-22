//! The machine-readable part of the engineering harness.
use crate::{output, root};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const STATES: &[&str] = &["pending", "ready", "in_progress", "blocked", "implemented", "verified", "completed"];
const DOCUMENTS: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "SPEC.md",
    "ROADMAP.md",
    "ARCHITECTURE.md",
    "PROGRESS.md",
    "DECISIONS.md",
    "ACCEPTANCE.md",
    "TESTING.md",
    "SECURITY.md",
    "RELEASE.md",
    "CHANGELOG.md",
    "CONTRIBUTING.md",
    "README.md",
    "LICENSE",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    title: String,
    description: String,
    phase: u32,
    priority: String,
    dependencies: Vec<String>,
    acceptance: Vec<String>,
    status: String,
    tests: Vec<String>,
    verify: Vec<String>,
    files: Vec<String>,
    limitations: Vec<String>,
    /// What was observed, where and when. Required once verified.
    evidence: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    updated: String,
    phase: u32,
    task: String,
    known_issues: Vec<String>,
    failed_tests: Vec<String>,
    /// Platform → what was observed on it.
    platforms: BTreeMap<String, String>,
    decisions: Vec<String>,
    next_action: String,
}

fn tasks() -> Result<Vec<Task>> {
    let dir = root().join(".harness/tasks");
    let mut v = vec![];
    for e in std::fs::read_dir(&dir).context(".harness/tasks")?.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "json") {
            let t: Vec<Task> =
                serde_json::from_str(&std::fs::read_to_string(&p)?).with_context(|| p.display().to_string())?;
            v.extend(t);
        }
    }
    v.sort_by(|a, b| (a.phase, &a.id).cmp(&(b.phase, &b.id)));
    ensure!(!v.is_empty(), "no tasks in .harness/tasks");
    Ok(v)
}
fn state() -> Result<State> {
    let p = root().join(".harness/state/current.json");
    serde_json::from_str(&std::fs::read_to_string(&p).context(".harness/state/current.json")?).context("current.json")
}

pub fn check() -> Result<()> {
    let root = root();
    let mut bad = vec![];
    let tasks = tasks()?;
    let by_id: BTreeMap<&str, &Task> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    if by_id.len() != tasks.len() {
        bad.push("two tasks have the same id".to_string());
    }
    for t in &tasks {
        let mut say = |m: String| bad.push(format!("{}: {m}", t.id));
        if !STATES.contains(&t.status.as_str()) {
            say(format!("unknown status {:?}", t.status));
        }
        if t.title.is_empty()
            || t.description.is_empty()
            || t.acceptance.is_empty()
            || !["P0", "P1", "P2", "P3"].contains(&t.priority.as_str())
        {
            say("title, description, acceptance and a priority P0 to P3 are required".into());
        }
        let done = matches!(t.status.as_str(), "verified" | "completed");
        if done && (t.evidence.is_empty() || t.verify.is_empty()) {
            say("called verified without evidence and a command to repeat it".into());
        }
        if t.status == "blocked" && t.limitations.is_empty() {
            say("blocked without saying by what".into());
        }
        for d in &t.dependencies {
            match by_id.get(d.as_str()) {
                None => say(format!("depends on unknown {d}")),
                Some(d) if done && matches!(d.status.as_str(), "pending" | "ready" | "in_progress") => {
                    say(format!("is done but {} is {}", d.id, d.status))
                }
                _ => {}
            }
        }
        for f in &t.files {
            if !root.join(f).exists() {
                say(format!("no such file {f}"));
            }
        }
        for name in &t.tests {
            if !test_exists(name) {
                say(format!("no such test {name}"));
            }
        }
    }
    let s = state()?;
    if !by_id.contains_key(s.task.as_str()) {
        bad.push(format!("the current task {:?} does not exist", s.task));
    }
    if s.next_action.is_empty() {
        bad.push("no next action".into());
    }
    for d in DOCUMENTS {
        if std::fs::metadata(root.join(d)).map_or(0, |m| m.len()) < 50 {
            bad.push(format!("{d} is missing or empty"));
        }
    }
    let mut pages = vec![];
    markdown(&root, &mut pages);
    for p in &pages {
        links(&root, p, &mut bad);
    }
    let index = std::fs::read_to_string(root.join("DECISIONS.md")).unwrap_or_default();
    let mut numbers = BTreeSet::new();
    for e in std::fs::read_dir(root.join("docs/adr")).context("docs/adr")?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !index.contains(&n) {
            bad.push(format!("DECISIONS.md does not list {n}"));
        }
        if !numbers.insert(n[..4.min(n.len())].to_string()) {
            bad.push(format!("two decisions are numbered {}", &n[..4]));
        }
    }
    for b in &bad {
        eprintln!("- {b}");
    }
    ensure!(bad.is_empty(), "{} problems in the harness", bad.len());
    println!("harness is consistent: {} tasks, {} documents, {} decisions", tasks.len(), pages.len(), numbers.len());
    Ok(())
}

/// `file::function`, relative to the workspace.
fn test_exists(name: &str) -> bool {
    let Some((f, n)) = name.split_once("::") else { return false };
    std::fs::read_to_string(root().join(f)).is_ok_and(|s| s.contains(&format!("fn {n}(")))
}

fn markdown(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, n) = (e.path(), e.file_name().to_string_lossy().into_owned());
        if p.is_dir() && !["target", "dist", ".git", "node_modules"].contains(&n.as_str()) {
            markdown(&p, out);
        } else if n.ends_with(".md") {
            out.push(p);
        }
    }
}

/// Relative links must lead somewhere.
fn links(root: &Path, page: &Path, bad: &mut Vec<String>) {
    let text = std::fs::read_to_string(page).unwrap_or_default();
    let mut code = false;
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            code = !code;
        }
        if code {
            continue;
        }
        for part in l.split("](").skip(1) {
            let Some(t) = part.split(')').next() else { continue };
            let t = t.split('#').next().unwrap_or("");
            if t.is_empty() || t.contains("://") || t.starts_with("mailto:") {
                continue;
            }
            if !page.parent().unwrap_or(root).join(t).exists() {
                bad.push(format!("{}: broken link {t}", page.strip_prefix(root).unwrap_or(page).display()));
            }
        }
    }
}

pub fn status() -> Result<()> {
    let (tasks, s) = (tasks()?, state()?);
    let mut phases: BTreeMap<u32, BTreeMap<&str, usize>> = BTreeMap::new();
    for t in &tasks {
        *phases.entry(t.phase).or_default().entry(&t.status).or_default() += 1;
    }
    println!("Branch   {}", output("git", &["branch", "--show-current"]).unwrap_or_default());
    println!("Commit   {}", output("git", &["log", "-1", "--format=%h %s"]).unwrap_or_default());
    println!("Changes  {} files", output("git", &["status", "--short"]).unwrap_or_default().lines().count());
    println!("Updated  {}\nPhase    {}\nTask     {}\n", s.updated, s.phase, s.task);
    for (p, c) in phases {
        println!("Phase {p}: {}", c.iter().map(|(s, n)| format!("{n} {s}")).collect::<Vec<_>>().join(", "));
    }
    let open: Vec<&Task> = tasks.iter().filter(|t| !matches!(t.status.as_str(), "verified" | "completed")).collect();
    if !open.is_empty() {
        println!("\nNot verified");
        for t in open {
            println!("  {:<12} {:<4} {}  {}", t.status, t.priority, t.id, t.title);
            for l in &t.limitations {
                println!("               {l}");
            }
        }
    }
    println!("\nPlatforms");
    for (p, v) in &s.platforms {
        println!("  {p}: {v}");
    }
    for (h, v) in [("Known issues", &s.known_issues), ("Failed tests", &s.failed_tests), ("Decisions", &s.decisions)] {
        if !v.is_empty() {
            println!("\n{h}\n  {}", v.join("\n  "));
        }
    }
    println!("\nNext     {}", s.next_action);
    Ok(())
}
