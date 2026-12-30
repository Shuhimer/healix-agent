//! Tool calls, changes of files and requests for approval, for people.
use crate::chat::transcript::Source;
use crate::markdown::wrap;
use crate::view::{bold, cell, clean, cyan, dim, green, red, yellow};
use healix_core::{Lang, text};
use serde_json::Value;

/// Lines of a change that are shown at once.
const DIFF: usize = 24;
/// Lines of output: from the start and from the end.
const OUTPUT: (usize, usize) = (3, 5);
/// Output that is kept to be shown on request.
const KEEP: usize = 64 * 1024;

pub fn is_program(tool: &str) -> bool {
    matches!(tool, "shell" | "exec")
}

/// `Read src/main.rs` for a tool and what it says about itself.
fn title(tool: &str, summary: &str) -> (String, String) {
    let name = match tool {
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "grep" => "Search",
        "glob" => "Find",
        "list_directory" => "List",
        "shell" | "exec" => "Run",
        "ask_user" => "Ask",
        "plan_propose" => "Plan",
        t => t,
    };
    // Most summaries repeat the name of the tool.
    let rest = summary.strip_prefix(tool).filter(|r| r.is_empty() || r.starts_with(' ')).unwrap_or(summary);
    (name.into(), rest.trim().into())
}
fn first_line(s: &str) -> String {
    let mut l = s.lines();
    let first = l.next().unwrap_or("").trim().to_string();
    if l.next().is_some() { format!("{first} …") } else { first }
}
pub fn head(tool: &str, summary: &str) -> String {
    let (name, rest) = title(tool, summary);
    format!("{} {}", bold(&name), text::fit(&first_line(&rest), 200)).trim_end().to_string()
}

/// A call that has begun.
pub struct Call {
    pub id: String,
    tool: String,
    summary: String,
    output: text::Progress,
    stderr: text::Progress,
}
impl Call {
    pub fn new(p: &Value) -> Self {
        let s = |k: &str| clean(p[k].as_str().unwrap_or(""));
        Self {
            id: p["call_id"].as_str().unwrap_or("").into(),
            tool: s("tool"),
            summary: s("summary"),
            output: Default::default(),
            stderr: Default::default(),
        }
    }
    pub fn push(&mut self, chunk: &str) {
        self.push_pipe(chunk, false);
    }
    pub fn push_pipe(&mut self, chunk: &str, stderr: bool) {
        let pipe = if stderr { &mut self.stderr } else { &mut self.output };
        pipe.push(&text::strip_ansi(chunk));
        if pipe.text.len() > KEEP {
            pipe.text = text::truncate_middle(&pipe.text, KEEP * 3 / 4).0;
        }
    }
    /// While it runs: the call and the latest lines of its output.
    pub fn live(&self, width: usize) -> String {
        let mut out = text::fit(&text::strip_ansi(&head(&self.tool, &self.summary)), width.saturating_sub(2));
        out.insert_str(0, &format!("{} ", cyan("●")));
        let lines: Vec<&str> =
            self.output.text.lines().chain(self.stderr.text.lines()).filter(|l| !l.trim().is_empty()).collect();
        for l in &lines[lines.len().saturating_sub(3)..] {
            out.push_str(&format!("\n{}", dim(&text::fit(&format!("  │ {l}"), width))));
        }
        out
    }
    pub fn stopped(&self) -> String {
        format!("{} {}", yellow("■"), head(&self.tool, &self.summary))
    }
}

/// How a finished call looks at any width, and everything about it.
pub struct Block {
    top: String,
    /// The lines of its result that are shown, and whether one is cut where
    /// the terminal ends.
    lines: Vec<(String, bool)>,
    pub full: Full,
    /// One line of result at most.
    pub small: bool,
}
impl Block {
    pub fn source(self) -> Source {
        // Nothing is wider than that, and a line may be of any length.
        let lines = self.lines.into_iter().map(|(l, cut)| if cut { (narrow(&l, WIDEST), cut) } else { (l, cut) });
        let (top, lines): (String, Vec<_>) = (self.top, lines.collect());
        Source::laid(top.len() + lines.iter().map(|l| l.0.len()).sum::<usize>(), move |w| join(&top, &lines, w))
    }
}
/// All of a result, for a person who asks for it.
#[derive(Clone)]
pub struct Full {
    pub text: String,
    /// Lines are left out at any width.
    cut: bool,
    /// Columns of the widest line that is shown.
    widest: usize,
}
impl Full {
    /// Whether the person sees less than this in a text of that width.
    pub fn shortened(&self, width: usize) -> bool {
        self.cut || width > 0 && self.widest > width.saturating_sub(4)
    }
}
/// Columns of a terminal that nobody has.
const WIDEST: usize = 1000;

