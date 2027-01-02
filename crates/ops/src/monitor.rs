//! Persistent monitors: when to look, and what a result means.
use crate::check::{Check, Outcome, WebSocket, websocket};
use crate::{Maker, Ops, Prompt, incident, lock, notify, text};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use futures::{SinkExt, StreamExt};
use healix_agent::sandbox::Origin;
use healix_core::i18n::Said;
use healix_core::{fmt_time, new_id, now, parse_time, redact::redact, text as tx};
use healix_platform::ExecSpec;
use healix_storage::rusqlite::{Connection, params};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Lines waiting to be judged; more are counted and dropped.
const QUEUE: usize = 1000;
const MAX_LINE: usize = 4096;
/// Different events one monitor may raise per minute before they are summed up.
const MAX_PER_MINUTE: usize = 20;
/// Failures of the check itself before somebody is told, and the hours after
/// which it is said again while that lasts.
const BROKEN_LIMIT: u64 = 3;
const BROKEN_AGAIN: [i64; 4] = [1, 4, 12, 24];
/// A connection without any news for this long is asked whether it still exists.
const QUIET: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnEvent {
    Record,
    #[default]
    Notify,
    Incident,
    /// Open an incident and let the agent look into it.
    Investigate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub check: Check,
    #[serde(default)]
    pub interval_secs: u64,
    #[serde(default = "n30")]
    pub timeout_secs: u64,
    /// Regular expression of lines that count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<String>,
    /// Failures in a row before it counts as a problem.
    #[serde(default = "n2")]
    pub failures: u32,
    #[serde(default = "p2")]
    pub severity: String,
    /// Time during which the same event is only counted.
    #[serde(default = "n300")]
    pub cooldown_secs: u64,
    #[serde(default)]
    pub on_event: OnEvent,
    /// For a new investigation requested by an operator, separate from the check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub investigation_cwd: Option<String>,
    /// Remediation action to run when a problem begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediate: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub service: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u64>,
    /// Monitors run until removed unless this is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session: Option<String>,
    /// What the sandbox of its commands depends on, kept here because the
    /// session and its project may be gone or changed when it runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox: bool,
    /// What the session that made it was allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<Maker>,
}
fn n2() -> u32 {
    2
}
fn n30() -> u64 {
    30
}
fn n300() -> u64 {
    300
}
fn p2() -> String {
    "P2".into()
}

impl Spec {
    pub fn parse(v: &Value) -> Result<Self> {
        let mut s: Self = serde_json::from_value(v.clone()).context(Said::new("e.monitor_definition"))?;
        if s.name.trim().is_empty() || s.name.len() > 100 || s.name.chars().any(char::is_control) {
            bail!(Said::new("e.the_monitor_needs_a_short_name"));
        }
        s.check.validate()?;
        if s.interval_secs == 0 {
            s.interval_secs = s.check.default_interval();
        }
        s.timeout_secs = s.timeout_secs.clamp(1, 3600);
        s.failures = s.failures.max(1);
        if healix_core::config::parse_severity(&s.severity).is_none() {
            bail!(Said::new("e.severity_must_be_p0_to_p4"));
        }
        for f in [&s.filter, &s.exclude].into_iter().flatten() {
            Regex::new(f)
                .with_context(|| Said::new("e.invalid_regular_expression").with("pattern", format!("{:?}", f)))?;
        }
        if s.expires_at.as_ref().is_some_and(|t| parse_time(t).is_none()) {
            bail!(Said::new("e.expires_at_must_be_a_time_such"));
        }
        Ok(s)
    }
    /// The agent may not send stored secrets to an address of its choice.
    fn no_secrets(&self) -> Result<()> {
        if self.restricted() && matches!(&self.check, Check::Http { headers, .. } if !headers.is_empty()) {
            bail!(Said::new("e.only_an_operator_can_create_a_monitor"));
        }
        Ok(())
    }
    fn restricted(&self) -> bool {
        self.created_by.starts_with("agent:")
    }
}

pub struct Worker {
    revision: i64,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Worker {
    async fn end(self) {
        self.stop.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(10), self.task).await;
    }
}

/// Which lines count.
pub struct Lines {
    filter: Option<Regex>,
    exclude: Option<Regex>,
}
impl Lines {
    pub fn new(s: &Spec) -> Result<Self> {
        let re = |o: &Option<String>| o.as_ref().map(|f| Regex::new(f)).transpose();
        Ok(Self { filter: re(&s.filter)?, exclude: re(&s.exclude)? })
    }
    pub fn takes(&self, l: &str) -> bool {
        !l.trim().is_empty()
            && self.filter.as_ref().is_none_or(|f| f.is_match(l))
            && !self.exclude.as_ref().is_some_and(|f| f.is_match(l))
    }
}

/// The same for events that differ only in numbers, times and identifiers.
pub fn fingerprint(monitor: &str, message: &str) -> String {
    static VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b[0-9a-f]{8}-[0-9a-f-]{27}\b|\b0x[0-9a-f]+\b|\b[0-9a-f]{12,}\b|\d+").expect("static pattern")
    });
    let m = VARIABLE.replace_all(message.trim(), "#");
    healix_core::sha256_hex(format!("{monitor}\0{m}"))[..16].to_string()
}

/// Running state of one worker.
struct Watch {
    id: String,
    spec: Spec,
    lines: Lines,
    state: Value,
    /// Times of recent distinct events.
    recent: VecDeque<Instant>,
    /// Good looks in a row since the start, until it is certain that no
    /// incident of before is left open.
    calm: Option<u32>,
    /// The listing of a file monitor differs from what is stored.
    files_changed: bool,
}

/// When to look next. The clock of the computer counts, also while it sleeps.
struct Rhythm {
    every: chrono::Duration,
    next: DateTime<Utc>,
}
impl Rhythm {
    /// How long to sleep before asking again, or nothing if it is time.
    fn wait(&mut self, now: DateTime<Utc>) -> Option<Duration> {
        // The clock was set back.
        self.next = self.next.min(now + self.every + chrono::Duration::seconds(1));
        // A timer does not count the time that a computer sleeps.
        (self.next - now).to_std().ok().filter(|d| !d.is_zero()).map(|d| d.min(Duration::from_secs(30)))
    }
    fn looked(&mut self, began: DateTime<Utc>, now: DateTime<Utc>) {
        // What was missed is not made up for, and a slow check delays the next
        // one instead of piling up.
        let on_time = began - self.next < chrono::Duration::seconds(1);
        let from = if on_time { self.next } else { began };
        self.next = (from + self.every).max(now + chrono::Duration::milliseconds(100));
    }
}

/// An event that was recorded and has to be acted on.
struct Event {
    id: String,
    kind: String,
    message: String,
    print: String,
}

/// A finite pass through the partial index on pending events. A failed
/// row stays eligible on the next pass, even under a steady stream of arrivals.
#[derive(Default)]
struct Replay {
    after: i64,
    through: i64,
}

