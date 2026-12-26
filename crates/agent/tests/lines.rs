//! Random lines from the signs that shells treat in their own way. Reading one
//! never fails, never takes long, and what counts as harmless has the words
//! that a real shell gives to the programs.
use healix_agent::command::{Classifier, read};
use healix_agent::policy::Risk;
use healix_platform::shell::ShellKind;
use std::time::{Duration, Instant};

/// Always the same numbers, so that a failure can be repeated.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn of<'a>(&mut self, l: &[&'a str]) -> &'a str {
        l[self.roll(l.len())]
    }
}

const NAMES: &[&str] = &[
    "ls",
    "cat",
    "echo",
    "grep",
    "head",
    "find",
    "sort",
    "rg",
    "diff",
    "printf",
    "git",
    "uniq",
    "sed",
    "nice",
    "timeout",
    "xargs",
    "test",
    "cd",
    "tree",
    "curl",
    "kubectl",
    "docker",
    "systemctl",
    "ps",
];
/// No name here leads out of the directory where the lines run.
const SIGNS: &[&str] = &[
    "a",
    "b",
    "c d",
    "-n",
    "-n",
    "-o",
    "-e",
    "-exec",
    "-delete",
    "-name",
    "--",
    "-",
    "--x=",
    "log",
    "show",
    "5",
    "*",
    "?",
    "[",
    "]",
    "[a]",
    "{a,b}",
    "{1..3}",
    "{PATH}",
    "{",
    "}",
    ",",
    "'",
    "'",
    "\"",
    "\"",
    "\\",
    "$",
    "$HOME",
    "$PWD",
    "${HOME}",
    "$x",
    "${x}",
    "${x:=a}",
    "$?",
    "$$",
    "$(",
    "`",
    ")",
    "(",
    "~",
    "~/a",
    "=",
    "a=b",
    ":",
    "#",
    "!",
    "^",
    "%",
    "@",
    "é",
    "\u{a0}",
    "\t",
    "\n",
    "\r",
    "$'",
    "\\n",
    "\\'",
    "\\\n",
    ".",
    "b/",
    "2>&1",
    ">/dev/null",
    "2>",
    ">",
    "<",
    "<a",
    ">>",
    "&>",
    ">&",
    "<<",
    "<(",
    "|",
    "|",
    "||",
    "&&",
    "&&",
    "&",
    ";",
    ";",
    "|&",
    "-Path:",
    "::",
    "Get-Content",
    "Get-ChildItem",
    "Select-Object",
    "--%",
    "/s",
    ">nul",
    "%x%",
    "'a b'",
    "\"a b\"",
    "\"$HOME\"",
    "\"$x\"",
    "a\\ b",
];

fn line(d: &mut Dice) -> String {
    let mut out = String::from(d.of(NAMES));
    for _ in 0..d.roll(7) {
        if d.roll(4) > 0 {
            out.push(' ');
        }
        let from = if d.roll(8) == 0 { NAMES } else { SIGNS };
        out.push_str(d.of(from));
    }
    out
}

fn classifier() -> Classifier<'static> {
    Classifier { rules: &[], restricted_network: false }
}

#[test]
fn no_line_is_too_odd_to_be_judged() {
    let mut d = Dice(0x9e37_79b9_7f4a_7c15);
    let (all, c) = (Instant::now(), classifier());
    for _ in 0..12_000 {
        let mut l = line(&mut d);
        // Some of them long.
        if d.roll(400) == 0 {
            l = l.repeat(1 + d.roll(2000));
        }
        for kind in [ShellKind::Posix, ShellKind::PowerShell, ShellKind::Cmd] {
            let started = Instant::now();
            let read = read(kind, &l);
            let (risk, _) = c.script_read(kind, &l, &read);
            let (_, known) = c.parts(kind, &l, &read);
            assert!(read.floor.is_none() || risk >= Risk::R3 && !known, "{kind:?} {l:?}");
            assert!(started.elapsed() < Duration::from_secs(2), "{kind:?} {:?}", l.chars().take(200));
        }
        if all.elapsed() > Duration::from_secs(5) {
            break;
        }
    }
}