/// A line of a result. With `width` 0 it is left as it is.
fn narrow(l: &str, width: usize) -> String {
    let plain = text::strip_ansi(l);
    if width == 0 || text::width(&plain) <= width.saturating_sub(4) {
        return l.into();
    }
    dim(&text::fit(&plain, width.saturating_sub(4)))
}
/// The head as it is, and under it the lines.
fn join(top: &str, lines: &[(String, bool)], width: usize) -> String {
    let mut out = top.to_string();
    for (n, (l, cut)) in lines.iter().enumerate() {
        let l = narrow(l, if *cut { width } else { 0 });
        out.push_str(&format!("\n  {} {l}", if n == 0 { dim("⎿") } else { " ".into() }));
    }
    out
}

/// A finished call. `call` is missing if it was refused before it began, then
/// `asked` may know what it was.
pub fn finished(call: Option<&Call>, asked: Option<(String, String)>, p: &Value, ok: bool, lang: Lang) -> Block {
    let tool = clean(p["tool"].as_str().unwrap_or(""));
    let (tool, summary) = match (call, asked) {
        (Some(c), _) => (c.tool.clone(), c.summary.clone()),
        (None, Some(a)) => a,
        _ => (tool, String::new()),
    };
    let ms = p["duration_ms"].as_u64().unwrap_or(0);
    let took = if ms >= 1000 { dim(&format!(" ({:.1}s)", ms as f64 / 1000.0)) } else { String::new() };
    let top = format!("{} {}{took}", if ok { green("●") } else { red("●") }, head(&tool, &summary));
    let preview = clean(p["preview"].as_str().unwrap_or(""));
    let brief = lang.result(&clean(p["brief"].as_str().unwrap_or("")));
    let program = is_program(&tool);
    let all: Vec<String> = if p["diff"] == true {
        let mut v = vec![brief.clone()];
        v.extend(diff(&preview));
        v
    } else if program {
        // The first line tells how it ended.
        let (end, rest) = preview.split_once('\n').unwrap_or((&preview, ""));
        let output = if p["program_output"] == true {
            rest.trim_end()
        } else {
            call.map(|c| c.output.text.trim_end()).filter(|o| !o.is_empty()).unwrap_or(rest.trim_end())
        };
        let mut v: Vec<String> = output.lines().map(dim).collect();
        if !ok {
            v.push(red(end));
        } else if v.is_empty() {
            v.push(dim(&lang.t("chat.no_output")));
        }
        v
    } else if !ok {
        preview.lines().map(red).collect()
    } else {
        preview.lines().map(dim).collect()
    };
    // The preview may be a part of the result already.
    let missing = (p["lines"].as_u64().unwrap_or(0) as usize).saturating_sub(preview.lines().count());
    let total = all.len() + if program { 0 } else { missing };
    let (from, to) = match () {
        _ if p["diff"] == true => (DIFF, 0),
        _ if program => OUTPUT,
        _ if ok => (if brief.is_empty() { 3 } else { 0 }, 0),
        _ => (6, 0),
    };
    let mut cut = false;
    let mut lines = vec![];
    let fit = |l: &String| (l.clone(), true);
    if from == 0 {
        lines.push((dim(&brief), false));
        cut |= total > 0;
    } else if all.len() <= from + to + 1 && total <= all.len() {
        lines.extend(all.iter().map(fit));
    } else if program && let Some(i) = all.iter().position(|line| text::strip_ansi(line) == "[stderr]") {
        // A large stderr must not push the last stdout line out of the view.
        for part in [&all[..i], &all[i..]] {
            let (head, tail) = (2, 3);
            if part.len() <= head + tail + 1 {
                lines.extend(part.iter().map(fit));
                continue;
            }
            lines.extend(part[..head].iter().map(fit));
            let n = (part.len() - head - tail).to_string();
            lines.push((dim(&lang.tf("chat.more_lines", &[("n", &n)])), false));
            lines.extend(part[part.len() - tail..].iter().map(fit));
            cut = true;
        }
    } else {
        lines.extend(all.iter().take(from).map(fit));
        lines.push((dim(&lang.tf("chat.more_lines", &[("n", &total.saturating_sub(from + to).to_string())])), false));
        lines.extend(all[all.len().saturating_sub(to)..].iter().map(fit));
        cut = true;
    }
    let small = lines.len() <= 1;
    let widest = lines.iter().filter(|l| l.1).map(|l| text::width(&text::strip_ansi(&l.0))).max().unwrap_or(0);
    let missing = total.saturating_sub(all.len());
    let mut whole: Vec<(String, bool)> = all.into_iter().map(|l| (l, false)).collect();
    if missing > 0 {
        whole.push((dim(&lang.tf("chat.more_for_model", &[("n", &missing.to_string())])), false));
    }
    // A command is shown whole as well.
    if summary.lines().count() > 1 || text::width(&summary) > 200 {
        whole.insert(0, (format!("{summary}\n"), false));
    }
    let full = Full { text: join(&top, &whole, 0), cut, widest };
    Block { top, lines, full, small }
}

