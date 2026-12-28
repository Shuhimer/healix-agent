//! Whether a turn goes round in a circle: calls that are made again although
//! nothing has changed since.
//!
//! A change is a successful call that may change something and did not succeed
//! before in this turn, news from outside, or another result of a call that
//! only looks. A changing call that succeeded before is none, so that two that
//! undo each other do not look like progress.
use healix_core::sha256_hex;
use std::collections::HashMap;

/// They wait or look how something is going, so the same question makes sense
/// for longer.
const WAITING: &[&str] = &[
    "agent_status",
    "process_status",
    "process_output",
    "a2a_task",
    "task_status",
    "session_status",
    "monitor_status",
];
const PATIENCE: u32 = 20;

#[derive(Default)]
struct Call {
    /// How often it was made since the last change.
    times: u32,
    worked: bool,
    /// Its latest result, without what may be only the time.
    shape: Option<String>,
}

pub struct Repeats {
    calls: HashMap<String, Call>,
    max: u32,
    changes: u64,
}

/// What is to become of a call.
pub struct Again {
    /// Why it is not carried out.
    pub refused: Option<String>,
    /// It has been refused so often that the turn has to end.
    pub hopeless: bool,
}

fn key(tool: &str, args: &serde_json::Value) -> String {
    sha256_hex(format!("{tool} {args}"))
}

impl Repeats {
    pub fn new(max: u32) -> Self {
        Self { calls: HashMap::new(), max, changes: 0 }
    }

    /// A call is about to be made.
    pub fn next(&mut self, tool: &str, args: &serde_json::Value) -> Again {
        let waits = WAITING.contains(&tool);
        let max = if waits { self.max.saturating_mul(PATIENCE) } else { self.max };
        let c = self.calls.entry(key(tool, args)).or_default();
        c.times += 1;
        let refused = (c.times > max).then(|| {
            let what = if waits {
                "and there is no news. Do something else meanwhile, or finish and report what is still open."
            } else {
                "and nothing was changed in between. Use a different approach, or finish and report."
            };
            format!("NOT EXECUTED. This exact call was already made {} times in this turn, {what}", c.times - 1)
        });
        Again { refused, hopeless: c.times > max.saturating_mul(2) }
    }

    /// A call was carried out, with this result.
    pub fn done(&mut self, tool: &str, args: &serde_json::Value, mutates: bool, ok: bool, result: &str) {
        let key = key(tool, args);
        let c = self.calls.entry(key.clone()).or_default();
        if mutates {
            // One that failed before has changed something only now.
            if ok && !std::mem::replace(&mut c.worked, true) {
                self.changes += 1;
                self.calls.iter_mut().filter(|(k, _)| **k != key).for_each(|(_, c)| c.times = 0);
            }
            return;
        }
        let shape = sha256_hex(result.replace(|c: char| c.is_ascii_digit(), ""));
        if c.shape.as_ref().is_some_and(|s| *s != shape) {
            c.times = 1;
        }
        c.shape = Some(shape);
    }

    /// How many changes there were in this turn.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Somebody said something, or something ended elsewhere.
    pub fn news(&mut self) {
        self.calls.values_mut().for_each(|c| c.times = 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A tool, whether it changes something, and its results.
    type Made<'a> = (&'a str, bool, &'a dyn Fn(usize) -> String);

    /// How many calls of these, one after another, are carried out before one
    /// is refused, and before the turn ends.
    fn runs(calls: &[Made]) -> (usize, usize) {
        let mut r = Repeats::new(3);
        let mut refused = None;
        for i in 0..1000 {
            let (tool, mutates, result) = &calls[i % calls.len()];
            let a = r.next(tool, &json!({}));
            if a.hopeless {
                return (refused.unwrap_or(i), i);
            }
            match a.refused {
                Some(_) => drop(refused.get_or_insert(i)),
                None => r.done(tool, &json!({}), *mutates, true, &result(i / calls.len())),
            }
        }
        (refused.unwrap_or(1000), 1000)
    }

    #[test]
    fn a_change_counts_when_it_first_succeeds() {
        let (mut r, a) = (Repeats::new(3), json!({}));
        for (ok, changes) in [(false, 0), (true, 1), (false, 1), (true, 1)] {
            r.done("push", &a, true, ok, "");
            assert_eq!(r.changes(), changes);
        }
    }

    #[test]
    fn only_repeats_without_a_change_count() {
        let same = |_: usize| "ok".to_string();
        let time = |i: usize| format!("took {i} ms");
        let other = |i: usize| "x".repeat(i);
        assert_eq!(runs(&[("read", false, &same)]), (3, 6));
        assert_eq!(runs(&[("exec", true, &other)]), (3, 6), "its output is no proof of progress");
        assert_eq!(runs(&[("exec", true, &same), ("shell", true, &same)]).1, 13);
        assert_eq!(runs(&[("date", false, &time)]), (3, 6));
        assert_eq!(runs(&[("git status", false, &other)]), (1000, 1000), "something changes elsewhere");
        assert_eq!(runs(&[("agent_status", false, &time)]), (60, 120));
        assert_eq!(runs(&[("agent_status", false, &other)]), (1000, 1000));
    }

    #[test]
    fn a_change_or_news_begin_anew() {
        let mut r = Repeats::new(1);
        let look = |r: &mut Repeats| r.next("read", &json!({})).refused.is_none();
        assert!(look(&mut r) && !look(&mut r));
        r.done("edit", &json!(1), true, false, "no");
        assert!(!look(&mut r), "a change that failed is none");
        r.done("edit", &json!(2), true, true, "ok");
        assert!(look(&mut r) && !look(&mut r));
        r.done("edit", &json!(2), true, true, "ok");
        assert!(!look(&mut r), "the same change is no new one");
        r.news();
        assert!(look(&mut r));
        assert_eq!(r.changes(), 1);
    }
}
