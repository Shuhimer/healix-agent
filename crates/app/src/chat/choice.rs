//! Deciding about an approval, or choosing one of the offered answers.
use crate::view::{clean, cyan, dim, red};
use healix_tui::keys::latin;
use serde_json::Value;
use std::time::{Duration, Instant};

/// A key pressed so soon after the list appeared, or while keys keep coming,
/// belongs to what the person was typing.
const PAUSE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Approve,
    /// Also for similar actions in this session.
    Always,
    /// Choose for how long, and what else like it.
    Longer,
    Deny,
    DenyStop,
    Explain,
    Answer(String),
    /// About a plan: `accept_edits`, `yes` or `no`.
    Plan(&'static str),
}

/// Whether keys are meant for a list that has just appeared.
#[derive(Default)]
pub struct Arm {
    /// Since when it can be seen. Nothing is drawn while the size of the
    /// terminal changes, and nobody decides about what cannot be seen.
    shown: Option<Instant>,
    armed: bool,
}
impl Arm {
    pub fn drawn(&mut self) {
        self.shown.get_or_insert_with(Instant::now);
    }
    /// The size changes, so what was drawn is no longer as it was.
    pub fn hidden(&mut self) {
        *self = Self::default();
    }
    /// `last` is when the key before came.
    pub fn meant(&mut self, last: Option<Instant>) -> bool {
        self.armed |= self.shown.is_some_and(|t| t.elapsed() >= PAUSE) && last.is_none_or(|t| t.elapsed() >= PAUSE);
        self.armed
    }
}

/// Once a line has become text, no pause can turn its suffix into a shortcut.
#[derive(Default, PartialEq)]
pub(super) enum Input {
    #[default]
    Fresh,
    Shortcut(char, usize),
    Draft,
    Pasted,
    Saved,
}

pub struct Choice {
    pub(super) input: Input,
    /// Of the approval or question.
    pub id: String,
    pub rows: Vec<(String, Reply)>,
    pub at: usize,
    arm: Arm,
    /// An answer is on its way.
    pub sent: bool,
    /// Kept apart from the stashed draft and command history.
    pub reason: Option<healix_tui::editor::Editor>,
}

impl Choice {
    pub(super) fn of(id: &Value, rows: Vec<(String, Reply)>) -> Self {
        let id = id.as_str().unwrap_or("").to_string();
        Self { id, rows, input: Input::Fresh, at: 0, arm: Arm::default(), sent: false, reason: None }
    }
    pub fn approval(a: &Value, t: impl Fn(&str) -> String) -> Self {
        let mut rows = vec![(t("chat.choice.once"), Reply::Approve)];
        if a["context"]["rememberable"] == true || a["can_remember"] == true {
            rows.push((t("chat.choice.always"), Reply::Always));
        }
        rows.push((t("chat.choice.deny"), Reply::Deny));
        let no = rows.len() - 1;
        // Keep all existing numbers including the longer-lived grant.
        if a["context"]["grantable"] == true || a["context"]["similar"].is_string() {
            rows.push((t("chat.choice.longer"), Reply::Longer));
        }
        if a["deny_options"] == true {
            rows.push((t("chat.choice.stop"), Reply::DenyStop));
            rows.push((t("chat.choice.explain"), Reply::Explain));
        }
        let mut c = Self::of(&a["id"], rows);
        // Enter alone must not start what is dangerous.
        if !matches!(a["risk"].as_str(), Some("R0" | "R1" | "R2" | "R3")) {
            c.at = no;
        }
        c
    }
    pub fn question(q: &Value) -> Option<Self> {
        let all = q["options"].as_array()?.iter().filter_map(Value::as_str);
        let rows: Vec<_> = all.map(|o| (clean(o).replace('\n', " "), Reply::Answer(o.into()))).collect();
        (!rows.is_empty()).then(|| Self::of(&q["id"], rows))
    }
    pub fn is_approval(&self) -> bool {
        !matches!(self.rows[0].1, Reply::Answer(_) | Reply::Plan(_))
    }
    pub fn is_plan(&self) -> bool {
        matches!(self.rows[0].1, Reply::Plan(_))
    }
    /// Whether a key is meant for the list. `last` is when the one before came.
    pub fn meant(&mut self, last: Option<Instant>) -> bool {
        self.arm.meant(last)
    }
    pub fn arm(&mut self) -> &mut Arm {
        &mut self.arm
    }
    pub fn step(&mut self, down: bool) {
        let n = self.rows.len();
        self.at = if down { (self.at + 1) % n } else { (self.at + n - 1) % n };
    }
    /// A letter or number moves to its row; Enter still has to follow.
    pub fn letter(&mut self, c: char) -> bool {
        let to = |r: Reply| self.rows.iter().position(|x| x.1 == r);
        // The same keys while a Korean keyboard layout is active.
        let at = match latin(c).unwrap_or(c).to_ascii_lowercase() {
            'y' | '예' | '네' => to(Reply::Approve),
            'a' => to(Reply::Always),
            'l' => to(Reply::Longer),
            's' => to(Reply::DenyStop),
            'r' => to(Reply::Explain),
            'n' => to(Reply::Deny).or(to(Reply::Plan("no"))),
            c => c.to_digit(10).and_then(|n| (n as usize).checked_sub(1)).filter(|n| *n < self.rows.len()),
        };
        self.at = at.unwrap_or(self.at);
        at.is_some()
    }

