//! Turns session events into terminal text.
use crate::view::{bold, clean, cyan, dim, green, red, yellow};
use healix_client::Event;
use healix_core::text;
use serde_json::Value;
use std::collections::HashMap;

/// Lines of live tool output shown per call.
const OUTPUT_LINES: usize = 12;
/// The same for a command that a person ran and wants to see.
const SHELL_LINES: usize = 200;

#[derive(Default)]
pub struct Printer {
    /// Also describe events that a conversation view leaves out.
    pub all: bool,
    output: HashMap<String, (String, usize)>,
}

fn one_line(v: &Value) -> String {
    clean(v.as_str().unwrap_or("")).lines().next().unwrap_or("").trim().to_string()
}

impl Printer {
    pub fn new(all: bool) -> Self {
        Self { all, ..Default::default() }
    }
    pub fn event(&mut self, e: &Event) -> Option<String> {
        let p = &e.payload;
        let s = |k: &str| clean(p[k].as_str().unwrap_or(""));
        Some(match e.kind.as_str() {
            "message.user" => {
                let from = match p["origin"].as_str() {
                    Some("operator" | "standalone") | None => String::new(),
                    Some(o) => dim(&format!("[{}] ", clean(o))),
                };
                let t = s("text");
                let mut lines = t.lines();
                let mut out = format!("{} {from}{}", cyan("›"), bold(lines.next().unwrap_or("")));
                for l in lines {
                    out.push_str(&format!("\n  {}", bold(l)));
                }
                out
            }
            "message.assistant" => markdown(&s("text")),
            "message.reset" => dim("(the answer was interrupted and starts again)"),
            "tool.started" => {
                format!("{} {} {}", cyan("●"), bold(&s("tool")), dim(&text::fit(&one_line(&p["summary"]), 200)))
            }
            "tool.output" => {
                let id = p["call_id"].as_str().unwrap_or("").to_string();
                let (rest, shown) = self.output.entry(id).or_default();
                rest.push_str(&s("chunk"));
                let mut out = vec![];
                while let Some(i) = rest.find('\n') {
                    let l: String = rest.drain(..=i).collect();
                    *shown += 1;
                    if *shown <= OUTPUT_LINES {
                        out.push(dim(&format!("  │ {}", l.trim_end())));
                    } else if *shown == OUTPUT_LINES + 1 {
                        out.push(dim("  │ …"));
                    }
                }
                if out.is_empty() {
                    return None;
                }
                out.join("\n")
            }
            "tool.completed" | "tool.failed" => {
                self.output.remove(p["call_id"].as_str().unwrap_or(""));
                let ok = e.kind == "tool.completed";
                let ms = p["duration_ms"].as_u64().unwrap_or(0);
                let took = if ms >= 100 { format!(" {:.1}s", ms as f64 / 1000.0) } else { String::new() };
                let preview = text::fit(&one_line(&p["preview"]), 160);
                if ok {
                    format!("  {}{} {}", green("✓"), dim(&took), dim(&preview))
                } else {
                    format!("  {} {}{} {preview}", red("✗"), s("tool"), dim(&took))
                }
            }
            "approval.requested" => format!("{} {}", yellow("Approval required:"), one_line(&p["context"]["summary"])),
            "approval.resolved" => {
                format!("{} {} by {}", dim("approval"), crate::view::state(&s("status")), s("decided_by"))
            }
            "input.requested" => {
                let mut t = format!("{} {}", yellow("?"), bold(&s("question")));
                for (i, o) in p["options"].as_array().into_iter().flatten().enumerate() {
                    t.push_str(&format!("\n  {} {}", cyan(&format!("{}.", i + 1)), clean(o.as_str().unwrap_or(""))));
                }
                t
            }
            "task.completed" if self.all || p["background"] == true => {
                format!("{} task {} completed: {}", green("✓"), crate::view::short(&p["id"]), s("title"))
            }
            "task.failed" => format!("{} {}", red("✗ failed:"), s("error")),
            "task.progress" if p["state"] == "cancelled" => format!("{} {}", yellow("■"), s("error")),
            "task.progress" if p["state"] == "retrying" => format!("{} {}", yellow("↻"), s("error")),
            "task.progress" if p["state"] == "paused" => yellow("‖ paused"),
            "context.compacted" => dim(&format!("(context shortened: {} → {} tokens)", p["before"], p["after"])),
            "file.attached" => dim(&format!("  @{} · {}", s("path"), s("note"))),
            "notice" => yellow(&s("message")),
            "shell.completed" => {
                let t = s("text");
                let (head, body) = t.split_once('\n').unwrap_or((&t, ""));
                let l: Vec<&str> = body.trim_end().lines().collect();
                let mut out = format!("{} {}", cyan("!"), bold(&s("command")));
                for l in l.iter().take(SHELL_LINES) {
                    out.push_str(&format!("\n{l}"));
                }
                if l.len() > SHELL_LINES {
                    out.push_str(&dim(&format!("\n… {} more lines", l.len() - SHELL_LINES)));
                }
                if p["ok"] != true || l.is_empty() {
                    out.push_str(&format!("\n{}", dim(head)));
                }
                out
            }
            "client.control" => match p["controller"].as_str() {
                Some(c) => dim(&format!("({} now controls this session)", clean(c))),
                None => dim("(nobody controls this session)"),
            },
            "client.requested" => yellow(&format!("{} asks for control; /release-control hands it over", s("name"))),
            "session.recovered" => yellow("(recovered after an unexpected end)"),
            "agent.updated" => match p["state"].as_str() {
                Some("completed") => dim(&format!("  subagent {} finished", s("role"))),
                Some("failed") => yellow(&format!("  subagent {} failed", s("role"))),
                _ if self.all => dim(&format!("  subagent {}: {} {}", s("role"), s("state"), s("tool"))),
                _ => return None,
            },
            _ if self.all => {
                let what = ["message", "title", "name", "summary", "path"]
                    .iter()
                    .map(|k| one_line(&p[*k]))
                    .find(|s| !s.is_empty());
                let state = p["state"].as_str().unwrap_or("");
                format!("{} {} {state} {}", dim(&e.at), e.kind, what.unwrap_or_default())
            }
            _ => return None,
        })
    }
}

