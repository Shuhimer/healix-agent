//! Embedded SQLite database: opening, migrations, audit log, approvals,
//! locks, retention, backup and integrity checks.
//!
//! Domain queries live next to their domain logic and go through [`Db::with`].
mod access;
mod append;
mod hybrid;
pub use hybrid::TranscriptMode;
mod retention;
mod session_store;
mod writers;
use writers::Class;
pub mod transcript;
pub use session_store::{InlineStore, SessionStore};

use anyhow::{Context, Result, bail};
use healix_core::i18n::Said;
use healix_core::{fmt_time, new_id, now, redact, sha256_hex};
pub use rusqlite;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::ValueRef};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MIGRATIONS: &[&str] = &[
    include_str!("migrations/001_initial.sql"),
    include_str!("migrations/002_learning.sql"),
    include_str!("migrations/003_sessions.sql"),
    include_str!("migrations/004_titles.sql"),
    include_str!("migrations/005_file_changes.sql"),
    include_str!("migrations/006_prompt_cache.sql"),
    include_str!("migrations/007_images.sql"),
    include_str!("migrations/008_rewind.sql"),
    include_str!("migrations/009_planning.sql"),
    include_str!("migrations/010_short_results.sql"),
    include_str!("migrations/011_grants.sql"),
    include_str!("migrations/012_schedule_sessions.sql"),
    include_str!("migrations/013_transcripts.sql"),
    include_str!("migrations/014_unattended.sql"),
    include_str!("migrations/015_metered_usage.sql"),
    include_str!("migrations/016_reported_cost.sql"),
    include_str!("migrations/017_schedule_denials.sql"),
];

/// Clones share a writer and a small pool of WAL readers.
#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    access: Arc<access::Access>,
    store: Arc<dyn SessionStore>,
    path: PathBuf,
}

pub fn latest_version() -> usize {
    MIGRATIONS.len()
}

/// The daemon and offline maintenance already own the exclusive lock.
/// Bind that right to the exact database opened under it.
pub struct LockedDatabase {
    path: PathBuf,
    _lock: healix_platform::sys::FileLock,
}

// Paths::daemon_lock is beside Paths::database, even with a separate run directory.
fn daemon_lock(path: &Path) -> PathBuf {
    path.with_file_name("daemon.lock")
}

fn protect_database(path: &Path) {
    // Any program of the account can open it to others. The files beside
    // it get its permissions when they are made. A group stays.
    for end in ["", "-wal", "-shm"] {
        let mut p = path.as_os_str().to_owned();
        p.push(end);
        healix_core::paths::close(Path::new(&p), 0o007);
    }
}

impl LockedDatabase {
    /// Probe writer admission before recovery. Never create a database,
    /// migrate a schema, or retry a transaction that has started.
    pub fn writer_ready(&self) -> Result<bool> {
        if !self.path.try_exists()? {
            return Ok(true);
        }
        protect_database(&self.path);
        let mut conn = Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(Duration::ZERO)?;
        match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if matches!(
                    e.extended_code.get(),
                    rusqlite::ffi::SQLITE_BUSY
                        | rusqlite::ffi::SQLITE_BUSY_RECOVERY
                        | rusqlite::ffi::SQLITE_BUSY_TIMEOUT
                ) =>
            {
                Ok(false)
            }
            result => {
                result?.rollback()?;
                Ok(true)
            }
        }
    }

    pub fn acquire(path: &Path) -> Result<Option<Self>> {
        let lock = healix_platform::sys::FileLock::database(&daemon_lock(path), false)?;
        Ok(lock.map(|_lock| Self { path: path.into(), _lock }))
    }

    pub fn open(&self) -> Result<Db> {
        Db::open_inner(&self.path, Some(self))
    }

    pub fn restore(&self, from: &Path) -> Result<PathBuf> {
        Db::restore_locked(self, from)
    }
}

