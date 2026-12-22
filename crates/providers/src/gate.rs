//! A counting semaphore that serves higher priorities first and alternates
//! between owners, so one busy session cannot starve the others.
use crate::ProviderError;
use healix_core::config::Priority;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

struct Waiter {
    priority: Priority,
    owner: String,
    order: u64,
    wake: oneshot::Sender<Permit>,
}

#[derive(Default)]
struct State {
    free: usize,
    waiting: Vec<Waiter>,
    clock: u64,
    /// When each owner was last served.
    served: HashMap<String, u64>,
}

#[derive(Clone)]
pub struct Gate(Arc<Mutex<State>>);

/// Occupies one slot until dropped.
pub struct Permit(Option<Gate>);

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(g) = self.0.take() {
            g.release();
        }
    }
}

impl Gate {
    pub fn new(slots: usize) -> Self {
        Self(Arc::new(Mutex::new(State { free: slots.max(1), ..Default::default() })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub async fn enter(
        &self,
        priority: Priority,
        owner: &str,
        cancel: &CancellationToken,
    ) -> Result<Permit, ProviderError> {
        let rx = {
            let mut s = self.state();
            s.clock += 1;
            let order = s.clock;
            if s.free > 0 && s.waiting.is_empty() {
                s.free -= 1;
                s.served.insert(owner.into(), order);
                return Ok(Permit(Some(self.clone())));
            }
            let (wake, rx) = oneshot::channel();
            s.waiting.push(Waiter { priority, owner: owner.into(), order, wake });
            rx
        };
        tokio::select! {
            p = rx => p.map_err(|_| ProviderError::Cancelled),
            // A permit that arrives now is dropped with `rx` and passed on.
            _ = cancel.cancelled() => Err(ProviderError::Cancelled),
        }
    }

    fn release(&self) {
        // Handing over a permit can fail and drop it, which must not happen
        // while the lock is held.
        let mut undelivered = vec![];
        {
            let mut s = self.state();
            s.free += 1;
            while s.free > 0 {
                let next = (0..s.waiting.len()).min_by_key(|&i| {
                    let w = &s.waiting[i];
                    (w.priority, s.served.get(&w.owner).copied().unwrap_or(0), w.order)
                });
                let Some(i) = next else { break };
                let w = s.waiting.swap_remove(i);
                if w.wake.is_closed() {
                    continue;
                }
                s.clock += 1;
                let now = s.clock;
                s.served.insert(w.owner, now);
                if s.served.len() > 1000 {
                    s.served.retain(|_, t| *t + 1000 > now);
                }
                s.free -= 1;
                if let Err(p) = w.wake.send(Permit(Some(self.clone()))) {
                    undelivered.push(p);
                }
            }
        }
        drop(undelivered);
    }

    /// Free slots and queue length.
    pub fn load(&self) -> (usize, usize) {
        let s = self.state();
        (s.free, s.waiting.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn priority_then_fairness_and_cancelled_waiters_leave_no_leak() {
        let g = Gate::new(1);
        let c = CancellationToken::new();
        let first = g.enter(Priority::Normal, "a", &c).await.unwrap();
        let log = Arc::new(Mutex::new(vec![]));
        let mut jobs = vec![];
        for (p, o) in
            [(Priority::Normal, "a"), (Priority::Normal, "a"), (Priority::Normal, "b"), (Priority::Critical, "ops")]
        {
            let (g2, log, c) = (g.clone(), log.clone(), c.clone());
            jobs.push(tokio::spawn(async move {
                let _p = g2.enter(p, o, &c).await.unwrap();
                log.lock().unwrap().push(o);
            }));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let dead = CancellationToken::new();
        let (g2, d2) = (g.clone(), dead.clone());
        let gone = tokio::spawn(async move { g2.enter(Priority::Critical, "x", &d2).await.is_err() });
        tokio::time::sleep(Duration::from_millis(5)).await;
        dead.cancel();
        assert!(gone.await.unwrap());
        drop(first);
        for j in jobs {
            j.await.unwrap();
        }
        assert_eq!(*log.lock().unwrap(), ["ops", "b", "a", "a"]);
        assert_eq!(g.load(), (1, 0));
    }
}
