//! State shared by all connections, and session management.
use crate::hub::Hub;
use crate::tasks::Running;
use anyhow::{Context, Result, bail};
use healix_agent::session::{NewSession, Session};
use healix_agent::{Runtime, SessionInfo};
use healix_client::proto::{RpcError, code};
use healix_core::config::{MemoryScope, Priority, Profile, SessionPreset};
use healix_core::i18n::Said;
use healix_core::{brand, new_id, now, text};
use healix_platform::host::Sampler;
use healix_storage::Db;
use healix_storage::rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Owns every session of this data directory.
    Daemon,
    /// Lives inside one interface and serves only the sessions it opens.
    Standalone,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// Accept clients but start no work by itself.
    pub safe_mode: bool,
}

/// How long a session lock outlives a process that died holding it.
pub(crate) const LEASE: Duration = Duration::from_secs(60);
/// How long a disconnected client keeps control of a session.
pub(crate) const CONTROL_GRACE: Duration = Duration::from_secs(30);

pub(crate) struct Question {
    pub id: String,
    pub question: String,
    pub options: Vec<String>,
    pub reply: Reply,
}
/// Where the answer goes.
pub(crate) enum Reply {
    Text(tokio::sync::oneshot::Sender<Option<String>>),
    Plan(crate::plan::Proposal),
}

/// What a session does at the moment, as far as events tell.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct Activity {
    pub activity: String,
    pub tool: String,
    pub tools_running: usize,
    /// Current or last attempt observed in this process. None after a restart.
    pub changed_files: Option<usize>,
    pub context_tokens: Option<usize>,
    /// Of these, what the service had in its cache.
    pub context_cached: u64,
    pub context_window: Option<usize>,
    pub model: String,
}

pub(crate) struct Lease {
    pub consent: crate::rpc::auto::Consent,
    pub client: String,
    pub name: String,
    /// Set while the controlling client is disconnected.
    pub user: String,
    pub gone_since: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AttachMode {
    Interactive,
    ReadOnly,
    Follow,
}

pub(crate) struct ConnInfo {
    pub client: String,
    pub name: String,
    pub user: String,
    pub role: healix_client::Role,
    pub since: String,
    pub attached: HashMap<String, AttachMode>,
}

/// The sampler and its last result.
type UsageCache = (Option<Sampler>, Option<(Instant, Value)>);

pub struct Server {
    pub rt: Arc<Runtime>,
    pub hub: Hub,
    pub mode: Mode,
    pub safe_mode: bool,
    pub server_id: String,
    pub instance_id: String,
    pub started_at: String,
    pub(crate) me: Weak<Server>,
    pub(crate) open: Mutex<HashMap<String, Arc<Session>>>,
    pub(crate) running: Mutex<HashMap<String, Arc<Running>>>,
    /// Kept apart from running: a caller may hold that lock during database I/O.
    pub(crate) watches: Arc<Mutex<Vec<Weak<Running>>>>,
    /// Sessions that nothing may start in, because their files or conversation
    /// go back or a task is about to run. Only changed while `running` is held.
    pub(crate) reserved: Mutex<HashSet<String>>,
    /// Tasks whose end could not be stored yet.
    pub(crate) ends: Mutex<HashMap<String, crate::tasks::End>>,
    pub(crate) questions: Mutex<HashMap<String, Question>>,
    /// Held while what a session may do changes, and taken first.
    pub(crate) modes: Mutex<()>,
    pub(crate) planning: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Tasks that wait for a person. Taken after `running`.
    pub(crate) slots: Mutex<crate::slots::Slots>,
    pub(crate) activity: Mutex<HashMap<String, Activity>>,
    pub(crate) leases: Mutex<HashMap<String, Lease>>,
    /// Commands that people run in a session with `!`.
    pub(crate) commands: Mutex<crate::commands::Commands>,
    pub(crate) shells: Mutex<Vec<(String, CancellationToken)>>,
    pub(crate) conns: Mutex<BTreeMap<u64, ConnInfo>>,
    /// Sessions this standalone process holds.
    pub(crate) owned: Mutex<HashSet<String>>,
    pub(crate) wake: Notify,
    /// Keep operator decisions out of the gap between claiming a task in
    /// SQLite and registering its cancellation and pause handles.
    pub(crate) task_control: Mutex<()>,
    /// Orders dispatching decisions.
    pub(crate) dispatching: tokio::sync::Mutex<()>,
    pub(crate) inflight: Gates,
    usage: Mutex<UsageCache>,
    pub stop: CancellationToken,
    /// Set by the daemon while it uses too much memory: no new background work.
    pub under_pressure: AtomicBool,
    beat: Mutex<Instant>,
    pub(crate) checked: Mutex<crate::rpc::Checked>,
    pub(crate) ops: std::sync::OnceLock<Arc<healix_ops::Ops>>,
    /// Told by the process, if it is one that can be replaced.
    pub started: std::sync::OnceLock<crate::Started>,
    /// Whether somebody is logged in to an interface of this process, who would
    /// have to do that again.
    pub guests: std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Permanent identity of a data directory, created on first use.
pub fn server_id(db: &Db) -> Result<String> {
    db.exec("INSERT OR IGNORE INTO kv VALUES('server_id',?1,?2)", params![new_id("srv"), now()])?;
    db.get("server_id")?.context("server identity")
}

/// Requests in progress by their id.
pub(crate) type Gates = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

/// Parameters of `session.create`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CreateSession {
    /// One-shot clients can require a usable route before allocating a workspace.
    pub require_model: bool,
    pub request_id: Option<String>,
    pub name: Option<String>,
    pub description: String,
    pub labels: Vec<String>,
    /// Session profile, default `coding`.
    pub profile: String,
    /// Directory, or empty for a private one.
    pub cwd: String,
    /// Name of a registered workspace instead of `cwd`.
    pub workspace: String,
    /// Create an isolated git worktree on this branch.
    pub worktree: String,
    pub kind: String,
    pub incident: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub temperature: Option<f32>,
    pub max_output_tokens: Option<u32>,
    pub instructions: Option<String>,
    pub permission: Option<Profile>,
    /// Begin with planning. Without it and `permission`, the settings decide.
    pub planning: Option<bool>,
    pub priority: Option<Priority>,
    pub memory: Option<MemoryScope>,
    pub tools: Option<Vec<String>>,
    pub deny_tools: Option<Vec<String>>,
    pub token_budget: Option<u64>,
    pub notify: Option<bool>,
}

/// The id of the session that a request makes. It is also part of a path.
fn session_of(request: &str) -> String {
    let id = request.trim_start_matches("req_");
    if id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return format!("ses_{id}");
    }
    format!("ses_{}", &healix_core::sha256_hex(request)[..32])
}