impl Watch {
    fn saved_state(&mut self) -> String {
        let files = self.state.as_object_mut().and_then(|s| s.remove("files"));
        let state = self.state.to_string();
        if let Some(f) = files {
            self.state["files"] = f;
        }
        state
    }
    /// Record an event. Known ones within the cooldown are only counted.
    fn note(&mut self, c: &Connection, kind: &str, message: &str, print: Option<String>) -> Result<Option<Event>> {
        let print = print.unwrap_or_else(|| fingerprint(&self.spec.name, message));
        let since = fmt_time(chrono::Utc::now() - chrono::Duration::seconds(self.spec.cooldown_secs as i64));
        let n = c.execute(
            "UPDATE events SET count=count+1, updated_at=?4, message=?5 WHERE id=(SELECT id FROM events WHERE monitor=?1 AND fingerprint=?2 AND created_at>?3 AND kind<>'recovery' ORDER BY created_at DESC LIMIT 1)",
            params![self.spec.name, print, since, now(), message],
        )?;
        if n > 0 {
            return Ok(None);
        }
        // A flood of different events must not bury the first ones.
        while self.recent.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            self.recent.pop_front();
        }
        if kind == "line" && self.recent.len() >= MAX_PER_MINUTE {
            // Kept with the monitor: how many is known also after a restart.
            for k in ["summed_up", "summed_up_total"] {
                self.state[k] = json!(self.state[k].as_u64().unwrap_or(0) + 1);
            }
            return Ok(None);
        }
        self.recent.push_back(Instant::now());
        let id = new_id("evt");
        self.state["last_event_at"] = json!(now());
        c.execute(
            "INSERT INTO events(id,monitor_id,monitor,kind,severity,message,fingerprint,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)",
            params![id, self.id, self.spec.name, kind, self.spec.severity, message, print, now()],
        )?;
        Ok(Some(Event { id, kind: kind.into(), message: message.into(), print }))
    }
}

impl Ops {
    fn spec_of(row: &Value) -> Result<Spec> {
        Ok(serde_json::from_value(row["spec"].clone())?)
    }

    fn summary(&self, row: &Value) -> Value {
        let state = row["state"].clone();
        let enabled = row["enabled"] == 1;
        let spec = match Self::spec_of(row) {
            Ok(s) => s,
            Err(e) => {
                return json!({"id": row["id"], "name": row["name"], "enabled": enabled, "health": "error", "last_error": e.to_string(), "state": state});
            }
        };
        let mut brief = state.clone();
        for k in ["files", "log", "output"] {
            brief.as_object_mut().map(|o| o.remove(k));
        }
        let investigation_cwd = (spec.on_event == OnEvent::Investigate).then(|| {
            spec.maker
                .as_ref()
                .map(|m| m.workspace.clone())
                .or_else(|| spec.investigation_cwd.as_ref().map(PathBuf::from))
                .or_else(healix_core::settings::session_home)
        });
        json!({
            "investigation_cwd": investigation_cwd,
            "id": row["id"], "name": row["name"], "enabled": enabled, "type": spec.check.kind(), "target": tx::fit(&spec.check.target(), 200),
            "description": spec.description, "health": health(&spec, enabled, &state), "interval_secs": spec.interval_secs, "severity": spec.severity,
            "service": spec.service, "on_event": spec.on_event, "remediate": spec.remediate, "cooldown_secs": spec.cooldown_secs,
            "last_run_at": state["last_check_at"], "last_event_at": state["last_event_at"], "last_error": state["last_error"],
            "summary": state["message"], "restarts": state["restarts"], "failures": state["failing"], "runs": state["runs"],
            "expires_at": spec.expires_at, "owner_session": spec.owner_session, "state": brief,
        })
    }

    pub fn monitors(&self) -> Result<Vec<Value>> {
        Ok(self.rt.db.rows("SELECT * FROM monitors ORDER BY name", [])?.iter().map(|r| self.summary(r)).collect())
    }
    pub fn monitor(&self, key: &str) -> Result<Value> {
        let row = self.find("monitors", key)?;
        let mut v = self.summary(&row);
        v["spec"] = row["spec"].clone();
        v["created_at"] = row["created_at"].clone();
        let state = row["state"].clone();
        v["output"] = state["output"].clone();
        Ok(v)
    }
    pub fn monitor_events(&self, key: &str, limit: usize) -> Result<Vec<Value>> {
        // Events outlive their monitor.
        let name = self.find("monitors", key).map_or(key.to_string(), |r| text(&r, "name").into());
        self.rt.db.rows(
            "SELECT id,kind,severity,message,count,handled,created_at,updated_at FROM events WHERE monitor=?1 ORDER BY created_at DESC LIMIT ?2",
            params![name, limit as i64],
        )
    }

    pub fn create_monitor(&self, spec: &Value, by: &str, session: Option<&str>) -> Result<Value> {
        self.create_monitor_as(spec, by, session, None)
    }
    /// `maker`: the session as it is now, if one does this.
    pub(crate) fn create_monitor_as(
        &self,
        spec: &Value,
        by: &str,
        session: Option<&str>,
        maker: Option<Maker>,
    ) -> Result<Value> {
        let mut s = Spec::parse(spec)?;
        s.maker = self.maker(by, maker, None)?;
        s.created_by = by.into();
        s.owner_session = session.map(String::from);
        (s.workspaces, s.sandbox) = (vec![], false);
        self.keep_origin(&mut s, by)?;
        s.no_secrets()?;
        self.known_action(s.remediate.as_deref())?;
        let n = self.rt.db.count("SELECT count(*) FROM monitors", [])?;
        if n >= self.rt.config.limits.max_monitors as i64 {
            bail!(Said::new("e.there_are_already_monitors_the_limit_is").with("count", n));
        }
        if self.rt.db.count("SELECT count(*) FROM monitors WHERE name=?1", [&s.name])? > 0 {
            bail!(Said::new("e.there_is_already_a_monitor_named").with("name", format!("{:?}", s.name)));
        }
        let id = new_id("mon");
        self.rt.db.exec(
            "INSERT INTO monitors(id,name,spec,created_at,updated_at) VALUES(?1,?2,?3,?4,?4)",
            params![id, s.name, serde_json::to_string(&s)?, now()],
        )?;
        self.monitor_changed(&id, "monitor.created", by, "monitor.create")
    }

    /// For what the agent made: under which conditions its commands run.
    fn origin(&self, s: &Spec) -> Result<Option<Origin>> {
        if !s.restricted() {
            return Ok(None);
        }
        let mut o = Origin { workspaces: s.workspaces.clone(), sandbox: s.sandbox };
        if o.workspaces.is_empty() {
            // Made before this was kept. If the session is gone too, the
            // person's own settings are all that is known.
            o.workspaces.extend(self.workspace_of(&s.created_by)?);
        }
        Ok(Some(o))
    }

    /// Where its commands run if it names no directory. That of an agent never
    /// runs between the files of this program.
    fn dir(&self, s: &Spec) -> Result<PathBuf> {
        let work = s.maker.as_ref().map(|m| m.workspace.clone());
        Ok(match (work, self.origin(s)?) {
            (Some(w), _) => w,
            (None, Some(o)) => o.workspaces.first().cloned().unwrap_or_else(std::env::temp_dir),
            (None, None) => self.rt.paths.data_dir.clone(),
        })
    }

