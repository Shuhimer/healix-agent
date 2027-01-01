//! Bounded admission for work submitted by asynchronous callers. A worker
//! owns no permanent Db clone, so dropping the last handle closes the queue.
use crate::{
    Db, Said,
    writers::{Class, Gate},
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Access {
    pub readers: Vec<Mutex<Connection>>,
    next: AtomicUsize,
    pub backup: Option<Mutex<Connection>>,
    gate: Arc<Gate>,
    admitting: OnceLock<Arc<tokio::sync::Semaphore>>,
    wal: Mutex<Option<(u64, u32, u32, Instant)>>,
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
        for _ in 0..4 {
            let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            c.busy_timeout(Duration::from_millis(250))?;
            // Open the WAL and its shared memory while the original directory
            // still exists. A later lookup must not bind to a replacement file.
            c.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
            access.readers.push(Mutex::new(c));
        }
        access.backup = access.readers.pop();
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

    pub(super) fn write<T>(&self, class: Class, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        crate::blocking_write(|| {
            let start = Instant::now();
            let permit = self.access.gate.enter(class, Duration::from_secs(10));
            record(&self.access.write_wait, start);
            let _permit = permit.ok_or_else(|| {
                self.access.rejected.fetch_add(1, Relaxed);
                Said::new("e.the_daemon_is_busy")
            })?;
            let mut conn = self.writer();
            let before = conn.total_changes();
            let result = f(&mut conn);
            self.access.gate.outcome(&result, conn.total_changes() != before);
            result
        })
    }

    /// Maintenance samples the WAL on a read connection. NOOP in the
    /// bundled SQLite reports frame counts without doing a checkpoint.
    pub fn sample_wal(&self) {
        let Some(m) = self.access.readers.first() else { return };
        let Ok(c) = m.try_lock() else { return };
        let Ok((0, frames, checkpointed)) = c.query_row("PRAGMA wal_checkpoint(NOOP)", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?, r.get::<_, u32>(2)?))
        }) else {
            return;
        };
        drop(c);
        if let Ok(meta) = std::fs::metadata(crate::beside(&self.path, "-wal")) {
            *self.access.wal.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((meta.len(), frames, checkpointed, Instant::now()));
        }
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
            let Some(_permit) = self.access.gate.enter(Class::User, Duration::from_millis(20)) else {
                return Ok(Err("writer_mutex"));
            };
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
                    self.access.gate.failed();
                    return Ok(Err("sqlite_busy"));
                }
                other => other?,
            };
            let before = conn.total_changes();
            let result = (|| {
                let value = f(&tx)?;
                tx.commit()?;
                Ok(Ok(value))
            })();
            self.access.gate.outcome(&result, conn.total_changes() != before);
            result
        })
    }

    const ADMISSION_LIMIT: usize = 64;

    /// Wait only for admission. A late worker cannot begin the callback;
    /// once entered, neither a statement nor COMMIT is ever retried.
    pub async fn admit(
        &self,
        until: Instant,
        f: impl FnOnce(&Connection) -> Result<()> + Send + 'static,
    ) -> Result<Option<&'static str>> {
        let slots =
            self.access.admitting.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(Self::ADMISSION_LIMIT))).clone();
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

    async fn enqueue<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db) -> Result<T> + Send + 'static,
        wait: bool,
    ) -> Result<T> {
        let start = Instant::now();
        let db = self.clone();
        let (send, recv) = tokio::sync::oneshot::channel();
        self.access
            .gate
            .enqueue(
                Box::new(move || {
                    record(&db.access.queue_wait, start);
                    let result = f(&db);
                    Box::new(move || {
                        let _ = send.send(result);
                    })
                }),
                wait,
            )
            .await
            .inspect_err(|_| {
                self.access.rejected.fetch_add(1, Relaxed);
            })?;
        recv.await.context("storage worker stopped")?
    }

    /// Process-local counters. Does not acquire any connection or read data.
    pub fn storage_stats(&self) -> serde_json::Value {
        let a = &self.access;
        let wal = *a.wal.lock().unwrap_or_else(|e| e.into_inner());
        let admitting = a.admitting.get().map_or(0, |s| Self::ADMISSION_LIMIT - s.available_permits());
        let mut stats = serde_json::json!({
            "admitting":admitting,
            "readers": a.readers.len(),
            "wal_bytes":wal.map(|s|s.0), "wal_frames":wal.map(|s|s.1),
            "checkpointed_frames":wal.map(|s|s.2),"wal_sample_ms":wal.map(|s|s.3.elapsed().as_millis() as u64),
            "rejected": a.rejected.load(Relaxed), "busy": a.busy.load(Relaxed),
            "max_read_wait_us": a.read_wait.load(Relaxed), "max_write_wait_us": a.write_wait.load(Relaxed),
            "max_queue_wait_us": a.queue_wait.load(Relaxed), "max_transaction_us": a.longest_transaction.load(Relaxed)
        });
        stats.as_object_mut().unwrap().append(a.gate.stats().as_object_mut().unwrap());
        stats["pending"] = serde_json::json!(stats["pending"].as_u64().unwrap_or_default() + admitting as u64);
        stats
    }
}
