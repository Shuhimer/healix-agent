//! The steps of the current work, above the input. What counts as current is
//! decided by the daemon; an older one sends none.
use super::Chat;
use crate::view::{bold, cell, cyan, dim, green, red, yellow};
use healix_core::Lang;
use serde_json::{Value, json};

/// Rows at most, also in a large terminal.
const ROWS: usize = 7;

#[derive(Default)]
pub struct Steps {
    /// Title and status.
    list: Vec<(String, String)>,
    /// Steps that the daemon did not send.
    more: usize,
    done: u64,
    total: u64,
    current: Option<String>,
    /// The person does not want to see them.
    pub hidden: bool,
}

fn over(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled")
}

/// One step in one row, however long or odd its title is.
fn row(title: &str, status: &str) -> String {
    match status {
        "completed" => format!("  {} {}", green(crate::view::symbol("✓", "+")), dim(title)),
        "in_progress" => format!("  {} {}", cyan(crate::view::symbol("▸", ">")), bold(title)),
        "failed" => format!("  {} {title}", red(crate::view::symbol("✗", "!"))),
        "blocked" => format!("  {} {title}", yellow(crate::view::symbol("‖", "|"))),
        "cancelled" => format!("  {}", dim(&format!("{} {title}", crate::view::symbol("–", "-")))),
        // Also what a newer daemon may know.
        _ => format!("  {} {title}", dim(crate::view::symbol("·", "."))),
    }
}

impl Steps {
    /// Take over what the daemon said last, which is always all of it.
    pub fn set(&mut self, v: &Value) {
        let list = v["list"].as_array().into_iter().flatten();
        *self = Self {
            list: list.map(|s| (cell(&s["title"]), s["status"].as_str().unwrap_or("").into())).collect(),
            more: v["more"].as_u64().unwrap_or(0) as usize,
            done: v["done"].as_u64().unwrap_or(0),
            total: v["total"].as_u64().unwrap_or(0),
            current: v["current"].as_str().map(|_| cell(&v["current"])),
            hidden: self.hidden,
        };
    }

    /// Whether there is something to show. A finished list belongs only to
    /// work that still runs.
    pub fn any(&self, running: bool) -> bool {
        !self.list.is_empty() && (running || self.list.iter().any(|s| !over(&s.1)))
    }

    /// The list in at most `room` rows, shortened around the current step.
    pub fn rows(&self, room: usize, lang: Lang) -> Vec<String> {
        let (n, room) = (self.list.len(), room.min(ROWS));
        let line = |s: &(String, String)| row(&s.0, &s.1);
        if n <= room && self.more == 0 {
            return self.list.iter().map(line).collect();
        }
        if room == 0 || n == 0 {
            return vec![];
        }
        let first = |f: &dyn Fn(&str) -> bool| self.list.iter().position(|s| f(&s.1));
        let at = first(&|s| s == "in_progress").or_else(|| first(&|s| !over(s))).unwrap_or(n - 1);
        // The last row tells how many are missing, unless it is the only one.
        let take = (room - 1).max(1).min(n);
        // The step before the current one shows where the work comes from.
        let from = at.saturating_sub(usize::from(take > 2)).min(n - take);
        let mut out: Vec<String> = self.list.iter().skip(from).take(take).map(line).collect();
        if out.len() < room {
            let more = (n - take + self.more).to_string();
            let (done, total) = (self.done.to_string(), self.total.to_string());
            let t = lang.tf("chat.steps.more", &[("n", &more), ("done", &done), ("total", &total)]);
            out.push(dim(&format!("  … {t}")));
        }
        out
    }
}

/// `/steps`: everything that was noted in this conversation, with results.
fn all(v: &Value, lang: Lang) -> String {
    let mut out = vec![];
    for s in v["steps"].as_array().into_iter().flatten() {
        out.push(row(&cell(&s["title"]), s["status"].as_str().unwrap_or("")));
        let result = crate::view::clean(s["result"].as_str().unwrap_or(""));
        out.extend(result.trim().lines().map(|l| dim(&format!("    {}", l.replace('\t', " ")))));
    }
    if out.is_empty() { dim(&lang.t("chat.steps.none")) } else { out.join("\n") }
}

