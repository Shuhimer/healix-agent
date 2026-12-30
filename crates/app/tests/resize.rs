//! After a change of its width the terminal looks as if the conversation had
//! been there from the start at that width (ADR 75).
//!
//! The terminal of the other tests leaves rows as they are when its width
//! changes. Real ones break and join them, and so does the one here.
#![cfg(unix)]
mod common;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode, test::TermSize};
use alacritty_terminal::vte::ansi::Processor;
use common::{BIN, Env, WAIT, wait};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Clears the scrollback.
const PURGE: &str = "\x1b[3J";

struct Shown {
    term: Term<VoidListener>,
    parser: Processor,
    raw: Vec<u8>,
}
impl Shown {
    fn read(&mut self, b: &[u8]) {
        self.raw.extend_from_slice(b);
        self.parser.advance(&mut self.term, b);
    }
    /// Every row from the start of the scrollback, without empty ones at the end.
    fn rows(&self) -> Vec<String> {
        let g = self.term.grid();
        let row = |l: i32| {
            let r = &g[Line(l)];
            let cells = (0..g.columns()).map(|c| &r[Column(c)]);
            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            let mut s = String::new();
            for c in cells.filter(|c| !c.flags.intersects(spacer)) {
                s.push(c.c);
                s.extend(c.zerowidth().into_iter().flatten());
            }
            s.trim_end().to_string()
        };
        let mut rows: Vec<String> = (-(g.history_size() as i32)..g.screen_lines() as i32).map(row).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }
}

/// A terminal whose rows flow. Its size changes before the program knows.
struct Flow {
    shown: Arc<Mutex<Shown>>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}