/// The words of a line that is harmless are those that the programs get.
#[cfg(unix)]
#[test]
fn the_words_of_harmless_lines_are_those_of_the_shell() {
    let Some(bash) = healix_platform::which("bash") else { return };
    let dir = tempfile::tempdir().unwrap();
    // Whatever goes wrong stays in here.
    let home = dir.path().canonicalize().unwrap().join("home");
    let cwd = home.join("x/y/z");
    std::fs::create_dir_all(cwd.join("b")).unwrap();
    std::fs::write(cwd.join("a"), "").unwrap();
    let mut d = Dice(0x2545_f491_4f6c_dd1d);
    let c = classifier();
    let mut lines = std::collections::BTreeSet::new();
    let started = Instant::now();
    while lines.len() < 2500 && started.elapsed() < Duration::from_secs(3) {
        let l = line(&mut d);
        if c.script(ShellKind::Posix, &l).0 == Risk::R0 {
            lines.insert(l);
        }
    }
    assert!(lines.len() > 500, "too few lines are harmless: {}", lines.len());
    // No program runs: every name that is known is a function that notes its
    // words, and nothing else is found.
    let mut script = String::from("PATH=/nowhere\n");
    for n in NAMES.iter().chain(&["["]) {
        script += &format!("function {n} {{ builtin printf '%s\\0' {n} \"$@\" $'\\x01' >&9; }}\n");
    }
    script += "while IFS= read -r -d '' line <&8; do\n\
               eval \"$line\" 7>&- 8<&- </dev/null >/dev/null 2>&1\n\
               builtin printf '%s\\0' \"$?\" $'\\x02' >&9\nwait\ndone\n";
    let (input, notes) = (home.join("lines"), home.join("notes"));
    std::fs::write(&input, lines.iter().map(|l| format!("{l}\0")).collect::<String>()).unwrap();
    std::fs::write(home.join("script"), script).unwrap();
    let out = std::process::Command::new(bash)
        .args(["--norc", "--noprofile", "-c", ". \"$HOME/script\" 8<\"$HOME/lines\" 9>>\"$HOME/notes\""])
        .env_clear()
        .env("HOME", &home)
        .current_dir(&cwd)
        .output()
        .unwrap();
    let notes = String::from_utf8_lossy(&std::fs::read(&notes).unwrap()).into_owned();
    let ran: Vec<&str> = notes.split("\u{2}\0").collect();
    assert_eq!(ran.len(), lines.len() + 1, "{}", String::from_utf8_lossy(&out.stderr));
    let (home, cwd) = (home.to_string_lossy(), cwd.to_string_lossy());
    let mut wrong = vec![];
    for (l, ran) in lines.iter().zip(ran) {
        // What the shell does not understand it does not run, or not all of it,
        // and says 2, or 1 as bash 3.2 of macOS does. No harmless line ends so
        // by itself: all programs here succeed, and one with `!` before it asks.
        let (ran, broken) = match ran.strip_suffix("2\0").or(ran.strip_suffix("1\0")) {
            Some(r) => (r, true),
            None => (ran.strip_suffix("0\0").unwrap_or(ran), false),
        };
        let ran: Vec<Vec<&str>> = ran.split_terminator("\u{1}\0").map(|c| c.split_terminator('\0').collect()).collect();
        let read = read(ShellKind::Posix, l).commands;
        let same = |ran: &[&str], read: &[healix_agent::command::Word]| {
            let word = |(got, w): (&&str, &healix_agent::command::Word)| {
                // Only what stands in front is replaced.
                let front = [("$HOME", &home), ("$PWD", &cwd), ("~", &home)];
                let known = |(v, to): &(&str, &std::borrow::Cow<'_, str>)| {
                    w.text.strip_prefix(v).is_some_and(|rest| *got == format!("{to}{rest}"))
                };
                *got == w.text || front.iter().any(known)
            };
            ran.len() == read.len() && ran.iter().zip(read).all(word)
        };
        let certain = |c: &[healix_agent::command::Word]| c.iter().all(|w| w.certain());
        // What is not certain is so only where it does not matter.
        let extra = ran.iter().any(|r| !read.iter().any(|c| same(r, c) || !certain(c) && c[0].text == r[0]));
        // Something that did not run, because of what was before it.
        let all = !broken && !["||", "<", ">&"].iter().any(|s| l.contains(s));
        let missing = all && read.iter().any(|c| certain(c) && !ran.iter().any(|r| same(r, c)));
        if extra || missing {
            let read: Vec<Vec<&str>> = read.iter().map(|c| c.iter().map(|w| w.text.as_str()).collect()).collect();
            wrong.push(format!("{l:?}: read {read:?}, ran {ran:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {}: {:#?}", wrong.len(), lines.len(), &wrong[..wrong.len().min(20)]);
}