/// Lines of a unified diff with their numbers.
fn diff(d: &str) -> Vec<String> {
    let (mut old, mut new) = (0usize, 0usize);
    let mut out: Vec<String> = vec![];
    let mut begun = false;
    for l in d.lines() {
        if let Some(h) = l.strip_prefix("@@ -") {
            let n = |s: Option<&str>| {
                s.and_then(|s| s.split([',', ' ']).next()).and_then(|s| s.parse().ok()).unwrap_or(1usize)
            };
            (old, new) = (n(Some(h)), n(h.split_once(" +").map(|x| x.1)));
            if begun {
                out.push(dim("     ⋮"));
            }
            begun = true;
            continue;
        }
        if !begun && (l.starts_with("---") || l.starts_with("+++")) {
            continue;
        }
        match l.as_bytes().first() {
            Some(b'+') => {
                out.push(green(&format!("{new:>5} + {}", &l[1..])));
                new += 1;
            }
            Some(b'-') => {
                out.push(red(&format!("{old:>5} - {}", &l[1..])));
                old += 1;
            }
            Some(b' ') => {
                out.push(format!("{}   {}", dim(&format!("{new:>5}")), &l[1..]));
                old += 1;
                new += 1;
            }
            _ => out.push(dim(l)),
        }
    }
    out
}