impl Flow {
    fn start(e: &Env, args: &[&str], cols: u16, rows: u16) -> Self {
        Self::run(e, BIN, args, cols, rows)
    }
    fn run(e: &Env, program: &str, args: &[&str], cols: u16, rows: u16) -> Self {
        let pair = native_pty_system().openpty(PtySize { rows, cols, ..Default::default() }).unwrap();
        let mut c = CommandBuilder::new(program);
        c.args(args);
        c.cwd(e.work());
        c.env("HEALIX_HOME", e.home());
        c.env("LANG", "C.UTF-8");
        c.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(c).unwrap();
        drop(pair.slave);
        let config = Config { scrolling_history: 20_000, ..Default::default() };
        let term = Term::new(config, &TermSize::new(cols.into(), rows.into()), VoidListener);
        let shown = Arc::new(Mutex::new(Shown { term, parser: Processor::new(), raw: vec![] }));
        let writer = pair.master.take_writer().unwrap();
        let (mut reader, to) = (pair.master.try_clone_reader().unwrap(), shown.clone());
        std::thread::spawn(move || {
            let mut b = [0; 8192];
            while let Ok(n) = reader.read(&mut b)
                && n > 0
            {
                to.lock().unwrap().read(&b[..n]);
            }
        });
        Self { shown, writer, master: pair.master, child }
    }
    fn rows(&self) -> Vec<String> {
        self.shown.lock().unwrap().rows()
    }
    fn text(&self) -> String {
        self.rows().join("\n")
    }
    fn wait_until(&self, what: &str, f: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        loop {
            let s = self.text();
            if f(&s) {
                return s;
            }
            assert!(start.elapsed() < WAIT, "never saw {what:?} on:\n{s}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// Rows may be broken anywhere, so blanks do not count.
    fn wait(&self, what: &str) -> &Self {
        self.wait_until(what, |s| flat(s).contains(&flat(what)));
        self
    }
    fn send(&mut self, s: &str) -> &mut Self {
        self.writer.write_all(s.as_bytes()).unwrap();
        self.writer.flush().unwrap();
        self
    }
    fn line(&mut self, s: &str) -> &mut Self {
        self.send(s);
        std::thread::sleep(Duration::from_millis(80));
        self.send("\r")
    }
    fn resize(&self, cols: u16, rows: u16) -> &Self {
        // Not between two parts of the same output, as a window does not either.
        let mut s = self.shown.lock().unwrap();
        s.term.resize(TermSize::new(cols.into(), rows.into()));
        self.master.resize(PtySize { rows, cols, ..Default::default() }).unwrap();
        drop(s);
        self
    }
    /// Resize as somebody who drags the edge of the window.
    fn drag(&self, widths: impl Iterator<Item = u16>, rows: u16, pause: u64) -> &Self {
        for w in widths {
            self.resize(w, rows);
            std::thread::sleep(Duration::from_millis(pause));
        }
        self
    }
    fn wrote(&self, what: &str) -> usize {
        self.shown.lock().unwrap().raw.windows(what.len()).filter(|w| *w == what.as_bytes()).count()
    }
    fn alternate(&self) -> bool {
        self.shown.lock().unwrap().term.mode().contains(TermMode::ALT_SCREEN)
    }
}
impl Drop for Flow {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
fn flat(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// `compare  1m 3s ago` without the time.
fn ageless(r: &str) -> String {
    let Some(i) = r.find(" ago") else { return r.into() };
    let time = |w: &str| w.starts_with(|c: char| c.is_ascii_digit()) && w.ends_with(['s', 'm', 'h', 'd']);
    let mut head = &r[..i];
    while let Some((before, _)) = head.rsplit_once(' ').filter(|(_, w)| time(w)) {
        head = before;
    }
    format!("{head} 0s{}", &r[i..])
}

/// What differs between two runs although nothing is wrong: the name of the
/// session, how long something has taken and how long ago it was.
fn same(rows: &[String]) -> Vec<String> {
    let one = |r: &String| {
        let r = r.replace(['◓', '◑', '◒'], "◐").replace("talk-b", "talk-a").replace("other-b", "other-a");
        let mut out = String::new();
        let mut rest = r.as_str();
        while let Some(i) = rest.find('(') {
            out.push_str(&rest[..=i]);
            rest = &rest[i + 1..];
            let n = rest.chars().take_while(char::is_ascii_digit).count();
            if n > 0 && rest[n..].starts_with('s') {
                out.push('0');
                rest = &rest[n..];
            }
        }
        ageless(&(out + rest))
    };
    rows.iter().map(one).collect()
}
#[track_caller]
fn equal(a: &Flow, b: &Flow, what: &str) {
    let start = Instant::now();
    loop {
        let (x, y) = (same(&a.rows()), same(&b.rows()));
        // It stays so.
        if x == y {
            std::thread::sleep(Duration::from_millis(300));
            let (x, y) = (same(&a.rows()), same(&b.rows()));
            assert!(
                x == y,
                "{what}: it was the same only for a moment\n{}\n--- fresh ---\n{}",
                x.join("\n"),
                y.join("\n")
            );
            return;
        }
        if start.elapsed() > Duration::from_secs(8) {
            panic!("{what}\n{}\n--- as if started so ---\n{}", x.join("\n"), y.join("\n"));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

const REPORT: &str = "## 비교 결과\n\n아래 표는 세 가지 방식을 비교한 것입니다. 이 문단은 폭이 바뀔 때 단어 단위로 다시 접히는지 보려고 일부러 길게 썼고 화면 폭보다 깁니다.\n\n| 항목 | 설명 | 상태 |\n| --- | --- | --- |\n| 세션 복구 | 데몬이 다시 시작해도 이어짐 | 완료 |\n| 원격 연결 | SSH 터널로 다른 호스트에 연결 | 진행 중 |\n| Dashboard | one view over many daemons | done |\n\n- 첫 번째 항목은 목록이며 들여쓰기가 유지되어야 하므로 조금 길게 써 두었습니다 정말로\n\n```\nfn main() { println!(\"a line of code that is long enough to be wrapped by a narrow terminal\"); }\n```\nend of report";
const RULE: &str = "────────";
/// The head of a table begins with the same line, but has crossings.
fn is_frame(l: &str) -> bool {
    l.starts_with(RULE) && l.trim_end().chars().all(|c| c == '─')
}

fn env(extra: &str) -> Env {
    let e = Env::with(extra);
    let long = "wide ".repeat(30);
    // It ends within a row of the table. The daemon shows a text while it is
    // written in pieces of 4000 bytes, so the last word is as long as that.
    let first = format!(
        "## 보고\n\n이 문단은 폭이 바뀔 때 다시 접히는지 보려고 일부러 길게 썼고 화면 폭보다 깁니다 그래서 여러 줄이 됩니다\n\n```\nlet a_line_of_code_that_is_long_enough_to_be_broken = \"in a narrow terminal\";\n```\n{}\n|항목|설명|\n|---|---|\n|세션복구|이어짐|\n|원격",
        "긴글".repeat(700)
    );
    let script = json!([
        {"system": "You name conversations", "text": "A titled talk"},
        {"when": "compare", "text": REPORT},
        {"when": "run it", "step": 0, "tool_calls": [{"name": "shell", "arguments": {"command": format!("echo {long}; echo 한글{}", "가나다라".repeat(20))}}]},
        {"when": "run it", "step": 1, "text": "It has **run**."},
        {"when": "wait for it", "step": 0, "tool_calls": [{"name": "shell", "arguments": {"command": "echo begun; sleep 60"}}]},
        {"when": "note it", "step": 0, "tool_calls": [{"name": "write", "arguments": {"path": "메모.txt", "content": format!("{long}\n둘째 줄\n")}}]},
        {"when": "note it", "step": 1, "text": "Noted."},
        {"when": "slowly", "step": 0, "text": first, "linger_ms": 60_000},
        {"when": "in parts", "step": 0, "text": format!("{first}|연결됨|\n\nend of report"), "linger_ms": 3000},
        {"when": "", "text": "Hello! I heard you."}
    ]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    e.ok(&["config", "set", "healix.agent.auto_title", "false"]);
    e.daemon();
    for name in ["talk-a", "talk-b"] {
        e.ok(&["session", "create", name, "--cwd", &e.work().to_string_lossy()]);
    }
    e
}
fn enter(e: &Env, name: &str, cols: u16, rows: u16) -> Flow {
    let t = Flow::start(e, &["attach", name], cols, rows);
    t.wait("/help lists commands");
    t.wait_until("the input", |s| s.matches(RULE).count() >= 2 || rows < 12 && s.contains('›'));
    t
}
fn quiet(t: &Flow, e: &Env, name: &str) {
    wait("the end of the work", || (e.json(&["session", "show", name])["state"] == "idle").then_some(()));
    t.wait_until("no work", |s| !s.contains('◐') && !s.contains('◓') && !s.contains('◑') && !s.contains('◒'));
}
/// A question, an answer with a table, a tool, and tables of commands.
fn talk(t: &mut Flow, e: &Env, name: &str) {
    t.line("compare 한글로 길게 쓴 질문도 새 폭에 맞게 단어 단위로 다시 접혀야 합니다 그렇지 않으면 읽기 어렵습니다");
    t.wait("end of report");
    quiet(t, e, name);
    t.line("run it");
    t.wait("It has run.");
    quiet(t, e, name);
    t.line("/tools");
    t.wait("web_fet");
    t.wait_until("the end of the table", |s| s.rfind("write").is_some_and(|i| s[i..].contains('›')));
}

/// The same in two terminals: `f` in the one that changes, and nothing more
/// in the one that has the width at the end from the start.
fn check(e: &Env, from: (u16, u16), to: (u16, u16), before: impl Fn(&mut Flow, &str), change: impl Fn(&Flow)) {
    let mut a = enter(e, "talk-a", from.0, from.1);
    before(&mut a, "talk-a");
    change(&a);
    a.resize(to.0, to.1);
    let mut b = enter(e, "talk-b", to.0, to.1);
    before(&mut b, "talk-b");
    equal(&a, &b, &format!("{from:?} to {to:?}"));
}

#[test]
fn narrower_and_wider_is_as_if_started_so() {
    let e = env("");
    let mut a = enter(&e, "talk-a", 100, 30);
    talk(&mut a, &e, "talk-a");
    let mut b = enter(&e, "talk-b", 100, 30);
    talk(&mut b, &e, "talk-b");
    equal(&a, &b, "without a change");
    // The same terminal goes on, and the other is there from the start.
    for w in [60, 40, 100, 20, 41, 200, 80] {
        a.resize(w, 30);
        let name = format!("talk-{w}");
        e.ok(&["session", "create", &name, "--cwd", &e.work().to_string_lossy()]);
        let mut fresh = enter(&e, &name, w, 30);
        talk(&mut fresh, &e, &name);
        let named = |rows: Vec<String>| {
            let banner = |r: &String| !r.contains("talk") && !r.contains(&format!("/{w}"));
            rows.into_iter().skip_while(|r| !r.contains("compare")).filter(banner).collect::<Vec<_>>()
        };
        a.wait_until(&format!("{w} as if started so"), |_| {
            let (x, y) = (named(same(&a.rows())), named(same(&fresh.rows())));
            !x.is_empty() && x == y
        });
    }
}

#[test]
fn from_a_narrow_start_to_a_wide_end() {
    let e = env("");
    check(&e, (50, 30), (110, 30), |t, n| talk(t, &e, n), |_| {});
}

#[test]
fn a_fast_drag_leaves_nothing_behind() {
    let e = env("");
    let there = || (40..=100).rev().step_by(3);
    let back = || (40..=100).step_by(3);
    let drag = |t: &Flow| {
        t.drag(there().chain(back()).chain(there()).chain(back()), 30, 8);
    };
    let mut a = enter(&e, "talk-a", 100, 30);
    talk(&mut a, &e, "talk-a");
    let drawn = a.wrote("\x1b[?2026h");
    drag(&a);
    let mut b = enter(&e, "talk-b", 100, 30);
    talk(&mut b, &e, "talk-b");
    equal(&a, &b, "back at 100");
    assert!(a.wrote("\x1b[?2026h") - drawn < 20, "it does not draw at every step");
    drag(&a);
    a.resize(47, 30);
    drop(b);
    a.wait_until("no more than one input", |s| s.lines().filter(|l| is_frame(l)).count() == 2);
    assert_eq!(a.text().matches("비교 결과").count(), 1);
}

#[test]
fn a_low_terminal_and_wide_characters_at_the_end_of_a_row() {
    let e = env("");
    // In one of two widths next to each other a wide character does not fit.
    check(
        &e,
        (80, 30),
        (41, 7),
        |t, n| talk(t, &e, n),
        |t| {
            t.resize(40, 7);
        },
    );
}

#[test]
fn an_answer_that_is_being_written() {
    let e = env("");
    let begin = |t: &mut Flow, _: &str| {
        t.line("slowly");
        t.wait("보려고 일부러 길게");
        t.wait("Esc interrupts");
        t.wait("|원격");
    };
    check(&e, (100, 30), (45, 30), begin, |_| {});
}

#[test]
fn an_answer_goes_on_after_the_change() {
    let e = env("");
    let mut a = enter(&e, "talk-a", 100, 30);
    a.line("in parts");
    a.wait("보려고 일부러 길게");
    a.drag((44..=100).rev().step_by(4), 30, 30);
    a.wait_until("the new width", |s| s.contains(&"─".repeat(43)) && !s.contains(&"─".repeat(44)));
    assert!(!a.text().contains("end of report"), "it is still being written");
    a.wait("end of report");
    quiet(&a, &e, "talk-a");
    let mut b = enter(&e, "talk-b", 44, 30);
    b.line("in parts");
    b.wait("end of report");
    quiet(&b, &e, "talk-b");
    equal(&a, &b, "after the end");
}

#[test]
fn a_tool_that_runs() {
    let e = env("");
    e.ok(&["config", "set", "healix.policy.profile", "autonomous"]);
    let begin = |t: &mut Flow, _: &str| {
        t.line("wait for it");
        t.wait("│ begun");
    };
    check(&e, (100, 30), (40, 30), begin, |t| {
        t.drag((40..100).rev().step_by(5), 30, 60);
    });
}

#[test]
fn an_open_approval() {
    let e = env("");
    let begin = |t: &mut Flow, name: &str| {
        t.line("compare");
        t.wait("end of report");
        // The last text delta can arrive before the task ends. Submitting
        // then can join that task in only one of the two terminals.
        quiet(t, &e, name);
        t.line("note it");
        t.wait("둘째 줄");
        t.wait("Approve");
    };
    check(&e, (100, 30), (50, 30), begin, |_| {});
}

#[test]
fn nobody_approves_what_was_not_drawn() {
    let e = env("");
    let mut a = enter(&e, "talk-a", 100, 30);
    a.line("note it");
    // The request comes while the edge is dragged, and nothing is drawn.
    let open = || e.json(&["approval", "list"]).as_array().is_some_and(|l| !l.is_empty());
    let mut back = (60..=100).chain((60..100).rev()).cycle();
    let mut steps = |n| a.drag(back.by_ref().take(n), 30, 25).wrote("\x1b[?2026h");
    let start = Instant::now();
    while !std::thread::scope(|s| {
        let l = s.spawn(open);
        while !l.is_finished() {
            steps(1);
        }
        l.join().unwrap()
    }) {
        assert!(start.elapsed() < WAIT);
    }
    steps(40);
    a.send("\r");
    a.drag((60..70).chain([80]), 30, 25);
    a.wait("Approve");
    std::thread::sleep(Duration::from_millis(500));
    assert!(open() && !e.work().join("메모.txt").exists());
    // Now it can be seen.
    std::thread::sleep(Duration::from_millis(600));
    a.send("\r").wait("Noted.");
}

#[test]
fn an_open_menu_and_a_long_text_that_is_typed() {
    let e = env("");
    let menu = |t: &mut Flow, _: &str| {
        t.line("compare");
        t.wait("end of report");
        t.send("/");
        t.wait("/clear");
    };
    check(&e, (100, 30), (45, 30), menu, |t| {
        t.drag([70, 45, 100].into_iter(), 30, 300);
    });
    let e = env("");
    let typed = |t: &mut Flow, _: &str| {
        t.line("compare");
        t.wait("end of report");
        t.send(&"한글로 길게 쓴 입력입니다 ".repeat(8));
        t.wait(&"한글로 길게 쓴 입력입니다 ".repeat(8));
    };
    check(&e, (100, 30), (45, 30), typed, |t| {
        t.drag([70, 45, 100].into_iter(), 30, 300);
    });
}

#[test]
fn keys_count_while_the_size_changes() {
    let e = env("");
    let mut a = enter(&e, "talk-a", 100, 30);
    for (n, w) in (60..100).rev().step_by(4).enumerate() {
        a.resize(w, 30).drag([].into_iter(), 30, 0);
        a.send(&n.to_string());
        std::thread::sleep(Duration::from_millis(20));
    }
    a.wait("› 0123456789");
}

#[test]
fn a_width_that_changed_during_a_look_at_the_dashboard() {
    let e = env("");
    let mut a = enter(&e, "talk-a", 100, 30);
    a.line("compare").wait("end of report");
    quiet(&a, &e, "talk-a");
    a.send("\x02o");
    a.wait_until("the dashboard", |_| a.alternate());
    std::thread::sleep(Duration::from_millis(500));
    a.resize(45, 30);
    std::thread::sleep(Duration::from_millis(500));
    a.send("q");
    a.wait_until("the conversation", |s| !a.alternate() && s.matches(RULE).count() >= 2);
    let mut b = enter(&e, "talk-b", 45, 30);
    b.line("compare").wait("end of report");
    quiet(&b, &e, "talk-b");
    equal(&a, &b, "after the dashboard");
}

#[test]
fn another_session_does_not_take_away_what_was_shown() {
    let e = env("");
    let change = |t: &mut Flow, name: &str, other: &str| {
        e.ok(&["session", "create", other, "--cwd", &e.work().to_string_lossy()]);
        t.line("compare").wait("end of report");
        quiet(t, &e, name);
        t.line(&format!("/switch {other}")).wait(&format!("local/{other}"));
        t.wait_until("the hint", |s| s.matches("/help lists commands").count() == 2);
        // A picker, and what it leaves behind.
        t.line("/statusline command echo x").wait("echo x");
        t.line("hello").wait("I heard you.");
        quiet(t, &e, other);
    };
    let mut a = enter(&e, "talk-a", 100, 30);
    change(&mut a, "talk-a", "other-a");
    a.resize(45, 30);
    let mut b = enter(&e, "talk-b", 45, 30);
    change(&mut b, "talk-b", "other-b");
    equal(&a, &b, "both conversations");
    let s = a.wait_until("the new width", |s| s.lines().filter(|l| *l == "─".repeat(44)).count() == 2);
    let at = |what: &str| s.find(what).unwrap_or_else(|| panic!("{what}:\n{s}"));
    assert!(at("비교 결과") < at("local/other") && at("local/other") < at("I heard you."), "{s}");
    assert!(s.contains("echo x"), "{s}");
    for what in ["비교 결과", "local/other", "I heard you.", "local/talk-a"] {
        assert_eq!(s.matches(what).count(), 1, "{what}:\n{s}");
    }
}

#[test]
fn after_clear_nothing_from_before_comes_back() {
    let e = env("");
    let mut a = enter(&e, "talk-a", 100, 30);
    a.line("compare").wait("end of report");
    quiet(&a, &e, "talk-a");
    a.line("/clear");
    a.wait_until("the new one", |s| s.matches("/help lists commands").count() == 2);
    a.resize(60, 30);
    let s = a.wait_until("the new width", |s| s.lines().filter(|l| *l == "─".repeat(59)).count() == 2);
    assert!(!s.contains("비교 결과") && s.matches("/help lists commands").count() == 1, "{s}");
}

/// A shell that has shown something before the program was started in it.
fn in_a_shell(e: &Env, cols: u16) -> Flow {
    let script = format!("printf 'EARLIER OUTPUT\\n'; exec '{BIN}' attach talk-a");
    let t = Flow::run(e, "/bin/sh", &["-c", &script], cols, 30);
    t.wait("/help lists commands").wait("Shift+Tab");
    t
}

#[test]
fn only_a_new_width_draws_all_again() {
    let e = env("");
    let mut a = in_a_shell(&e, 100);
    a.line("compare").wait("end of report");
    quiet(&a, &e, "talk-a");
    let before = same(&a.rows());
    for h in [20, 12, 8, 45, 30] {
        a.resize(100, h);
        std::thread::sleep(Duration::from_millis(250));
    }
    a.wait_until("the same", |_| same(&a.rows()) == before);
    assert_eq!(a.wrote(PURGE), 0);
    assert!(a.text().contains("EARLIER OUTPUT"));
    a.resize(60, 30);
    a.wait_until("the new width", |s| !s.contains("EARLIER OUTPUT") && s.contains(&"─".repeat(59)));
    assert_eq!(a.wrote(PURGE), 1);
    // The person asks for it.
    a.send("\x0c");
    wait("all of it again", || (a.wrote(PURGE) == 2).then_some(()));
    let s = a.wait_until("the input", |s| s.matches(&"─".repeat(59)).count() >= 2);
    assert_eq!(s.matches("비교 결과").count(), 1, "{s}");
}

#[test]
fn what_is_to_be_kept_stays() {
    let e = env("[ui]\non_resize = 'keep'");
    let shown: Value = e.json(&["config", "show"]);
    assert_eq!(shown["healix"]["ui"]["on_resize"], "keep");
    let mut a = in_a_shell(&e, 100);
    a.line("compare").wait("end of report");
    quiet(&a, &e, "talk-a");
    a.drag((40..=100).rev().step_by(6).chain([60, 100]), 30, 20);
    a.wait_until("the input", |s| s.lines().filter(|l| *l == "─".repeat(99)).count() == 2);
    a.resize(60, 30);
    let s = a.wait_until("the live area", |s| s.lines().filter(|l| *l == "─".repeat(59)).count() == 2);
    assert!(s.contains("EARLIER OUTPUT") && s.matches("비교 결과").count() == 1, "{s}");
    a.line("hello").wait("I heard you.");
    a.send("\x0c");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(a.wrote(PURGE), 0);
}

#[test]
fn an_unknown_word_for_it_is_an_error() {
    let e = Env::new();
    let o = e.run(&["config", "set", "healix.ui.on_resize", "sometimes"]);
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && said.contains("redraw") && said.contains("keep"), "{said}");
    e.ok(&["config", "set", "ui.on_resize", "keep"]);
}

#[test]
fn a_very_long_conversation_says_that_its_start_is_left_out() {
    let e = env("");
    let line = "a line of an answer that goes on and on\n\n";
    let script = json!([{"when": "", "text": format!("FIRST\n\n{}LAST", line.repeat(4000))}]);
    std::fs::write(e.dir.path().join("script.json"), script.to_string()).unwrap();
    e.ok(&["daemon", "stop"]);
    e.daemon();
    let mut a = enter(&e, "talk-a", 100, 30);
    a.line("go").wait_until("the end", |s| s.contains("LAST"));
    quiet(&a, &e, "talk-a");
    assert!(a.text().contains("FIRST"));
    let at = Instant::now();
    a.resize(60, 30);
    let s = a.wait_until("the note", |s| s.contains("the start is left out"));
    println!("{} rows were there after {:?}, of which 100 ms are the wait", s.lines().count(), at.elapsed());
    assert!(!s.contains("FIRST") && s.contains("LAST") && s.lines().count() < 5020, "{}", s.lines().count());
}

/// Each list of a conversation: what opens it, and what is seen in it.
const LISTS: [(&str, &str); 6] = [
    ("/model", "Model for this conversation"),
    ("/rewind", "Go back to just before which prompt?"),
    ("/copy", "The whole answer"),
    ("/statusline", "What stands under the input"),
    ("/resume", "This directory"),
    ("\x12", "Earlier prompts"),
];
fn open(t: &mut Flow, (keys, seen): (&str, &str)) {
    if keys.starts_with('/') {
        t.line(keys)
    } else {
        t.send(keys)
    };
    t.wait_until(seen, |s| t.alternate() && flat(s).contains(&flat(seen)));
}
/// `key` leaves the list.
fn close(t: &mut Flow, key: &str) {
    t.send(key);
    t.wait_until("the conversation", |s| !t.alternate() && s.lines().filter(|l| is_frame(l)).count() == 2);
}
fn two_models(extra: &str) -> Env {
    let e = env(extra);
    e.ok(&["config", "set", "providers.mock.models", r#"["mock", "둘째-모델", "third"]"#]);
    e.ok(&["daemon", "stop"]);
    e.daemon();
    e
}

#[test]
fn a_list_beside_the_conversation_leaves_nothing_behind() {
    let e = two_models("");
    let begin = |cols, rows, name: &str| {
        let mut t = enter(&e, name, cols, rows);
        t.line("compare").wait("end of report");
        quiet(&t, &e, name);
        t
    };
    let mut a = begin(100, 30, "talk-a");
    let mut b = begin(45, 30, "talk-b");
    for (n, list) in LISTS.into_iter().enumerate() {
        open(&mut a, list);
        a.drag((40..=100).rev().step_by(4).chain([60, 45]), 30, 10).drag([45].into_iter(), 12, 0);
        a.resize(45, 30);
        open(&mut b, list);
        let s = a.wait_until("one list", |s| s.matches('›').count() == 1 && s.lines().all(|l| l.chars().count() < 45));
        assert_eq!(s.matches(&list.1[..10]).count(), 1, "{s}");
        // The names and ages in this one differ.
        if list.0 != "/resume" {
            equal(&a, &b, list.1);
        }
        let key = if n % 2 == 0 { "\x1b" } else { "\x03" };
        close(&mut a, key);
        close(&mut b, key);
        equal(&a, &b, &format!("after {}", list.1));
        assert!(!a.text().contains(&list.1[..10]), "{}", a.text());
        // Escape and what follows at once would be something else.
        std::thread::sleep(Duration::from_millis(100));
        a.resize(100, 30);
        a.wait_until("the old width", |s| s.lines().filter(|l| *l == "─".repeat(99)).count() == 2);
    }
}

#[test]
fn what_was_chosen_stays_at_any_width() {
    let e = two_models("");
    let choose = |t: &mut Flow| {
        open(t, LISTS[0]);
        t.send("둘째");
        t.wait_until("one model", |s| s.contains("› mock/둘째-모델") && !s.contains("third"));
    };
    let mut a = enter(&e, "talk-a", 100, 30);
    choose(&mut a);
    a.drag((44..=100).rev().step_by(7), 30, 10);
    close(&mut a, "\r");
    let mut b = enter(&e, "talk-b", 44, 30);
    choose(&mut b);
    close(&mut b, "\r");
    equal(&a, &b, "after a choice");
    assert_eq!(a.text().matches("Model for this conversation").count(), 1);
    a.wait("This conversation now uses mock/둘째-모델");
}

#[test]
fn a_list_never_touches_a_scrollback_that_is_to_be_kept() {
    let e = two_models("[ui]\non_resize = 'keep'");
    let mut a = in_a_shell(&e, 100);
    a.line("compare").wait("end of report");
    quiet(&a, &e, "talk-a");
    for list in LISTS {
        open(&mut a, list);
        a.drag((40..=100).rev().step_by(6).chain([60, 100]), 30, 10);
        close(&mut a, "\x1b");
        std::thread::sleep(Duration::from_millis(100));
        let s = a.text();
        assert!(s.contains("EARLIER OUTPUT") && !s.contains(&list.1[..10]), "{s}");
        assert_eq!(s.matches("비교 결과").count(), 1, "{s}");
    }
    assert_eq!(a.wrote(PURGE), 0);
}

/// A list without a conversation, in a shell that goes on afterwards.
fn beside_a_shell(e: &Env, args: &str, home: &str, cols: u16, rows: u16) -> Flow {
    let shell = format!(
        "i=0; while [ $i -lt 40 ]; do i=$((i+1)); echo \"$i EARLIER OUTPUT {}\"; done; HEALIX_HOME='{home}' '{BIN}' {args}; \
         stty -a | grep -oE -- '-?(icanon|echo) ' | tr -d '\\n'; echo; echo THE END; read -r x",
        "길게 ".repeat(12)
    );
    Flow::run(e, "/bin/sh", &["-c", &shell], cols, rows)
}

#[test]
fn the_shell_is_as_before_after_a_list() {
    let e = env("");
    e.ok(&["run", "--background", "--session", "talk-a", "slowly"]);
    wait("a running session", || (e.json(&["session", "show", "talk-a"])["state"] == "running").then_some(()));
    let own = e.home().to_string_lossy().into_owned();
    let none = e.dir.path().join("none").to_string_lossy().into_owned();
    let lists = [
        ("--resume", &own, "This directory"),
        ("", &own, "Start a new session"),
        ("init --no-import", &none, "Which service answers?"),
    ];
    for (args, home, seen) in lists {
        for key in ["\x1b", "\x03"] {
            let run = |from: (u16, u16)| {
                let t = beside_a_shell(&e, args, home, from.0, from.1);
                t.wait_until(seen, |s| t.alternate() && flat(s).contains(&flat(seen)));
                t
            };
            let (mut a, mut b) = (run((100, 24)), run((30, 7)));
            a.drag((30..=100).rev().step_by(6).chain([80, 31]), 24, 10).resize(30, 7);
            let s = a.wait_until("the low list", |s| s.contains('›') && s.lines().count() < 7);
            assert_eq!(s.matches('›').count(), 1, "{s}");
            // The last entry is seen as well.
            a.send(&"\x1b[B".repeat(12));
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(a.text().matches('›').count(), 1, "{}", a.text());
            a.send(key).wait("THE END");
            b.send(key).wait("THE END");
            equal(&a, &b, &format!("{args:?} after {key:?}"));
            let s = a.text();
            assert!(
                !a.alternate() && s.contains("icanon echo") && !s.contains("-icanon") && !s.contains("-echo"),
                "{s}"
            );
            assert!(s.contains("\n40 EARLIER") && s.starts_with("1 EARLIER") && !s.contains(seen), "{s}");
            assert!(a.wrote("\x1b[?2004l") > 0 && a.wrote("\x1b[?1049h") == a.wrote("\x1b[?1049l"));
            assert_eq!(a.wrote(PURGE), 0);
        }
    }
}

#[test]
fn keys_count_while_a_list_changes_its_size() {
    let e = two_models("");
    let mut a = enter(&e, "talk-a", 100, 30);
    open(&mut a, LISTS[0]);
    let drawn = a.wrote("\x1b[?2026h");
    for (c, w) in "third".chars().zip((60..100).rev().step_by(8)) {
        a.resize(w, 30);
        a.send(&c.to_string());
        std::thread::sleep(Duration::from_millis(30));
    }
    a.wait_until("what was typed", |s| s.contains("/ third") && s.contains("› mock/third") && !s.contains("둘째"));
    assert!(a.wrote("\x1b[?2026h") - drawn < 5, "it is not drawn at every step");
}

#[test]
fn a_request_to_end_gives_the_terminal_back() {
    let e = two_models("");
    e.ok(&["run", "--session", "talk-a", "compare"]);
    let own = e.home().to_string_lossy().into_owned();
    let none = e.dir.path().join("none").to_string_lossy().into_owned();
    let pid = e.dir.path().join("pid");
    // Before a conversation, and in one: a list that lets others go on, and one that does not.
    for (args, home, list) in [
        ("init --no-import", &none, ("", "Which service answers?")),
        // And a line that is typed.
        ("init --no-import", &none, ("Ollama", "Address")),
        ("--resume", &own, ("", "This directory")),
        ("attach talk-a", &own, ("/resume", "This directory")),
        ("attach talk-a", &own, ("/model", "Model for this conversation")),
    ] {
        let one = format!("echo $$ > \"{}\"; exec \"{BIN}\" {args}", pid.display());
        let shell = format!(
            "export HEALIX_HOME='{home}'; sh -c '{one}'; stty -a | grep -oE -- '-?(icanon|echo) ' | tr -d '\\n'; echo; \
             echo THE END; read -r x"
        );
        let mut t = Flow::run(&e, "/bin/sh", &["-c", &shell], 100, 30);
        if list.0.is_empty() {
            t.wait_until(list.1, |s| t.alternate() && s.contains(list.1));
        } else if list.0 == "Ollama" {
            t.wait_until("the list", |s| t.alternate() && s.contains(list.0));
            t.line(list.0);
            t.wait_until("where it is", |s| t.alternate() && s.contains("Where is it?"));
            // The last one is any other address.
            t.send("\x1b[A").send(&"\x1b[B".repeat(12)).send("\r");
            t.wait_until(list.1, |s| !t.alternate() && s.contains(list.1));
        } else {
            t.wait("end of report");
            std::thread::sleep(Duration::from_millis(300));
            open(&mut t, list);
        }
        let id = std::fs::read_to_string(&pid).unwrap();
        assert!(std::process::Command::new("kill").arg(id.trim()).status().unwrap().success());
        let s = t.wait_until("the shell", |s| s.contains("THE END"));
        assert!(!t.alternate() && s.contains("icanon echo") && !s.contains("-icanon"), "{args} {list:?}: {s}");
    }
}