// Hand off the runtime worker before a synchronous writer waits on a
// process mutex or an external SQLite transaction.
fn blocking_write<T>(f: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    if Handle::try_current().is_ok_and(|h| h.runtime_flavor() == RuntimeFlavor::MultiThread) {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_inner(path, None)
    }

    fn open_inner(path: &Path, owner: Option<&LockedDatabase>) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let existed = path.exists();
        let conn = Connection::open(path).with_context(|| format!("opening database {}", path.display()))?;
        if !existed {
            private(path)?;
        } else {
            protect_database(path);
        }
        let db = Self::init(conn, path.into(), existed, owner)?;
        if existed {
            db.tidy();
        }
        Ok(db)
    }

    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, ":memory:".into(), false, None)
    }

    fn init(conn: Connection, path: PathBuf, existed: bool, owner: Option<&LockedDatabase>) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")
            .context("the database file is unreadable or damaged; see `doctor` and `db restore`")?;
        let store = Arc::new(hybrid::Hybrid(hybrid::root(&path)));
        let mut db = Self { access: Default::default(), conn: Arc::new(Mutex::new(conn)), path, store };
        db.migrate(existed, owner)?;
        if db.path == Path::new(":memory:") {
            db.exec("DELETE FROM transcript_config", [])?;
        } else {
            db.access = Arc::new(access::Access::open(&db.path)?);
        }
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Run a closure with the connection.
    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.statement(Class::User, f)
    }

    fn statement<T>(&self, class: Class, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.write(class, |c| self.access.observe(f(c).map_err(Into::into)))
    }

    /// Run a closure in a write transaction, rolled back on error.
    pub fn tx<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.transaction(Class::User, f)
    }

    /// Reserved capacity for lease renewals and terminal task outcomes.
    pub fn critical_tx<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.transaction(Class::Critical, f)
    }

    fn transaction<T>(&self, class: Class, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.write(class, |conn| {
            self.access.transaction(|| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let out = f(&tx)?;
                tx.commit()?;
                Ok(out)
            })
        })
    }

    pub fn exec(&self, sql: &str, p: impl rusqlite::Params) -> Result<usize> {
        self.with(|c| c.execute(sql, p))
    }

    /// Count a scheduled refusal with the execution record, even if the daemon
    /// dies before the run ends. Use the task key, never a session or timestamp.
    pub fn record_execution(&self, denied_task: Option<&str>, sql: &str, p: impl rusqlite::Params) -> Result<usize> {
        let Some((run, attempt)) = denied_task
            .and_then(|id| id.strip_prefix("tsk_"))
            .and_then(|key| key.rsplit_once('-'))
            .filter(|(run, _)| run.starts_with("run_"))
        else {
            return self.exec(sql, p);
        };
        self.tx(|c| {
            let rows = c.execute(sql, p)?;
            if rows == 1 {
                c.execute(
                    "UPDATE schedule_runs SET denied_count=denied_count+1
                     WHERE id=?1 AND CAST(attempt AS TEXT)=?2 AND status='running'",
                    params![run, attempt],
                )?;
            }
            Ok(rows)
        })
    }

    /// Run a query and return each row as a JSON object. The columns in
    /// [`JSON_COLUMNS`] are returned parsed; all other text stays text, even
    /// if somebody's log line or answer happens to be JSON.
    pub fn rows(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Value>> {
        self.read(|c| c.prepare_cached(sql)?.query_map(p, row_json)?.collect())
    }

    pub fn row(&self, sql: &str, p: impl rusqlite::Params) -> Result<Option<Value>> {
        self.read(|c| c.prepare_cached(sql)?.query_row(p, row_json).optional())
    }

    pub fn count(&self, sql: &str, p: impl rusqlite::Params) -> Result<i64> {
        self.read(|c| c.prepare_cached(sql)?.query_row(p, |r| Ok(r.get::<_, Option<i64>>(0)?.unwrap_or(0))))
    }

    pub fn schema_version(&self) -> Result<usize> {
        self.read(|c| c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))).map(|v| v as usize)
    }

    fn migrate(&self, existed: bool, owner: Option<&LockedDatabase>) -> Result<()> {
        let current = self.schema_version()?;
        if current > MIGRATIONS.len() {
            bail!("database schema {current} was written by a newer version (this one supports {})", MIGRATIONS.len());
        }
        if current == MIGRATIONS.len() {
            return Ok(());
        }
        // Hold through both backup and commit. Other clients may migrate
        // concurrently under SQLite's existing writer serialization.
        let _guard = if self.path != Path::new(":memory:") && owner.is_none() {
            let guard = healix_platform::sys::FileLock::database(&daemon_lock(&self.path), true)?;
            Some(guard.context(Said::new("e.restart_daemon_for_migration"))?)
        } else {
            None
        };
        if existed && current > 0 {
            let mut dest = self.path.with_extension(format!("pre-v{}.bak", MIGRATIONS.len()));
            // One from an earlier update stays, for example when an old backup
            // was restored since.
            if check_file(&dest).is_ok() {
                dest.set_extension(format!("{}.bak", now().replace([':', '.'], "-")));
            }
            self.backup_of(&dest, Some(current)).context("backing up before migration")?;
        }
        self.tx(|c| {
            // Another process may have migrated while this one waited for the lock.
            let current: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
                c.execute_batch(sql).with_context(|| format!("migration {}", i + 1))?;
            }
            c.pragma_update(None, "user_version", MIGRATIONS.len() as i64)?;
            Ok(())
        })
    }

    // ---- key/value ----

    pub fn get(&self, key: &str) -> Result<Option<String>> {
        self.read(|c| c.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0)).optional())
    }
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.exec(
            "INSERT INTO kv VALUES(?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=?2, updated_at=?3",
            params![key, value, now()],
        )?;
        Ok(())
    }
    pub fn unset(&self, key: &str) -> Result<()> {
        self.exec("DELETE FROM kv WHERE key=?1", [key])?;
        Ok(())
    }

    // ---- audit ----

    /// Append a hash-chained record.
    pub fn audit(&self, actor: &str, action: &str, target: &str, detail: &Value) -> Result<()> {
        self.tx(|c| audit_in(c, actor, action, target, detail))
    }

    /// Recompute the chain; returns the number of records or the first bad one.
    pub fn verify_audit(&self) -> Result<std::result::Result<u64, i64>> {
        self.read(|c| {
            // A retention batch can move the anchor while another connection
            // verifies the chain. Read both from a single deferred snapshot.
            let tx = c.unchecked_transaction()?;
            let mut prev: String = tx
                .query_row("SELECT value FROM kv WHERE key='audit_anchor'", [], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            let mut st =
                tx.prepare("SELECT seq,at,actor,action,target,detail,prev_hash,hash FROM audit ORDER BY seq")?;
            let mut rows = st.query([])?;
            let mut n = 0;
            while let Some(r) = rows.next()? {
                let s = |i| r.get::<_, String>(i);
                let hash = audit_hash(&prev, &s(1)?, &s(2)?, &s(3)?, &s(4)?, &s(5)?);
                if s(6)? != prev || s(7)? != hash {
                    return Ok(Err(r.get(0)?));
                }
                prev = hash;
                n += 1;
            }
            Ok(Ok(n))
        })
    }

    // ---- approvals ----

    /// Ask for one execution of exactly this action. If that is asked already,
    /// it is the same request.
    #[allow(clippy::too_many_arguments)]
    pub fn request_approval(
        &self,
        session: &str,
        incident: Option<&str>,
        tool: &str,
        args: &Value,
        risk: &str,
        fingerprint: &str,
        reason: &str,
        ttl: Duration,
    ) -> Result<String> {
        let expires = fmt_time(chrono::Utc::now() + ttl);
        self.expire_approvals()?;
        let open = "SELECT id FROM approvals WHERE session_id=?1 AND fingerprint=?2 AND status='pending' LIMIT 1";
        if let Some(r) = self.row(open, [session, fingerprint])? {
            let id = r["id"].as_str().unwrap_or_default().to_string();
            self.exec(
                "UPDATE approvals SET expires_at=max(expires_at,?2), reason=?3 WHERE id=?1",
                [&id, &expires, reason],
            )?;
            return Ok(id);
        }
        let id = new_id("apr");
        self.exec(
            "INSERT INTO approvals(id,session_id,incident_id,tool,args,risk,fingerprint,reason,requested_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                id,
                session,
                incident,
                tool,
                redact::redact_json(args).to_string(),
                risk,
                fingerprint,
                reason,
                now(),
                expires
            ],
        )?;
        Ok(id)
    }

    /// Decide a pending approval. Returns false if it is not pending any more.
    pub fn decide_approval(&self, id: &str, approve: bool, by: &str) -> Result<bool> {
        self.expire_approvals()?;
        self.tx(|c| decide_in(c, id, if approve { "approved" } else { "denied" }, by))
    }

    /// Like [`decide_approval`](Self::decide_approval), also covering similar
    /// actions for the rest of the session.
    pub fn approve_for_session(&self, id: &str, by: &str) -> Result<bool> {
        self.exec("UPDATE approvals SET remember=1 WHERE id=?1 AND status='pending'", [id])?;
        self.decide_approval(id, true, by)
    }

    /// End a request that does not need an answer any more, which is no
    /// refusal. Returns false if somebody has given one.
    pub fn withdraw_approval(&self, id: &str, why: &str) -> Result<bool> {
        let n = self.exec(
            "UPDATE approvals SET status='expired', decided_at=?2, context=json_set(context,'$.withdrawn',json('true'))
             WHERE id=?1 AND status IN ('pending','expired')",
            params![id, now()],
        )?;
        if n > 0 {
            self.audit("system", "approval.withdrawn", id, &serde_json::json!({ "why": why }))?;
        }
        Ok(n > 0)
    }

    pub fn approval_status(&self, id: &str) -> Result<String> {
        self.expire_approvals()?;
        self.read(|c| c.query_row("SELECT status FROM approvals WHERE id=?1", [id], |r| r.get(0)))
    }

    /// Use up the answer to this request. Each approval authorizes a single
    /// execution, even if several processes race for it.
    pub fn use_approval(&self, id: &str) -> Result<bool> {
        Ok(self.exec("UPDATE approvals SET status='used' WHERE id=?1 AND status='approved'", [id])? > 0)
    }

    /// Use up an answer that came when nobody waited for it any more: for
    /// exactly this action with the same files, by the same kind of caller, in the work that ran in
    /// that session or began next. With a `reason` only if it was asked for that.
    pub fn use_late_approval(
        &self,
        fingerprint: &str,
        session: &str,
        attended: bool,
        task: &str,
        files: Option<&str>,
        reason: Option<&str>,
    ) -> Result<bool> {
        let n = self.exec(
            "UPDATE approvals SET status='used' WHERE id=(SELECT id FROM approvals
             WHERE fingerprint=?1 AND status='approved' AND expires_at>?2 AND task_id=?3
             AND json_extract(context,'$.caller.session')=?4 AND json_extract(context,'$.caller.attended')=?5
             AND json_extract(context,'$.files')=?6 AND (?7 IS NULL OR reason=?7) ORDER BY decided_at LIMIT 1)",
            params![fingerprint, now(), task, session, attended, files, reason],
        )?;
        Ok(n > 0)
    }

    /// This work begins: it is the one that late answers are for.
    pub fn begin_approved(&self, session: &str, attended: bool, task: &str) -> Result<()> {
        self.exec(
            "UPDATE approvals SET task_id=?3 WHERE task_id='' AND status='approved'
             AND json_extract(context,'$.caller.session')=?1 AND json_extract(context,'$.caller.attended')=?2",
            params![session, attended, task],
        )?;
        Ok(())
    }

    fn expire_approvals(&self) -> Result<()> {
        self.exec("UPDATE approvals SET status='expired' WHERE status='pending' AND expires_at<=?1", [now()])?;
        Ok(())
    }

    // ---- locks ----

    /// Take a named lock unless someone else holds an unexpired one.
    pub fn lock(&self, resource: &str, owner: &str, ttl: Duration) -> Result<bool> {
        // Time spent waiting for another writer must not consume the lease.
        self.tx(|c| {
            let at = chrono::Utc::now();
            Ok(c.execute(
                "INSERT INTO locks VALUES(?1,?2,?3) ON CONFLICT(resource) DO UPDATE SET owner=?2, expires_at=?3
                 WHERE locks.owner=?2 OR locks.expires_at<=?4",
                params![resource, owner, fmt_time(at + ttl), fmt_time(at)],
            )? > 0)
        })
    }
    /// Hold it for longer. False if it is not the owner's any more, even if
    /// nobody has it now: somebody may have had it.
    pub fn renew(&self, resource: &str, owner: &str, ttl: Duration) -> Result<bool> {
        self.critical_tx(|c| {
            let at = chrono::Utc::now();
            Ok(c.execute(
                "UPDATE locks SET expires_at=?3 WHERE resource=?1 AND owner=?2 AND expires_at>?4",
                params![resource, owner, fmt_time(at + ttl), fmt_time(at)],
            )? > 0)
        })
    }
    pub fn unlock(&self, resource: &str, owner: &str) -> Result<()> {
        self.exec("DELETE FROM locks WHERE resource=?1 AND owner=?2", params![resource, owner])?;
        Ok(())
    }

    // ---- maintenance ----

    pub fn backup(&self, dest: &Path) -> Result<()> {
        self.backup_of(dest, None).map(|_| ())
    }

    /// Back up, but only if the database still has this schema: another
    /// process may have changed it, and its backup must not be replaced.
    fn backup_of(&self, dest: &Path, schema: Option<usize>) -> Result<bool> {
        if dest.is_dir() {
            bail!("{} is a directory", dest.display());
        }
        // The daemon would go on writing to a file that nobody finds any more.
        if dest.canonicalize().is_ok_and(|d| self.path.canonicalize().is_ok_and(|p| p == d)) {
            bail!("{} is the database itself", dest.display());
        }
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        remove_abandoned(dest);
        let tmp = beside(dest, &format!(".{}{PARTIAL}", new_id("copy")));
        // Protect the copied generation until portable has consumed every
        // external body, including when cleanup runs in another process.
        let _pin = self.pin_transcripts()?;
        let snapshot = || {
            match &self.access.backup {
                Some(m) => {
                    let c = m.lock().unwrap_or_else(|e| e.into_inner());
                    // Keep one snapshot across rusqlite's 100-page steps.
                    let tx = c.unchecked_transaction()?;
                    tx.query_row("PRAGMA user_version", [], |_| Ok(()))?;
                    copy(&tx, &tmp)
                }
                None => copy(&*self.reader()?, &tmp),
            }
        };
        let done = snapshot().and_then(|version| {
            if schema.is_some_and(|s| s != version) {
                return Ok(false);
            }
            let missing = hybrid::portable(&tmp, &self.path, false)?;
            // Of a backup that is replaced: SQLite would apply them to the new one.
            for f in sidecars(dest) {
                let _ = std::fs::remove_file(f);
            }
            std::fs::rename(&tmp, dest).with_context(|| dest.display().to_string())?;
            for (session, count) in missing {
                use std::io::Write;
                let warning = healix_core::i18n::screen()
                    .tf("backup.incomplete", &[("session", &format!("{session:?}")), ("count", &count.to_string())]);
                let _ = writeln!(std::io::stderr(), "{warning}");
            }
            Ok(true)
        });
        if !matches!(done, Ok(true)) {
            remove_database(&tmp);
        }
        done
    }

    /// What 0.1.3 left beside the database: helper files of its check, and
    /// backups that others could read. Only exact names, and nothing that
    /// could hold data is removed.
    fn tidy(&self) {
        for v in 1..=latest_version() {
            let bak = self.path.with_extension(format!("pre-v{v}.bak"));
            if bak.is_file() {
                let _ = private(&bak);
            }
            let partial = self.path.with_extension(format!("pre-v{v}.partial"));
            if partial.exists() {
                continue;
            }
            let [wal, shm, _] = sidecars(&partial);
            if std::fs::metadata(&wal).map_or(true, |m| m.len() == 0) {
                let _ = std::fs::remove_file(wal);
                let _ = std::fs::remove_file(shm);
            }
        }
    }

    /// Replace the database with a verified backup. The previous file is kept
    /// beside it. Nothing else may have the database open.
    pub fn restore(path: &Path, from: &Path) -> Result<PathBuf> {
        LockedDatabase::acquire(path)?.context(Said::new("err.stop_daemon"))?.restore(from)
    }

    fn restore_locked(owner: &LockedDatabase, from: &Path) -> Result<PathBuf> {
        let path = &owner.path;
        check_file(from)?;
        // Copied by SQLite, because the newest part may be in a file beside it.
        let tmp = beside(path, &format!(".{}{PARTIAL}", new_id("copy")));
        let kept = path.with_extension(format!("replaced-{}.db", now().replace([':', '.'], "-")));
        remove_abandoned(path);
        let copied = Connection::open(from).map_err(Into::into).and_then(|c| copy(&c, &tmp));
        if let Err(e) = copied.and_then(|_| hybrid::portable(&tmp, from, true)).and_then(|_| replace(path, &tmp, &kept))
        {
            remove_database(&tmp);
            return Err(e);
        }
        owner.open().with_context(|| format!("the previous database is {}", kept.display()))?;
        Ok(kept)
    }

    /// The same on a connection of its own, which only reads, so that nobody
    /// waits for it. It reads all of the file.
    pub fn integrity_apart(&self) -> Result<Vec<String>> {
        if self.path == Path::new(":memory:") {
            return self.integrity();
        }
        let look = || {
            let conn = Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            conn.busy_timeout(Duration::from_secs(10))?;
            Self {
                access: Default::default(),
                conn: Arc::new(Mutex::new(conn)),
                store: self.store.clone(),
                path: self.path.clone(),
            }
            .integrity()
        };
        // A session that is deleted meanwhile takes its files along.
        match look()? {
            v if v.is_empty() => Ok(v),
            _ => look(),
        }
    }

    /// What is wrong with the file.
    pub fn integrity(&self) -> Result<Vec<String>> {
        self.read(|c| {
            let mut out: Vec<String> =
                c.prepare("PRAGMA quick_check(20)")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            out.retain(|s| s != "ok");
            let fk: i64 = c.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get(0))?;
            if fk > 0 {
                out.push(format!("{fk} foreign key violations"));
            }
            Ok(out)
        })
        .map(|mut out| {
            if let Err(e) = self.verify_transcripts() {
                out.push(format!("{e:#}"));
            }
            out
        })
    }

    /// Export every table as one JSON object.
    pub fn export(&self) -> Result<Value> {
        let tables = self
            .rows("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name", [])?;
        let mut out = serde_json::Map::new();
        out.insert("schema_version".into(), json!(self.schema_version()?));
        for t in tables {
            let name = t["name"].as_str().unwrap_or_default().to_string();
            let mut rows = self.rows(&format!("SELECT * FROM \"{name}\""), [])?;
            if name == "messages" {
                self.expand_transcripts(&mut rows)?;
            }
            out.insert(name, Value::Array(rows));
        }
        Ok(Value::Object(out))
    }

    /// Delete data older than its retention period. Incidents and their
    /// timelines are kept. A session that is still used loses only what nobody
    /// sees any more: messages that a person went back over, and work that has
    /// ended, except for the last of it.
    pub fn retention(&self, event_days: u32, session_days: u32, audit_days: u32) -> Result<Value> {
        let cut = |days: u32| fmt_time(chrono::Utc::now() - chrono::Duration::days(days.into()));
        let (ev, se, au) = (cut(event_days), cut(session_days), cut(audit_days));
        // Each statement rechecks eligibility while holding the write lock.
        // A session cascades to its messages, so delete only one at a time.
        // Every completed batch stays valid if a later one has to be retried.
        const BATCH: usize = 128;
        let mut out = serde_json::Map::new();
        let mut del = |table: &str, key: &str, select: &str, cutoff: &str| -> Result<()> {
            let limit = if table == "sessions" { 1 } else { BATCH };
            let sql = format!("DELETE FROM {table} WHERE {key} IN ({select} LIMIT ?2)");
            let mut total = 0;
            loop {
                let n = self.statement(Class::Maintenance, |c| {
                    let mut statement = c.prepare_cached(&sql)?;
                    // Use the same clock as approval, lease and task deadlines.
                    // SQLite's wall clock can lag behind it on Windows.
                    if statement.parameter_count() == 3 {
                        statement.execute(params![cutoff, limit as i64, now()])
                    } else {
                        statement.execute(params![cutoff, limit as i64])
                    }
                })?;
                total += n;
                if n < limit {
                    break;
                }
                std::thread::yield_now();
            }
            out.insert(table.into(), json!(total));
            Ok(())
        };
        del("events", "id", "SELECT id FROM events WHERE created_at<?1 AND handled<>'pending'", &ev)?;
        del("session_events", "seq", "SELECT seq FROM session_events WHERE at<?1", &ev)?;
        del("client_requests", "request_id", "SELECT request_id FROM client_requests WHERE at<?1", &ev)?;
        del("background_processes", "id", "SELECT id FROM background_processes WHERE finished_at<?1", &ev)?;
        del("samples", "at", "SELECT at FROM samples WHERE at<?1", &ev)?;
        del(
            "schedule_runs",
            "id",
            "SELECT id FROM schedule_runs WHERE started_at<?1 AND finished_at IS NOT NULL",
            &ev,
        )?;
        del("notifications", "id", "SELECT id FROM notifications WHERE created_at<?1 AND status<>'pending'", &ev)?;
        del("grant_lists", "id", "SELECT id FROM grant_lists WHERE created_at<?1 AND status<>'open'", &se)?;
        del(
            "grants",
            "id",
            "SELECT id FROM grants WHERE created_at<?1 AND (withdrawn_at<?1 OR expires_at<?1 OR task_id IN
             (SELECT id FROM agent_tasks WHERE state IN ('completed','failed','cancelled')))",
            &se,
        )?;
        del("sessions", "id", &retention::sessions(), &se)?;
        del("messages", "seq", "SELECT seq FROM messages WHERE rewound<?1 AND created_at<?1", &se)?;
        del("agent_tasks", "id", &retention::tasks(), &se)?;
        del("tool_executions", "id", retention::TOOLS, &se)?;
        // Remove a contiguous expired prefix only, even if the wall clock went
        // backwards. The anchor moves in the very same transaction as the prefix.
        while self.transaction(Class::Maintenance, |c| {
            let mut anchor = None;
            {
                let mut q = c.prepare("SELECT seq, at, hash FROM audit ORDER BY seq LIMIT ?1")?;
                let mut rows = q.query([BATCH as i64])?;
                while let Some(row) = rows.next()? {
                    if row.get::<_, String>(1)? >= au {
                        break;
                    }
                    anchor = Some((row.get::<_, i64>(0)?, row.get::<_, String>(2)?));
                }
            }
            let Some((seq, hash)) = anchor else { return Ok(false) };
            c.execute("INSERT INTO kv VALUES('retention_running','1',?1)", [now()])?;
            let n = c.execute("DELETE FROM audit WHERE seq<=?1", [seq])?;
            c.execute("DELETE FROM kv WHERE key='retention_running'", [])?;
            c.execute("INSERT OR REPLACE INTO kv VALUES('audit_anchor',?1,?2)", params![hash, now()])?;
            Ok(n == BATCH)
        })? {
            std::thread::yield_now();
        }
        self.clean_transcripts()?;
        Ok(Value::Object(out))
    }
}

