//! Monitoring, scheduling, incidents and what follows from them.
//!
//! Everything here works without a language model. A model is asked only when
//! something happened and an investigation or a scheduled prompt calls for it.
pub mod check;
pub mod incident;
pub mod learning;
pub mod maker;
pub mod monitor;
pub mod notify;
mod pressure;
pub mod remediate;
pub mod report;
pub mod schedule;
pub mod tools;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use healix_agent::Runtime;
use healix_agent::sandbox::{Origin, Sandbox};
use healix_core::i18n::Said;
use healix_core::now;
use healix_platform::sandbox::real;
use healix_storage::rusqlite::params;
pub use maker::Maker;
use pressure::Pressure;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

/// What operations need from the program that runs them.
#[async_trait]
pub trait Host: Send + Sync {
    /// Tell every client.
    fn emit(&self, kind: &str, payload: Value);
    /// Give the agent work. The same `key` never starts it twice. Returns the task.
    async fn prompt(&self, p: Prompt) -> Result<Value>;
    /// The task once it has ended.
    async fn wait(&self, task: &str) -> Result<Value>;
    /// Too little memory, or shutting down: start nothing optional.
    fn busy(&self) -> bool;
}

#[derive(Debug, Clone, Default)]
pub struct Prompt {
    pub key: String,
    /// Existing session, or the name of one to create.
    pub session: Option<String>,
    /// Stable owner of an automatically chosen schedule session.
    pub schedule_id: Option<String>,
    pub name: String,
    pub cwd: Option<String>,
    /// The session must work here, whether it exists or is made now. For what
    /// an agent has left for later with a sandbox.
    pub within: Option<PathBuf>,
    /// The session that left this for later. It gets no more rights than that
    /// one had.
    pub maker: Option<Maker>,
    pub text: String,
    pub incident: Option<String>,
    pub origin: String,
    pub timeout_secs: Option<u64>,
}

/// Checks and short programs running at the same time.
const MAX_CHECKS: usize = 16;
/// In safe mode people are reminded that nothing is watched.
const SAFE_MODE_AGAIN: Duration = Duration::from_secs(6 * 3600);

pub struct Ops {
    pub rt: Arc<Runtime>,
    host: Weak<dyn Host>,
    me: Weak<Ops>,
    workers: Mutex<HashMap<String, monitor::Worker>>,
    checks: Semaphore,
    changed: Notify,
    outbox: Notify,
    /// When each service was last investigated.
    investigated: Mutex<HashMap<String, Instant>>,
    /// Notifications whose outcome could not be stored.
    held: Mutex<HashMap<String, notify::Held>>,
    /// Runs of schedules that this process works on.
    runs: Mutex<HashSet<String>>,
    /// What hooks have heard lately, by its key.
    told: Mutex<HashMap<String, Instant>>,
    stop: CancellationToken,
    /// Whether this process runs the engines.
    active: AtomicBool,
    disk_pressure: Mutex<Option<Pressure>>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
pub(crate) fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

/// With a sandbox another directory would be a way out.
fn same(work: &Path, dir: &Path) -> Result<String> {
    if real(dir) != real(work) {
        bail!(Said::new("e.sandbox_elsewhere").with("path", dir.display()).with("workspace", work.display()));
    }
    Ok(work.to_string_lossy().into_owned())
}

impl Ops {
    /// Where the agent works that does this, if it is one.
    fn workspace_of(&self, by: &str) -> Result<Option<PathBuf>> {
        let Some(session) = by.strip_prefix("agent:") else { return Ok(None) };
        let row = self.rt.db.row("SELECT workspace FROM sessions WHERE id=?1", [session])?;
        Ok(row.map(|r| text(&r, "workspace").into()))
    }

    /// The directory for a prompt that an agent leaves for later. It becomes the
    /// workspace of another session, where commands may write. So with a sandbox
    /// it is that of the agent, or this would be a way out. Not a directory in it
    /// either, which does not have the settings of the project.
    fn inside(&self, work: &Path, cwd: String) -> Result<String> {
        if !self.limited(work) {
            return Ok(cwd);
        }
        same(work, &healix_agent::tool::resolve(work, &cwd))
    }