    pub(super) fn draft(&mut self, text: &str, paste: bool) -> String {
        let mut saved = String::new();
        if let Input::Shortcut(ch, previous) = self.input {
            self.at = previous;
            saved.push(ch);
        }
        self.input = if paste && self.input != Input::Draft { Input::Pasted } else { Input::Draft };
        saved.push_str(text);
        saved
    }
    /// Keep the selected action visible, including the full scope of
    /// permission. A clipped "yes" could mean something very different.
    pub fn visible(&self, keys: &str, width: usize, height: usize) -> String {
        let list = self.text(keys, width);
        if !self.is_approval() || list.lines().count() + 8 <= height {
            return list;
        }
        let (label, reply) = &self.rows[self.at];
        let mark = crate::view::symbol("›", ">");
        let selected = format!("{mark} {}/{} {label}", self.at + 1, self.rows.len());
        let paint = if matches!(reply, Reply::Deny | Reply::DenyStop | Reply::Explain) { red } else { cyan };
        let mut rows: Vec<_> = crate::markdown::wrap(&selected, width, 0).lines().map(paint).collect();
        let arrows = crate::view::symbol("↑↓", "^v");
        let hint = if width >= 17 { "Enter · Ctrl+O" } else { "Ctrl+O" };
        rows.push(dim(&format!("{arrows} {hint}")));
        rows.join("\n")
    }

    pub fn text(&self, keys: &str, width: usize) -> String {
        let mut lines: Vec<String> = vec![];
        for (n, (label, reply)) in self.rows.iter().enumerate() {
            let here = n == self.at;
            // Never cut, the end may be what matters.
            let l = format!("{} {}. {label}", if here { crate::view::symbol("›", ">") } else { " " }, n + 1);
            let l = crate::markdown::wrap(&l, width, 5);
            lines.push(match (here, reply) {
                (true, Reply::Deny | Reply::DenyStop | Reply::Explain | Reply::Plan("no")) => {
                    l.lines().map(red).collect::<Vec<_>>().join("\n")
                }
                (true, _) => l.lines().map(cyan).collect::<Vec<_>>().join("\n"),
                _ => l,
            });
        }
        lines.push(crate::markdown::wrap(&dim(&format!("  {keys}")), width, 2));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nobody_decides_about_what_was_not_drawn() {
        let mut a = Arm::default();
        std::thread::sleep(PAUSE);
        assert!(!a.meant(None));
        a.drawn();
        assert!(!a.meant(None), "it has just appeared");
        std::thread::sleep(PAUSE);
        a.drawn();
        assert!(a.meant(None));
        // The size changes once more.
        a.hidden();
        assert!(!a.meant(None));
        a.drawn();
        assert!(!a.meant(None));
        std::thread::sleep(PAUSE);
        assert!(a.meant(None));
    }

    #[test]
    fn enter_alone_starts_nothing_dangerous() {
        let a = |risk: &str, remember: bool| {
            Choice::approval(&json!({"id": "x", "risk": risk, "context": {"rememberable": remember}}), |k| k.into())
        };
        let mut c = a("R2", true);
        assert_eq!((c.rows.len(), c.rows[c.at].1.clone()), (3, Reply::Approve));
        c.letter('ㅜ');
        assert_eq!(c.rows[c.at].1, Reply::Deny);
        c.letter('2');
        assert_eq!(c.rows[c.at].1, Reply::Always);
        let shown = healix_core::text::strip_ansi(&c.text("", 20)).replace(char::is_whitespace, "");
        assert!(shown.contains("2.chat.choice.always"), "nothing is cut: {shown}");
        c.letter('9');
        assert_eq!(c.at, 1);
        let mut c = a("R4", false);
        assert_eq!((c.rows.len(), c.rows[c.at].1.clone()), (2, Reply::Deny));
        c.letter('a');
        assert_eq!(c.rows[c.at].1, Reply::Deny, "what cannot be chosen changes nothing");
        assert_eq!(a("", false).at, 1, "an unknown class is dangerous");
        // More than this one time is there if it can be, and never by itself.
        let a = json!({"id": "x", "risk": "R4", "context": {"grantable": true}});
        let mut c = Choice::approval(&a, |k| k.into());
        assert_eq!((c.rows.len(), c.rows[c.at].1.clone()), (3, Reply::Deny));
        c.letter('ㅣ');
        assert_eq!(c.rows[c.at].1, Reply::Longer);
    }

    #[test]
    fn keys_of_a_running_sentence_are_no_answer() {
        let ago = |ms| Instant::now().checked_sub(Duration::from_millis(ms));
        let mut c = Choice::question(&json!({"id": "q", "options": ["a", "b"]})).unwrap();
        assert!(!c.meant(ago(2000)), "it has only just appeared");
        c.arm.shown = ago(2000);
        assert!(!c.meant(ago(100)), "keys keep coming");
        assert!(c.meant(ago(600)) && c.meant(ago(10)));
        assert!(Choice::question(&json!({"id": "q", "options": []})).is_none());
    }
}