/// Only for its owner. Windows gives it the rights of its directory.
fn private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn create_private(path: &Path) -> Result<()> {
    std::fs::File::create_new(path).with_context(|| format!("creating {}", path.display()))?;
    Ok(private(path)?)
}

/// The files that SQLite may put beside a database.
fn sidecars(path: &Path) -> [PathBuf; 3] {
    ["-wal", "-shm", "-journal"].map(|e| beside(path, e))
}

/// Put `new` in the place of the database at `path`, which is kept as `kept`,
/// or leave everything as it was.
fn replace(path: &Path, new: &Path, kept: &Path) -> Result<()> {
    let mut moved = vec![];
    // The log first: without its database nothing would apply or discard it.
    let done = ["-wal", "-shm", ""]
        .iter()
        .map(|e| (beside(path, e), beside(kept, e)))
        .filter(|(from, _)| from.exists())
        .try_for_each(|(from, to)| {
            std::fs::rename(&from, &to)?;
            moved.push((from, to));
            Ok(())
        })
        .and_then(|()| std::fs::rename(new, path));
    let Err(e) = done else { return Ok(()) };
    for (from, to) in moved.iter().rev() {
        if let Err(back) = std::fs::rename(to, from) {
            bail!("not restored: {e}; the database is now {} and could not be moved back: {back}", to.display());
        }
    }
    Err(e).with_context(|| format!("not restored, {} is unchanged", path.display()))
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// End of the name of a copy that is being written. The rest is different for
/// each, because several processes may start at the same time.
const PARTIAL: &str = ".partial";

/// Copies for this file whose process was ended a day ago or earlier.
fn remove_abandoned(dest: &Path) {
    let (Some(dir), Some(name)) = (dest.parent(), dest.file_name().and_then(|n| n.to_str())) else { return };
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = f.file_name();
        let ours = file.to_str().and_then(|n| n.strip_prefix(name)?.strip_prefix(".copy_")?.strip_suffix(PARTIAL));
        let old = || f.metadata().ok()?.modified().ok()?.elapsed().ok();
        if ours.is_some() && old().is_some_and(|t| t > Duration::from_secs(86_400)) {
            remove_database(&f.path());
        }
    }
}

