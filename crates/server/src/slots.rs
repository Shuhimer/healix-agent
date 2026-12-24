//! Work that waits for a person takes no place from other work. A plan may be
//! read the next morning, and until then the rest must go on.
use crate::server::{Server, lock};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Weak;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Slots {
    /// Questions that nobody has answered yet, by number, and their tasks.
    away: HashMap<u64, String>,
    /// Answered, and waiting for a place. They go before what is queued.
    back: VecDeque<(u64, String)>,
    last: u64,
}
impl Slots {
    /// How many tasks do nothing because of a question. One may have several.
    /// With `back` also those that wait for a place.
    fn idle(&self, back: bool) -> usize {
        let mut tasks: HashSet<&String> = self.away.values().collect();
        for (_, t) in &self.back {
            if back {
                tasks.insert(t)
            } else {
                tasks.remove(t)
            };
        }
        tasks.len()
    }
}

/// A task that waits for a person. It counts as running again when this is
/// dropped, which also happens if it is cancelled meanwhile.
pub(crate) struct Away {
    server: Weak<Server>,
    number: u64,
    task: String,
}

impl Server {
    /// Places in use, given how many tasks run. The caller holds `running`.
    pub(crate) fn in_use(&self, running: usize) -> usize {
        running.saturating_sub(lock(&self.slots).idle(false))
    }

    /// The task has asked a person something.
    pub(crate) fn step_aside(&self, task: &str) -> Away {
        let number = {
            let mut s = lock(&self.slots);
            s.last += 1;
            let n = s.last;
            s.away.insert(n, task.into());
            n
        };
        self.wake.notify_one();
        Away { server: self.me.clone(), number, task: task.into() }
    }

    /// Whether the task may go on. The most tasks that run stay the same.
    fn may_return(&self, number: u64) -> bool {
        let running = lock(&self.running).len();
        let mut s = lock(&self.slots);
        let working = running.saturating_sub(s.idle(true));
        let mine = s.back.front().is_some_and(|(n, _)| *n == number);
        if mine && working < self.rt.config.limits.max_running_tasks {
            s.back.pop_front();
            return true;
        }
        false
    }
}

impl Away {
    /// There is an answer. Wait until there is a place for the work.
    pub(crate) async fn back(self) {
        if let Some(s) = self.server.upgrade() {
            let mut s = lock(&s.slots);
            s.away.remove(&self.number);
            if s.away.values().any(|t| *t == self.task) {
                // Another question of the same task keeps it waiting.
                return;
            }
            s.back.push_back((self.number, self.task.clone()));
        }
        loop {
            match self.server.upgrade() {
                Some(s) if !s.may_return(self.number) => {}
                _ => return,
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        let Some(s) = self.server.upgrade() else { return };
        let mut s = lock(&s.slots);
        s.away.remove(&self.number);
        s.back.retain(|(n, _)| *n != self.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_with_two_questions_is_one_task() {
        let mut s = Slots::default();
        s.away.extend([(1, "a".to_string()), (2, "a".into()), (3, "b".into())]);
        assert_eq!((s.idle(false), s.idle(true)), (2, 2));
        s.away.remove(&1);
        assert_eq!(s.idle(false), 2, "the other question is still open");
        s.away.remove(&3);
        s.back.push_back((3, "b".into()));
        assert_eq!((s.idle(false), s.idle(true)), (1, 2), "it keeps its place from those that are queued");
    }
}