    /// Note where the agent works that defines this monitor.
    fn keep_origin(&self, s: &mut Spec, by: &str) -> Result<()> {
        // An agent cannot nominate the workspace of an investigation.
        if by.starts_with("agent:") {
            s.investigation_cwd = None;
        }
        if let (Some(m), true) = (&s.maker, by.starts_with("agent:")) {
            use Check::*;
            let (tools, what): (&[&str], _) = match &s.check {
                Command { .. } | Stream { .. } => (&["exec", "shell", "process_start", "terminal"], "commands"),
                Http { .. } | Tcp { .. } | Websocket { .. } => (&["web_fetch", "http_request"], "network"),
                File { .. } | Log { .. } => (&["read", "grep"], "files"),
                Process { .. } | Resources { .. } | Agent { .. } => (&[], ""),
            };
            if !tools.is_empty() && !m.may_use(&self.rt, tools) {
                bail!(Said::new("e.session_has_no_tool").with("what", what));
            }
            // What follows an event is no way around it either.
            for (follows, tool, what) in [
                (s.remediate.is_some(), "remediate", "remediation"),
                (s.on_event == OnEvent::Investigate, "incident_update", "incidents"),
            ] {
                if follows && !m.may_use(&self.rt, &[tool]) {
                    bail!(Said::new("e.session_has_no_tool").with("what", what));
                }
            }
            match &mut s.check {
                Command { cwd, .. } | Stream { cwd, .. } => *cwd = m.dir(cwd),
                Agent { cwd, .. } => *cwd = m.dir(cwd),
                _ => {}
            }
        }
        let Some(work) = self.workspace_of(by)? else { return Ok(()) };
        if let Check::Agent { cwd, .. } = &mut s.check {
            *cwd = self.inside(&work, std::mem::take(cwd))?;
        }
        // Only with a sandbox: earlier versions do not know these fields.
        s.sandbox |= self.limited(&work);
        if s.sandbox && !s.workspaces.contains(&work) {
            s.workspaces.push(work);
        }
        Ok(())
    }

    pub fn update_monitor(&self, key: &str, spec: &Value, by: &str) -> Result<Value> {
        self.update_monitor_as(key, spec, by, None)
    }
    pub(crate) fn update_monitor_as(&self, key: &str, spec: &Value, by: &str, maker: Option<Maker>) -> Result<Value> {
        let row = self.find("monitors", key)?;
        let old = Self::spec_of(&row)?;
        let mut s = Spec::parse(&self.merged(&old, spec, by)?)?;
        // An edit by the agent also puts the monitor under the agent's rules.
        s.created_by = if by.starts_with("agent:") { by.into() } else { old.created_by };
        s.maker = if by.starts_with("agent:") { self.maker(by, maker, old.maker)? } else { old.maker };
        s.owner_session = old.owner_session;
        // An edit by the agent takes nothing away from what applied to it. That
        // of a person says that what applies now is right.
        (s.workspaces, s.sandbox) = (old.workspaces, old.sandbox);
        if !by.starts_with("agent:") {
            s.sandbox = s.workspaces.iter().any(|w| self.limited(w));
            if !s.sandbox {
                s.workspaces.clear();
            }
        }
        self.keep_origin(&mut s, by)?;
        s.no_secrets()?;
        self.known_action(s.remediate.as_deref())?;
        self.rt.db.exec(
            "UPDATE monitors SET name=?2, spec=?3, revision=revision+1, updated_at=?4 WHERE id=?1",
            params![text(&row, "id"), s.name, serde_json::to_string(&s)?, now()],
        )?;
        if s.name != old.name {
            self.monitor_renamed(text(&row, "id"), &old.name, &s.name)?;
        }
        self.monitor_changed(text(&row, "id"), "monitor.updated", by, "monitor.update")
    }

    /// A monitor as it is after a change by `by`.
    fn merged(&self, old: &Spec, change: &Value, by: &str) -> Result<Value> {
        let mut v = serde_json::to_value(old)?;
        for (k, x) in change.as_object().context("spec")? {
            if x.is_null() {
                v.as_object_mut().map(|o| o.remove(k));
            } else {
                v[k.as_str()] = x.clone();
            }
        }
        // What the agent did not change goes on where it ran before, and not
        // where the agent works.
        let runs = matches!(old.check, Check::Command { .. } | Check::Stream { .. } | Check::Agent { .. });
        if by.starts_with("agent:") && change["check"].is_null() && runs {
            let cwd = v["check"]["cwd"].as_str().unwrap_or("");
            let from = match old.check {
                // Without a directory such a session begins at home.
                Check::Agent { .. } => healix_agent::tool::resolve(std::path::Path::new("/"), "~/"),
                _ => self.dir(old)?,
            };
            v["check"]["cwd"] = json!(if cwd.is_empty() { from } else { from.join(cwd) });
        }
        Ok(v)
    }

    /// The same for the one who has to judge it. `None`: there is no such
    /// monitor.
    pub(crate) fn changed_monitor(&self, key: &str, change: &Value, by: &str) -> Option<Value> {
        let old = Self::spec_of(&self.find("monitors", key).ok()?).ok()?;
        self.merged(&old, change, by).ok()
    }

    pub fn enable_monitor(&self, key: &str, on: bool, by: &str) -> Result<Value> {
        let row = self.find("monitors", key)?;
        let id = text(&row, "id");
        self.rt.db.exec(
            "UPDATE monitors SET enabled=?2, revision=revision+1, updated_at=?3,
             state=CASE WHEN ?2 THEN json_remove(state,'$.disabled_because','$.runs','$.firing','$.failing') ELSE state END WHERE id=?1",
            params![id, on, now()],
        )?;
        self.monitor_changed(id, "monitor.updated", by, if on { "monitor.enable" } else { "monitor.disable" })
    }

    pub fn remove_monitor(&self, key: &str, by: &str) -> Result<Value> {
        let row = self.find("monitors", key)?;
        self.rt.db.exec("DELETE FROM monitors WHERE id=?1", [text(&row, "id")])?;
        self.monitor_removed(text(&row, "name"), by)?;
        self.rt.db.audit(by, "monitor.remove", text(&row, "name"), &Value::Null)?;
        self.changed.notify_one();
        let v = json!({"id": row["id"], "name": row["name"]});
        self.emit("monitor.removed", v.clone());
        Ok(v)
    }

    fn monitor_changed(&self, id: &str, event: &str, by: &str, action: &str) -> Result<Value> {
        let v = self.monitor(id)?;
        self.rt.db.audit(by, action, text(&v, "name"), &v["spec"])?;
        self.changed.notify_one();
        self.emit(event, self.summary(&self.find("monitors", id)?));
        Ok(v)
    }