    /// Whether there is a sandbox. Wanted and not available counts as well.
    fn limited(&self, work: &Path) -> bool {
        !matches!(self.rt.policy.sandbox(Some(work)), Ok(Sandbox::Off))
    }

    /// Where a session must work that does what an agent has left for later, or
    /// nothing if that was made without a sandbox and there is none now. Its
    /// commands are limited as that workspace is, so it must still be.
    fn place(&self, o: &Origin) -> Result<Option<PathBuf>> {
        let wanted = || o.sandbox || !matches!(self.rt.policy.sandbox(None), Ok(Sandbox::Off));
        match o.workspaces.iter().find(|w| self.limited(w)) {
            None if wanted() => bail!(Said::new("e.sandbox_gone")),
            w => Ok(w.cloned()),
        }
    }

    pub fn new(rt: Arc<Runtime>, host: Weak<dyn Host>, stop: CancellationToken) -> Arc<Self> {
        let me = Arc::new_cyclic(|me| Self {
            rt,
            host,
            me: me.clone(),
            workers: Default::default(),
            checks: Semaphore::new(MAX_CHECKS),
            changed: Notify::new(),
            outbox: Notify::new(),
            investigated: Default::default(),
            held: Default::default(),
            runs: Default::default(),
            told: Default::default(),
            stop,
            active: Default::default(),
            disk_pressure: Default::default(),
        });
        tools::register(&me);
        me
    }

    /// Run the engines. Only the one daemon of a data directory does this.
    pub fn run(&self) -> Result<()> {
        self.active.store(true, Ordering::Relaxed);
        self.recover_remediation()?;
        self.supervised(&[
            ("monitors", Engine::Monitors),
            ("schedules", Engine::Schedules),
            ("notifications", Engine::Notifications),
            ("upkeep", Engine::Upkeep),
        ])
    }

    /// In safe mode: nothing is looked at, repaired or started, but people hear
    /// of it, and of what they have not taken yet.
    pub fn run_safe(&self) -> Result<()> {
        self.supervised(&[("notifications", Engine::Notifications), ("alarms", Engine::Alarms)])
    }