/// A checked copy of a database that is one file and only for its owner.
/// Returns its schema.
fn copy(from: &Connection, to: &Path) -> Result<usize> {
    // Empty is a valid database; this way its content is never open to others.
    create_private(to)?;
    from.backup("main", to, None::<fn(rusqlite::backup::Progress)>)?;
    // The copy is in WAL mode like its source, so that even reading it
    // leaves files beside it. Leaving that mode moves all into the one file.
    let c = Connection::open(to)?;
    let mode: String = c.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    if mode != "delete" {
        bail!("{} could not be made a single file ({mode})", to.display());
    }
    c.close().map_err(|(_, e)| e)?;
    check_file(to)
}

fn remove_database(path: &Path) {
    let _ = std::fs::remove_file(path);
    for f in sidecars(path) {
        let _ = std::fs::remove_file(f);
    }
}

fn check_file(path: &Path) -> Result<usize> {
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let r: String = c.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).context("not a valid database")?;
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if r != "ok" || v == 0 {
        bail!("{} is not a usable backup ({r}, schema {v})", path.display());
    }
    Ok(v as usize)
}

/// Append a record to the audit within a transaction. Secrets are redacted here
/// so no caller can forget to.
pub fn audit_in(c: &Connection, actor: &str, action: &str, target: &str, detail: &Value) -> Result<()> {
    let detail = redact::redact_json(detail).to_string();
    let target = redact::redact(target);
    let prev: String = c
        .query_row("SELECT hash FROM audit ORDER BY seq DESC LIMIT 1", [], |r| r.get(0))
        .optional()?
        .or(c.query_row("SELECT value FROM kv WHERE key='audit_anchor'", [], |r| r.get(0)).optional()?)
        .unwrap_or_default();
    let at = now();
    let hash = audit_hash(&prev, &at, actor, action, &target, &detail);
    c.execute(
        "INSERT INTO audit(at,actor,action,target,detail,prev_hash,hash) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![at, actor, action, target, detail, prev, hash],
    )?;
    Ok(())
}

/// Close a pending request as `approved`, `denied`, or `settled` by a grant,
/// which leaves no answer of its own to use. An approval is for the work that
/// runs in the session now, or else the next one (''), and a day at most.
pub fn decide_in(c: &Connection, id: &str, status: &str, by: &str) -> Result<bool> {
    let day = fmt_time(chrono::Utc::now() + chrono::Duration::hours(24));
    let n = c.execute(
        "UPDATE approvals SET status=?2, decided_at=?3, decided_by=?4, expires_at=min(expires_at,?5),
         task_id=COALESCE((SELECT t.id FROM agent_tasks t WHERE t.started=1
           AND t.session_id=COALESCE(json_extract(context,'$.caller.session'), approvals.session_id)
           AND t.state NOT IN ('completed','failed','cancelled') ORDER BY t.started_at DESC LIMIT 1), '')
         WHERE id=?1 AND status='pending' AND expires_at>?3",
        params![id, status, now(), by, day],
    )?;
    if n > 0 {
        audit_in(c, by, &format!("approval.{status}"), id, &Value::Null)?;
    }
    Ok(n > 0)
}

fn audit_hash(prev: &str, at: &str, actor: &str, action: &str, target: &str, detail: &str) -> String {
    sha256_hex(json!([prev, at, actor, action, target, detail]).to_string())
}

/// Columns that hold JSON written by the program itself.
const JSON_COLUMNS: &[&str] = &[
    "actions",
    "args",
    "context",
    "data",
    "depends_on",
    "evaluation",
    "hypotheses",
    "items",
    "labels",
    "operation",
    "overrides",
    "payload",
    "response",
    "settings",
    "spec",
    "state",
];