    /// With the listing of a file monitor, which is stored apart.
    fn state_of(&self, row: &Value, spec: &Spec) -> Result<Value> {
        let mut state = row["state"].clone();
        // Earlier versions kept it here.
        if matches!(spec.check, Check::File { .. }) && state["files"].is_null() {
            let r = self.rt.db.row("SELECT listing FROM monitor_files WHERE monitor_id=?1", [text(row, "id")])?;
            if let Some(files) = r.and_then(|r| serde_json::from_str(text(&r, "listing")).ok()) {
                state["files"] = files;
            }
        }
        Ok(state)
    }

    /// Look once, outside the schedule. Changes nothing.
    pub async fn check_now(&self, key: &str) -> Result<Value> {
        let row = self.find("monitors", key)?;
        let spec = Self::spec_of(&row)?;
        if spec.check.continuous() || matches!(spec.check, Check::Agent { .. }) {
            bail!(Said::new("e.a_monitor_cannot_be_checked_on_demand").with("kind", spec.check.kind()));
        }
        let _slot = self.checks.acquire().await?;
        let mut state = self.state_of(&row, &spec)?;
        let start = Instant::now();
        let o = spec
            .check
            .look(
                &self.rt,
                &mut state,
                Duration::from_secs(spec.timeout_secs),
                self.origin(&spec)?.as_ref(),
                &self.dir(&spec)?,
                &self.stop,
            )
            .await;
        let (ok, m) = match judge(&Lines::new(&spec)?, &spec, o, &state) {
            Outcome::Healthy(m) => (json!(true), m),
            Outcome::Problem(m) => (json!(false), m),
            Outcome::Broken(m) => (Value::Null, m),
            Outcome::Lines(l) => (json!(true), format!("{} new events", l.len())),
        };
        Ok(
            json!({"name": spec.name, "ok": ok, "message": redact(&m), "duration_ms": start.elapsed().as_millis() as u64}),
        )
    }

    // ---- engine ----

    /// Keep exactly the enabled monitors running.
    pub(crate) async fn monitor_engine(self: Arc<Self>) -> Result<()> {
        let mut replay = Replay::default();
        let mut next = tokio::time::Instant::now();
        let mut crashes: HashMap<String, (u32, Instant)> = HashMap::new();
        loop {
            if tokio::time::Instant::now() >= next {
                // An investigation that begins in a daemon that ends would be lost.
                let Some(_pass) = self.rt.gate.enter().await else {
                    self.stop.cancelled().await;
                    return Ok(());
                };
                let pause = self.pending_events(&mut replay).await?;
                next = tokio::time::Instant::now() + pause;
            }
            let rows = self.rt.db.rows("SELECT id,name,revision FROM monitors WHERE enabled=1", [])?;
            let wanted: HashSet<&str> = rows.iter().map(|r| text(r, "id")).collect();
            let mut gone = vec![];
            {
                let mut w = lock(&self.workers);
                let ids: Vec<String> = w.keys().filter(|id| !wanted.contains(id.as_str())).cloned().collect();
                gone.extend(ids.iter().filter_map(|id| w.remove(id)));
            }
            for r in &rows {
                let (id, revision) = (text(r, "id"), r["revision"].as_i64().unwrap_or(0));
                let old = {
                    let mut w = lock(&self.workers);
                    match w.get(id) {
                        Some(x) if x.revision == revision && !x.task.is_finished() => continue,
                        Some(x) if x.revision == revision => {
                            // Ended by itself, which only a defect does.
                            let c = crashes.entry(id.into()).or_insert((0, Instant::now()));
                            let wait = Duration::from_secs(1 << c.0.min(9));
                            if c.1.elapsed() < wait {
                                continue;
                            }
                            *c = (c.0 + 1, Instant::now());
                            tracing::error!(monitor = text(r, "name"), "worker ended; starting it again");
                        }
                        _ => {}
                    }
                    w.remove(id)
                };
                // It must have ended before the next one reads the state.
                if let Some(w) = old {
                    w.end().await;
                }
                let Some(row) = self.rt.db.row("SELECT * FROM monitors WHERE id=?1", [id])? else { continue };
                let stop = self.stop.child_token();
                let task = tokio::spawn(self.clone().watch(row, stop.clone()));
                lock(&self.workers).insert(id.into(), Worker { revision, stop, task });
            }
            for w in gone {
                w.end().await;
            }
            tokio::select! {
                _ = self.stop.cancelled() => return Ok(()),
                _ = self.changed.notified() => {}
                // Changes by other processes and ended workers.
                _ = tokio::time::sleep_until(next) => {}
            }
        }
    }

