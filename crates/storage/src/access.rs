//! Bounded admission for work submitted by asynchronous callers. A worker
//! owns no permanent Db clone, so dropping the last handle closes the queue.
use crate::{Db, Said};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub(super) struct Access {
    pub readers: Vec<Mutex<Connection>>,
    next: AtomicUsize,
    queue: OnceLock<mpsc::SyncSender<Job>>,
    slots: OnceLock<Arc<tokio::sync::Semaphore>>,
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
            // Open the WAL and its shared memory while the original directory
            // still exists. A later lookup must not bind to a replacement file.
            c.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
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
    pub(super) fn reader(&self) -> Result<MutexGuard<'_, Connection>> {
        let pool = &self.access.readers;
        if pool.is_empty() {
            return Ok(self.writer());
        }
        let start = Instant::now();
        let i = self.access.next.fetch_add(1, Relaxed) % pool.len();
        loop {
            for m in pool[i..].iter().chain(&pool[..i]) {
                let c = match m.try_lock() {
                    Ok(c) => c,
                    Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => continue,
                };
                record(&self.access.read_wait, start);
                return Ok(c);
            }
            if start.elapsed() >= Duration::from_millis(250) {
                record(&self.access.read_wait, start);
                self.access.busy.fetch_add(1, Relaxed);
                anyhow::bail!(Said::new("e.the_daemon_is_busy"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(super) fn writer(&self) -> MutexGuard<'_, Connection> {
        let start = Instant::now();
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        record(&self.access.write_wait, start);
        c
    }

    /// Best-effort metadata only. Give short writes a chance to finish, but
    /// do not queue a presence update behind a stalled task or an external
    /// writer. The closure is invoked at most once, inside a transaction.
    pub fn write_if_idle<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<Option<T>> {
        Ok(self.try_write(|c| Ok(f(c)?))?.ok())
    }

    fn try_write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<Result<T, &'static str>> {
        crate::blocking_write(|| {
            let start = Instant::now();
            let conn = loop {
                match self.conn.try_lock() {
                    Ok(c) => break c,
                    Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if start.elapsed() >= Duration::from_millis(20) {
                            return Ok(Err("writer_mutex"));
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            };
            // Only acquisition needs a shorter busy handler. Restore the
            // ordinary writer deadline before any caller code can run.
            let ms = conn.query_row("PRAGMA busy_timeout", [], |row| row.get::<_, u32>(0))?;
            conn.busy_timeout(Duration::ZERO)?;
            let acquired = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate);
            conn.busy_timeout(Duration::from_millis(ms.into()))?;
            let tx = match acquired {
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if matches!(
                        e.extended_code.get(),
                        rusqlite::ffi::SQLITE_BUSY
                            | rusqlite::ffi::SQLITE_BUSY_RECOVERY
                            | rusqlite::ffi::SQLITE_BUSY_TIMEOUT
                    ) =>
                {
                    self.access.busy.fetch_add(1, Relaxed);
                    return Ok(Err("sqlite_busy"));
                }
                other => other?,
            };
            let value = f(&tx)?;
            tx.commit()?;
            Ok(Ok(value))
        })
    }

    /// Wait only for admission. A late worker cannot begin the callback;
    /// once entered, neither a statement nor COMMIT is ever retried.
    pub async fn admit(
        &self,
        until: Instant,
        f: impl FnOnce(&Connection) -> Result<()> + Send + 'static,
    ) -> Result<Option<&'static str>> {
        let slots = self.access.slots.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(Self::MAX))).clone();
        let Ok(_permit) = slots.try_acquire_owned() else {
            self.access.rejected.fetch_add(1, Relaxed);
            return Ok(Some("queue_full"));
        };
        let mut cause = "deadline";
        let mut work = Some(f);
        let mut delay = Duration::from_millis(5);
        while Instant::now() < until {
            let db = self.clone();
            let (result, remaining) = tokio::task::spawn_blocking(move || {
                let result = db.try_write(|c| {
                    if Instant::now() >= until {
                        return Ok(false);
                    }
                    work.take().expect("admission callback runs once")(c)?;
                    Ok(true)
                });
                (result, work)
            })
            .await?;
            match result? {
                Ok(true) => return Ok(None),
                Ok(false) => return Ok(Some("deadline")),
                Err(reason) => cause = reason,
            }
            work = remaining;
            tokio::time::sleep(delay.min(until.saturating_duration_since(Instant::now()))).await;
            delay = (delay * 2).min(Duration::from_millis(75));
        }
        Ok(Some(cause))
    }

    /// Read committed data. Inside a transaction use its connection instead.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.reader()?;
        self.access.observe(f(&conn).map_err(Into::into))
    }

    /// Never retry a submitted closure. It may have committed even if the
    /// receiver disappeared. Count the running job in the admission limit.
    pub async fn write_async<T: Send + 'static>(&self, f: impl FnOnce(&Db) -> Result<T> + Send + 'static) -> Result<T> {
        self.enqueue(f, false).await
    }

    /// A result that already exists must not be lost to queue saturation.
    pub async fn finish_write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.enqueue(f, true).await
    }

    const MAX: usize = 64;

    async fn enqueue<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db) -> Result<T> + Send + 'static,
        wait: bool,
    ) -> Result<T> {
        let start = Instant::now();
        let slots = self.access.slots.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(Self::MAX))).clone();
        let slot = if wait {
            slots.acquire_owned().await?
        } else {
            slots.try_acquire_owned().map_err(|_| {
                self.access.rejected.fetch_add(1, Relaxed);
                Said::new("e.the_daemon_is_busy")
            })?
        };
        if self.access.queue.get().is_none() {
            let (tx, rx) = mpsc::sync_channel::<Job>(Self::MAX);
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
        queue
            .try_send(Box::new(move || {
                record(&db.access.queue_wait, start);
                let result = f(&db);
                drop(slot);
                let _ = send.send(result);
            }))
            .map_err(|_| Said::new("e.the_daemon_is_busy"))?;
        recv.await.context("storage worker stopped")?
    }

    /// Process-local counters. Does not acquire any connection or read data.
    pub fn storage_stats(&self) -> serde_json::Value {
        let a = &self.access;
        serde_json::json!({
            "readers": a.readers.len(), "pending": a.slots.get().map_or(0, |s|Self::MAX-s.available_permits()),
            "rejected": a.rejected.load(Relaxed), "busy": a.busy.load(Relaxed),
            "max_read_wait_us": a.read_wait.load(Relaxed), "max_write_wait_us": a.write_wait.load(Relaxed),
            "max_queue_wait_us": a.queue_wait.load(Relaxed), "max_transaction_us": a.longest_transaction.load(Relaxed)
        })
    }
}