impl Chat<'_> {
    pub(super) fn steps_shown(&self) -> bool {
        // An open request needs the room and the attention.
        !self.steps.hidden && !self.choosing() && self.steps.any(self.running.is_some())
    }
    pub(super) fn toggle_steps(&mut self) {
        self.steps.hidden = !self.steps.hidden;
        // Nothing moves on the screen, so it has to be said.
        if self.steps.hidden || !self.steps.any(self.running.is_some()) {
            let t = self.t(if self.steps.hidden { "chat.steps.hidden" } else { "chat.steps.shown" });
            self.print(dim(&t));
        }
    }
    /// Work has ended. A finished list goes, and leaves one line behind.
    pub(super) fn end_steps(&mut self, completed: bool) {
        if self.steps.any(false) || self.steps.list.is_empty() {
            return;
        }
        if completed && !self.steps.hidden && self.steps.total > 0 {
            let (done, total) = (self.steps.done, self.steps.total);
            let n = [("done", &*done.to_string()), ("total", &*total.to_string())];
            let mark = if done == total { green(crate::view::symbol("✓", "+")) } else { yellow("■") };
            let t = format!("{mark} {}", dim(&self.app.lang.tf("chat.steps.ended", &n)));
            self.gap();
            self.print(t);
        }
        self.steps.set(&Value::Null);
    }
    pub(super) fn print_steps(&self) {
        let lang = self.app.lang;
        self.query("session.get", json!({"session": self.id}), move |v, _| all(v, lang));
    }
    /// For the program of the status line.
    pub(super) fn step_facts(&self) -> Option<Value> {
        let s = &self.steps;
        s.any(self.running.is_some()).then(|| json!({"done": s.done, "total": s.total, "current": s.current}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use healix_core::text;

    fn steps(states: &str) -> Steps {
        let list: Vec<Value> = states
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let s = match c {
                    'x' => "completed",
                    '>' => "in_progress",
                    '!' => "failed",
                    '-' => "cancelled",
                    '?' => "of a newer version",
                    _ => "pending",
                };
                json!({"title": format!("s{i}"), "status": s})
            })
            .collect();
        let done = states.matches('x').count();
        let mut s = Steps::default();
        s.set(&json!({"list": list, "more": 0, "done": done, "total": states.len(), "current": "s"}));
        s
    }
    fn shown(s: &Steps, room: usize) -> String {
        s.rows(room, Lang::En).iter().map(|r| text::strip_ansi(r).trim().to_string()).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn a_long_list_is_shortened_around_the_current_step() {
        assert_eq!(shown(&steps("x>."), 7), "✓ s0|▸ s1|· s2");
        assert_eq!(shown(&steps("x!-?"), 9), "✓ s0|✗ s1|– s2|· s3");
        let s = steps("xxxxx>......");
        assert_eq!(shown(&s, 9), "✓ s4|▸ s5|· s6|· s7|· s8|· s9|… 6 more · 5/12 done", "never more than seven");
        assert_eq!(shown(&s, 4), "✓ s4|▸ s5|· s6|… 9 more · 5/12 done");
        assert_eq!(shown(&s, 3), "▸ s5|· s6|… 10 more · 5/12 done");
        assert_eq!(
            (shown(&s, 2), shown(&s, 1), shown(&s, 0)),
            ("▸ s5|… 11 more · 5/12 done".into(), "▸ s5".into(), String::new())
        );
        // Nothing is current: the next one is, or the last.
        assert_eq!(shown(&steps("xxxx...."), 4), "✓ s3|· s4|· s5|… 5 more · 4/8 done");
        assert_eq!(shown(&steps("xxxxxxxx"), 3), "✓ s6|✓ s7|… 6 more · 8/8 done");
        assert!(shown(&steps(">.........."), 4).starts_with("▸ s0|· s1|· s2|"));
        // The daemon has left some out.
        let mut s = steps("x>");
        s.more = 3;
        assert_eq!(shown(&s, 7), "✓ s0|▸ s1|… 3 more · 1/2 done");
        assert_eq!(shown(&s, 1), "▸ s1");
        for room in 0..9 {
            assert!(steps("xx>....x..").rows(room, Lang::En).len() <= room.min(ROWS));
        }
    }

    #[test]
    fn a_finished_list_belongs_to_work_that_runs() {
        assert!(steps("x.").any(false) && steps(">").any(false));
        let s = steps("x-!");
        assert!(s.any(true) && !s.any(false));
        // An older daemon sends nothing, and an odd answer does no harm.
        for v in [Value::Null, json!([]), json!({"list": 3, "more": "x"}), json!({"list": []})] {
            let mut s = steps("x>");
            s.hidden = true;
            s.set(&v);
            assert!(!s.any(true) && s.hidden && s.rows(7, Lang::En).is_empty(), "{v}");
        }
    }

    #[test]
    fn titles_and_results_of_the_model_cannot_move_the_cursor() {
        let mut s = Steps::default();
        s.set(&json!({"list": [{"title": "a\u{1b}[2J\r\nb\tc\u{7}", "status": "pending"}, {"title": 7}], "more": 0}));
        assert_eq!(shown(&s, 7), "· a b c|· 7");
        let v = json!({"steps": [{"title": "t", "status": "completed", "result": "one\u{1b}]0;x\u{7}\n\ttwo"}]});
        assert_eq!(text::strip_ansi(&all(&v, Lang::En)), "  ✓ t\n    one\n     two");
        assert!(all(&json!({}), Lang::En).contains("No steps"));
    }
}