    async fn watch(self: Arc<Self>, row: Value, stop: CancellationToken) {
        let spec = match Self::spec_of(&row) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(monitor = text(&row, "name"), "{e:#}");
                stop.cancelled().await;
                return;
            }
        };
        let (lines, state) = match Lines::new(&spec).and_then(|l| Ok((l, self.state_of(&row, &spec)?))) {
            Ok(l) => l,
            Err(e) => return tracing::error!(monitor = spec.name, "{e:#}"),
        };
        let files_changed = row["state"].get("files").is_some();
        let id = text(&row, "id").into();
        let mut w = Watch { id, spec, lines, state, recent: VecDeque::new(), calm: Some(0), files_changed };
        w.state["started_at"] = json!(now());
        let r =
            if w.spec.check.continuous() { self.follow(&mut w, &stop).await } else { self.poll(&mut w, &stop).await };
        if let Err(e) = r {
            tracing::error!(monitor = w.spec.name, "{e:#}");
        }
    }

    /// Whether the monitor may go on, disabling it if its time is over.
    fn may_run(&self, w: &Watch) -> Result<bool> {
        let why = if w.spec.expires_at.as_deref().and_then(parse_time).is_some_and(|t| t <= Utc::now()) {
            "expired"
        } else if w.spec.max_runs.is_some_and(|m| w.state["runs"].as_u64().unwrap_or(0) >= m) {
            "max_runs reached"
        } else {
            return Ok(true);
        };
        self.rt.db.exec(
            "UPDATE monitors SET enabled=0, state=json_set(state,'$.disabled_because',?2), updated_at=?3 WHERE id=?1",
            params![w.id, why, now()],
        )?;
        self.rt.db.audit("daemon", "monitor.disable", &w.spec.name, &json!({"reason": why}))?;
        self.changed.notify_one();
        self.emit("monitor.updated", self.summary(&self.find("monitors", &w.id)?));
        Ok(false)
    }

    async fn poll(&self, w: &mut Watch, stop: &CancellationToken) -> Result<()> {
        let every = Duration::from_secs(w.spec.interval_secs.min(10 * 365 * 24 * 3600));
        // Continue the rhythm from before a restart, and spread out new ones.
        let last = w.state["last_check_at"].as_str().and_then(parse_time);
        let spread =
            Duration::from_millis(u64::from_str_radix(&healix_core::sha256_hex(&w.id)[..4], 16).unwrap_or(0) % 1000);
        let since = last.and_then(|t| (Utc::now() - t).to_std().ok()).unwrap_or(every);
        let first = every.saturating_sub(since).min(every) + spread.min(every / 10);
        let mut rhythm =
            Rhythm { every: chrono::Duration::from_std(every)?, next: Utc::now() + chrono::Duration::from_std(first)? };
        loop {
            while let Some(d) = rhythm.wait(Utc::now()) {
                tokio::select! { _ = stop.cancelled() => return Ok(()), _ = tokio::time::sleep(d) => {} }
            }
            let Some(_pass) = self.rt.gate.enter().await else {
                stop.cancelled().await;
                return Ok(());
            };
            let began = Utc::now();
            if !self.may_run(w)? {
                return Ok(());
            }
            let limit = Duration::from_secs(w.spec.timeout_secs);
            let o = if let Check::Agent { prompt, cwd } = &w.spec.check {
                // A deferred check is neither a failure nor a recovery.
                if self.disk_critical() {
                    rhythm.looked(began, Utc::now());
                    continue;
                }
                let (p, c) = (prompt.clone(), cwd.clone());
                tokio::select! { o = self.ask_agent(w, &p, &c) => o, _ = stop.cancelled() => return Ok(()) }
            } else {
                let _slot = tokio::select! { s = self.checks.acquire() => s?, _ = stop.cancelled() => return Ok(()) };
                w.spec
                    .check
                    .look(&self.rt, &mut w.state, limit, self.origin(&w.spec)?.as_ref(), &self.dir(&w.spec)?, stop)
                    .await
            };
            if stop.is_cancelled() {
                return Ok(());
            }
            w.files_changed |= matches!(&w.spec.check, Check::File { .. }) && {
                let stored = w.state["listed"] == true;
                matches!(&o, Outcome::Lines(l) if !stored || !l.is_empty())
            };
            let o = judge(&w.lines, &w.spec, o, &w.state);
            self.record(w, o).await?;
            rhythm.looked(began, Utc::now());
        }
    }

    async fn ask_agent(&self, w: &Watch, prompt: &str, cwd: &str) -> Outcome {
        let r = async {
            let host = self.host()?;
            if host.busy() {
                bail!(Said::new("e.the_daemon_is_busy"));
            }
            let within = self.origin(&w.spec)?.map_or(Ok(None), |o| self.place(&o))?;
            if let Some(work) = &within {
                crate::same(work, &healix_agent::tool::resolve(work, cwd))?;
            }
            let t = host
                .prompt(Prompt {
                    within,
                    maker: w.spec.maker.clone(),
                    key: format!("{}-{}", w.id, Utc::now().timestamp()),
                    name: format!("monitor: {}", w.spec.name),
                    cwd: Some(cwd.to_string()).filter(|c| !c.is_empty()),
                    text: format!(
                        "{prompt}\n\nOnly observe; change nothing. End your answer with one line: `HEALTHY` if everything is as it should be, \
                         or `PROBLEM: <one sentence>` if not."
                    ),
                    origin: format!("monitor:{}", w.spec.name),
                    timeout_secs: Some(w.spec.timeout_secs.max(300)),
                    ..Default::default()
                })
                .await?;
            let t = host.wait(text(&t, "id")).await?;
            if t["state"] != "completed" {
                bail!(Said::new("e.the_task_ended").with("state", text(&t, "state")).with("error", text(&t, "error")));
            }
            Ok(verdict(text(&t, "result")))
        };
        r.await.unwrap_or_else(|e| Outcome::Broken(format!("{e:#}")))
    }

    async fn follow(&self, w: &mut Watch, stop: &CancellationToken) -> Result<()> {
        // What it would say meanwhile is lost if the daemon ends, so this is
        // in progress all the time.
        let Some(_pass) = self.rt.gate.enter().await else {
            stop.cancelled().await;
            return Ok(());
        };
        let mut wait = Duration::from_secs(1);
        while self.may_run(w)? {
            let started = Instant::now();
            let why = tokio::select! {
                r = self.stream(w) => match r { Ok(m) => m, Err(e) => format!("{e:#}") },
                _ = stop.cancelled() => return Ok(()),
            };
            w.state["restarts"] = json!(w.state["restarts"].as_u64().unwrap_or(0) + 1);
            if started.elapsed() > Duration::from_secs(300) {
                wait = Duration::from_secs(1);
                w.state["broken"] = json!(0);
            }
            self.record(w, Outcome::Broken(why)).await?;
            tokio::select! { _ = tokio::time::sleep(wait) => {}, _ = stop.cancelled() => return Ok(()) }
            wait = (wait * 2).min(Duration::from_secs(300));
        }
        Ok(())
    }

    /// Feed lines until the source ends. Returns why it ended.
    async fn stream(&self, w: &mut Watch) -> Result<String> {
        let (tx, mut rx) = mpsc::channel::<String>(QUEUE);
        let dropped = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut silent = 0;
        let source: std::pin::Pin<Box<dyn Future<Output = Result<String>> + Send>> = match w.spec.check.clone() {
            Check::Stream { command, silent_secs, cwd } => {
                silent = silent_secs;
                let mut spec = self.rt.limit(ExecSpec::from_argv(&command)?, &self.dir(&w.spec)?.join(cwd), None);
                if let Some(o) = self.origin(&w.spec)? {
                    spec = self.rt.confine_later(spec, &o)?;
                }
                let mut p = spec.spawn()?;
                let (out, err) = (p.child.stdout.take(), p.child.stderr.take());
                for s in [out.map(|s| Box::new(s) as Reader), err.map(|s| Box::new(s) as Reader)].into_iter().flatten()
                {
                    tokio::spawn(read_lines(s, tx.clone(), dropped.clone()));
                }
                Box::pin(async move {
                    let s = p.child.wait().await?;
                    p.terminate().await;
                    Ok(format!("the program ended ({s})"))
                })
            }
            Check::Websocket { url, send, .. } => {
                let tx = tx.clone();
                let rules = w.spec.restricted().then(|| self.rt.clone());
                Box::pin(
                    async move { listen(websocket(&url, send.as_deref(), rules.as_deref()).await?, QUIET, tx).await },
                )
            }
            _ => bail!(Said::new("e.not_a_stream")),
        };
        drop(tx);
        let mut source = source;
        let mut ended = None;
        w.state["connected_at"] = json!(now());
        w.state["last_check_at"] = json!(now());
        w.state["message"] = json!("listening");
        self.store(w, true)?;
        let quiet = if silent > 0 { Duration::from_secs(silent) } else { Duration::from_secs(60) };
        let mut buf = vec![];
        loop {
            tokio::select! {
                n = rx.recv_many(&mut buf, 200) => {
                    if n == 0 {
                        // All output was read.
                        return match ended { Some(e) => Ok(e), None => source.await };
                    }
                    let lost = dropped.swap(0, std::sync::atomic::Ordering::Relaxed);
                    if lost > 0 {
                        tracing::warn!(monitor = w.spec.name, lost, "lines dropped");
                        w.state["dropped"] = json!(w.state["dropped"].as_u64().unwrap_or(0) + lost);
                    }
                    let l = buf.drain(..).filter(|l| w.lines.takes(l)).collect();
                    w.state["broken"] = json!(0);
                    self.record(w, Outcome::Lines(l)).await?;
                    // Gather what comes at the same time into one step.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                r = &mut source, if ended.is_none() => ended = Some(r?),
                _ = tokio::time::sleep(quiet) => {
                    if silent > 0 {
                        bail!(Said::new("e.no_output_for_s").with("silent", silent));
                    }
                    // Alive without news.
                    w.state["last_check_at"] = json!(now());
                    self.store(w, false)?;
                }
            }
        }
    }

    // ---- judgement ----

    async fn record(&self, w: &mut Watch, o: Outcome) -> Result<()> {
        let num = |s: &Value, k: &str| s[k].as_u64().unwrap_or(0);
        let before = health(&w.spec, true, &w.state);
        w.state["last_check_at"] = json!(now());
        w.state["runs"] = json!(num(&w.state, "runs") + 1);
        let firing = w.state["firing"] == true;
        if !matches!(o, Outcome::Broken(_)) {
            w.state.as_object_mut().map(|s| s.remove("broken_told"));
        }
        if !matches!(o, Outcome::Healthy(_)) {
            w.calm = w.calm.map(|_| 0);
        }
        match o {
            Outcome::Healthy(m) => {
                w.state["broken"] = json!(0);
                w.state["last_error"] = Value::Null;
                w.state["message"] = json!(redact(&tx::fit(&m, 500)));
                w.state["failing"] = json!(0);
                if firing {
                    // As sure of the recovery as of the failure.
                    let n = num(&w.state, "passing") + 1;
                    w.state["passing"] = json!(n);
                    if n >= u64::from(w.spec.failures) {
                        w.state["firing"] = json!(false);
                        self.store(w, true)?;
                        self.recovered(w, &m)?;
                        w.calm = None;
                    }
                } else if let Some(n) = w.calm {
                    // An incident may be left from before: the monitor was
                    // switched off and on, or the daemon ended half way.
                    w.calm = Some(n + 1);
                    if n + 1 >= w.spec.failures {
                        w.state["firing"] = json!(false);
                        self.store(w, false)?;
                        let left = "SELECT count(*) FROM incidents WHERE monitor=?1 AND status<>'resolved'";
                        if self.rt.db.count(left, [&w.spec.name])? > 0 {
                            self.recovered(w, &m)?;
                        }
                        w.calm = None;
                    }
                }
            }
            Outcome::Problem(m) => {
                let m = redact(&tx::fit(&m, 2000));
                w.state["broken"] = json!(0);
                w.state["passing"] = json!(0);
                w.state["last_error"] = Value::Null;
                w.state["message"] = json!(m);
                let n = num(&w.state, "failing") + 1;
                w.state["failing"] = json!(n);
                if n == 1 {
                    w.state["failing_since"] = json!(now());
                }
                if n >= u64::from(w.spec.failures) {
                    w.state["firing"] = json!(true);
                    // Repeated problems are counted; after the cooldown they are told again.
                    self.raise(w, "problem", &[m], Some(fingerprint(&w.spec.name, "problem"))).await?;
                }
            }
            Outcome::Broken(m) => {
                let m = redact(&tx::fit(&m, 2000));
                let n = num(&w.state, "broken") + 1;
                w.state["broken"] = json!(n);
                w.state["last_error"] = json!(m);
                let told = w.state["broken_told"]["times"].as_u64().unwrap_or(0);
                let due = told == 0 || {
                    let pause = BROKEN_AGAIN[(told as usize - 1).min(BROKEN_AGAIN.len() - 1)];
                    let at = w.state["broken_told"]["at"].as_str().and_then(parse_time);
                    at.is_none_or(|t| Utc::now() - t > chrono::Duration::hours(pause))
                };
                if n >= BROKEN_LIMIT && due {
                    // As long as it is blind, what it watches can be in any state.
                    let severity = severity(&w.spec.severity);
                    let warning = notify::Message {
                        severity,
                        title: ("notify.monitor_broken", vec![("monitor", w.spec.name.clone())]),
                        body: m,
                        dedup: format!("broken:{}", w.id),
                        ..Default::default()
                    };
                    let reminder = json!({"times": told + 1, "at": now()});
                    let record = |db: &Connection| {
                        let updated = db.execute(
                            "UPDATE monitors SET state=json_set(state,'$.broken_told',json(?2)) WHERE id=?1",
                            params![w.id, reminder.to_string()],
                        )?;
                        if updated == 0 {
                            return Ok(0);
                        }
                        let sql = "INSERT INTO events(id,monitor_id,monitor,kind,severity,message,fingerprint,
                                   handled,created_at,updated_at) VALUES(?1,?2,?3,'error',?7,?4,?5,'notified',?6,?6)";
                        let print = fingerprint(&w.spec.name, "error");
                        db.execute(sql, params![new_id("evt"), w.id, w.spec.name, warning.body, print, now(), severity])
                    };
                    // On failure the next broken check should try again.
                    match self.enqueue(&warning, Some(&record)) {
                        Ok(()) => w.state["broken_told"] = reminder,
                        Err(e) => {
                            tracing::error!(monitor = w.id, "storing a monitor warning: {}", redact(&format!("{e:#}")))
                        }
                    }
                }
            }
            Outcome::Lines(l) => {
                w.state["broken"] = json!(0);
                w.state["last_error"] = Value::Null;
                let l: Vec<String> = l.iter().map(|l| redact(&tx::fit(&tx::strip_ansi(l), 2000))).collect();
                if let Some(l) = l.last() {
                    w.state["message"] = json!(l);
                }
                self.raise(w, "line", &l, None).await?;
            }
        }
        let changed = before != health(&w.spec, true, &w.state);
        if w.files_changed {
            // After the events, so that none is lost if the daemon ends here.
            let files = w.state["files"].to_string();
            let sql = "INSERT INTO monitor_files SELECT id,?2 FROM monitors WHERE id=?1
                       ON CONFLICT DO UPDATE SET listing=?2";
            self.rt.db.exec(sql, params![w.id, files])?;
            w.state["listed"] = json!(true);
            w.files_changed = false;
        }
        self.store(w, changed)
    }

    fn store(&self, w: &mut Watch, announce: bool) -> Result<()> {
        // Only the current revision owns the state.
        let state = w.saved_state();
        self.rt.db.exec("UPDATE monitors SET state=?2 WHERE id=?1", params![w.id, state])?;
        if announce && let Ok(r) = self.find("monitors", &w.id) {
            self.emit("monitor.updated", self.summary(&r));
        }
        Ok(())
    }

    /// Something happened. What was read together is recorded together with the
    /// place to go on from, so that a crash neither loses nor repeats a part.
    async fn raise(&self, w: &mut Watch, kind: &str, messages: &[String], print: Option<String>) -> Result<()> {
        let new = self.rt.db.tx(|c| {
            let mut new = vec![];
            for m in messages {
                new.extend(w.note(c, kind, m, print.clone())?);
            }
            let n = w.state["summed_up"].as_u64().unwrap_or(0);
            if kind == "line" && n > 0 && w.recent.front().is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
                w.state["summed_up"] = json!(0);
                w.recent.clear();
                new.extend(w.note(c, "summary", &format!("{n} further events were summed up"), None)?);
            }
            let state = w.saved_state();
            c.execute("UPDATE monitors SET state=?2 WHERE id=?1", params![w.id, state])?;
            Ok(new)
        })?;
        for e in &new {
            self.emit("monitor.event", json!({"id": e.id, "monitor": w.spec.name, "monitor_id": w.id, "kind": e.kind, "severity": w.spec.severity, "message": e.message}));
        }
        for e in new {
            let since = w.state["failing_since"].as_str().filter(|_| kind == "problem").map(String::from);
            self.handle(&w.spec, &e.id, &e.kind, &e.message, &e.print, since).await?;
        }
        Ok(())
    }

    /// Act on a recorded event. Runs again after a crash, so every step must
    /// tolerate a repetition.
    async fn handle(
        &self,
        spec: &Spec,
        event: &str,
        kind: &str,
        message: &str,
        print: &str,
        since: Option<String>,
    ) -> Result<()> {
        if spec.on_event == OnEvent::Record && spec.remediate.is_none() {
            self.rt.db.exec(
                "UPDATE events SET handled='recorded', updated_at=?2 WHERE id=?1 AND handled='pending'",
                params![event, now()],
            )?;
            return Ok(());
        }
        if spec.on_event == OnEvent::Notify && spec.remediate.is_none() {
            let notice = notify::Message {
                severity: severity(&spec.severity),
                title: ("notify.monitor", vec![("monitor", spec.name.clone())]),
                body: message.into(),
                dedup: event.into(),
                ..Default::default()
            };
            let record = |db: &Connection| {
                db.execute(
                    "UPDATE events SET handled='notified', updated_at=?2 WHERE id=?1 AND handled='pending'",
                    params![event, now()],
                )
            };
            // The event is durable. Keep it pending for recovery without
            // stopping the monitor or losing the rest of this batch.
            if let Err(e) = self.enqueue(&notice, Some(&record)) {
                tracing::error!(event, "storing a notification: {}", redact(&format!("{e:#}")));
            }
            return Ok(());
        }
        let title = if kind == "problem" { spec.name.clone() } else { tx::fit(message, 120) };
        let i = self.open_for_event(
            incident::Open {
                title,
                severity: spec.severity.clone(),
                service: if spec.service.is_empty() { spec.name.clone() } else { spec.service.clone() },
                description: message.into(),
                fingerprint: print.into(),
                monitor: Some(spec.name.clone()),
                started_at: since,
                from: self.origin(spec)?,
            },
            &format!("monitor:{}", spec.name),
            Some(event),
        )?;
        let from = self.origin(spec)?;
        let id = text(&i, "id").to_string();
        // The rest takes long and must not hold up the monitor.
        if let (Some(me), action, ask) =
            (self.me.upgrade(), spec.remediate.clone(), spec.on_event == OnEvent::Investigate)
        {
            let who = format!("monitor:{}", spec.name);
            let maker = spec.maker.clone();
            let cwd = spec.investigation_cwd.clone();
            let pass = self.rt.gate.try_enter();
            tokio::spawn(async move {
                let _pass = pass;
                let mut fixed = false;
                if let Some(a) = action {
                    match me.remediate_as(&a, Some(&id), &who, maker.as_ref()).await {
                        Ok(r) => fixed = r["state"] == "succeeded",
                        Err(e) => {
                            let _ = me.note(&id, "remediation", &who, &format!("not run: {e:#}"), Value::Null);
                        }
                    }
                }
                if !ask || fixed || me.find("incidents", &id).is_ok_and(|i| me.no_investigation(&i).is_some()) {
                    return;
                }
                if let Err(e) = me.investigate_as(&id, &who, false, from, maker, cwd).await {
                    // Said once, or a long problem would fill the history with it.
                    let m = format!("not started: {e:#}");
                    let last = "SELECT message FROM incident_timeline WHERE incident_id=?1 AND kind='investigation' ORDER BY id DESC LIMIT 1";
                    let same =
                        me.rt.db.row(last, [&id]).is_ok_and(|r| r.is_some_and(|r| text(&r, "message") == redact(&m)));
                    if !same {
                        let _ = me.note(&id, "investigation", &who, &m, Value::Null);
                    }
                }
            });
        }
        Ok(())
    }

    fn recovered(&self, w: &Watch, message: &str) -> Result<()> {
        let id = new_id("evt");
        let since = w.state["failing_since"].as_str().and_then(parse_time);
        let secs = since.map(|t| (Utc::now() - t).num_seconds());
        self.rt.db.exec(
            "INSERT INTO events(id,monitor_id,monitor,kind,severity,message,fingerprint,handled,created_at,updated_at)
             VALUES(?1,?2,?3,'recovery','P4',?4,?5,'recorded',?6,?6)",
            params![id, w.id, w.spec.name, message, fingerprint(&w.spec.name, "problem"), now()],
        )?;
        self.emit("monitor.event", json!({"id": id, "monitor": w.spec.name, "monitor_id": w.id, "kind": "recovery", "severity": "P4", "message": message, "after_secs": secs}));
        if !self.monitor_recovered(&w.spec.name, message)? && w.spec.on_event != OnEvent::Record {
            self.notify(notify::Message {
                severity: severity(&w.spec.severity),
                title: ("notify.monitor_recovered", vec![("monitor", w.spec.name.clone())]),
                body: message.into(),
                dedup: id,
                ..Default::default()
            });
        }
        Ok(())
    }

    /// Take a bounded turn before checking for changed monitors. Do not hold
    /// a transaction across the batch or wait for a daemon restart to retry.
    async fn pending_events(&self, replay: &mut Replay) -> Result<Duration> {
        const PAGE: usize = 64;
        if replay.after == 0 {
            replay.through = self.rt.db.count("SELECT max(rowid) FROM events WHERE handled='pending'", [])?;
        }
        if replay.through > 0 {
            let events = self.rt.db.rows(
                "SELECT rowid AS position,* FROM events
                 WHERE handled='pending' AND rowid>?1 AND rowid<=?2 ORDER BY rowid LIMIT ?3",
                params![replay.after, replay.through, PAGE as i64],
            )?;
            let start = Instant::now();
            for e in &events {
                if self.stop.is_cancelled() {
                    break;
                }
                replay.after = e["position"].as_i64().context("event position")?;
                if let Err(x) = self.replay_event(e).await {
                    tracing::error!(event = text(e, "id"), "recovering a monitor event: {}", redact(&format!("{x:#}")));
                }
                if replay.after < replay.through && start.elapsed() >= Duration::from_millis(100) {
                    return Ok(Duration::from_millis(250));
                }
            }
            if events.len() == PAGE && replay.after < replay.through {
                return Ok(Duration::from_millis(250));
            }
        }
        replay.after = 0;
        Ok(Duration::from_secs(3))
    }

    async fn replay_event(&self, e: &Value) -> Result<()> {
        let id = text(e, "id");
        let owner = text(e, "monitor_id");
        // Only old events have no owner ID. Never resolve a stored identifier
        // as a name or suffix, or transfer work to a replacement monitor.
        let row = if owner.is_empty() {
            self.rt.db.row("SELECT * FROM monitors WHERE name=?1", [text(e, "monitor")])?
        } else {
            self.rt.db.row("SELECT * FROM monitors WHERE id=?1", [owner])?
        };
        let record = || -> Result<()> {
            self.rt.db.exec("UPDATE events SET handled='recorded' WHERE id=?1 AND handled='pending'", [id])?;
            Ok(())
        };
        let Some(row) = row else { return record() };
        // Keep an unreadable definition pending. Do not put its content into the log.
        let spec = Self::spec_of(&row).map_err(|_| Said::new("e.monitor_unreadable"))?;
        if (spec.remediate.is_some() || spec.on_event == OnEvent::Investigate)
            && (row["enabled"] != 1 || text(&row, "updated_at") > text(e, "created_at"))
        {
            // A later edit cannot authorize action on an earlier event.
            return record();
        }
        self.handle(&spec, id, text(e, "kind"), text(e, "message"), text(e, "fingerprint"), None).await
    }
}

