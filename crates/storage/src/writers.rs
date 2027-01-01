//! One admission order for direct writes and jobs handed to the worker.
//! The mutex protects scheduling only. No SQL, callback or I/O runs under it.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use crate::Said;
use anyhow::Result;
use tokio::sync::Notify;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Critical,
    User,
    Maintenance,
}
use Class::*;

const LIMIT: usize = 64;
const RESERVE: usize = 8;
const ROUND: [Class; 7] = [Critical, Critical, User, Critical, User, Critical, Maintenance];
type Job = Box<dyn FnOnce() -> Box<dyn FnOnce()> + Send>;

struct Ticket {
    id: u64,
    class: Class,
    start: Instant,
    job: Option<Job>,
}

#[derive(Default)]
struct State {
    next: u64,
    turn: usize,
    assigned: Option<u64>,
    waiting: VecDeque<Ticket>,
    owner: Option<ThreadId>,
    since: Option<Instant>,
    // A worker job may make sequential Db calls on its turn. SQL callbacks
    // inside those calls may never recursively take the same connection.
    in_job: bool,
    pending: usize,
    failed: Option<Instant>,
    written: Option<Instant>,
}

impl State {
    fn full(&self, class: Class) -> bool {
        let count = self.waiting.len() + usize::from(self.owner.is_some());
        count >= LIMIT + if class == Critical { RESERVE } else { 0 }
    }

    fn add(&mut self, class: Class, job: Option<Job>) -> u64 {
        self.next += 1;
        self.pending += usize::from(job.is_some());
        self.waiting.push_back(Ticket { id: self.next, class, job, start: Instant::now() });
        self.next
    }

    // FIFO within each class. On noncritical turns favor the oldest
    // aged request, preserving critical turns under sustained pressure.
    fn selected(&self) -> Option<(usize, usize)> {
        if self.owner.is_some() {
            return None;
        }
        let aged = self.waiting.front()?.start.elapsed() >= Duration::from_secs(1);
        (self.turn..self.turn + ROUND.len()).find_map(|i| {
            let class = ROUND[i % ROUND.len()];
            let next = (i + 1) % ROUND.len();
            if aged && class != Critical {
                return Some((0, next));
            }
            self.waiting.iter().position(|w| w.class == class).map(|p| (p, next))
        })
    }

    // Freeze a choice before waking the waiters. A later arrival or the
    // aging boundary must not transfer the turn to an already sleeping thread.
    fn dispatch(&mut self) {
        if self.assigned.is_none()
            && let Some((pos, turn)) = self.selected()
        {
            self.assigned = Some(self.waiting[pos].id);
            self.turn = turn;
        }
    }

    fn take(&mut self) -> Option<Job> {
        let id = self.assigned.take().unwrap();
        let pos = self.waiting.iter().position(|w| w.id == id).unwrap();
        let ticket = self.waiting.remove(pos).unwrap();
        self.owner = Some(thread::current().id());
        self.since = Some(Instant::now());
        self.in_job = ticket.job.is_some();
        ticket.job
    }
}

#[derive(Default)]
pub(super) struct Gate {
    state: Mutex<State>,
    changed: Condvar,
    capacity: Notify,
    worker: OnceLock<mpsc::Sender<Arc<Gate>>>,
}