fn row_json(r: &Row) -> rusqlite::Result<Value> {
    let mut m = serde_json::Map::new();
    let st: &rusqlite::Statement = r.as_ref();
    for i in 0..st.column_count() {
        let v = match r.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(f) => json!(f),
            ValueRef::Blob(b) => json!(format!("<{} bytes>", b.len())),
            ValueRef::Text(t) => {
                let s = String::from_utf8_lossy(t);
                if JSON_COLUMNS.contains(&st.column_name(i)?) && s.starts_with(['{', '[', 'n']) {
                    serde_json::from_str(&s).unwrap_or_else(|_| json!(s))
                } else {
                    json!(s)
                }
            }
        };
        m.insert(st.column_name(i)?.to_string(), v);
    }
    Ok(Value::Object(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_daemon_prevents_upgrade_of_its_database() {
        let dir = tempfile::tempdir().unwrap();
        let paths = healix_core::Paths::under(dir.path());
        paths.ensure().unwrap();
        let p = paths.database();
        let old = Connection::open(&p).unwrap();
        MIGRATIONS[..12].iter().for_each(|m| old.execute_batch(m).unwrap());
        old.pragma_update(None, "user_version", 12).unwrap();
        let lock = healix_platform::sys::FileLock::acquire(&paths.daemon_lock()).unwrap().unwrap();
        let error = Db::open(&p).err().expect("a client must not migrate under the running daemon");
        assert!(error.to_string().contains("daemon restart"), "{error:#}");
        assert_eq!(old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 12);
        assert!(!p.with_extension(format!("pre-v{}.bak", latest_version())).exists());
        drop(old);
        drop(lock);
        let db = Db::open(&p).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_version());
        let _lock = healix_platform::sys::FileLock::acquire(&paths.daemon_lock()).unwrap().unwrap();
        assert!(Db::open(&p).is_ok(), "same-schema access must still work");
    }

    #[test]
    fn only_the_lock_owner_can_initialize_or_restore_during_startup() {
        let dir = tempfile::tempdir().unwrap();
        let paths = healix_core::Paths::under(dir.path());
        paths.ensure().unwrap();
        let p = paths.database();
        let owner = LockedDatabase::acquire(&p).unwrap().unwrap();
        assert!(healix_platform::sys::FileLock::held(&paths.daemon_lock()));
        let old = Connection::open(&p).unwrap();
        let error = Db::open(&p).err().expect("schema zero must also respect the daemon lock");
        assert!(error.to_string().contains("daemon restart"), "{error:#}");
        assert_eq!(old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        drop(old);

        let copy = dir.path().join("copy.db");
        let db = owner.open().unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_version());
        db.backup(&copy).unwrap();
        db.set("k", "keep").unwrap();
        drop(db);
        assert!(Db::restore(&p, &copy).is_err());
        assert_eq!(owner.open().unwrap().get("k").unwrap().as_deref(), Some("keep"));
        owner.restore(&copy).unwrap();
        assert_eq!(owner.open().unwrap().get("k").unwrap(), None);
    }

    #[test]
    fn migrates_old_schema_and_keeps_data_and_backup() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("데이터.db");
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(MIGRATIONS[0]).unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
            c.execute("INSERT INTO kv VALUES('k','v','t')", []).unwrap();
        }
        let db = Db::open(&p).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_version());
        assert_eq!(db.get("k").unwrap().as_deref(), Some("v"));
        assert!(p.with_extension(format!("pre-v{}.bak", latest_version())).exists());
        db.exec("PRAGMA user_version=999", []).unwrap();
        drop(db);
        assert!(Db::open(&p).is_err(), "must refuse a newer schema");
    }

    #[test]
    fn upgrade_leaves_what_was_not_known_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.db");
        {
            let c = Connection::open(&p).unwrap();
            MIGRATIONS[..15].iter().for_each(|m| c.execute_batch(m).unwrap());
            c.pragma_update(None, "user_version", 15).unwrap();
            c.execute_batch(
                "INSERT INTO usage_daily(day,model,session_id,requests,input,output,metered,fresh) VALUES
                 ('2026-12-27','p/m','s',5,900,20,3,800)",
            )
            .unwrap();
        }
        let db = Db::open(&p).unwrap();
        let row = db.row("SELECT * FROM usage_daily", []).unwrap().unwrap();
        assert_eq!((&row["requests"], &row["metered"], &row["fresh"]), (&json!(5), &json!(3), &json!(800)));
        assert_eq!((&row["reported"], &row["reported_picousd"]), (&json!(0), &json!(0)));
        // The way back: the copy from before, which the older version can read.
        let bak = p.with_extension(format!("pre-v{}.bak", latest_version()));
        let old = Connection::open(&bak).unwrap();
        assert_eq!(old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 15);
        assert_eq!(old.query_row("SELECT metered FROM usage_daily", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
        // A backup of the new form keeps the amounts.
        db.exec("UPDATE usage_daily SET reported=1, reported_picousd=6720000", []).unwrap();
        let copy = dir.path().join("copy.db");
        db.backup(&copy).unwrap();
        let sum = Db::open(&copy).unwrap().count("SELECT sum(reported_picousd) FROM usage_daily", []).unwrap();
        assert_eq!(sum, 6_720_000);
    }

    #[test]
    fn scheduled_denials_belong_to_the_running_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("old.db");
        let old = Connection::open(&p).unwrap();
        MIGRATIONS[..16].iter().for_each(|m| old.execute_batch(m).unwrap());
        old.pragma_update(None, "user_version", 16).unwrap();
        let spec = r#"{"name":"a","action":{"type":"prompt","prompt":"check"}}"#;
        old.execute("INSERT INTO schedules(id,name,spec,created_at,updated_at) VALUES('a','a',?1,'t','t')", [spec])
            .unwrap();
        old.execute(
            "INSERT INTO schedule_runs(id,schedule_id,due_at,status,started_at) VALUES('old','a','t','completed','t')",
            [],
        )
        .unwrap();
        drop(old);
        let db = Db::open(&p).unwrap();
        assert_eq!(db.count("SELECT count(*) FROM schedules WHERE spec=?1", [spec]).unwrap(), 1);
        assert_eq!(db.count("SELECT count(*) FROM schedule_runs WHERE denied_count IS NULL", []).unwrap(), 1);
        db.exec(
            "INSERT INTO schedule_runs(id,schedule_id,due_at,status,started_at,attempt,denied_count)
                 VALUES('run_a','a','u','running','u',2,0)",
            [],
        )
        .unwrap();
        let record = |task, id| {
            db.record_execution(
                Some(task),
                "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,args,status,started_at)
             VALUES(?1,'s','call','write','R2','{}','denied','u')",
                [id],
            )
        };
        record("tsk_run_a-1", "late").unwrap();
        record("tsk_run_a-2", "one").unwrap();
        assert!(record("tsk_run_a-2", "one").is_err());
        record("tsk_run_a-2", "two").unwrap();
        db.exec("UPDATE schedule_runs SET status='completed' WHERE id='run_a'", []).unwrap();
        record("tsk_run_a-2", "after").unwrap();
        assert_eq!(db.count("SELECT denied_count FROM schedule_runs WHERE id='run_a'", []).unwrap(), 2);
    }

    #[test]
    fn upgrade_preserves_only_unambiguous_schedule_sessions() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        MIGRATIONS[..11].iter().for_each(|m| c.execute_batch(m).unwrap());
        for (schedule, session) in [("a", "solo"), ("b", "shared"), ("c", "shared"), ("d", "explicit")] {
            let mut spec = json!({"action":{"type":"prompt"}});
            if schedule == "d" {
                spec["action"]["session"] = json!(session);
            }
            c.execute(
                "INSERT OR IGNORE INTO sessions(id,kind,created_at,updated_at) VALUES(?1,'schedule','t','t')",
                [session],
            )
            .unwrap();
            c.execute(
                "INSERT INTO schedules(id,name,spec,created_at,updated_at) VALUES(?1,?1,?2,'t','t')",
                params![schedule, spec.to_string()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO schedule_runs(id,schedule_id,due_at,status,started_at) VALUES(?1,?1,'t','completed','t')",
                [schedule],
            )
            .unwrap();
            c.execute(
                "INSERT INTO agent_tasks(id,session_id,prompt,title,state,created_at,updated_at)
                 VALUES(?1,?2,'','','completed','t','t')",
                params![format!("tsk_{schedule}-1"), session],
            )
            .unwrap();
        }
        c.execute_batch(MIGRATIONS[11]).unwrap();
        let bound = || {
            c.query_row("SELECT group_concat(id || ':' || prompt_session_id) FROM schedules", [], |r| {
                r.get::<_, Option<String>>(0)
            })
            .unwrap()
        };
        assert_eq!(bound().as_deref(), Some("a:solo"));
        c.execute("DELETE FROM sessions WHERE id='solo'", []).unwrap();
        assert_eq!(bound(), None);
    }

    #[test]
    fn older_sessions_say_how_far_they_can_go_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("old.db");
        {
            let c = Connection::open(&p).unwrap();
            MIGRATIONS[..7].iter().for_each(|m| c.execute_batch(m).unwrap());
            c.pragma_update(None, "user_version", 7).unwrap();
            c.execute_batch(
                "INSERT INTO sessions(id,summary,created_at,updated_at) VALUES('s','a summary','t','t'),('n','','t','t'),('e','','t','t');
                 INSERT INTO messages(session_id,role,body,active,created_at) VALUES
                   ('s','user','',0,'1'),('s','user','',0,'2'),('s','user','',1,'5'),('n','user','',1,'5'),('e','user','',0,'5'),('e','user','',1,'6');
                 INSERT INTO tool_executions(id,session_id,call_id,tool,risk,args,status,started_at,finished_at) VALUES
                   ('a','s','c','write','R2','{}','ok','2','3'),('b','s','c','write','R2','{}','ok','5','7');
                 INSERT INTO file_changes(session_id,turn,prompt,path,existed,kept,hash,at) VALUES('s','t','','f',0,1,'h','6');",
            )
            .unwrap();
        }
        let db = Db::open(&p).unwrap();
        let n = |sql: &str| db.count(sql, []).unwrap();
        assert_eq!(n("SELECT after_seq FROM file_changes"), 3);
        // The write before the first change that is kept.
        assert_eq!(n("SELECT changes_lost FROM sessions WHERE id='s'"), 2);
        assert_eq!(n("SELECT changes_lost FROM sessions WHERE id='n'"), 0);
        assert_eq!(
            (
                n("SELECT seq FROM compactions WHERE session_id='s'"),
                n("SELECT cut FROM compactions WHERE session_id='s'")
            ),
            (3, 2)
        );
        assert_eq!(n("SELECT count(*) FROM compactions WHERE summary IS NULL AND session_id='s'"), 1);
        // Shortened, although nothing was written about it.
        assert_eq!(n("SELECT cut FROM compactions WHERE session_id='e' AND summary IS NULL"), 5);
        assert_eq!(n("SELECT count(*) FROM compactions"), 2);
    }

    /// A database of the version before, with sessions of the given sizes:
    /// messages, changes of files and calls that wrote. Times repeat, and some
    /// are out of order.
    fn before_rewind(p: &Path, seed: u64, sessions: &[(u64, u64, u64)]) {
        let mut c = Connection::open(p).unwrap();
        MIGRATIONS[..7].iter().for_each(|m| c.execute_batch(m).unwrap());
        c.pragma_update(None, "user_version", 7).unwrap();
        let mut x = seed;
        let mut roll = |n: u64| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) % n.max(1)
        };
        let t = c.transaction().unwrap();
        for (s, &(messages, changes, calls)) in sessions.iter().enumerate() {
            let s = format!("s{s}");
            t.execute("INSERT INTO sessions(id,created_at,updated_at) VALUES(?1,'t','t')", [&s]).unwrap();
            let span = messages + 4;
            for i in 0..messages {
                let at = if roll(10) == 0 { roll(span) } else { i };
                let sql = "INSERT INTO messages(session_id,role,body,created_at) VALUES(?1,'user','',?2)";
                t.execute(sql, (&s, format!("{at:06}"))).unwrap();
            }
            let first = roll(span);
            for _ in 0..changes {
                let sql = "INSERT INTO file_changes(session_id,turn,prompt,path,existed,kept,hash,at) VALUES(?1,'t','','f',0,1,'h',?2)";
                t.execute(sql, (&s, format!("{:06}", first + roll(span - first)))).unwrap();
            }
            for i in 0..calls {
                let sql =
                    "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,args,status,started_at,finished_at)
                           VALUES(?1,?2,'c',?3,'R2','{}',?4,'0',?5)";
                let tool = ["write", "edit", "shell"][roll(3) as usize];
                let status = ["ok", "ok", "error"][roll(3) as usize];
                let end = (roll(8) > 0).then(|| format!("{:06}", roll(span)));
                t.execute(sql, (format!("{s}-{i}"), &s, tool, status, end)).unwrap();
            }
        }
        t.commit().unwrap();
    }

    #[test]
    fn older_changes_belong_to_the_same_messages_as_by_the_plain_query() {
        let plain = "UPDATE file_changes SET after_seq = coalesce((SELECT max(m.seq) FROM messages m
              WHERE m.session_id = file_changes.session_id AND m.created_at <= file_changes.at), 0);
            UPDATE sessions SET changes_lost = coalesce((SELECT max(m.seq) FROM messages m
              WHERE m.session_id = sessions.id AND m.created_at <= (SELECT max(t.finished_at) FROM tool_executions t
                WHERE t.session_id = sessions.id AND t.tool IN ('write','edit') AND t.status='ok' AND t.finished_at < coalesce((
                  SELECT min(c.at) FROM file_changes c WHERE c.session_id = sessions.id), '9'))), 0);";
        let dir = tempfile::tempdir().unwrap();
        let (mut after, mut lost) = (0, 0);
        for seed in 0..40 {
            let p = dir.path().join(format!("{seed}.db"));
            let n = seed % 9;
            before_rewind(&p, seed, &[(n * 5, n, 12), (0, 3, 3), (30, 0, n), (25, 12, 0), (40, 6, 30)]);
            let db = Db::open(&p).unwrap();
            let read = || {
                let n = |sql: &str| -> Vec<i64> {
                    db.with(|c| c.prepare(sql)?.query_map([], |r| r.get(0))?.collect()).unwrap()
                };
                (
                    n("SELECT after_seq FROM file_changes ORDER BY id"),
                    n("SELECT changes_lost FROM sessions ORDER BY id"),
                )
            };
            let new = read();
            db.exec("UPDATE file_changes SET after_seq=-1", []).unwrap();
            db.exec("UPDATE sessions SET changes_lost=-1", []).unwrap();
            db.tx(|c| Ok(c.execute_batch(plain)?)).unwrap();
            assert_eq!(new, read(), "seed {seed}");
            after += new.0.iter().filter(|n| **n > 0).count();
            lost += new.1.iter().filter(|n| **n > 0).count();
        }
        assert!(after > 100 && lost > 50, "it was not all empty: {after}, {lost}");
    }

    /// Compare opening the same file before and after the one-time upgrade.
    /// Copying the fixture and closing the connection are outside the timers.
    #[test]
    #[ignore = "manual SQLite timing, see docs/operations/performance.md"]
    fn session_baseline_open() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join("seed.db");
        before_rewind(&seed, 1, &[(3000, 300, 1000), (10, 1, 1)]);
        let body = json!({"role":"user","text":"한글".repeat(170)}).to_string();
        Connection::open(&seed).unwrap().execute("UPDATE messages SET body=?1", [&body]).unwrap();
        let mut upgrade = vec![];
        let mut reopen = vec![];
        for n in 0..11 {
            let path = dir.path().join(format!("sample-{n}.db"));
            std::fs::copy(&seed, &path).unwrap();
            let start = Instant::now();
            let db = Db::open(&path).unwrap();
            upgrade.push(start.elapsed());
            assert_eq!(db.schema_version().unwrap(), latest_version());
            assert!(path.with_extension(format!("pre-v{}.bak", latest_version())).exists());
            drop(db);

            let start = Instant::now();
            let db = Db::open(&path).unwrap();
            reopen.push(start.elapsed());
            assert_eq!(db.count("SELECT count(*) FROM messages", []).unwrap(), 3010);
            assert_eq!(db.count("SELECT count(*) FROM file_changes", []).unwrap(), 301);
            assert_eq!(db.count("SELECT count(*) FROM tool_executions", []).unwrap(), 1001);
        }
        println!(
            "SQLite {} on {}-{}, schema v{}",
            rusqlite::version(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            latest_version()
        );
        for (label, mut times) in [("v7 upgrade with backup", upgrade), ("current open", reopen)] {
            times.sort_unstable();
            println!("{label} n={} median={:?} max={:?}", times.len(), times[times.len() / 2], times.last().unwrap());
        }
    }

    #[test]
    fn a_long_conversation_does_not_hold_up_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("long.db");
        before_rewind(&p, 1, &[(3000, 300, 1000), (10, 1, 1)]);
        let begin = std::time::Instant::now();
        Db::open(&p).unwrap();
        // The start of the daemon is given up after 20 s.
        assert!(begin.elapsed() < Duration::from_secs(8), "{:?}", begin.elapsed());
    }

    #[test]
    fn only_json_columns_are_parsed() {
        let db = Db::memory().unwrap();
        let sql =
            "INSERT INTO monitors(id,name,spec,state,created_at,updated_at) VALUES('m','[1]','{\"a\":1}','{','t','t')";
        db.exec(sql, []).unwrap();
        let r = db.row("SELECT * FROM monitors", []).unwrap().unwrap();
        assert_eq!((&r["name"], &r["spec"]["a"], &r["state"]), (&json!("[1]"), &json!(1), &json!("{")));
    }

    #[test]
    fn audit_is_append_only_chained_and_redacted() {
        let db = Db::memory().unwrap();
        for i in 0..5 {
            db.audit("agent", "exec", "x", &json!({"i": i, "password": "supersecret"})).unwrap();
        }
        assert_eq!(db.verify_audit().unwrap(), Ok(5));
        assert!(db.exec("DELETE FROM audit", []).is_err());
        assert!(db.exec("UPDATE audit SET actor='x'", []).is_err());
        assert!(!db.export().unwrap().to_string().contains("supersecret"));
        db.exec("DROP TRIGGER audit_no_update", []).unwrap();
        db.exec("UPDATE audit SET actor='evil' WHERE seq=3", []).unwrap();
        assert_eq!(db.verify_audit().unwrap(), Err(3));
    }

    #[test]
    fn retention_shortens_a_session_that_stays_but_nothing_that_is_seen() {
        let db = Db::memory().unwrap();
        let (new, old) = (now(), "2020-01-01T00:00:00.000Z");
        db.exec(
            "INSERT INTO sessions(id,kind,workspace,profile,created_at,updated_at) VALUES('s','chat','/w','ask',?1,?1)",
            [&new],
        )
        .unwrap();
        let task = |id: &str, state: &str, at: &str, prompt: &str| {
            db.exec(
                "INSERT INTO agent_tasks(id,session_id,prompt,title,state,created_at,updated_at,finished_at)
                 VALUES(?1,'s',?4,'',?2,?3,?3,CASE WHEN ?2 IN ('completed','failed','cancelled','interrupted') THEN ?3 END)",
                [id, state, at, prompt],
            )
            .unwrap();
        };
        for n in 0..5 {
            task(&format!("tsk_gone{n}"), ["completed", "failed", "cancelled"][n % 3], old, "x");
        }
        // A person can still let it go on, something waits for it, a grant
        // looks at its end, or its number of a picture is taken.
        task("tsk_interrupted", "interrupted", old, "x");
        task("tsk_needed", "completed", old, "x");
        task("tsk_granted", "completed", old, "x");
        task("tsk_picture", "completed", old, "see [Image #7]");
        task("tsk_waiting", "waiting_for_dependency", old, "x");
        db.exec("UPDATE agent_tasks SET depends_on='[\"needed\"]' WHERE id='tsk_waiting'", []).unwrap();
        db.exec(
            "INSERT INTO grants(id,session_id,workspace,host,reach,task_id,tool,covers,fingerprint,operation,risk,summary,source,granted_by,created_at)
             VALUES('g','s','','','session','tsk_granted','','exact','','','R1','','','me',?1)",
            [&new],
        )
        .unwrap();
        for n in 0..20 {
            task(&format!("tsk_recent{n}"), "completed", &new, "x");
        }
        let message = |active: i64, at: &str, rewound: Option<&str>| {
            let sql =
                "INSERT INTO messages(session_id,role,body,active,created_at,rewound) VALUES('s','user','b',?1,?2,?3)";
            db.exec(sql, params![active, at, rewound]).unwrap();
        };
        // Seen although compacted, gone back over lately, and long ago.
        message(0, old, None);
        message(1, old, None);
        message(1, old, Some(&new));
        message(1, old, Some(old));
        db.retention(30, 180, 365).unwrap();
        let left = db.rows("SELECT id FROM agent_tasks WHERE id NOT LIKE 'tsk_recent%' ORDER BY id", []).unwrap();
        let left: Vec<_> = left.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(left, ["tsk_granted", "tsk_interrupted", "tsk_needed", "tsk_picture", "tsk_waiting"]);
        assert_eq!(db.count("SELECT count(*) FROM agent_tasks", []).unwrap(), 25);
        assert_eq!(db.count("SELECT count(*) FROM messages", []).unwrap(), 3);
        // Of a session with few tasks, those that a client lists stay.
        db.exec("DELETE FROM agent_tasks WHERE id LIKE 'tsk_recent%'", []).unwrap();
        task("tsk_last", "completed", old, "x");
        db.retention(30, 180, 365).unwrap();
        assert_eq!(db.count("SELECT count(*) FROM agent_tasks WHERE id='tsk_last'", []).unwrap(), 1);
    }

    #[test]
    fn retention_inside_a_session_leaves_its_transcript_readable() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("a.db")).unwrap();
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('s',?1,?1)", [&now()]).unwrap();
        let say = |t: &str| {
            let body = json!({"role": "user", "content": t}).to_string();
            (db.tx(|c| db.session_store().append(c, "s", "user", &body, "2020")).unwrap(), body)
        };
        let all = ["first", "gone", "last"].map(say);
        assert_eq!(db.count("SELECT count(*) FROM messages WHERE body LIKE '%gone%'", []).unwrap(), 0, "in the file");
        db.exec("UPDATE messages SET rewound='2020' WHERE seq=?1", [all[1].0]).unwrap();
        db.retention(30, 180, 365).unwrap();
        assert_eq!(db.count("SELECT count(*) FROM messages", []).unwrap(), 2);
        let more = say("more");
        assert_eq!(db.messages("s", false).unwrap(), [all[0].clone(), all[2].clone(), more]);
        assert!(db.integrity().unwrap().is_empty() && db.integrity_apart().unwrap().is_empty());
        // Neither a copy nor the way back needs what is gone.
        let copy = dir.path().join("copy.db");
        db.backup(&copy).unwrap();
        assert_eq!(Db::open(&copy).unwrap().messages("s", false).unwrap(), db.messages("s", false).unwrap());
    }

    #[test]
    fn a_check_of_the_file_keeps_nobody_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("a.db")).unwrap();
        // Somebody works with the database all the while.
        let (tx, rx) = std::sync::mpsc::channel();
        let other = db.clone();
        db.with(|_| {
            std::thread::spawn(move || tx.send(other.integrity_apart()));
            let found = rx.recv_timeout(Duration::from_secs(20)).expect("not kept waiting");
            assert!(found.unwrap().is_empty());
            Ok(())
        })
        .unwrap();
        db.with(|c| c.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO checkpoints VALUES('none','idle',0,'','');"))
            .unwrap();
        assert!(db.integrity_apart().unwrap()[0].contains("foreign key"));
        assert!(Db::memory().unwrap().integrity_apart().unwrap().is_empty());
    }

    #[test]
    fn retention_prunes_audit_without_breaking_the_chain() {
        let db = Db::memory().unwrap();
        for _ in 0..3 {
            db.audit("a", "b", "c", &Value::Null).unwrap();
        }
        std::thread::sleep(Duration::from_millis(5));
        db.retention(0, 0, 0).unwrap();
        assert_eq!(db.count("SELECT count(*) FROM audit", []).unwrap(), 0);
        db.audit("a", "b", "c", &Value::Null).unwrap();
        assert_eq!(db.verify_audit().unwrap(), Ok(1));
        assert!(db.exec("DELETE FROM audit", []).is_err());
    }

    #[test]
    fn approvals_are_single_use_and_expire() {
        let db = Db::memory().unwrap();
        let ask = |ttl| {
            db.request_approval("s", None, "shell", &json!({}), "R3", "fp", "", Duration::from_millis(ttl)).unwrap()
        };
        let id = ask(60_000);
        assert!(!db.use_approval(&id).unwrap());
        assert!(db.decide_approval(&id, true, "op").unwrap());
        assert!(!db.decide_approval(&id, false, "op").unwrap());
        assert!(db.use_approval(&id).unwrap());
        assert!(!db.use_approval(&id).unwrap());
        let id = ask(0);
        std::thread::sleep(Duration::from_millis(3));
        assert_eq!(db.approval_status(&id).unwrap(), "expired");
        assert!(!db.decide_approval(&id, true, "op").unwrap());
    }

    #[test]
    fn a_late_approval_is_for_one_work_of_one_session() {
        let db = Db::memory().unwrap();
        let ask = || {
            let week = Duration::from_secs(7 * 86400);
            let id = db.request_approval("below", None, "shell", &json!({}), "R3", "fp", "", week).unwrap();
            let c = json!({"caller": {"session": "s", "attended": true}, "files": "f"}).to_string();
            db.exec("UPDATE approvals SET context=?2 WHERE id=?1", params![id, c]).unwrap();
            assert!(db.decide_approval(&id, true, "op").unwrap());
            id
        };
        let late = |fp: &str, s: &str, attended: bool, t: &str| {
            db.use_late_approval(fp, s, attended, t, Some("f"), None).unwrap()
        };
        let id = ask();
        assert!(!late("fp", "s", true, "t1"), "no work has begun since");
        db.begin_approved("other", true, "t0").unwrap();
        db.begin_approved("s", false, "t0").unwrap();
        db.begin_approved("s", true, "t1").unwrap();
        db.begin_approved("s", true, "t2").unwrap();
        for (fp, s, attended, t) in
            [("fp", "s", true, "t2"), ("fp", "s", false, "t1"), ("fp", "other", true, "t1"), ("other", "s", true, "t1")]
        {
            assert!(!late(fp, s, attended, t), "{fp} {s} {attended} {t}");
        }
        for files in [Some("changed"), None] {
            assert!(!db.use_late_approval("fp", "s", true, "t1", files, None).unwrap(), "{files:?}");
        }
        let other = Some("a hook asks");
        assert!(!db.use_late_approval("fp", "s", true, "t1", Some("f"), other).unwrap(), "that was not asked");
        assert!(late("fp", "s", true, "t1") && !late("fp", "s", true, "t1") && !db.use_approval(&id).unwrap());
        let id = ask();
        db.begin_approved("s", true, "t1").unwrap();
        let until = db.row("SELECT expires_at FROM approvals WHERE id=?1", [&id]).unwrap().unwrap();
        let day = fmt_time(chrono::Utc::now() + chrono::Duration::hours(24));
        assert!(until["expires_at"].as_str().unwrap() <= day.as_str(), "a day, not a week");
        db.exec("UPDATE approvals SET expires_at='2020-01-01T00:00:00.000Z'", []).unwrap();
        assert!(!late("fp", "s", true, "t1"));
        // What a grant has settled is no answer to use.
        let id = db.request_approval("s", None, "shell", &json!({}), "R3", "fp", "", Duration::from_secs(9)).unwrap();
        assert!(db.tx(|c| decide_in(c, &id, "settled", "op")).unwrap());
        assert!(!db.use_approval(&id).unwrap() && !db.decide_approval(&id, true, "op").unwrap());
    }

    #[test]
    fn locks_exclude_and_expire() {
        let db = Db::memory().unwrap();
        let long = Duration::from_secs(60);
        assert!(db.lock("r", "a", Duration::ZERO).unwrap());
        std::thread::sleep(Duration::from_millis(3));
        assert!(!db.renew("r", "a", long).unwrap(), "late renewal cannot resurrect an expired lease");
        assert!(db.lock("r", "b", long).unwrap(), "expired lock can be taken");
        assert!(db.renew("r", "b", long).unwrap());
        assert!(!db.renew("r", "a", long).unwrap());
        assert!(!db.lock("r", "c", long).unwrap());
        db.unlock("r", "c").unwrap();
        assert!(!db.lock("r", "c", long).unwrap(), "only the owner unlocks");
        db.unlock("r", "b").unwrap();
        assert!(db.lock("r", "c", long).unwrap());
    }

    #[test]
    fn backup_restore_and_reject_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let (p, b) = (dir.path().join("a.db"), dir.path().join("b/backup.db"));
        let db = Db::open(&p).unwrap();
        db.set("k", "old").unwrap();
        db.backup(&b).unwrap();
        db.set("k", "new").unwrap();
        drop(db);
        let kept = Db::restore(&p, &b).unwrap();
        assert!(kept.exists());
        let db = Db::open(&p).unwrap();
        assert_eq!(db.get("k").unwrap().as_deref(), Some("old"));
        assert!(db.integrity().unwrap().is_empty());
        std::fs::write(&b, "garbage").unwrap();
        assert!(Db::restore(&p, &b).is_err());
        assert_eq!(db.get("k").unwrap().as_deref(), Some("old"), "failed restore leaves data in place");
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        v.sort();
        v
    }

    #[cfg(unix)]
    #[test]
    fn a_database_that_was_opened_to_others_is_closed_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("healix.db");
        let first = Db::open(&p).unwrap();
        first.set("k", "v").unwrap();
        let files = ["healix.db", "healix.db-wal", "healix.db-shm"].map(|f| dir.path().join(f));
        for f in &files {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o666)).unwrap();
        }
        let _second = Db::open(&p).unwrap();
        assert_eq!(files.map(|f| f.metadata().unwrap().permissions().mode() & 0o777), [0o660; 3]);
    }

    #[test]
    fn a_backup_is_one_private_file_with_everything() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("healix.db");
        let out = dir.path().join("out");
        let db = Db::open(&p).unwrap();
        // Still only in the log of the source.
        db.set("k", "latest").unwrap();
        // As 0.1.3 left them, and files that only look like them.
        for f in ["healix.pre-v8.partial-shm", "healix.pre-v8.partial-wal", "healix.pre-v99.partial-shm", "a-shm"] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        let b = out.join("healix.pre-v8.bak");
        db.backup(&b).unwrap();
        db.backup(&b).unwrap();
        assert_eq!(files_in(&out), ["healix.pre-v8.bak"]);
        std::fs::write(dir.path().join("healix.pre-v7.bak"), "").unwrap();
        Db::open(&p).unwrap();
        let left: Vec<String> = files_in(dir.path()).into_iter().filter(|f| f != "healix.pre-v7.bak").collect();
        assert!(!left.iter().any(|f| f.starts_with("healix.pre-v8.")), "{left:?}");
        assert!(left.contains(&"healix.pre-v99.partial-shm".into()) && left.contains(&"a-shm".into()), "{left:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let old = std::fs::metadata(dir.path().join("healix.pre-v7.bak")).unwrap().permissions();
            assert_eq!(old.mode() & 0o777, 0o600, "a backup of 0.1.3 could be read by others");
            assert_eq!(std::fs::metadata(&b).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // The header says that nothing is kept beside it.
        assert_eq!(std::fs::read(&b).unwrap()[18..20], [1, 1]);
        check_file(&b).unwrap();
        let copy = dir.path().join("copy.db");
        std::fs::copy(&b, &copy).unwrap();
        assert_eq!(Db::open(&copy).unwrap().get("k").unwrap().as_deref(), Some("latest"));
    }

    #[test]
    fn a_backup_that_fails_its_check_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let db = Db::open(&dir.path().join("healix.db")).unwrap();
        db.exec("PRAGMA user_version=0", []).unwrap();
        assert!(db.backup(&out.join("x.bak")).is_err());
        assert_eq!(files_in(&out), Vec::<String>::new());
    }

    #[test]
    fn several_can_open_an_old_database_at_once() {
        for round in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("healix.db");
            {
                let c = Connection::open(&p).unwrap();
                c.execute_batch(MIGRATIONS[0]).unwrap();
                c.execute_batch("PRAGMA user_version=1; CREATE TABLE fill(x); PRAGMA journal_mode=WAL;").unwrap();
                c.execute_batch(
                    "WITH n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<3000)
                     INSERT INTO fill SELECT hex(randomblob(1000)) FROM n",
                )
                .unwrap();
            }
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|s| {
                for i in 0..4 {
                    let (p, start) = (&p, &start);
                    s.spawn(move || {
                        start.wait();
                        std::thread::sleep(Duration::from_millis(i * round * 5));
                        let db = Db::open(p).unwrap_or_else(|e| panic!("round {round}, {i}: {e:#}"));
                        assert_eq!(db.schema_version().unwrap(), latest_version());
                    });
                }
            });
            let bak = p.with_extension(format!("pre-v{}.bak", latest_version()));
            assert_eq!(check_file(&bak).unwrap(), 1, "the backup is from before the change");
            assert!(!files_in(dir.path()).iter().any(|f| f.contains("partial")));
        }
    }

    #[test]
    fn restoring_an_old_backup_keeps_the_one_of_the_update() {
        let dir = tempfile::tempdir().unwrap();
        let (p, old) = (dir.path().join("healix.db"), dir.path().join("month.db"));
        for f in [&p, &old] {
            let c = Connection::open(f).unwrap();
            c.execute_batch(MIGRATIONS[0]).unwrap();
            c.execute("INSERT INTO kv VALUES('k',?1,'')", [f.display().to_string()]).unwrap();
            c.execute_batch("PRAGMA user_version=1").unwrap();
        }
        Db::open(&p).unwrap();
        let bak = p.with_extension(format!("pre-v{}.bak", latest_version()));
        let before = std::fs::read(&bak).unwrap();
        Db::restore(&p, &old).unwrap();
        assert_eq!(Db::open(&p).unwrap().get("k").unwrap().unwrap(), old.display().to_string());
        assert!(std::fs::read(&bak).unwrap() == before);
    }

    #[test]
    fn restoring_takes_what_is_only_in_the_log_too() {
        let dir = tempfile::tempdir().unwrap();
        let (p, live, from) = (dir.path().join("a.db"), dir.path().join("live.db"), dir.path().join("from.db"));
        Db::open(&p).unwrap();
        let db = Db::open(&live).unwrap();
        db.exec("PRAGMA wal_autocheckpoint=0", []).ok();
        db.set("k", "newest").unwrap();
        // As a crash leaves them.
        for e in ["", "-wal"] {
            std::fs::copy(beside(&live, e), beside(&from, e)).unwrap();
        }
        assert!(std::fs::metadata(beside(&from, "-wal")).unwrap().len() > 0);
        Db::restore(&p, &from).unwrap();
        assert_eq!(Db::open(&p).unwrap().get("k").unwrap().as_deref(), Some("newest"));
        // A failure in the middle changes nothing.
        let before = files_in(dir.path());
        assert!(replace(&live, &dir.path().join("missing"), &dir.path().join("kept")).is_err());
        assert_eq!(files_in(dir.path()), before);
        assert!(db.backup(&live).is_err(), "it would replace itself");
        db.set("k", "later").unwrap();
        assert_eq!(Db::open(&live).unwrap().get("k").unwrap().as_deref(), Some("later"));
        // What cannot be replaced leaves no copy.
        let d = dir.path().join("dir.bak");
        std::fs::create_dir(&d).unwrap();
        assert!(db.backup(&d).is_err());
        assert!(!files_in(dir.path()).iter().any(|f| f.contains("partial")));
    }
}