/// Simple Markdown for terminals. Keeps the text readable when copied.
pub fn markdown(t: &str) -> String {
    let mut m = Markdown::default();
    t.lines().map(|l| m.line(l)).collect::<Vec<_>>().join("\n")
}

#[derive(Default)]
pub struct Markdown {
    code: bool,
}
impl Markdown {
    pub fn line(&mut self, l: &str) -> String {
        let trimmed = l.trim_start();
        if trimmed.starts_with("```") {
            self.code = !self.code;
            return dim(l);
        }
        if self.code {
            return match l.as_bytes().first() {
                Some(b'+') => green(l),
                Some(b'-') => red(l),
                _ => cyan(l),
            };
        }
        if trimmed.starts_with('#') {
            return bold(trimmed.trim_start_matches('#').trim_start());
        }
        let indent = &l[..l.len() - trimmed.len()];
        let body = match trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            Some(rest) => format!("• {rest}"),
            None => trimmed.into(),
        };
        format!("{indent}{}", inline(&body))
    }
}

fn inline(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(['`', '*']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let mark = if tail.starts_with("**") {
            "**"
        } else if tail.starts_with('`') {
            "`"
        } else {
            ""
        };
        let inner = (!mark.is_empty()).then(|| tail[mark.len()..].find(mark)).flatten().filter(|n| *n > 0);
        match inner {
            Some(n) => {
                let t = &tail[mark.len()..mark.len() + n];
                out.push_str(&if mark == "`" { cyan(t) } else { bold(t) });
                rest = &tail[2 * mark.len() + n..];
            }
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn output_is_bounded_and_sanitized() {
        let mut p = Printer::default();
        let mut e = Event {
            seq: 1,
            at: String::new(),
            kind: "tool.output".into(),
            session: String::new(),
            task: None,
            payload: json!({"call_id": "c", "chunk": "한"}),
            v: 1,
        };
        assert!(p.event(&e).is_none(), "waits for a complete line");
        e.payload = json!({"call_id": "c", "chunk": format!("글\u{1b}[2J\n{}", "x\n".repeat(50))});
        let t = p.event(&e).unwrap();
        assert!(t.contains("한글") && !t.contains('\u{1b}') && t.lines().count() == OUTPUT_LINES + 1);
        e.kind = "future.kind".into();
        assert!(p.event(&e).is_none());
    }

    #[test]
    fn markdown_keeps_unmatched_marks() {
        assert_eq!(markdown("## 제목\n- a `b` **c** 2 * 3\n```\n# x\n```"), "제목\n• a b c 2 * 3\n```\n# x\n```");
        assert_eq!(inline("**"), "**");
    }
}
