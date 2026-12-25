//! Commands that people write themselves: Markdown files with a prompt.
//!
//! `review.md` is `/review`, `git/tidy.md` is `/git:tidy`. The format is that of
//! Claude Code: optional front matter with `description` and `argument-hint`,
//! and `$ARGUMENTS` or `$1` to `$9` in the text. Skills are commands as well.
//!
//! A command is only a prompt that somebody chose to send. It gives no
//! permissions, and nothing in it is run while it is read.
use crate::runtime::Runtime;
use crate::skills::front_matter;
use anyhow::{Context, Result, bail};
use healix_core::i18n::{Problem, Said};
use regex::{Captures, Regex};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAX_SIZE: u64 = 128 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Custom {
    pub name: String,
    pub description: String,
    /// What to write after the name.
    pub hint: String,
    /// `built-in`, `skill` or the file.
    pub source: String,
    #[serde(skip)]
    body: String,
}

const BUILT_IN: &[(&str, &str, &str, &str)] = &[
    (
        "init",
        "Write AGENTS.md with what an agent needs to know about this project",
        "[WHAT MATTERS]",
        "Look at this project and write AGENTS.md in its root, or improve the one that exists without losing what people \
         wrote there. Another agent reads it before every task, so keep it short and leave out what the files show at a \
         glance. Put in: what the project is; the commands to build, test one thing, test everything and check style, \
         as you find them in the project's own files; how the parts fit together where that takes several files to see; \
         rules that apply here and are unusual. Do not invent rules. Say which commands you ran and which you only \
         found. $ARGUMENTS",
    ),
    (
        "review",
        "Look for mistakes in the changes of this directory",
        "[WHAT TO LOOK AT]",
        "Review changes in this directory without changing anything. $ARGUMENTS\n\nIf nothing else is named, take what git \
         shows as not committed, and if there is none, the commits of this branch that the main branch does not have. \
         Read the code around a change before judging it. Report mistakes that would matter: wrong results, crashes, lost \
         data, security, broken callers. For each: file and line, what happens and with which input, and how to correct \
         it. The worst first. Leave out matters of taste. Say so if you find nothing, and what you did not check.",
    ),
];

fn read(file: &Path, name: String) -> Result<Custom> {
    if file.metadata()?.len() > MAX_SIZE {
        bail!(Said::new("e.is_larger_than_kib").with("file", file.display()).with("max_size", &MAX_SIZE / 1024));
    }
    let text = std::fs::read_to_string(file)?;
    let (fields, body) = front_matter(&text)?.unwrap_or_else(|| (BTreeMap::new(), text.trim().to_string()));
    if body.is_empty() {
        bail!(Said::new("e.the_command_has_no_text"));
    }
    let one = |k: &str| fields.get(k).map(|v| v.join(" ")).unwrap_or_default();
    let first = || body.lines().next().unwrap_or("").trim_start_matches(['#', ' ']).to_string();
    let description = Some(one("description")).filter(|d| !d.is_empty()).unwrap_or_else(first);
    Ok(Custom {
        name,
        description: healix_core::text::fit(&description, 200),
        hint: one("argument-hint"),
        source: file.display().to_string(),
        body,
    })
}

/// Read a directory with at most two levels below it.
fn scan(dir: &Path, prefix: &str, found: &mut BTreeMap<String, Custom>, problems: &mut Vec<Problem>) {
    for p in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).take(1000) {
        let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if stem.is_empty() || !stem.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) || stem.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if prefix.matches(':').count() < 2 {
                scan(&p, &format!("{prefix}{stem}:"), found, problems);
            }
        } else if p.extension().is_some_and(|e| e == "md") {
            match read(&p, format!("{prefix}{stem}")) {
                Ok(c) => {
                    found.insert(c.name.clone(), c);
                }
                Err(e) => problems.push(Problem::of(format!("{}: {e:#}", p.display()), &e)),
            }
        }
    }
}

/// Every command for a directory. Later places win: built in, skills, the
/// person's own, the project's.
pub fn discover(rt: &Runtime, workspace: &Path) -> (Vec<Custom>, Vec<Problem>) {
    let mut found: BTreeMap<String, Custom> = BUILT_IN
        .iter()
        .map(|(n, d, h, b)| {
            let c = Custom {
                name: n.to_string(),
                description: d.to_string(),
                hint: h.to_string(),
                source: "built-in".into(),
                body: b.to_string(),
            };
            (c.name.clone(), c)
        })
        .collect();
    for k in rt.skills.discover(workspace).0.into_iter().filter(|k| k.enabled) {
        let body = format!("Load the skill {:?} with skill_load and do what it says.\n\n$ARGUMENTS", k.name);
        let c = Custom { name: k.name, description: k.description, hint: String::new(), source: "skill".into(), body };
        found.insert(c.name.clone(), c);
    }
    let mut problems = vec![];
    let own = workspace.join(format!(".{}", healix_core::brand::BIN_NAME));
    let dirs: [PathBuf; 3] = [rt.paths.config_dir.clone(), workspace.join(".claude"), own];
    for d in dirs {
        scan(&d.join("commands"), "", &mut found, &mut problems);
    }
    (found.into_values().collect(), problems)
}

/// The prompt that a command stands for.
pub fn expand(rt: &Runtime, workspace: &Path, name: &str, args: &str) -> Result<String> {
    let all = discover(rt, workspace).0;
    let c = all
        .into_iter()
        .find(|c| c.name == name)
        .with_context(|| Said::new("e.no_command").with("name", format!("{:?}", name)))?;
    Ok(fill(&c.body, args.trim()))
}

/// Put the arguments in, once: what they contain is not looked at again.
fn fill(body: &str, args: &str) -> String {
    static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(?:ARGUMENTS|[1-9])\b").expect("static"));
    let words = match crate::command::split_posix(args) {
        Ok((mut v, _)) if v.len() == 1 => v.remove(0),
        _ => args.split_whitespace().map(String::from).collect(),
    };
    if !PLACE.is_match(body) && !args.is_empty() {
        return format!("{body}\n\n{args}");
    }
    let put = |c: &Captures| match c[0][1..].parse::<usize>() {
        Ok(n) => words.get(n - 1).cloned().unwrap_or_default(),
        Err(_) => args.to_string(),
    };
    PLACE.replace_all(body, put).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_put_in_once() {
        assert_eq!(fill("Fix $1 in $2: $ARGUMENTS", "'a b' $1"), "Fix a b in $1: 'a b' $1");
        assert_eq!(fill("No place", "x y"), "No place\n\nx y");
        assert_eq!(fill("Costs $100, $1", ""), "Costs $100,");
        assert_eq!(fill("Do it. $ARGUMENTS", ""), "Do it.");
    }

    #[test]
    fn files_become_commands() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("git/a")).unwrap();
        let put = |n: &str, t: &str| std::fs::write(d.path().join(n), t).unwrap();
        put(
            "검토.md",
            "---\ndescription: 변경을 본다\nargument-hint: [파일]\nallowed-tools: Bash(git *)\n---\n본다: $1\n",
        );
        put("git/tidy.md", "# Tidy up\nDo it.");
        put("empty.md", "");
        put("notes.txt", "no");
        let (mut found, mut problems) = (BTreeMap::new(), vec![]);
        scan(d.path(), "", &mut found, &mut problems);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["git:tidy", "검토"]);
        assert_eq!((found["검토"].description.as_str(), found["검토"].hint.as_str()), ("변경을 본다", "파일"));
        assert_eq!(found["git:tidy"].description, "Tidy up");
        assert_eq!(problems.len(), 1);
    }
}