/// Pass on text messages until the connection ends. The other side can vanish
/// without a word, so after `quiet` it has to answer a ping within that time.
async fn listen(mut ws: WebSocket, quiet: Duration, to: mpsc::Sender<String>) -> Result<String> {
    use tokio_tungstenite::tungstenite::Message;
    let mut asked = false;
    loop {
        match tokio::time::timeout(quiet, ws.next()).await {
            Ok(None) => return Ok("the server closed the connection".into()),
            Ok(Some(m)) => {
                asked = false;
                let m = m?;
                if m.is_text() {
                    let _ = to.send(tx::fit(m.to_text()?, MAX_LINE)).await;
                }
            }
            Err(_) if asked => bail!(Said::new("e.the_connection_is_dead")),
            Err(_) => {
                asked = true;
                tokio::time::timeout(quiet, ws.send(Message::Ping(Default::default())))
                    .await
                    .context(Said::new("e.the_connection_is_dead"))??;
            }
        }
    }
}

/// Apply the line rules to the result of a program.
fn judge(lines: &Lines, spec: &Spec, o: Outcome, state: &Value) -> Outcome {
    match o {
        Outcome::Lines(l) => Outcome::Lines(l.into_iter().filter(|l| lines.takes(l)).collect()),
        Outcome::Healthy(m) if spec.filter.is_some() && matches!(spec.check, Check::Command { .. }) => {
            let hit: Vec<&str> = text(state, "output").lines().filter(|l| lines.takes(l)).take(20).collect();
            if hit.is_empty() { Outcome::Healthy(m) } else { Outcome::Problem(hit.join("\n")) }
        }
        o => o,
    }
}

