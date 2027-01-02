//! Turns session events into terminal text.
use crate::chat::transcript::Source;
use crate::markdown::{markdown, whole, wrap};
use crate::show::{self, Call, Full};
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
    /// The latest results as a whole. At another width another one may be
    /// shortened.
    pub full: Vec<Full>,
    /// Whether the latest result was only a line.
    pub small: bool,
    /// What the person refused: tool and summary.
    refused: Option<(String, String)>,
    /// The daemon tells of steps, so that calls about them need no words.
    pub steps: bool,
    /// The end of a task that was told before it could be stored. It comes
    /// again then.
    told: Option<(Value, Value)>,
    output: HashMap<String, (text::Progress, usize)>,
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
        let width = self.width;
        self.source(e).map(|s| s.at(width))
    }
    /// The latest result that is shown shortened, then the one before.
    pub fn has_more(&self) -> bool {
        self.full.iter().any(|f| f.shortened(self.width))
    }
    pub fn expand(&mut self) -> Option<String> {
        while let Some(f) = self.full.pop() {
            if f.shortened(self.width) {
                return Some(f.text);
            }
        }
        None
    }
    /// The same as [`Self::event`] for any width. An event counts once, so what
    /// it looks like later comes from here and never from the event.
    pub fn source(&mut self, e: &Event) -> Option<Source> {
        let p = &e.payload;
        self.steps |= e.kind == "steps.changed";
        if e.kind.starts_with("task.") {
            let end = Some((p["id"].clone(), p["state"].clone()));
            if e.seq == 0 {
                self.told = end;
            } else if self.told.is_some() && self.told == end {
                self.told = None;
                return None;
            }
        }
        let s = |k: &str| clean(p[k].as_str().unwrap_or(""));
        let text: String = match e.kind.as_str() {
            "message.user" => {
                let from = match p["origin"].as_str() {
                    Some("operator" | "standalone") | None => String::new(),
                    Some(o) => dim(&format!("[{}] ", clean(o))),
                };
                let t = s("text");
                let mut lines = t.lines();
                let mut out = format!("{} {from}{}", crate::view::prompt(), bold(lines.next().unwrap_or("")));
                for l in lines {
                    out.push_str(&format!("\n  {}", bold(l)));
                }
                return Some(Source::laid(out.len(), move |w| {
                    out.lines().map(|l| wrap(l, w, 2)).collect::<Vec<_>>().join("\n")
                }));
            }
            "message.assistant" => markdown(&s("text"), self.width),
            "message.reset" => dim(&self.lang.t("chat.note.restarted")),
            "tool.started" => {
                self.calls.push(Call::new(p));
                if self.live {
                    return None;
                }
                format!("{} {}", cyan(crate::view::symbol("▸", ">")), show::head(&s("tool"), &s("summary")))
            }
            "tool.output" => {
                if let Some(c) = self.calls.iter_mut().find(|c| p["call_id"] == c.id.as_str()) {
                    let chunk = p["chunk"].as_str().unwrap_or("");
                    if p["replace"] == true {
                        // The next completion carries this same snapshot.
                        return None;
                    }
                    if p["stderr"] == true {
                        c.push_pipe(chunk, true);
                    } else {
                        c.push(chunk);
                    }
                }
                // A plain text transcript cannot overwrite a live prefix.
                // Print the final program snapshot once on completion.
                if self.live || p["stderr"].is_boolean() || p["replace"] == true {
                    return None;
                }
                let id = p["call_id"].as_str().unwrap_or("").to_string();
                let (rest, shown) = self.output.entry(id).or_default();
                rest.push(&text::strip_ansi(p["chunk"].as_str().unwrap_or("")));
                let rest = &mut rest.text;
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
                if ok && self.live && self.steps && matches!(p["tool"].as_str(), Some("task_create" | "task_update")) {
                    return None;
                }
                let asked = self.refused.take().filter(|_| call.is_none());
                let block = show::finished(call.as_ref(), asked, p, ok, self.lang);
                self.small = block.small;
                if block.full.shortened(1) {
                    self.full.push(block.full.clone());
                    if self.full.len() > FULL {
                        let whole = self.full.iter().position(|f| !f.shortened(self.width));
                        self.full.remove(whole.unwrap_or(0));
                    }
                }
                if self.live || p["diff"] == true || p["program_output"] == true {
                    return Some(block.source());
                }
                let ms = p["duration_ms"].as_u64().unwrap_or(0);
                let took = if ms >= 100 { format!(" {:.1}s", ms as f64 / 1000.0) } else { String::new() };
                let brief = if s("brief").is_empty() {
                    one_line(&p["preview"])
                } else {
                    self.lang.result(&one_line(&p["brief"]))
                };
                let preview = text::fit(&brief, 160);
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
            "approval.requested" => {
                let asked = format!("{}:", self.lang.t("chat.approval_required"));
                format!("{} {}", yellow(&asked), one_line(&p["context"]["summary"]))
            }
            "approval.resolved" => {
                let withdrawn = p["context"]["withdrawn"] == true;
                let status = if withdrawn { "withdrawn".into() } else { s("status") };
                let word = self.lang.word("dash.state", &status);
                let status = crate::view::state(&status).replace(&status, &word);
                let who = s("decided_by");
                let by = if who.is_empty() { who } else { self.lang.tf("chat.note.by", &[("who", &who)]) };
                format!("{} {status} {by}", dim(&self.lang.t("chat.note.approval"))).trim_end().into()
            }
            "grants.proposed" if self.live => return None,
            "grants.proposed" => {
                let n = p["items"].as_array().map_or(0, Vec::len).to_string();
                let command = format!("{} grant list", healix_core::brand::BIN_NAME);
                yellow(&self.lang.tf("grant.waiting", &[("n", &n), ("command", &command)]))
            }
            "grants.answered" => dim(&self.lang.tf("grant.answered", &[("n", &p["granted"].to_string())])),
            "grant.used" => {
                let key = if p["source"] == "prompt" { "grant.named" } else { "grant.used" };
                dim(&format!("  {}", self.lang.tf(key, &[("what", &one_line(&p["summary"]))])))
            }
            "input.requested" if p["plan"].is_object() => {
                let title = format!("{} {}", yellow("?"), bold(&self.lang.t("chat.plan.title")));
                let plan = clean(p["plan"]["text"].as_str().unwrap_or(""));
                let warning = if !crate::chat::plan::can_be_seen(p) {
                    Some(red(&self.lang.t("chat.plan.unseen")))
                } else {
                    p["plan"]["limited_by"].as_str().map(|k| {
                        let value = if k == "healix.policy.plan" { "true" } else { "\"interactive\"" };
                        yellow(&self.lang.tf("chat.plan.limited", &[("setting", &clean(k)), ("value", value)]))
                    })
                };
                let lang = self.lang;
                return Some(Source::laid(plan.len(), move |w| {
                    let plan = whole(&plan, w);
                    // Whoever sees only its end knows how far up it begins.
                    let rows = lang.tf("chat.plan.lines", &[("lines", &plan.lines().count().to_string())]);
                    let mut t = format!("{title}\n\n{plan}\n\n{}", dim(&rows));
                    if let Some(m) = &warning {
                        t.push_str(&format!("\n\n{}", wrap(m, w, 0)));
                    }
                    t
                }));
            }
            "input.resolved" if matches!(p["plan"].as_str(), Some("yes" | "accept_edits" | "no" | "left")) => {
                let word = self.lang.t(&format!("chat.plan.was.{}", s("plan")));
                match s("text") {
                    t if t.is_empty() => dim(&word),
                    t => dim(&format!("{word}: {t}")),
                }
            }
            "input.requested" if self.live => format!("{} {}", yellow("?"), bold(&s("question"))),
            "input.requested" => {
                let mut t = format!("{} {}", yellow("?"), bold(&s("question")));
                for (i, o) in p["options"].as_array().into_iter().flatten().enumerate() {
                    t.push_str(&format!("\n  {} {}", cyan(&format!("{}.", i + 1)), clean(o.as_str().unwrap_or(""))));
                }
                t
            }
            "task.completed" if p["empty_answer"] == true && !self.all && p["background"] != true => {
                yellow(&self.lang.t("browser.noFinalAnswer"))
            }
            "task.completed" if !self.all && p["background"] != true && p["pending_save"] == true => String::new(),
            "task.completed" if self.all || p["background"] == true => {
                let done = [("id", &*crate::view::short(&p["id"])), ("title", &*s("title"))];
                let mut left = self.lang.left_over(p).map_or(String::new(), |l| format!("\n  {}", yellow(&l)));
                if p["empty_answer"] == true {
                    left.push_str(&format!("\n  {}", yellow(&self.lang.t("browser.noFinalAnswer"))));
                }
                format!("{} {}{left}", green("✓"), self.lang.tf("chat.note.task_completed", &done))
            }
            "task.failed" if p["limit_kind"].is_string() => {
                let why = self.lang.task_limit(&s("limit_kind")).unwrap_or_else(|| s("error"));
                let mut line = format!("‖ {why}");
                if p["can_resume"] == true {
                    let key = if self.live { "task.limit.chat" } else { "task.limit.command" };
                    line.push(' ');
                    line.push_str(&self.lang.tf(key, &[("id", &s("id"))]));
                }
                yellow(&line)
            }
            "task.failed" => {
                let why = if p["empty_answer"] == true {
                    self.lang.t("browser.emptyAnswer")
                } else {
                    self.lang.reason(&s("error"))
                };
                format!("{} {why}", red(&format!("✗ {}", self.lang.t("chat.note.failed"))))
            }
            "task.progress" if p["state"] == "cancelled" => {
                format!("{} {}", yellow(crate::view::symbol("■", "[!]")), s("error"))
            }
            "task.progress" if p["state"] == "retrying" => format!("{} {}", yellow("↻"), s("error")),
            "task.progress" if p["state"] == "paused" => yellow(&format!("‖ {}", self.lang.t("chat.note.paused"))),
            "context.compacted" => {
                let (before, after) = (p["before"].to_string(), p["after"].to_string());
                dim(&self.lang.tf("chat.note.compacted", &[("before", &before), ("after", &after)]))
            }
            "context.rewound" => {
                let n = p["files"].as_array().map_or(0, Vec::len);
                let key = if p["conversation"] == true { "chat.note.rewound" } else { "chat.note.files_back" };
                yellow(&self.lang.tf(key, &[("prompt", &one_line(&p["prompt"])), ("n", &n.to_string())]))
            }
            "file.attached" => {
                let (code, detail) = (s("code"), s("detail"));
                let key = format!("image.{code}");
                let text = self.lang.tf(&key, &[("detail", &detail)]);
                // Another version of the daemon may know more codes.
                let note = if code.is_empty() || text == key { s("note") } else { text };
                // A picture from the clipboard is no file.
                let at = if s("path").starts_with("[Image #") { "" } else { "@" };
                dim(&format!("  {at}{} · {note}", s("path")))
            }
            "notice" => {
                let left: Vec<String> = p["left"].as_array().into_iter().flatten().map(crate::view::cell).collect();
                yellow(&match s("code").as_str() {
                    "provider_retry" => self.lang.provider_retry(p),
                    "unsettled" => self.lang.tf("undo.unsettled", &[("why", &s("why"))]),
                    "hooks" => {
                        let why = self.lang.t(&format!("hooks.state.{}", s("state")));
                        let t = self.lang.tf("hooks.unused", &[("why", &why), ("events", &s("events"))]);
                        if p["guard"] == true { format!("{t} {}", self.lang.t("hooks.guard")) } else { t }
                    }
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
                let split = l.iter().position(|line| *line == "[stderr]").unwrap_or(l.len());
                let limit = if split == l.len() { SHELL_LINES } else { SHELL_LINES / 2 };
                // Operator events have only a preview and no original count.
                let partial = show::capture_clipped(body) || body.contains("bytes omitted ...]");
                for pipe in [&l[..split], &l[split..]] {
                    let omitted = pipe.len().saturating_sub(limit);
                    for (i, line) in pipe.iter().enumerate() {
                        if omitted > 0 && i == limit / 2 {
                            let message = if partial {
                                self.lang.t("chat.output_omitted")
                            } else {
                                self.lang.tf("chat.note.more_output", &[("n", &omitted.to_string())])
                            };
                            out.push_str(&dim(&format!("\n{message}")));
                        }
                        if !(limit / 2..limit / 2 + omitted).contains(&i) {
                            out.push_str(&format!("\n{line}"));
                        }
                    }
                }
                if p["ok"] != true || l.is_empty() {
                    out.push_str(&format!("\n{}", dim(head)));
                }
                out
            }
            "client.control" => match p["controller"].as_str() {
                Some(c) => dim(&self.lang.tf("chat.note.controls", &[("who", &clean(c))])),
                None => dim(&self.lang.t("chat.note.nobody_controls")),
            },
            "client.requested" => yellow(&self.lang.tf("chat.note.asks_control", &[("name", &s("name"))])),
            "session.recovered" => yellow(&self.lang.t("chat.note.recovered")),
            "agent.updated" => match p["state"].as_str() {
                Some("completed") => {
                    dim(&format!("  {}", self.lang.tf("chat.note.subagent_finished", &[("role", &s("role"))])))
                }
                Some("failed") => {
                    yellow(&format!("  {}", self.lang.tf("chat.note.subagent_failed", &[("role", &s("role"))])))
                }
                _ if self.all => {
                    let (role, tool) = (s("role"), s("tool"));
                    let state = self.lang.word("dash.state", &s("state"));
                    let line = [("role", &*role), ("state", &*state), ("tool", &*tool)];
                    dim(&format!("  {}", self.lang.tf("chat.note.subagent", &line)))
                }
                _ => return None,
            },
            "steps.changed" if self.all => {
                let current = clean(p["current"].as_str()?).replace(['\n', '\t'], " ");
                let kind = self.lang.word("event", &one_line(&e.kind.as_str().into()));
                format!("{} {kind} {}/{} {current}", dim(&e.at), p["done"], p["total"])
            }
            _ if self.all => {
                let what = ["message", "title", "name", "summary", "path"]
                    .iter()
                    .map(|k| one_line(&p[*k]))
                    .find(|s| !s.is_empty());
                let state = self.lang.word("dash.state", &one_line(&p["state"]));
                // A kind that another version added is shown as it is.
                let kind = self.lang.word("event", &one_line(&e.kind.as_str().into()));
                format!("{} {kind} {state} {}", dim(&e.at), what.unwrap_or_default())
            }
            _ => return None,
        };
        if e.kind.starts_with("task.") && p["pending_save"] == true {
            let warning = yellow(&self.lang.t("progress.pending_save"));
            return Some(if text.is_empty() { warning } else { format!("{text}\n  {warning}") }.into());
        }
        Some(text.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn retries_show_the_provider_delay_without_the_raw_reason() {
        for (lang, word) in [(healix_core::Lang::En, "retry"), (healix_core::Lang::Ko, "재시도")] {
            let mut p = Printer::new(false).speaking(lang);
            let mut e = Event {
                seq: 1,
                at: String::new(),
                kind: "notice".into(),
                session: String::new(),
                task: None,
                payload: json!({"code":"provider_retry","attempt":2,"max":3,"delay_ms":350,"message":"sensitive"}),
                v: 1,
            };
            let text = p.event(&e).unwrap();
            assert!(
                text.contains(word) && text.contains("2/3") && text.contains("350") && !text.contains("sensitive"),
                "{text}"
            );
            e.kind = "task.completed".into();
            e.seq = 0;
            e.payload = json!({"id":"one","state":"completed","pending_save":true});
            assert!(p.event(&e).unwrap().contains(&lang.t("progress.pending_save")));
        }
    }

    #[test]
    fn an_operator_preview_cannot_count_lines_beyond_its_capture() {
        let whole = format!("[exit 2]\n{}FINAL-LINE\n", "x\n".repeat(40000));
        let (preview, cut) = text::truncate_middle(&whole, 16 * 1024);
        assert!(cut);
        let event = Event {
            seq: 1,
            at: String::new(),
            kind: "shell.completed".into(),
            session: String::new(),
            task: None,
            payload: json!({"command":"example","ok":false,"text":preview}),
            v: 1,
        };
        let shown = Printer::default().event(&event).unwrap();
        assert!(
            shown.contains("Output omitted") && shown.contains("FINAL-LINE") && !shown.contains("more lines"),
            "{shown}"
        );
    }

    #[test]
    fn program_output_once_in_live_and_plain_transcripts() {
        for mut printer in [Printer::live(80), Printer::default()] {
            let mut shown = String::new();
            let mut push = |kind: &str, mut payload: Value| {
                payload["call_id"] = json!("p");
                let e = Event {
                    seq: 1,
                    at: String::new(),
                    kind: kind.into(),
                    session: String::new(),
                    task: None,
                    payload,
                    v: 1,
                };
                shown.push_str(&printer.event(&e).unwrap_or_default());
            };
            push("tool.started", json!({"tool":"shell","summary":"build"}));
            push("tool.output", json!({"stderr":false,"chunk":"0%\r25%\r"}));
            push("tool.output", json!({"stderr":true,"chunk":"오류\n"}));
            push("tool.output", json!({"replace":true,"chunk":"50%\n[stderr]\n오류"}));
            push(
                "tool.failed",
                json!({"tool":"shell","program_output":true,"preview":"[exit 7]\n50%\n[stderr]\n오류"}),
            );
            for marker in ["50%", "오류", "exit 7"] {
                assert_eq!(shown.matches(marker).count(), 1, "{shown}");
            }
            assert!(!shown.contains("25%"));
        }
    }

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
        e.kind = "steps.changed".into();
        e.payload = json!({"list": [], "done": 1, "total": 3, "current": "a\nb"});
        assert!(p.event(&e).is_none());
        assert!(Printer::new(true).event(&e).unwrap().ends_with("steps.changed 1/3 a b"));
        // Their calls stand in the list already, but not what went wrong.
        let mut live = Printer::live(80);
        let mut done = Event { kind: "tool.completed".into(), ..e.clone() };
        done.payload = json!({"call_id": "x", "tool": "task_update", "ok": true, "preview": "Updated."});
        assert!(live.event(&done).is_some(), "an older daemon sends no list");
        assert!(live.event(&e).is_none() && live.event(&done).is_none());
        done.kind = "tool.failed".into();
        assert!(live.event(&done).is_some());
        e.kind = "task.failed".into();
        e.payload = json!({"id": "t", "state": "failed", "error": "full"});
        e.seq = 0;
        assert!(live.event(&e).is_some());
        e.seq = 9;
        assert!(live.event(&e).is_none(), "the same, stored later");
        assert!(live.event(&e).is_some());
        e.kind = "future.kind".into();
        assert!(p.event(&e).is_none());
    }
}
