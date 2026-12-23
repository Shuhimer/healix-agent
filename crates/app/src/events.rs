//! Turns session events into terminal text.
use crate::markdown::{markdown, wrap};
use crate::show::{self, Block, Call};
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
    /// The interface shows calls that run by itself. They are told of when
    /// they have ended, in one piece.
    pub live: bool,
    /// Columns, or 0 to leave lines as they are.
    pub width: usize,
    lang: healix_core::i18n::Lang,
    /// Calls that run.
    pub calls: Vec<Call>,
    /// The latest results that were shortened, as a whole.
    pub full: Vec<String>,
    /// Whether the latest result was only a line.
    pub small: bool,
    /// What the person refused: tool and summary.
    refused: Option<(String, String)>,
    output: HashMap<String, (String, usize)>,
}
/// Results that are kept to be shown on request.
const FULL: usize = 30;

fn one_line(v: &Value) -> String {
    clean(v.as_str().unwrap_or("")).lines().next().unwrap_or("").trim().to_string()
}

impl Printer {
    /// Calls that were running when the work ended.
    pub fn abandon(&mut self) -> Vec<String> {
        self.calls.drain(..).map(|c| c.stopped()).collect()
    }
    pub fn new(all: bool) -> Self {
        Self { all, ..Default::default() }
    }
    pub fn speaking(self, lang: healix_core::i18n::Lang) -> Self {
        Self { lang, ..self }
    }
    pub fn live(width: usize) -> Self {
        Self { live: true, width, ..Default::default() }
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
                out.lines().map(|l| wrap(l, self.width, 2)).collect::<Vec<_>>().join("\n")
            }
            "message.assistant" => markdown(&s("text"), self.width),
            "message.reset" => dim("(the answer was interrupted and starts again)"),
            "tool.started" => {
                self.calls.push(Call::new(p));
                if self.live {
                    return None;
                }
                format!("{} {}", cyan("●"), show::head(&s("tool"), &s("summary")))
            }
            "tool.output" => {
                if let Some(c) = self.calls.iter_mut().find(|c| p["call_id"] == c.id.as_str()) {
                    c.push(p["chunk"].as_str().unwrap_or(""));
                }
                if self.live {
                    return None;
                }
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
                let at = self.calls.iter().position(|c| p["call_id"] == c.id.as_str());
                let call = at.map(|i| self.calls.remove(i));
                let asked = self.refused.take().filter(|_| call.is_none());
                let Block { text: block, full, small } = show::finished(call.as_ref(), asked, p, ok, self.width);
                self.small = small;
                if let Some(f) = full {
                    self.full.push(f);
                    if self.full.len() > FULL {
                        self.full.remove(0);
                    }
                }
                if self.live || p["diff"] == true {
                    return Some(block);
                }
                let ms = p["duration_ms"].as_u64().unwrap_or(0);
                let took = if ms >= 100 { format!(" {:.1}s", ms as f64 / 1000.0) } else { String::new() };
                let brief = if s("brief").is_empty() { &p["preview"] } else { &p["brief"] };
                let preview = text::fit(&one_line(brief), 160);
                if ok {
                    format!("  {}{} {}", green("✓"), dim(&took), dim(&preview))
                } else {
                    format!("  {} {}{} {preview}", red("✗"), s("tool"), dim(&took))
                }
            }
            "approval.resolved" if p["status"] == "denied" && self.live => {
                let summary = clean(p["context"]["summary"].as_str().unwrap_or(""));
                self.refused = Some((s("tool"), summary));
                return None;
            }
            "approval.requested" => format!("{} {}", yellow("Approval required:"), one_line(&p["context"]["summary"])),
            "approval.resolved" => {
                format!("{} {} by {}", dim("approval"), crate::view::state(&s("status")), s("decided_by"))
            }
            "input.requested" if self.live => format!("{} {}", yellow("?"), bold(&s("question"))),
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
            "context.rewound" => {
                let n = p["files"].as_array().map_or(0, Vec::len);
                let what =
                    if p["conversation"] == true { "went back to before" } else { "took back file changes since" };
                yellow(&format!("({what} \"{}\"; {n} files put back)", one_line(&p["prompt"])))
            }
            "file.attached" => {
                let (code, detail) = (s("code"), s("detail"));
                let key = format!("image.{code}");
                let text = self.lang.tf(&key, &[("detail", &detail)]);
                // Another version of the daemon may know more codes.
                let note = if code.is_empty() || text == key { s("note") } else { text };
                dim(&format!("  @{} · {note}", s("path")))
            }
            "notice" => {
                let left: Vec<String> = p["left"].as_array().into_iter().flatten().map(crate::view::cell).collect();
                yellow(&match s("code").as_str() {
                    "unsettled" => self.lang.tf("undo.unsettled", &[("why", &s("why"))]),
                    "restored" if left.is_empty() => self.lang.t("undo.restored"),
                    "restored" => self.lang.tf("undo.restored_left", &[("files", &left.join(", "))]),
                    _ => s("message"),
                })
            }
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
}