fn verdict(answer: &str) -> Outcome {
    let last = answer.trim().lines().last().unwrap_or("").trim().trim_matches(['*', '`', '"']).trim();
    if let Some((_, m)) = last.split_once("PROBLEM:") {
        Outcome::Problem(m.trim().trim_matches(['*', '`']).into())
    } else if last.contains("HEALTHY") && !last.contains("UNHEALTHY") {
        Outcome::Healthy(tx::fit(answer.trim().lines().next().unwrap_or(""), 200))
    } else {
        Outcome::Broken(format!("the answer had no verdict: {}", tx::fit(last, 200)))
    }
}

fn health(spec: &Spec, enabled: bool, state: &Value) -> &'static str {
    if !enabled {
        return "disabled";
    }
    let broken = state["broken"].as_u64().unwrap_or(0);
    // Not looked at for a long time is not healthy.
    let limit = (spec.interval_secs * 3 + spec.timeout_secs * 2).max(90) as i64;
    let seen = state["last_check_at"].as_str().and_then(parse_time);
    match seen {
        _ if state["firing"] == true => "firing",
        _ if broken > 0 => "error",
        None => "no_data",
        Some(t) if (Utc::now() - t).num_seconds() > limit => "no_data",
        Some(_) => "ok",
    }
}

pub(crate) fn severity(s: &str) -> &'static str {
    ["P0", "P1", "P2", "P3"].into_iter().find(|p| s.eq_ignore_ascii_case(p)).unwrap_or("P4")
}

