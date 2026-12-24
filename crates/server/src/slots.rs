//! Work that waits for a person takes no place from other work. A plan may be
//! read the next morning, and until then the rest must go on.
use crate::server::{Server, lock};
use std::collections::{HashSet, VecDeque};
use std::sync::Weak;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Slots {
    /// Tasks whose question nobody has answered yet.
    away: HashSet<String>,
    /// Answered, and waiting for a place. They go before what is queued.
    back: VecDeque<String>,
}

/// A task that waits for a person. It counts as running again when this is
/// dropped, which also happens if it is cancelled meanwhile.
pub(crate) struct Away {
    server: Weak<Server>,
    task: String,
}

impl Server {
    /// Places in use, given how many tasks run. The caller holds `running`.
    pub(crate) fn in_use(&self, running: usize) -> usize {
        running.saturating_sub(lock(&self.slots).away.len())
    }

    /// The task has asked a person something.
    pub(crate) fn step_aside(&self, task: &str) -> Away {
        lock(&self.slots).away.insert(task.into());
        self.wake.notify_one();
        Away { server: self.me.clone(), task: task.into() }
    }

    /// Whether the task may go on. The most tasks that run stay the same.
    fn may_return(&self, task: &str) -> bool {
        let running = lock(&self.running).len();
        let mut s = lock(&self.slots);
        let working = running.saturating_sub(s.away.len() + s.back.len());
        let mine = s.back.front().is_some_and(|t| t == task);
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
            s.away.remove(&self.task);
            s.back.push_back(self.task.clone());
        }
        loop {
            match self.server.upgrade() {
                Some(s) if !s.may_return(&self.task) => {}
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
        s.away.remove(&self.task);
        s.back.retain(|t| *t != self.task);
    }
}