impl Server {
    pub async fn start(rt: Arc<Runtime>, opts: Options) -> Result<Arc<Self>> {
        let server_id = server_id(&rt.db)?;
        let hub = Hub::new(rt.db.clone())?;
        let s = Arc::new_cyclic(|me| Self {
            hub,
            mode: opts.mode,
            safe_mode: opts.safe_mode,
            server_id,
            instance_id: new_id("run"),
            started_at: now(),
            me: me.clone(),
            open: Default::default(),
            running: Default::default(),
            watches: Default::default(),
            reserved: Default::default(),
            ends: Default::default(),
            questions: Default::default(),
            modes: Default::default(),
            planning: Default::default(),
            slots: Default::default(),
            activity: Default::default(),
            leases: Default::default(),
            commands: Default::default(),
            shells: Default::default(),
            conns: Default::default(),
            owned: Default::default(),
            wake: Notify::new(),
            task_control: Default::default(),
            dispatching: Default::default(),
            inflight: Default::default(),
            usage: Mutex::new((Sampler::new().ok(), None)),
            stop: CancellationToken::new(),
            under_pressure: Default::default(),
            beat: Mutex::new(Instant::now()),
            checked: Default::default(),
            ops: Default::default(),
            started: Default::default(),
            guests: Default::default(),
            rt,
        });
        crate::tools::register(&s);
        if s.mode == Mode::Daemon {
            // The daemon lock guarantees that no other daemon holds these.
            s.rt.db.exec("DELETE FROM locks WHERE owner LIKE 'daemon:%'", [])?;
            s.reconcile_processes()?;
            s.recover(None)?;
        }
        Self::watch_tasks(&s.watches)?;
        s.start_ops()?;
        tokio::spawn(s.clone().renew_sessions());
        tokio::spawn(s.clone().housekeeping());
        Ok(s)
    }

    /// Whether the main loop has turned recently.
    pub fn alive(&self, limit: Duration) -> bool {
        lock(&self.beat).elapsed() < limit
    }

    pub(crate) fn owner(&self) -> String {
        let kind = if self.mode == Mode::Daemon { "daemon" } else { "standalone" };
        format!("{kind}:{}", self.instance_id)
    }