    fn supervised(&self, engines: &[(&'static str, Engine)]) -> Result<()> {
        let me = self.me.upgrade().context("shutting down")?;
        for (name, engine) in engines.iter().copied() {
            let me = me.clone();
            tokio::spawn(async move { me.supervise(name, engine).await });
        }
        Ok(())
    }

    /// Keep an engine running through errors and panics.
    async fn supervise(self: Arc<Self>, name: &'static str, engine: Engine) {
        let mut wait = Duration::from_secs(1);
        while !self.stop.is_cancelled() {
            let me = self.clone();
            let started = Instant::now();
            let r = tokio::spawn(async move {
                match engine {
                    Engine::Monitors => me.monitor_engine().await,
                    Engine::Schedules => me.schedule_engine().await,
                    Engine::Notifications => me.notification_engine().await,
                    Engine::Upkeep => me.upkeep().await,
                    Engine::Alarms => me.alarms().await,
                }
            })
            .await;
            if self.stop.is_cancelled() {
                return;
            }
            let why = match r {
                Ok(Ok(())) => "ended".to_string(),
                Ok(Err(e)) => format!("{e:#}"),
                Err(e) => e.to_string(),
            };
            tracing::error!(engine = name, "{why}; restarting it");
            self.emit("error", json!({"message": format!("{name} engine restarted: {why}")}));
            if started.elapsed() > Duration::from_secs(300) {
                wait = Duration::from_secs(1);
            }
            tokio::select! { _ = tokio::time::sleep(wait) => {}, _ = self.stop.cancelled() => return }
            wait = (wait * 2).min(Duration::from_secs(300));
        }
    }

    pub(crate) fn emit(&self, kind: &str, payload: Value) {
        if let Some(h) = self.host.upgrade() {
            h.emit(kind, payload);
        }
    }
    pub(crate) fn host(&self) -> Result<Arc<dyn Host>> {
        self.host.upgrade().context("shutting down")
    }

    /// Say that nothing is watched, and say it again while that lasts.
    async fn alarms(self: Arc<Self>) -> Result<()> {
        let mut told: Option<Instant> = None;
        loop {
            if told.is_none_or(|t| t.elapsed() > SAFE_MODE_AGAIN) {
                let l = self.rt.config.language.notification();
                self.notify(notify::Message {
                    severity: "P1",
                    title: ("notify.safe_mode", vec![]),
                    body: l.t("notify.safe_mode_body"),
                    dedup: "safe_mode".into(),
                    ..Default::default()
                });
                told = Some(Instant::now());
            }
            if let Err(e) = self.escalate() {
                tracing::error!("alarms that nobody takes: {e:#}");
            }
            tokio::select! { _ = tokio::time::sleep(Duration::from_secs(60)) => {}, _ = self.stop.cancelled() => return Ok(()) }
        }
    }

    pub fn disk_critical(&self) -> bool {
        *lock(&self.disk_pressure) == Some(Pressure::Critical)
    }

    /// Reuse the last maintenance sample; status never probes a stalled disk.
    pub fn pressure(&self) -> &'static str {
        match *lock(&self.disk_pressure) {
            None => "unknown",
            Some(Pressure::Normal) => "normal",
            Some(Pressure::Warn) => "warn",
            Some(Pressure::Conserve) => "conserve",
            Some(Pressure::Critical) => "critical",
        }
    }

    /// Resource history, retention and escalation. Each does its part although
    /// another one cannot.
    async fn upkeep(self: Arc<Self>) -> Result<()> {
        let mut sampler = healix_platform::host::Sampler::new()?;
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // When old data is removed next. After an error it is tried sooner.
        let mut clean = Instant::now();
        let mut pressure = Pressure::Normal;
        loop {
            tokio::select! { _ = tick.tick() => {}, _ = self.stop.cancelled() => return Ok(()) }
            let Some(_pass) = self.rt.gate.enter().await else {
                self.stop.cancelled().await;
                return Ok(());
            };
            let db = self.rt.db.clone();
            tokio::task::spawn_blocking(move || db.sample_wal()).await?;
            let previous = pressure;
            pressure = previous.sample(self.rt.paths.data_dir.clone()).await;
            *lock(&self.disk_pressure) = Some(pressure);
            if let Err(e) = self.escalate() {
                tracing::error!("alarms that nobody takes: {e:#}");
            }
            let conserve = pressure >= Pressure::Conserve;
            if Instant::now() >= clean || (conserve && pressure > previous) {
                let hours = if self.clean(conserve).await && !conserve { 24 } else { 1 };
                clean = Instant::now() + Duration::from_secs(hours * 3600);
            }
            if conserve {
                continue;
            }
            let (next, u, rss) = tokio::task::spawn_blocking(move || {
                let u = sampler.usage();
                let rss = sampler.own_rss_mb();
                (sampler, u, rss)
            })
            .await?;
            sampler = next;
            let at = now();
            let stored = self
                .rt
                .db
                .write_async(move |db| {
                    db.exec(
                        "INSERT OR REPLACE INTO samples VALUES(?1,?2,?3,?4,?5)",
                        params![at, u.cpu_percent, u.memory_percent, u.disk_percent, rss as f64],
                    )
                })
                .await;
            if let Err(e) = stored {
                tracing::error!("the use of resources cannot be stored: {e:#}");
                // Perhaps the disk is full.
                clean = clean.min(Instant::now() + Duration::from_secs(3600));
            }
        }
    }

    /// Remove what is old. The files come first: they make room without needing
    /// any. True if all of it was possible.
    async fn clean(&self, conserve: bool) -> bool {
        let s = self.rt.config.storage.clone();
        let dir = self.rt.paths.artifacts();
        let files = tokio::task::spawn_blocking(move || quota(&dir, s.artifact_quota_mb * 1024 * 1024)).await;
        if let Err(e) = &files {
            tracing::error!("removing old artifacts: {e}");
        }
        let db = self.rt.db.clone();
        let old = tokio::task::spawn_blocking(move || {
            db.retention(s.event_retention_days, s.session_retention_days, s.audit_retention_days)
        })
        .await
        .unwrap_or_else(|e| Err(e.into()));
        match &old {
            Ok(r) => tracing::info!("old records removed: {r}"),
            Err(e) => tracing::error!("removing old records: {e:#}"),
        }
        if !conserve && let Err(e) = self.learn() {
            tracing::warn!("learning: {e:#}");
        }
        files.is_ok() && old.is_ok()
    }

    /// One of several rows named by id, end of id, or name.
    fn find(&self, table: &str, key: &str) -> Result<Value> {
        if key.is_empty() {
            bail!(Said::new("e.say_which_one"));
        }
        let by_name = if matches!(table, "incidents" | "reports") { "" } else { " OR name=?1" };
        let find = |which: &str| self.rt.db.rows(&format!("SELECT * FROM {table} WHERE {which} LIMIT 2"), [key]);
        // What is exact goes first, and finds it without a look at every row.
        let mut v = find("id=?1")?;
        if v.is_empty() {
            v = find(&format!("0{by_name} OR (length(?1)>=4 AND id LIKE '%'||?1)"))?;
        }
        match v.len() {
            1 => Ok(v.remove(0)),
            0 => bail!(
                Said::new("e.there_is_no").with("thing", table.trim_end_matches('s')).with("key", format!("{:?}", key))
            ),
            _ => bail!(Said::new("e.matches_several").with("key", format!("{:?}", key)).with("table", table)),
        }
    }

    /// Everything a client shows from the start.
    pub fn snapshot(&self, v: &mut Value) -> Result<()> {
        v["monitors"] = json!(self.monitors()?);
        v["schedules"] = json!(self.schedules()?);
        v["incidents"] = json!(self.incidents(false, None)?);
        Ok(())
    }

    /// Requests of clients. `by` is the verified account.
    pub async fn call(&self, method: &str, p: &Value, by: &str) -> Result<Value> {
        let name = || p["name"].as_str().or(p["id"].as_str()).context("name");
        let id = || p["id"].as_str().context("id");
        let limit = p["limit"].as_u64().unwrap_or(100).min(5000) as usize;
        let who = format!("operator:{by}");
        Ok(match method {
            "monitor.list" => json!(self.monitors()?),
            "monitor.get" => self.monitor(name()?)?,
            "monitor.create" => self.create_monitor(&p["spec"], &who, None)?,
            "monitor.update" => self.update_monitor(name()?, &p["spec"], &who)?,
            "monitor.enable" => self.enable_monitor(name()?, true, &who)?,
            "monitor.disable" => self.enable_monitor(name()?, false, &who)?,
            "monitor.remove" => self.remove_monitor(name()?, &who)?,
            "monitor.logs" => json!(self.monitor_events(name()?, limit)?),
            "monitor.run" => self.check_now(name()?).await?,
            "schedule.list" => json!(self.schedules()?),
            "schedule.create" => self.create_schedule(&p["spec"], &who)?,
            "schedule.update" => self.update_schedule(name()?, &p["spec"], &who)?,
            "schedule.enable" => self.enable_schedule(name()?, true, &who)?,
            "schedule.disable" => self.enable_schedule(name()?, false, &who)?,
            "schedule.remove" => self.remove_schedule(name()?, &who)?,
            "schedule.run" => self.run_schedule_now(name()?, &who)?,
            "schedule.runs" => json!(self.schedule_runs(name()?, limit)?),
            "incident.list" => json!(self.incidents(p["all"] == true, p["severity"].as_str())?),
            "incident.get" => self.incident(id()?)?,
            "incident.create" => {
                // Without the fields of the protocol, such as the request id.
                let of = |k: &str| (k.to_string(), p[k].clone());
                let fields = ["title", "severity", "service", "description"].map(of).into_iter().filter(|f| !f.1.is_null());
                let o: incident::Open = serde_json::from_value(Value::Object(fields.collect()))?;
                self.open_incident(o, &who)?
            }
            "incident.acknowledge" => self.acknowledge(id()?, &who)?,
            "incident.note" => self.note(id()?, "note", &who, p["text"].as_str().context("text")?, Value::Null)?,
            "incident.resolve" => self.resolve(id()?, &who, p)?,
            "incident.investigate" => self.investigate(id()?, &who, true, None).await?,
            "notification.list" => json!(self.rt.db.rows(
                "SELECT id,channel,severity,title,status,attempts,last_error,created_at,delivered_at,incident_id FROM notifications ORDER BY created_at DESC LIMIT ?1",
                [limit as i64]
            )?),
            "notification.test" => self.test_channel(p["channel"].as_str().context("channel")?).await?,
            "report.list" => json!(self.rt.db.rows(
                "SELECT id,kind,period_start,period_end,path,created_at FROM reports ORDER BY created_at DESC LIMIT ?1",
                [limit as i64]
            )?),
            "report.get" => self.stored_report(id()?, p)?,
            "report.generate" => self.generate(p).await?,
            "learning.list" => self.learned()?,
            "learning.get" => self.learned_item(id()?)?,
            "learning.run" => self.learn()?,
            "learning.decide" => self.decide_skill(name()?, p["decision"].as_str().context("decision")?, &who).await?,
            _ => bail!(Said::new("e.is_not_available").with("method", method)),
        })
    }

    /// Announce the end of a background task somebody wanted to hear about.
    pub fn task_ended(&self, t: &Value) {
        let state = text(t, "state");
        let key = match state {
            "completed" => "notify.task_completed",
            "cancelled" => return,
            "failed" if t["limit_kind"].is_string() => "notify.task_limited",
            _ => "notify.task_failed",
        };
        let severity = if state == "completed" { "P4" } else { "P3" };
        let mut dedup = text(t, "id").to_string();
        let body = if let Some(why) = self.rt.config.language.notification().task_limit(text(t, "limit_kind")) {
            dedup = format!("{dedup}-limit-{}", t["attempt"]);
            format!("{why}\n{}", text(t, "result"))
        } else {
            [text(t, "result"), text(t, "error")].join("\n")
        };
        // First, so that a long result does not push it out.
        let body = match self.rt.config.language.notification().left_over(t) {
            Some(left) => format!("{left}\n{body}"),
            None => body,
        };
        self.notify(notify::Message {
            severity,
            title: (key, vec![("title", text(t, "title").into()), ("session", text(t, "session_name").into())]),
            body: healix_core::text::truncate_middle(body.trim(), 1500).0,
            dedup,
            ..Default::default()
        });
    }

    pub fn approval_waiting(&self, a: &Value) {
        let c = &a["context"];
        let l = self.rt.config.language.notification();
        let command = match a["command"].as_str() {
            Some(c) => c.to_string(),
            None => format!("{} approval show {}", healix_core::brand::BIN_NAME, text(a, "id")),
        };
        let body = l.tf("notify.approval_body", &[("risk", text(a, "risk")), ("command", &command)]);
        self.notify(notify::Message {
            severity: "P2",
            title: ("notify.approval", vec![("action", healix_core::text::fit(text(c, "summary"), 120))]),
            body: format!("{} / {}\n{body}", text(a, "session_name"), text(c, "workspace")),
            dedup: text(a, "id").to_string(),
            ..Default::default()
        });
    }
}

#[derive(Clone, Copy)]
enum Engine {
    Monitors,
    Schedules,
    Notifications,
    Upkeep,
    Alarms,
}

/// Delete the oldest files until the directory is within its limit.
fn quota(dir: &std::path::Path, max: u64) {
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = vec![];
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        // The root itself may have been replaced by a link.
        if !d.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => dirs.push(e.path()),
                Ok(m) if m.is_file() => files.push((m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path())),
                _ => {}
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, n, p) in files {
        if total <= max {
            return;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= n;
        }
    }
}