type Reader = Box<dyn tokio::io::AsyncRead + Send + Unpin>;

async fn read_lines(r: Reader, tx: mpsc::Sender<String>, dropped: Arc<std::sync::atomic::AtomicU64>) {
    let mut r = BufReader::new(r);
    let mut buf = vec![];
    let enc = healix_platform::sys::legacy_encoding_label().and_then(tx::encoding);
    loop {
        buf.clear();
        // A line without end must not fill the memory.
        match (&mut r).take(MAX_LINE as u64 * 4).read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let l = tx::decode(&buf, "auto", enc);
        if tx.try_send(tx::fit(l.trim_end(), MAX_LINE)).is_err() {
            if tx.is_closed() {
                return;
            }
            dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_that_a_computer_sleeps_counts() {
        let t = |s: i64| DateTime::from_timestamp(1_800_000_000 + s, 0).unwrap();
        let secs = Duration::from_secs;
        let day = 24 * 3600;
        let mut r = Rhythm { every: chrono::Duration::seconds(day), next: t(day) };
        // It asks the clock again and again instead of trusting one long timer.
        assert_eq!(r.wait(t(0)), Some(secs(30)));
        assert_eq!(r.wait(t(day - 5)), Some(secs(5)));
        assert_eq!(r.wait(t(day)), None);
        r.looked(t(day), t(day + 2));
        assert_eq!(r.next, t(2 * day), "the rhythm stays");
        // It slept for four days: one look, not four.
        assert_eq!(r.wait(t(6 * day)), None);
        r.looked(t(6 * day), t(6 * day + 2));
        assert_eq!(r.next, t(7 * day));
        // Somebody has set the clock back by a year.
        assert!(r.wait(t(-365 * day)).is_some());
        assert!(r.next <= t(-364 * day + 1));
        // Slower than its interval.
        let mut r = Rhythm { every: chrono::Duration::seconds(1), next: t(0) };
        r.looked(t(0), t(3));
        assert!(r.next > t(3) && r.next < t(4));
    }

    #[tokio::test]
    async fn a_connection_that_vanished_is_noticed_and_a_quiet_one_kept() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", l.local_addr().unwrap());
        let quiet = Duration::from_millis(200);
        let (tx, mut rx) = mpsc::channel(9);
        // This one is silent for long and answers.
        let here = tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(l.accept().await.unwrap().0).await.unwrap();
            let mut pings = 0;
            while pings < 3 {
                pings += u32::from(ws.next().await.unwrap().unwrap().is_ping());
            }
            ws.send(tokio_tungstenite::tungstenite::Message::text("news")).await.unwrap();
            // And now it is gone, but nothing says so.
            std::future::pending::<()>().await;
        });
        let ws = websocket(&url, None, None).await.unwrap();
        let end = tokio::time::timeout(Duration::from_secs(20), listen(ws, quiet, tx)).await.expect("noticed");
        assert!(end.is_err());
        assert_eq!(rx.recv().await.unwrap(), "news");
        here.abort();
    }
}
