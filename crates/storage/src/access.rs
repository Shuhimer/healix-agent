//! Bounded admission for work submitted by asynchronous callers. A worker
//! owns no permanent Db clone, so dropping the last handle closes the queue.
use crate::{Db, Said};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub(super) struct Access {
    pub readers: Vec<Mutex<Connection>>,
    next: AtomicUsize,
    queue: OnceLock<mpsc::SyncSender<Job>>,
    depth: AtomicUsize,
    rejected: AtomicU64,
    read_wait: AtomicU64,
    write_wait: AtomicU64,
    queue_wait: AtomicU64,
    longest_transaction: AtomicU64,
    busy: AtomicU64,
}

fn record(counter: &AtomicU64, since: Instant) {
    counter.fetch_max(since.elapsed().as_micros() as u64, Relaxed);
}

impl Access {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let mut access = Self::default();
        for _ in 0..3 {
            let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            c.busy_timeout(Duration::from_millis(250))?;
            access.readers.push(Mutex::new(c));
        }
        Ok(access)
    }

    pub fn transaction<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let start = Instant::now();
        let result = f();
        record(&self.longest_transaction, start);
        self.observe(result)
    }

    pub fn observe<T>(&self, result: Result<T>) -> Result<T> {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        if let Err(e) = &result
            && let Some(sql) = e.downcast_ref::<rusqlite::Error>()
            && matches!(sql.sqlite_error_code(), Some(DatabaseBusy | DatabaseLocked))
        {
            self.busy.fetch_add(1, Relaxed);
        }
        result
    }
}

impl Db {
    pub(super) fn reader(&self) -> MutexGuard<'_, Connection> {
        let pool = &self.access.readers;
        if pool.is_empty() {
            return self.writer();
        }
        let start = Instant::now();
        let i = self.access.next.fetch_add(1, Relaxed) % pool.len();
        let c = pool[i..]
            .iter()
            .chain(&pool[..i])
            .find_map(|m| m.try_lock().ok())
            .unwrap_or_else(|| pool[i].lock().unwrap_or_else(|e| e.into_inner()));
        record(&self.access.read_wait, start);
        c
    }

    pub(super) fn writer(&self) -> MutexGuard<'_, Connection> {
        let start = Instant::now();
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        record(&self.access.write_wait, start);
        c
    }

    /// Read committed data. Inside a transaction use its connection instead.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.access.observe(f(&self.reader()).map_err(Into::into))
    }

    /// Never retry a submitted closure. It may have committed even if the
    /// receiver disappeared. Count the running job in the admission limit.
    pub async fn write_async<T: Send + 'static>(&self, f: impl FnOnce(&Db) -> Result<T> + Send + 'static) -> Result<T> {
        const MAX: usize = 64;
        if self.access.queue.get().is_none() {
            let (tx, rx) = mpsc::sync_channel::<Job>(MAX);
            std::thread::Builder::new().name("healix-storage".into()).spawn(move || {
                for job in rx {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            })?;
            let _ = self.access.queue.set(tx);
        }
        let queue = self.access.queue.get().context("storage queue")?;
        let db = self.clone();
        let (send, recv) = tokio::sync::oneshot::channel();
        let start = Instant::now();
        struct Ticket(Db);
        impl Drop for Ticket {
            fn drop(&mut self) {
                self.0.access.depth.fetch_sub(1, Relaxed);
            }
        }
        if self.access.depth.fetch_update(Relaxed, Relaxed, |n| (n < MAX).then_some(n + 1)).is_err() {
            self.access.rejected.fetch_add(1, Relaxed);
            anyhow::bail!(Said::new("e.the_daemon_is_busy"));
        }
        let ticket = Ticket(db);
        queue
            .try_send(Box::new(move || {
                record(&ticket.0.access.queue_wait, start);
                let result = f(&ticket.0);
                drop(ticket);
                let _ = send.send(result);
            }))
            .map_err(|_| Said::new("e.the_daemon_is_busy"))?;
        recv.await.context("storage worker stopped")?
    }

    /// Process-local counters. Does not acquire any connection or read data.
    pub fn storage_stats(&self) -> serde_json::Value {
        let a = &self.access;
        serde_json::json!({
            "readers": a.readers.len(), "pending": a.depth.load(Relaxed),
            "rejected": a.rejected.load(Relaxed), "busy": a.busy.load(Relaxed),
            "max_read_wait_us": a.read_wait.load(Relaxed), "max_write_wait_us": a.write_wait.load(Relaxed),
            "max_queue_wait_us": a.queue_wait.load(Relaxed), "max_transaction_us": a.longest_transaction.load(Relaxed)
        })
    }
}