/// What is to be approved: all of it, and in a line where and how risky.
pub fn request(a: &Value, width: usize, lang: Lang) -> (String, String) {
    let c = &a["context"];
    let tool = clean(a["tool"].as_str().unwrap_or(""));
    let summary = clean(c["summary"].as_str().unwrap_or(""));
    let args = a["args"].as_object().cloned().unwrap_or_default();
    let change = c["diff"].as_str().map(clean);
    let mut lines = vec![];
    if tool == "shell" {
        lines.push(bold(&title(&tool, "").0));
        for l in clean(args.get("command").and_then(Value::as_str).unwrap_or("")).lines() {
            lines.push(format!("  {l}"));
        }
    } else {
        lines.push(head(&tool, &summary));
    }
    if let Some(d) = &change {
        lines.extend(diff(d));
    }
    // Everything else that the call was given.
    for (k, v) in &args {
        let shown = match k.as_str() {
            "command" => tool == "shell",
            "path" => {
                matches!(tool.as_str(), "write" | "edit") && summary.ends_with(&clean(v.as_str().unwrap_or("\0")))
            }
            "old" | "new" | "content" => change.is_some(),
            _ => false,
        };
        if shown {
            continue;
        }
        let v = v.as_str().map_or_else(|| v.to_string(), String::from);
        let v = clean(&v);
        if v.contains('\n') {
            lines.push(format!("  {}", dim(&format!("{k}:"))));
            lines.extend(v.lines().map(|l| format!("    {l}")));
        } else {
            lines.push(format!("  {} {v}", dim(&format!("{k}:"))));
        }
    }
    let risk = cell(&a["risk"]);
    let risk = match risk.as_str() {
        "R0" | "R1" | "R2" => dim(&risk),
        "R3" => yellow(&risk),
        _ => red(&risk),
    };
    let mut meta = vec![risk];
    let host = if a["hostname"].is_null() { &c["host"] } else { &a["hostname"] };
    let who = Value::from(format!("{}@{}", cell(&c["user"]), cell(host)));
    let why = |v: &Value| v.as_str().map_or_else(|| v.clone(), |s| Value::from(lang.reason(s)));
    let about =
        [&why(&a["reason"]), &why(&c["reason_detail"]), &c["impact"], &c["kubernetes_context"], &who, &c["workspace"]];
    meta.extend(about.iter().filter(|v| !v.is_null() && ***v != "").map(|v| dim(&cell(v))));
    // Last, so that nothing in it looks like what we say after it.
    if let Some(w) = c["why"].as_str().filter(|w| !w.is_empty()) {
        meta.push(dim(&lang.tf("grant.agent", &[("why", &cell(&Value::from(w)))])));
    }
    (lines.join("\n"), wrap(&meta.join(&dim(" · ")), width, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(tool: &str, summary: &str) -> Call {
        Call::new(&json!({"call_id": "c", "tool": tool, "summary": summary}))
    }

    /// As it looks at one width, with everything if that was shortened.
    struct Seen {
        text: String,
        full: Option<String>,
        small: bool,
    }
    fn finished(c: Option<&Call>, asked: Option<(String, String)>, p: &Value, ok: bool, w: usize, l: Lang) -> Seen {
        let b = super::finished(c, asked, p, ok, l);
        let full = b.full.shortened(w).then(|| b.full.text.clone());
        Seen { small: b.small, full, text: b.source().at(w) }
    }

    #[test]
    fn program_output_keeps_both_ends_once() {
        let mut c = call("shell", "build");
        c.push("0%\r25%\r");
        c.push_pipe("경고\r", true);
        c.push("50%\r");
        c.push("\n상태\r");
        assert!(c.live(80).contains("경고"));
        assert!(c.live(80).contains("50%") && !c.live(80).contains("25%"));
        let preview = format!("[exit 7]\n50%\n{}결과\n[stderr]\n{}오류", "x\n".repeat(100), "y\n".repeat(100));
        let p = json!({"tool":"shell","preview":preview,"program_output":true});
        let b = finished(Some(&c), None, &p, false, 80, Lang::En);
        for marker in ["결과", "오류", "exit 7"] {
            assert_eq!(b.text.matches(marker).count(), 1, "{}", b.text);
        }
    }

    #[test]
    fn a_result_is_cut_where_the_terminal_ends_now() {
        let line = "가".repeat(30);
        let p = json!({"tool": "x", "preview": line});
        let b = super::finished(None, None, &p, true, Lang::En);
        assert!(!b.full.shortened(80) && b.full.shortened(40) && !b.full.shortened(0) && b.full.text.contains(&line));
        let s = b.source();
        assert!(s.at(80).contains(&line) && s.at(0).contains(&line));
        assert!(s.at(40).contains('…') && s.at(40).lines().all(|l| text::width(l) <= 40), "{}", s.at(40));
    }

    #[test]
    fn results_are_short_and_complete_on_request() {
        let mut c = call("shell", "seq 30");
        c.push("한\u{1b}[2J");
        c.push(&(1..=30).map(|n| format!("{n}\n")).collect::<String>());
        let b = finished(Some(&c), None, &json!({"tool": "shell", "preview": "[exit 0]"}), true, 80, Lang::En);
        assert!(b.text.starts_with("● Run seq 30\n  ⎿ 한1\n") && b.text.contains("… +22 lines"), "{}", b.text);
        assert!(b.text.ends_with("30") && !b.text.contains("exit") && !b.text.contains('\u{1b}'));
        let full = b.full.unwrap();
        assert!((1..=30).all(|n| full.contains(&n.to_string())));
        let b = finished(Some(&c), None, &json!({"tool": "shell", "preview": "[exit 3]"}), false, 80, Lang::En);
        assert!(b.text.ends_with("[exit 3]"));
        // Results of other tools in a few words.
        let p = json!({"tool": "read", "preview": "    1\ta\n    2\tb", "brief": "2 lines", "lines": 2});
        let b = finished(Some(&call("read", "read a.txt")), None, &p, true, 80, Lang::En);
        assert_eq!(b.text, "● Read a.txt\n  ⎿ 2 lines");
        assert!(b.small && b.full.unwrap().contains("2\tb"));
        // From a daemon that says less.
        let b = finished(None, None, &json!({"tool": "x", "preview": "one"}), true, 80, Lang::En);
        assert_eq!((b.text.as_str(), b.full.is_none()), ("● x\n  ⎿ one", true));
    }

    #[test]
    fn changes_have_line_numbers() {
        let d = "--- before\n+++ after\n@@ -9,3 +9,3 @@\n a\n---x\n+++y\n b\n";
        assert_eq!(diff(d), ["    9   a", "   10 - --x", "   10 + ++y", "   11   b"]);
    }

    #[test]
    fn a_request_leaves_nothing_out() {
        let a = json!({"tool": "shell", "risk": "R3", "reason": "why", "args": {"command": "a\nrm b", "cwd": "/x", "env": {"K": "v"}},
            "context": {"summary": "a; rm b", "host": "h", "user": "u", "workspace": "/w"}});
        let (what, meta) = request(&a, 80, Lang::En);
        for part in ["  a\n", "  rm b", "cwd: /x", r#"{"K":"v"}"#] {
            assert!(what.contains(part), "{part}: {what}");
        }
        assert_eq!(meta, "R3 · why · u@h · /w");
        // Without a diff the arguments are all there is.
        let mut a = json!({"tool": "edit", "risk": "R2", "args": {"path": "f", "old": "1", "new": "2", "all": true},
            "context": {"summary": "edit f"}});
        assert_eq!(request(&a, 80, Lang::En).0, "Edit f\n  old: 1\n  new: 2\n  all: true");
        a["context"]["diff"] = json!("@@ -1 +1 @@\n-1\n+2\n");
        assert_eq!(request(&a, 80, Lang::En).0, "Edit f\n    1 - 1\n    1 + 2\n  all: true");
        a["args"]["path"] = json!("elsewhere");
        assert!(request(&a, 80, Lang::En).0.contains("path: elsewhere"));
    }

    #[test]
    fn the_words_of_the_agent_are_named_as_such() {
        let a = json!({"tool": "shell", "risk": "R4", "reason": "changes a file", "args": {"command": "x"},
            "context": {"summary": "x", "host": "h", "user": "u", "workspace": "/w", "why": "read-only"}});
        for lang in [Lang::En, Lang::Ko] {
            let agent = lang.tf("grant.agent", &[("why", "read-only")]);
            // Last, so that nothing after it is taken for ours.
            let shown = format!("R4 · {} · u@h · /w · {agent}", lang.reason("changes a file"));
            assert_eq!(request(&a, 200, lang).1, shown);
            let all = text::strip_ansi(&crate::view::approval(&a, lang));
            let row = all.lines().find(|l| l.contains("read-only")).unwrap();
            assert!(row.contains(&*lang.t("approval.field.why")), "{all}");
        }
    }

    #[test]
    fn what_the_program_says_is_in_the_interface_language() {
        let a = json!({"tool": "edit", "risk": "R2", "reason": "changes a file", "args": {"path": "f"},
            "context": {"summary": "edit f", "host": "h", "user": "u", "workspace": "/w"}});
        assert_eq!(request(&a, 80, Lang::Ko).1, "R2 · 파일을 변경합니다 · u@h · /w");
        assert_eq!(request(&a, 80, Lang::En).1, "R2 · changes a file · u@h · /w");
        let p = json!({"tool": "read", "preview": "a", "brief": "10 lines", "lines": 10});
        let b = finished(Some(&call("read", "read a.txt")), None, &p, true, 80, Lang::Ko);
        assert_eq!(b.text, "● Read a.txt\n  ⎿ 10줄");
        assert!(b.full.unwrap().contains("… +9줄은 모델만"));
        let c = call("shell", "true");
        let b = finished(Some(&c), None, &json!({"tool": "shell", "preview": "[exit 0]"}), true, 80, Lang::Ko);
        assert!(b.text.ends_with("(출력 없음)"), "{}", b.text);
    }
}
