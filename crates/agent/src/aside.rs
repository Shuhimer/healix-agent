//! Reading files of a project beside the threads that serve everybody. A mount
//! that is gone answers never, and nothing can end the call that waits for it.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;
use tokio::sync::oneshot;

/// How long work and people wait for files.
pub const LIMIT: Duration = Duration::from_secs(5);
/// What is read, and where.
type Place = (&'static str, PathBuf);
/// Places with calls that nobody waits for any more.
static LATE: Mutex<Option<HashMap<Place, usize>>> = Mutex::new(None);
const MAX_LATE: usize = 2;

fn late<T>(f: impl FnOnce(&mut HashMap<Place, usize>) -> T) -> T {
    f(LATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

fn ended(place: &Place) {
    late(|l| match l.get_mut(place) {
        Some(n) if *n > 1 => *n -= 1,
        _ => drop(l.remove(place)),
    });
}

/// What `f` gives, which reads files in `dir`, or `None` if that takes longer.
/// While earlier ones for the same `what` hang there, no more are started, but
/// others are. A thread of its own,
/// because the end of the program would wait for one of the runtime.
pub async fn aside<T: Send + 'static>(
    limit: Duration,
    what: &'static str,
    dir: &Path,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let place = (what, dir.to_path_buf());
    if late(|l| l.get(&place).is_some_and(|n| *n >= MAX_LATE)) {
        return None;
    }
    let (tx, mut rx) = oneshot::channel();
    std::thread::Builder::new().name("files".into()).spawn(move || drop(tx.send(f()))).ok()?;
    if let Ok(r) = tokio::time::timeout(limit, &mut rx).await {
        return r.ok();
    }
    late(|l| *l.entry(place.clone()).or_default() += 1);
    tokio::spawn(async move {
        let _ = rx.await;
        ended(&place);
    });
    None
}

/// The same for a thread that may wait, such as one that [`aside`] started.
pub fn beside<T: Send + 'static>(
    limit: Duration,
    what: &'static str,
    dir: &Path,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let place = (what, dir.to_path_buf());
    if late(|l| l.get(&place).is_some_and(|n| *n >= MAX_LATE)) {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("files".into()).spawn(move || drop(tx.send(f()))).ok()?;
    match rx.recv_timeout(limit) {
        Ok(r) => return Some(r),
        Err(RecvTimeoutError::Disconnected) => return None,
        Err(RecvTimeoutError::Timeout) => {}
    }
    late(|l| *l.entry(place.clone()).or_default() += 1);
    let wait = move || {
        let _ = rx.recv();
        ended(&place);
    };
    let _ = std::thread::Builder::new().name("files late".into()).spawn(wait);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// How many have begun. On a busy machine a thread may begin only after
    /// nobody waits for it any more, and one too many may be the last.
    fn started(count: &AtomicUsize) -> usize {
        for _ in 0..500 {
            if count.load(SeqCst) >= MAX_LATE {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        count.load(SeqCst)
    }

    #[tokio::test]
    async fn what_hangs_holds_up_nobody_and_does_not_pile_up() {
        let (dir, other) = (Path::new("/aside/a"), Path::new("/aside/b"));
        let (open, count) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let hang = |dir| {
            let (open, count) = (open.clone(), count.clone());
            aside(Duration::from_millis(20), "a", dir, move || {
                count.fetch_add(1, SeqCst);
                while open.load(SeqCst) == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        };
        for _ in 0..5 {
            assert!(hang(dir).await.is_none());
        }
        assert_eq!(started(&count), MAX_LATE);
        assert_eq!(aside(LIMIT, "a", other, || 7).await, Some(7), "another directory");
        assert_eq!(aside(LIMIT, "b", dir, || 7).await, Some(7), "something else there");
        // The disk answers again.
        open.store(1, SeqCst);
        for _ in 0..200 {
            if aside(LIMIT, "a", dir, || 8).await == Some(8) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it was never tried again");
    }

    #[test]
    fn a_thread_that_waits_does_not_pile_them_up_either() {
        let dir = Path::new("/aside/d");
        let (open, count) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        for _ in 0..5 {
            let (open, count) = (open.clone(), count.clone());
            let hang = move || {
                count.fetch_add(1, SeqCst);
                while open.load(SeqCst) == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            assert!(beside(Duration::from_millis(50), "a", dir, hang).is_none());
        }
        assert_eq!(started(&count), MAX_LATE);
        open.store(1, SeqCst);
        for _ in 0..200 {
            if beside(LIMIT, "a", dir, || 8) == Some(8) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it was never tried again");
    }

    #[tokio::test]
    async fn a_failure_is_no_answer() {
        assert_eq!(aside(LIMIT, "a", Path::new("/aside/c"), || -> u8 { panic!("expected here") }).await, None);
    }
}