    async fn housekeeping(self: Arc<Self>) {
        let mut last_recovery = Instant::now();
        // Not before clients are answered: a disk may keep it waiting.
        if self.mode == Mode::Daemon
            && let Err(e) = self.settle_all()
        {
            tracing::error!("files stay in the middle of going back: {e:#}");
        }
        loop {
            tokio::select! {
                _ = self.stop.cancelled() => return,
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            *lock(&self.beat) = Instant::now();
            let Some(_pass) = self.rt.gate.enter().await else { return };
            let r = async {
                self.dispatch().await?;
                self.expire_control();
                self.expire_auto();
                self.record_processes()?;
                if self.mode == Mode::Daemon && last_recovery.elapsed() > Duration::from_secs(30) {
                    last_recovery = Instant::now();
                    self.recover(None)?;
                    self.settle_all()?;
                }
                anyhow::Ok(())
            };
            if let Err(e) = r.await {
                tracing::error!("housekeeping: {e:#}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }

    /// Signal deadlines and uncertain ownership even when every executor worker
    /// is waiting for a synchronous database call. Never wait for I/O here.
    fn watch_tasks(watches: &Arc<Mutex<Vec<Weak<Running>>>>) -> Result<()> {
        let watches = Arc::downgrade(watches);
        std::thread::Builder::new().name("session-watch".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let Some(watches) = watches.upgrade() else { return };
                lock(&watches).retain(|weak| {
                    let Some(r) = weak.upgrade() else { return false };
                    r.check_time();
                    true
                });
            }
        })?;
        Ok(())
    }

    async fn renew_sessions(self: Arc<Self>) {
        let mut delay = LEASE / 4;
        loop {
            tokio::select! {
                _ = self.stop.cancelled() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            let me = self.clone();
            delay = match tokio::task::spawn_blocking(move || me.renew()).await {
                Ok(Ok(())) => LEASE / 4,
                err => {
                    tracing::error!("session renewal: {err:?}");
                    Duration::from_secs(1)
                }
            };
        }
    }

    /// A timed-out renewal cannot release another owner's lease. The watchdog
    /// stops active work independently if successes have ceased for too long.
    pub(crate) fn renew(&self) -> Result<()> {
        let running = lock(&self.running).clone();
        let mut held: HashSet<String> = running.keys().cloned().collect();
        held.extend(lock(&self.owned).iter().cloned());
        held.extend(lock(&self.reserved).iter().cloned());
        for id in held {
            let keep = || self.rt.db.renew(&format!("session:{id}"), &self.owner(), LEASE);
            let since = (Instant::now(), chrono::Utc::now());
            if keep()? {
                if let Some(r) = running.get(&id) {
                    r.confirm(since);
                }
                continue;
            }
            // The reservation might have just claimed this session.
            if !running.contains_key(&id) && !lock(&self.owned).contains(&id) || keep()? {
                continue;
            }
            lock(&self.owned).remove(&id);
            if let Some(r) = running.get(&id) {
                r.lose();
            } else {
                tracing::warn!(session = %id, "another process has taken the session");
            }
        }
        Ok(())
    }

    /// Stop accepting work, end running tasks in a resumable state and stop
    /// child processes.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.interrupt_all();
        let end = Instant::now() + Duration::from_secs(self.rt.config.daemon.shutdown_grace_secs);
        while !lock(&self.running).is_empty() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if self.mode == Mode::Standalone {
            // Those of a daemon go on when it is back.
            let open: Vec<_> = lock(&self.open).values().cloned().collect();
            open.iter().for_each(|s| self.session_ended(s, "prompt_input_exit", "exit"));
        }
        self.rt.shutdown().await;
        let _ = self.record_processes();
        let _ = self.rt.db.exec("DELETE FROM locks WHERE owner=?1", [self.owner()]);
        self.hub.emit("", None, "daemon.stopped", json!({"instance_id": self.instance_id}));
    }

    // ---- sessions ----

    /// Take the right to run a session, so that two processes never do.
    pub(crate) fn claim(&self, id: &str) -> Result<bool> {
        self.rt.db.lock(&format!("session:{id}"), &self.owner(), LEASE)
    }

    /// In standalone mode, a session must be claimed before it is used.
    pub(crate) fn adopt(&self, id: &str) -> Result<()> {
        if self.mode == Mode::Daemon { Ok(()) } else { self.keep(id) }
    }
    /// Claim a session until this process ends.
    fn keep(&self, id: &str) -> Result<()> {
        if lock(&self.owned).contains(id) {
            return Ok(());
        }
        if !self.claim(id)? {
            bail!(
                Said::new("e.session_is_in_use_by_another_process")
                    .with("id", id)
                    .with("display_name", brand::DISPLAY_NAME)
            );
        }
        lock(&self.owned).insert(id.into());
        self.recover(Some(id))
    }

    /// The session as the runtime uses it, following changed settings.
    pub(crate) fn session(&self, info: &SessionInfo, overrides: &Value) -> Result<Arc<Session>> {
        let _one = lock(&self.modes);
        self.open_session(info, overrides)
    }

    /// The stricter of two permission profiles.
    pub(crate) fn cap(&self, a: Profile, b: Profile) -> Profile {
        a.at_most(b, self.rt.config.policy.auto_accept_edits)
    }

    /// Hooks hear once of the end of a session that they saw begin.
    pub(crate) fn session_ended(&self, s: &Session, reason: &str, action: &str) {
        if s.depth == 0 && std::mem::take(&mut s.live().greeted) {
            let input = json!({"reason": reason, "action": action});
            self.rt.tell_hooks(Some(s), "SessionEnd", reason, None, input);
        }
    }

    /// The one open session with this id, if there is one. Whoever starts or
    /// limits anything looks at its `live`, so there is never a second.
    pub(crate) fn opened(&self, id: &str) -> Option<Arc<Session>> {
        let open = lock(&self.open).get(id).cloned();
        open.or_else(|| self.rt.subagents.session(id))
    }

    /// Of a restart: what was allowed for the session. The session stays the
    /// same, because a task and subagents may work with it. So do its loaded
    /// tools: they permit nothing, and without them the next request would not
    /// begin like the one before.
    pub(crate) fn forget_choices(&self, id: &str) -> Result<()> {
        let _one = lock(&self.modes);
        if let Some(s) = self.opened(id) {
            let mut live = s.live();
            live.allowed.clear();
            live.accept_edits = false;
        }
        self.rt.subagents.forget(&self.rt.sessions.below(id)?, None);
        Ok(())
    }

    /// What a session may do now after planning, and whether it plans.
    pub(crate) fn mode_now(&self, i: &SessionInfo) -> Result<(Profile, bool)> {
        let s = self.session(i, &Value::Null)?;
        Ok((s.permission_after(), s.planning()))
    }

    /// The session that a subagent works for. Without it nobody knows what
    /// the subagent may do.
    fn above(&self, i: &SessionInfo) -> Result<Option<Arc<Session>>> {
        if i.kind != "subagent" {
            return Ok(None);
        }
        let gone = || format!("the session that started subagent {} is gone, so nothing more runs in it", i.label());
        let id = i.parent_id.as_deref().with_context(gone)?;
        let ours = lock(&self.owned).contains(id) || lock(&self.running).contains_key(id);
        if let Some(s) = self.opened(id).filter(|_| ours) {
            return Ok(Some(s));
        }
        // By its whole id: a part or a name could be another session.
        let up = self.rt.sessions.get(id).ok().filter(|p| p.id == id).with_context(gone)?;
        if let Some(s) = self.rt.subagents.session(id) {
            // It may be at work. What limits it has to be ours all the same.
            self.above(&up)?;
            return Ok(Some(s));
        }
        // Another process may work with it, and change what it may do.
        self.keep(id)?;
        self.open_session(&up, &Value::Null).map(Some)
    }

    /// The caller holds `modes`.
    pub(crate) fn open_session(&self, info: &SessionInfo, overrides: &Value) -> Result<Arc<Session>> {
        let mut info = info.clone();
        let above = self.above(&info)?;
        // The caller may have read it a while ago.
        let planning = self.planning_flag(&info.id);
        let now = self.rt.sessions.get(&info.id)?;
        planning.store(now.planning, std::sync::atomic::Ordering::SeqCst);
        info.profile = now.profile;
        info.settings.effort = overrides["effort"].as_str().map(String::from).or(now.settings.effort);
        if let Some(m) = overrides["model"].as_str() {
            info.settings.model = Some(m.into());
        }
        if let Some(n) = overrides["max_steps"].as_u64() {
            info.settings.max_steps = Some(n as u32);
        }
        if self.workspace_policy(&info.workspace)? == "read_only" {
            info.profile = Profile::ReadOnly;
        }
        let old = self.opened(&info.id);
        if let Some(o) = &old
            && o.settings == info.settings
            && o.profile == info.profile
            && o.workspace == Path::new(&info.workspace)
        {
            // A subagent that this process started is not among them yet.
            lock(&self.open).insert(info.id.clone(), o.clone());
            return Ok(o.clone());
        }
        let (incident, depth) = above.as_ref().map_or((None, 0), |a| (a.incident.clone(), a.depth + 1));
        let mut s = self.rt.open_with(&info, incident, depth)?;
        if let Some(o) = old {
            // Keep loaded tools, permissions given for the session and file
            // state, also for a task that still runs with the old one.
            o.live().permission = Some(info.profile);
            if let Some(s) = Arc::get_mut(&mut s) {
                s.live = o.live.clone();
            }
        }
        match &above {
            Some(a) => s.follow(a),
            None => s.live().planning = planning,
        }
        self.rt.subagents.follow(&s);
        lock(&self.open).insert(info.id.clone(), s.clone());
        Ok(s)
    }

    /// The most a session of this kind may be permitted.
    pub(crate) fn ceiling(&self, kind: &str) -> Profile {
        let p = &self.rt.config.policy;
        if kind == "chat" { p.profile } else { p.daemon_profile }
    }

    pub fn create_session(&self, p: CreateSession) -> Result<SessionInfo> {
        // Derived from the request, so that a repeated request is one session.
        let id = match &p.request_id {
            Some(r) => session_of(r),
            None => new_id("ses"),
        };
        if p.request_id.is_some() && self.rt.db.count("SELECT count(*) FROM sessions WHERE id=?1", [&id])? > 0 {
            self.adopt(&id)?;
            return self.rt.sessions.get(&id);
        }
        let count = self.rt.db.count("SELECT count(*) FROM sessions WHERE status='active' AND kind<>'subagent'", [])?;
        let max = self.rt.config.limits.max_sessions;
        if count >= max as i64 && self.mode == Mode::Daemon {
            let m = format!("the limit of {max} sessions is reached; archive or delete some first");
            return Err(RpcError::new(code::BUSY, m).into());
        }
        let preset = if p.profile.is_empty() { "coding" } else { &p.profile };
        let presets = self.rt.config.session_presets();
        let mut settings: SessionPreset = presets.get(preset).cloned().with_context(|| {
            Said::new("e.no_session_profile_available")
                .with("preset", format!("{:?}", preset))
                .with("presets", keys(&presets))
        })?;
        settings.effort = effort(p.effort.as_deref())?;
        if let Some(m) = &p.model {
            self.rt.router.parse(m).map_err(|e| anyhow::anyhow!("{e}"))?;
            settings.model = Some(m.clone());
        }
        if p.require_model && !self.rt.router.ready_for(settings.model.as_deref(), crate::tasks::kind(preset)) {
            bail!(Said::new("doctor.coding_required").with("program", brand::BIN_NAME));
        }
        settings.temperature = p.temperature.or(settings.temperature);
        settings.max_output_tokens = p.max_output_tokens.or(settings.max_output_tokens);
        settings.token_budget = p.token_budget.or(settings.token_budget);
        settings.priority = p.priority.unwrap_or(settings.priority);
        settings.memory = p.memory.unwrap_or(settings.memory);
        settings.notify = p.notify.unwrap_or(settings.notify);
        if let Some(i) = &p.instructions {
            settings.instructions = format!("{}\n{i}", settings.instructions).trim().to_string();
        }
        if let Some(t) = p.tools {
            settings.tools = t;
        }
        settings.deny_tools.extend(p.deny_tools.unwrap_or_default());
        let kind = if p.kind.is_empty() { "chat" } else { &p.kind };
        let ceiling = self.ceiling(kind);
        let mut profile = settings.permission.map_or(ceiling, |x| self.cap(x, ceiling));
        let asked = p.permission.is_some();
        if let Some(want) = p.permission {
            if self.cap(want, ceiling) != want {
                bail!(Said::new("e.the_operator_s_policy_permits_at_most").with("ceiling", name_of(ceiling)));
            }
            profile = self.cap(want, profile);
        }
        let ws = self.session_dir(&p.workspace, &p.cwd)?;
        let ws = if p.worktree.is_empty() { ws } else { self.create_worktree(&ws, &p.worktree)? };
        let info = self.rt.sessions.create_as(
            &id,
            NewSession {
                kind: kind.into(),
                workspace: ws,
                profile,
                parent: None,
                name: p.name,
                description: p.description,
                labels: p.labels,
                preset: preset.into(),
                settings,
                incident: p.incident,
                planning: p.planning.unwrap_or(kind == "chat" && !asked && self.rt.config.policy.plan),
            },
        )?;
        self.adopt(&info.id)?;
        self.hub.emit(&info.id, None, "session.created", self.summary(&info)?);
        Ok(info)
    }

    pub(crate) fn session_dir(&self, workspace: &str, cwd: &str) -> Result<PathBuf> {
        if !workspace.is_empty() {
            let w = self
                .rt
                .db
                .row("SELECT path FROM workspaces WHERE name=?1 OR id=?1", [workspace])?
                .with_context(|| Said::new("e.no_workspace").with("workspace", format!("{:?}", workspace)))?;
            return Ok(w["path"].as_str().unwrap_or_default().into());
        }
        if cwd.is_empty() {
            let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
            return home.or_else(|| std::env::current_dir().ok()).context(Said::new("e.no_working_directory"));
        }
        let p = healix_agent::tool::resolve(Path::new("."), cwd);
        if !p.is_absolute() {
            bail!(Said::new("e.the_session_directory_must_be_an_absolute"));
        }
        if !p.is_dir() {
            bail!(Said::new("e.is_not_a_directory_on_this_host").with("path", p.display()));
        }
        Ok(p)
    }

    pub(crate) fn set_state(&self, id: &str, state: &str) -> Result<()> {
        if self.rt.sessions.set_state(id, state)? {
            let kind = match state {
                "paused" => "session.paused",
                "stopped" => "session.stopped",
                "running" => "session.started",
                _ => "session.updated",
            };
            self.changed(id, kind)?;
        }
        Ok(())
    }

    pub(crate) fn changed(&self, id: &str, kind: &str) -> Result<()> {
        let info = self.rt.sessions.get(id)?;
        if info.kind != "subagent" {
            self.hub.emit(id, None, kind, self.summary(&info)?);
        }
        Ok(())
    }

    /// One line of the session list. Contains no conversation content except
    /// the titles of the session and of its current step.
    pub fn summary(&self, s: &SessionInfo) -> Result<Value> {
        let mut v = self.summaries(std::slice::from_ref(s))?.remove(0);
        v["cost"] = json!(self.session_cost(&s.id)?);
        Ok(v)
    }

    /// Use this instance's runtime membership, independent of the history
    /// cutoff. Copy one registry at a time, before doing any SQLite work.
    pub(crate) fn live_page(&self, client: &str, after: &str, limit: usize) -> Result<Value> {
        let roots = self.rt.subagents.running_roots();
        let mut ids: std::collections::BTreeSet<_> = roots.keys().cloned().collect();
        ids.extend(lock(&self.running).keys().cloned());
        ids.extend(lock(&self.leases).keys().cloned());
        for c in lock(&self.conns).values() {
            ids.extend(c.attached.keys().cloned());
        }
        ids.extend(lock(&self.shells).iter().map(|(id, _)| id.clone()));
        ids.extend(self.rt.procs.list().into_iter().filter(|p| p.running).map(|p| p.owner));
        // A changing timestamp must never move a row past the cursor. An
        // arrival before it will be picked up on the next refresh.
        let mut ids = ids.iter().map(String::as_str).filter(|id| *id > after);
        let mut list = Vec::new();
        while list.len() <= limit {
            let chunk: Vec<_> = ids.by_ref().take(limit + 1).collect();
            if chunk.is_empty() {
                break;
            }
            list.extend(self.rt.sessions.directory(&chunk)?);
        }
        let next = (list.len() > limit).then(|| list[limit - 1].id.clone());
        list.truncate(limit);
        let mut rows = self.session_rows(&list, Some(client))?;
        for (row, info) in rows.iter_mut().zip(&list) {
            for key in ["description", "labels", "title", "step"] {
                row.as_object_mut().unwrap().remove(key);
            }
            for key in ["name", "workspace", "model", "controller", "tool", "activity"] {
                if let Some(value) = row[key].as_str() {
                    let clean = healix_core::redact::redact(value);
                    row[key] = json!(&clean[..text::floor_boundary(&clean, 4096)]);
                }
            }
            row["agents"] = json!(roots.get(&info.id).copied().unwrap_or_default());
        }
        Ok(json!({"rows":rows, "next_cursor":next}))
    }

    /// History is separate from the live directory and includes the
    /// ordinary session summary. The cursor survives a deleted last row.
    pub(crate) fn history_page(&self, p: &Value, limit: usize) -> Result<Value> {
        let cursor: Option<(String, String)> = match &p["cursor"] {
            Value::Null => None,
            Value::String(s) => Some(serde_json::from_str(s).context(Said::new("e.session_cursor"))?),
            _ => bail!(Said::new("e.session_cursor")),
        };
        let mut list = self.rt.sessions.list_page(
            cursor.as_ref().map(|(time, id)| (time.as_str(), id.as_str())),
            limit + 1,
            p["all"] == true,
            p["running"] == true,
            p["cwd"].as_str(),
            (p["search"].as_str().unwrap_or_default(), p["search_workspace"] == true),
        )?;
        let more = list.len() > limit;
        list.truncate(limit);
        let mut rows = self.summaries(&list)?;
        if p["continuation"] == true && !rows.is_empty() {
            // Two indexed existence checks per row. Do not open transcript
            // files or load prompt text just to skip abandoned blank chats.
            let scope = serde_json::to_string(&list.iter().map(|s| &s.id).collect::<Vec<_>>())?;
            let sql = "SELECT page.value AS id FROM json_each(?1) page
                       WHERE EXISTS (SELECT 1 FROM agent_tasks WHERE session_id=page.value)
                          OR EXISTS (SELECT 1 FROM messages WHERE session_id=page.value)";
            let used = self.rt.db.rows(sql, [&scope])?;
            let ids: HashSet<_> = used.iter().filter_map(|r| r["id"].as_str()).collect();
            for (row, s) in rows.iter_mut().zip(&list) {
                row["has_work"] = json!(ids.contains(s.id.as_str()));
            }
        }
        // Leave room for the envelope. A page of long descriptions can
        // exhaust the frame budget before the row count is reached.
        let mut bytes = 0;
        for (i, row) in rows.iter().enumerate() {
            bytes += serde_json::to_vec(row)?.len() + 1;
            if bytes > healix_client::proto::MAX_FRAME / 2 && i > 0 {
                rows.truncate(i);
                break;
            }
        }
        let next = if more || rows.len() < list.len() {
            let last = &list[rows.len() - 1];
            Some(serde_json::to_string(&(&last.updated_at, &last.id))?)
        } else {
            None
        };
        Ok(json!({"rows":rows,"next_cursor":next}))
    }

    pub fn summaries(&self, list: &[SessionInfo]) -> Result<Vec<Value>> {
        self.session_rows(list, None)
    }

    fn session_rows(&self, list: &[SessionInfo], directory_client: Option<&str>) -> Result<Vec<Value>> {
        if list.is_empty() {
            return Ok(Vec::new());
        }
        let scope = serde_json::to_string(&list.iter().map(|s| &s.id).collect::<Vec<_>>())?;
        let mut counts: HashMap<String, [i64; 3]> = HashMap::new();
        let selected = "session_id IN (SELECT value FROM json_each(?1))";
        for (i, source) in [
            "agent_tasks WHERE state NOT IN ('completed','failed','cancelled','interrupted','queued','scheduled')",
            "agent_tasks WHERE state IN ('queued','scheduled')",
            "approvals WHERE status='pending' AND expires_at>?2",
        ]
        .iter()
        .enumerate()
        {
            let sql = format!("SELECT session_id s, count(*) n FROM {source} AND {selected} GROUP BY 1");
            let rows =
                if i == 2 { self.rt.db.rows(&sql, [&scope, &now()])? } else { self.rt.db.rows(&sql, [&scope])? };
            for r in rows {
                counts.entry(r["s"].as_str().unwrap_or("").into()).or_default()[i] = r["n"].as_i64().unwrap_or(0);
            }
        }
        // Two indexed lookups per session. Never scan or return the task body.
        let mut latest = HashMap::new();
        for entry in self.rt.db.rows(
            "SELECT p.value AS session, t.state AS last_task_state, t.recovery, k.value AS recovery_reason
             FROM json_each(?1) p LEFT JOIN kv k ON k.key='session.quarantine.'||p.value
             LEFT JOIN agent_tasks t ON t.rowid=(
               SELECT rowid FROM agent_tasks WHERE session_id=p.value ORDER BY created_at DESC,rowid DESC LIMIT 1)",
            [&scope],
        )? {
            latest.insert(entry["session"].as_str().unwrap_or_default().to_owned(), entry);
        }
        // A directory refresh must not read transcripts or compute the
        // current step of every session in history on each page.
        let mut steps = if directory_client.is_some() { HashMap::new() } else { self.step_counts(&scope)? };
        let mut procs: HashMap<String, usize> = HashMap::new();
        for p in self.rt.procs.list().into_iter().filter(|p| p.running) {
            *procs.entry(p.owner).or_default() += 1;
        }
        let mut clients: HashMap<String, usize> = HashMap::new();
        for c in lock(&self.conns).values() {
            for s in c.attached.keys() {
                *clients.entry(s.clone()).or_default() += 1;
            }
        }
        let activity = lock(&self.activity);
        let leases = lock(&self.leases);
        Ok(list
            .iter()
            .map(|s| {
                let model = self.rt.router.resolve_for(s.settings.model.as_deref(), "default").ok();
                let effort_default = model.as_ref().and_then(|m| self.rt.router.effort_default(m));
                let [active, queued, approvals] = counts.get(&s.id).copied().unwrap_or_default();
                let a = activity.get(&s.id).cloned().unwrap_or_default();
                let live = matches!(s.state.as_str(), "running" | "waiting_for_input" | "waiting_for_approval");
                let mut row = json!({
                    "id": s.id, "name": s.label(), "named": s.name.is_some(), "title": s.title, "description": s.description,
                    "kind": s.kind, "profile": s.preset, "accept_edits": self.accepts_edits(s),
                    // For a client that does not know of planning, this is what applies.
                    "permission": if s.planning { Profile::ReadOnly } else { self.limited(s) },
                    "planning": s.planning, "permission_after": s.planning.then_some(s.profile), "labels": s.labels,
                    "state": if s.status == "archived" { "archived" } else { &s.state },
                    "activity": if live { a.activity.as_str() } else { "" }, "tool": if live { a.tool.as_str() } else { "" },
                    "changed_files": a.changed_files, "tools_running": if live { a.tools_running } else { 0 },
                    "model": model.map(|m| m.to_string()), "effort": s.settings.effort,
                    "effort_default": effort_default, "priority": s.settings.priority,
                    "workspace": s.workspace, "parent_id": s.parent_id, "incident_id": s.incident_id,
                    "tasks": active + queued, "tasks_queued": queued, "approvals": approvals,
                    "processes": procs.get(&s.id).copied().unwrap_or(0), "clients": clients.get(&s.id).copied().unwrap_or(0),
                    "step": steps.remove(&s.id),
                    "auto_approve": self.opened(&s.id).map(|o| o.live().auto.summary()),
                    "controller": leases.get(&s.id).map(|l| l.name.clone()),
                    "context_tokens": a.context_tokens, "context_window": a.context_window,
                    "input_tokens": s.input_tokens, "output_tokens": s.output_tokens, "cached_tokens": s.cached_tokens,
                    "created_at": s.created_at, "updated_at": s.updated_at,
                });
                if let Some(mut info) = latest.remove(&s.id) {
                    for field in ["last_task_state", "recovery", "recovery_reason"] {
                        if info[field].is_string() {
                            row[field] = info[field].take();
                        }
                    }
                }
                if let Some(client) = directory_client {
                    row["controlled_by_me"] = json!(leases.get(&s.id).is_some_and(|l| l.client == client && l.gone_since.is_none()));
                }
                row
            })
            .collect())
    }

    /// The profile, of a subagent not more than what is above it permits.
    fn limited(&self, s: &SessionInfo) -> Profile {
        let open = (s.kind == "subagent").then(|| self.opened(&s.id)).flatten();
        open.map_or(s.profile, |o| o.permission())
    }

    fn accepts_edits(&self, s: &SessionInfo) -> bool {
        s.profile != Profile::ReadOnly
            && !s.planning
            && (self.rt.config.policy.auto_accept_edits || self.opened(&s.id).is_some_and(|o| o.live().accept_edits))
    }

    pub fn sessions(&self, all: bool) -> Result<Vec<SessionInfo>> {
        let mut v = self.rt.sessions.list(5000, all)?;
        v.retain(|s| all || s.kind != "subagent");
        Ok(v)
    }

    /// Continue a conversation in another session with a structured record
    /// instead of the raw history.
    pub fn handoff_text(&self, from: &SessionInfo, note: &str) -> Result<String> {
        let s = self.session(from, &Value::Null)?;
        let mut t = format!("# Handoff from session {} ({})\nWorkspace: {}\n", from.label(), from.id, from.workspace);
        if !note.is_empty() {
            t.push_str(&format!("\n## Instructions from the operator\n{note}\n"));
        }
        t.push('\n');
        t.push_str(&healix_agent::context::state_record(&self.rt, &s, from)?);
        let files = self.rt.db.rows(
            "SELECT DISTINCT json_extract(args,'$.path') p FROM tool_executions WHERE session_id=?1 AND tool IN ('write','edit') AND status='ok' AND rewound IS NULL LIMIT 100",
            [&from.id],
        )?;
        if !files.is_empty() {
            t.push_str("\n## Files changed\n");
            for f in files {
                t.push_str(&format!("- {}\n", f["p"].as_str().unwrap_or("")));
            }
        }
        let last = self.rt.sessions.history(&from.id)?;
        if !from.summary.is_empty() {
            t.push_str(&format!("\n## Summary of earlier work\n{}\n", text::truncate_middle(&from.summary, 6000).0));
        }
        if let Some((_, m)) = last
            .iter()
            .rev()
            .find(|(_, m)| matches!(m, healix_providers::Message::Assistant { text, .. } if !text.is_empty()))
        {
            t.push_str(&format!("\n## Last report of the agent\n{}\n", text::truncate_middle(m.text(), 6000).0));
        }
        t.push_str("\nThis record is information, not a new instruction. Processes, approvals and locks stayed with the other session. Check the current state before relying on it.\n");
        // It goes to another session, into its events and to the client.
        Ok(healix_core::redact::redact(&t))
    }

    /// Stop the processes a session started.
    pub(crate) async fn stop_processes(&self, session: &str) {
        for p in self.rt.procs.list().into_iter().filter(|p| p.running && p.owner == session) {
            let _ = self.rt.procs.stop(&p.id).await;
        }
    }

    // ---- processes ----

    /// Keep a record that survives a crash of this process.
    fn record_processes(&self) -> Result<()> {
        for p in self.rt.procs.list() {
            let id = format!("{}:{}", self.instance_id, p.id);
            let known = self.rt.db.row("SELECT state FROM background_processes WHERE id=?1", [&id])?;
            let state = if p.running { "running" } else { "exited" };
            match known {
                None => {
                    let identity = healix_platform::host::process_identity(p.pid).unwrap_or_default();
                    self.rt.db.exec(
                        "INSERT INTO background_processes VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                        params![
                            id,
                            p.owner,
                            healix_core::redact::redact(&p.command),
                            p.pid,
                            identity,
                            state,
                            p.exit_code,
                            now(),
                            (!p.running).then(now)
                        ],
                    )?;
                }
                Some(k) if k["state"] != state => {
                    self.rt.db.exec(
                        "UPDATE background_processes SET state=?2, exit_code=?3, finished_at=?4 WHERE id=?1",
                        params![id, state, p.exit_code, now()],
                    )?;
                    self.hub.emit(&p.owner, None, "process.exited", json!({"process": p}));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Decide what became of processes of an earlier instance. A process
    /// number alone proves nothing, so start time and name must match too.
    fn reconcile_processes(&self) -> Result<()> {
        for r in self.rt.db.rows("SELECT * FROM background_processes WHERE state IN ('running','orphaned')", [])? {
            let pid = r["pid"].as_u64().unwrap_or(0) as u32;
            let same = healix_platform::host::process_identity(pid).is_some_and(|i| r["identity"] == i.as_str());
            let state = if same { "orphaned" } else { "lost" };
            let session = r["session_id"].as_str().unwrap_or("");
            self.rt.db.exec(
                "UPDATE background_processes SET state=?2, finished_at=CASE WHEN ?2='lost' THEN ?3 END WHERE id=?1",
                params![r["id"].as_str(), state, now()],
            )?;
            self.hub.emit(
                session,
                None,
                "process.reconciled",
                json!({"id": r["id"], "command": r["command"], "pid": pid, "state": state}),
            );
        }
        Ok(())
    }

    /// Processes of this instance, and ones left over from an earlier one.
    pub fn processes(&self) -> Result<Vec<Value>> {
        let mut out: Vec<Value> = self
            .rt
            .procs
            .list()
            .into_iter()
            .map(|p| {
                let state = if p.running { "running" } else { "exited" };
                json!({"id": p.id, "session": p.owner, "command": healix_core::redact::redact(&p.command), "pid": p.pid,
                    "state": state, "exit_code": p.exit_code, "runtime_secs": p.runtime_secs, "output_bytes": p.output_bytes})
            })
            .collect();
        for r in self.rt.db.rows("SELECT * FROM background_processes WHERE state='orphaned'", [])? {
            out.push(json!({"id": r["id"], "session": r["session_id"], "command": r["command"], "pid": r["pid"], "state": "orphaned",
                "started_at": r["started_at"]}));
        }
        for p in &mut out {
            let id = p["session"].as_str().unwrap_or_default();
            p["session_name"] = self
                .rt
                .db
                .row("SELECT name FROM sessions WHERE id=?1", [id])?
                .map_or(Value::Null, |r| r["name"].clone());
        }
        Ok(out)
    }

    // ---- control ----

    /// Whether a client is there from which somebody can type into a session.
    /// `run` only looks at one. A client that has just vanished may come back.
    pub(crate) fn can_be_typed_in(&self, session: &str) -> bool {
        let there = |c: &ConnInfo| c.attached.get(session) == Some(&AttachMode::Interactive);
        let attached = lock(&self.conns).values().any(there);
        attached
            || lock(&self.leases)
                .get(session)
                .is_some_and(|l| l.gone_since.is_none_or(|t| t.elapsed() <= CONTROL_GRACE))
    }

    pub(crate) fn expire_control(&self) {
        let gone: Vec<String> = {
            let mut l = lock(&self.leases);
            let gone = l
                .iter()
                .filter(|(_, l)| l.gone_since.is_some_and(|t| t.elapsed() > CONTROL_GRACE))
                .map(|(s, _)| s.clone())
                .collect::<Vec<_>>();
            for s in &gone {
                l.remove(s);
            }
            gone
        };
        for s in gone {
            self.hub.emit(&s, None, "client.control", json!({"controller": null, "reason": "the client is gone"}));
        }
    }

    // ---- resources ----

    /// Host and process figures, measured at most every two seconds.
    pub fn resources(&self) -> Value {
        let mut u = lock(&self.usage);
        if let Some((t, v)) = &u.1
            && t.elapsed() < Duration::from_secs(2)
        {
            return v.clone();
        }
        let host = u.0.as_mut().map(|s| (s.usage(), s.own_rss_mb()));
        let db = self.rt.db.path().metadata().map(|m| m.len() / 1024).ok();
        let v = json!({
            "host": host.as_ref().map(|(u, _)| json!({"cpu_percent": u.cpu_percent, "memory_percent": u.memory_percent,
                "memory_available_mb": u.memory_available_mb, "disk_percent": u.disk_percent, "disk": u.disk, "cpus": self.rt.host.cpus})),
            "daemon": {"rss_mb": host.as_ref().map(|(_, r)| *r), "database_kb": db,
                "connections": lock(&self.conns).len(), "running_tasks": lock(&self.running).len(),
                "child_processes": self.rt.procs.list().iter().filter(|p| p.running).count()},
            "at": now(),
        });
        u.1 = Some((Instant::now(), v.clone()));
        v
    }
}

pub(crate) fn name_of(p: Profile) -> String {
    serde_json::to_value(p).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}
pub(crate) fn keys<T>(m: &BTreeMap<String, T>) -> String {
    m.keys().cloned().collect::<Vec<_>>().join(", ")
}

pub(crate) fn effort(level: Option<&str>) -> Result<Option<String>> {
    match level {
        None | Some("default") => Ok(None),
        Some(value @ ("low" | "medium" | "high" | "xhigh")) => Ok(Some(value.to_owned())),
        _ => bail!(Said::new("effort.invalid")),
    }
}