pub(super) struct Permit<'a> {
    gate: &'a Gate,
    nested: bool,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut s = self.gate.lock();
        if self.nested {
            s.in_job = true;
            return;
        }
        s.pending -= usize::from(s.in_job);
        s.in_job = false;
        s.owner = None;
        s.since = None;
        s.dispatch();
        self.gate.notify();
    }
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self) {
        self.changed.notify_all();
        self.capacity.notify_waiters();
    }

    pub fn enter(&self, class: Class, timeout: Duration) -> Option<Permit<'_>> {
        let start = Instant::now();
        let mut s = self.lock();
        if s.owner == Some(thread::current().id()) {
            return std::mem::take(&mut s.in_job).then(|| Permit { gate: self, nested: true });
        }
        if s.full(class) {
            return None;
        }
        let id = s.add(class, None);
        s.dispatch();
        loop {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                s.waiting.retain(|w| w.id != id);
                if s.assigned == Some(id) {
                    s.assigned = None;
                    s.dispatch();
                }
                self.notify();
                return None;
            }
            if s.assigned == Some(id) {
                s.take();
                return Some(Permit { gate: self, nested: false });
            }
            s = self.changed.wait_timeout(s, remaining).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn run_one(&self) {
        let mut s = self.lock();
        loop {
            if s.waiting.iter().any(|w| Some(w.id) == s.assigned && w.job.is_some()) {
                let job = s.take().unwrap();
                drop(s);
                let permit = Permit { gate: self, nested: false };
                let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                drop(permit);
                if let Ok(send) = reply {
                    send();
                }
                return;
            }
            s = self.changed.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub async fn enqueue(self: &Arc<Self>, job: Job, critical: bool) -> Result<()> {
        // One wake per admitted job. Only queued jobs keep the database alive.
        if self.worker.get().is_none() {
            let (tx, rx) = mpsc::channel::<Arc<Self>>();
            thread::Builder::new().name("healix-storage".into()).spawn(move || {
                for gate in rx {
                    gate.run_one();
                }
            })?;
            let _ = self.worker.set(tx);
        }
        let class = if critical { Critical } else { Maintenance };
        loop {
            let notified = self.capacity.notified();
            {
                let mut s = self.lock();
                if s.owner == Some(thread::current().id()) {
                    anyhow::bail!(Said::new("e.the_daemon_is_busy"));
                }
                if !s.full(class) {
                    self.worker.get().unwrap().send(self.clone()).map_err(|_| Said::new("e.the_daemon_is_busy"))?;
                    s.add(class, Some(job));
                    s.dispatch();
                    return Ok(());
                }
                if !critical {
                    anyhow::bail!(Said::new("e.the_daemon_is_busy"));
                }
            }
            notified.await;
        }
    }

    pub fn outcome<T>(&self, result: &Result<T>, changed: bool) {
        use rusqlite::ErrorCode::*;
        match result {
            Ok(_) if changed => {
                let mut s = self.lock();
                s.written = Some(Instant::now());
                s.failed = None;
            }
            Err(e)
                if matches!(
                    e.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code()),
                    Some(
                        DatabaseBusy
                            | DatabaseLocked
                            | FileLockingProtocolFailed
                            | ReadOnly
                            | DiskFull
                            | PermissionDenied
                            | SystemIoFailure
                            | CannotOpen
                            | DatabaseCorrupt
                            | NotADatabase
                    )
                ) =>
            {
                self.failed();
            }
            _ => {}
        }
    }

    pub fn failed(&self) {
        self.lock().failed.get_or_insert_with(Instant::now);
    }

    pub fn stats(&self) -> serde_json::Value {
        let age = |start: Instant| start.elapsed().as_millis() as u64;
        let s = self.lock();
        serde_json::json!({
            "pending":s.pending, "waiting_writes":s.waiting.len(),
            "oldest_write_wait_ms":s.waiting.front().map(|w|age(w.start)),
            "active_write_ms":s.since.map(age), "write_failure_ms":s.failed.map(age),
            "last_write_ms":s.written.map(age)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_rotation_serves_all_classes_and_age_overrides_it() {
        let mut state = State::default();
        for _ in 0..8 {
            for class in [Maintenance, User, Critical] {
                state.add(class, None);
            }
        }
        for expected in ROUND {
            let (pos, turn) = state.selected().unwrap();
            assert!(state.waiting[pos].class == expected);
            state.turn = turn;
            state.waiting.remove(pos);
        }
        state.waiting.front_mut().unwrap().start -= Duration::from_secs(2);
        state.turn = 0;
        let (p, _) = state.selected().unwrap();
        assert!(state.waiting[p].class == Critical);
        state.turn = 2;
        assert_eq!(state.selected().unwrap().0, 0);
    }
}
