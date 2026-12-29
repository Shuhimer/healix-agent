//! What a daemon has begun, counted, so that it can end only when that is
//! nothing. Whoever starts work goes in first. Closing looks and closes in one
//! step: what was begun before is seen, and what comes later waits for the
//! decision and is then refused or goes on.
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Way {
    #[default]
    Open,
    /// Somebody looks whether anything is in progress. This takes a moment.
    Looking,
    /// For good.
    Closed,
}

#[derive(Default, Clone, Copy)]
struct State {
    way: Way,
    inside: usize,
}

#[derive(Default)]
pub struct Gate(watch::Sender<State>);

/// Work in progress, until it is dropped.
pub struct Pass(Arc<Gate>);
impl Drop for Pass {
    fn drop(&mut self) {
        self.0.0.send_modify(|s| s.inside -= 1);
    }
}

/// Nothing goes in while this exists.
pub struct Held(Arc<Gate>);
impl Held {
    /// Nothing goes in any more.
    pub fn close(self) {
        self.0.0.send_modify(|s| s.way = Way::Closed);
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        self.0.0.send_if_modified(|s| {
            let looking = s.way == Way::Looking;
            if looking {
                s.way = Way::Open;
            }
            looking
        });
    }
}

impl Gate {
    /// Without waiting. Always possible for one who is inside already.
    pub fn try_enter(self: &Arc<Self>) -> Option<Pass> {
        let entered = self.0.send_if_modified(|s| {
            let open = s.way == Way::Open;
            if open {
                s.inside += 1;
            }
            open
        });
        entered.then(|| Pass(self.clone()))
    }

    /// `None` if it is closed for good.
    pub async fn enter(self: &Arc<Self>) -> Option<Pass> {
        let mut state = self.0.subscribe();
        loop {
            if let Some(p) = self.try_enter() {
                return Some(p);
            }
            if self.is_closed() {
                return None;
            }
            state.wait_for(|s| s.way != Way::Looking).await.ok()?;
        }
    }

    /// Keep everybody out if only the caller, who has a pass, is inside. What
    /// is inside gets `patience` to end.
    pub async fn hold(self: &Arc<Self>, _own: &Pass, patience: Duration) -> Option<Held> {
        let mut state = self.0.subscribe();
        let alone = async {
            loop {
                let held = self.0.send_if_modified(|s| {
                    let alone = s.way == Way::Open && s.inside == 1;
                    if alone {
                        s.way = Way::Looking;
                    }
                    alone
                });
                if held {
                    return Some(Held(self.clone()));
                }
                state.wait_for(|s| s.way == Way::Open && s.inside == 1).await.ok()?;
            }
        };
        tokio::time::timeout(patience, alone).await.ok().flatten()
    }

    pub fn is_closed(&self) -> bool {
        self.0.borrow().way == Way::Closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(30);

    #[tokio::test]
    async fn what_was_begun_keeps_it_open() {
        let g = Arc::new(Gate::default());
        let (me, other) = (g.enter().await.unwrap(), g.enter().await.unwrap());
        assert!(g.hold(&me, SHORT).await.is_none());
        assert!(g.try_enter().is_some(), "waiting for it keeps nobody out");
        let g2 = g.clone();
        let hold = tokio::spawn(async move { g2.hold(&me, Duration::from_secs(20)).await.is_some() });
        tokio::time::sleep(SHORT).await;
        drop(other);
        assert!(hold.await.unwrap(), "what ends in time is waited for");
        assert!(!g.is_closed() && g.try_enter().is_some(), "it was only looked at");
    }

    #[tokio::test]
    async fn who_comes_during_the_look_waits_for_the_decision() {
        for close in [false, true] {
            let g = Arc::new(Gate::default());
            let me = g.enter().await.unwrap();
            let held = g.hold(&me, SHORT).await.unwrap();
            assert!(g.try_enter().is_none() && g.hold(&me, SHORT).await.is_none());
            let g2 = g.clone();
            let mut late = tokio::spawn(async move { g2.enter().await.is_some() });
            assert!(tokio::time::timeout(SHORT, &mut late).await.is_err(), "nobody has decided yet");
            if close {
                held.close()
            } else {
                drop(held)
            }
            assert_eq!(late.await.unwrap(), !close);
            assert_eq!((g.is_closed(), g.try_enter().is_some()), (close, !close));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn nothing_slips_in_between_the_look_and_the_end() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        for _ in 0..200 {
            let (g, at_work) = (Arc::new(Gate::default()), Arc::new(AtomicUsize::new(0)));
            let others: Vec<_> = (0..4)
                .map(|_| {
                    let (g, at_work) = (g.clone(), at_work.clone());
                    tokio::spawn(async move {
                        while let Some(_p) = g.enter().await {
                            at_work.fetch_add(1, SeqCst);
                            tokio::task::yield_now().await;
                            at_work.fetch_sub(1, SeqCst);
                            drop(_p);
                            tokio::task::yield_now().await;
                        }
                    })
                })
                .collect();
            let me = g.enter().await.unwrap();
            let held = g.hold(&me, Duration::from_secs(20)).await.unwrap();
            assert_eq!(at_work.load(SeqCst), 0);
            held.close();
            assert_eq!(at_work.load(SeqCst), 0);
            for o in others {
                o.await.unwrap();
            }
        }
    }
}
