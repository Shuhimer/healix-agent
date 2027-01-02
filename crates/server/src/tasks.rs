//! Prompts as durable tasks: queueing, dispatching, running, recovery.
mod events;
mod foreground;
mod recovery;

use crate::server::{LEASE, Mode, Reply, Server, lock};
use anyhow::{Context, Result, bail};
use events::HubUi;
use healix_agent::image::Picture;
use healix_agent::session::Session;
use healix_agent::steps::ENDED;
use healix_agent::{PlanAnswer, StopKind, TurnOutcome, Ui};
use healix_client::proto::{RpcError, code};
use healix_core::config::Priority;
use healix_core::i18n::Said;
use healix_core::{fmt_time, new_id, now, parse_time, redact::redact, text};
use healix_providers::{Image, Message};
use healix_storage::rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Only recovery can release a recovering task to the dispatcher.
const WAITING: &str = "'queued','scheduled','waiting_for_dependency','retrying'";
pub(crate) const LIVE: &str = "'running','waiting_for_input','waiting_for_approval'";
/// Resumptions of one task after crashes, before a person has to look.
const MAX_RECOVERIES: i64 = 3;
/// How long a task holds its session because its end cannot be stored.
const KEEP_TRYING: Duration = Duration::from_secs(300);

pub(crate) fn finished(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "interrupted")
}

fn live(row: &Value) -> bool {
    matches!(row["state"].as_str(), Some("running" | "waiting_for_input" | "waiting_for_approval"))
}

/// The event that tells of a state.
fn kind_of(state: &str) -> &'static str {
    match state {
        "running" => "task.started",
        "completed" => "task.completed",
        "failed" | "interrupted" => "task.failed",
        _ => "task.progress",
    }
}

/// Who cancelled a task whose outcome would let it go on.
fn unheard(end: &End, reason: &Mutex<Option<Stop>>) -> Option<String> {
    match &*lock(reason) {
        Some(Stop::Operator(by)) if !finished(end.state) => Some(by.clone()),
        _ => None,
    }
}

/// How the work of a task ended.
#[derive(Debug, Clone, Default)]
pub(crate) struct End {
    task: String,
    attempt: i64,
    session: String,
    at: String,
    state: &'static str,
    error: String,
    result: Option<String>,
    /// Steps, input and output tokens.
    used: [i64; 3],
    not_before: Option<String>,
    recovery: Option<&'static str>,
    /// What becomes of the session.
    idle: &'static str,
    /// The steps before the end.
    steps: Value,
    /// The task has an outcome in the database.
    recorded: bool,
    /// A person cancelled it after the work had ended, when it would have
    /// gone on later. That counts even if the first outcome is stored.
    cancelled: bool,
}

impl End {
    /// The row of the task as it will be.
    fn on(&self, row: &Value) -> Value {
        let mut t = row.clone();
        (t["state"], t["updated_at"]) = (json!(self.state), json!(self.at));
        t["finished_at"] = json!(finished(self.state).then_some(&self.at));
        if !self.recorded {
            t["pending_save"] = json!(true);
        }
        if !self.error.is_empty() {
            t["error"] = json!(self.error);
        }
        if let Some(reason) = self.recovery {
            t["recovery"] = json!(reason);
        }
        if let Some(r) = &self.result {
            t["result"] = json!(r);
        }
        t
    }
}

/// Why a running task is being stopped.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stop {
    Operator(String),
    Deadline,
    Timeout,
    Shutdown,
}

pub(crate) struct Running {
    pub task: String,
    pub cancel: CancellationToken,
    pub reason: Arc<Mutex<Option<Stop>>>,
    pub session: Arc<Session>,
    pub ends: Option<(Instant, Stop)>,
    /// Another process has the session now. Ends the work at once.
    pub lost: CancellationToken,
    confirmed: Mutex<Confirmation>,
}

type Confirmation = (Instant, chrono::DateTime<chrono::Utc>);

fn clocks() -> Confirmation {
    (Instant::now(), chrono::Utc::now())
}

impl Running {
    pub(crate) fn interrupt(&self, why: Stop) {
        {
            // What a person wants goes before a time limit or the end of the
            // program, which may come while an outcome is being stored.
            let mut said = lock(&self.reason);
            if said.is_none() || !matches!(*said, Some(Stop::Operator(_))) && matches!(why, Stop::Operator(_)) {
                *said = Some(why);
            }
        }
        self.cancel.cancel();
    }

    pub(crate) fn lose(&self) {
        self.lost.cancel();
        self.cancel.cancel();
    }

    pub(crate) fn confirm(&self, since: Confirmation) {
        *lock(&self.confirmed) = since;
    }

    pub(crate) fn check_time(&self) {
        let (at, wall) = *lock(&self.confirmed);
        // Leave one renewal interval for stopping work. On some platforms
        // monotonic time stops while the machine is asleep.
        let safe = LEASE - LEASE / 4;
        if at.elapsed() >= safe || chrono::Utc::now() >= wall + safe {
            self.lose();
        } else if let Some((end, why)) = &self.ends
            && Instant::now() >= *end
        {
            lock(&self.reason).get_or_insert(why.clone());
            self.cancel.cancel();
        }
    }
}

/// Longer prompts are hardly typed.
const MAX_TYPED: usize = 32 * 1024;

/// Whether a person gave a task, and not a schedule, a monitor or an agent.
fn by_person(origin: &str) -> bool {
    matches!(origin, "operator" | "standalone")
}

/// The result of a task whose prompt became part of another one.
fn joined_to(to: &str) -> String {
    format!("joined task {to}")
}

/// A picture as it is sent.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SentImage {
    /// How the prompt calls it, such as `[Image #1]`.
    pub name: String,
    /// The file in Base64.
    pub data: String,
}

/// Parameters of `task.submit`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Submit {
    pub request_id: Option<String>,
    pub session: String,
    pub prompt: String,
    pub title: String,
    /// Runs on after its client leaves, and is announced when it ends.
    pub background: bool,
    pub priority: Option<Priority>,
    pub parent: Option<String>,
    pub depends_on: Vec<String>,
    pub labels: Vec<String>,
    pub not_before: Option<String>,
    pub deadline: Option<String>,
    pub timeout_secs: Option<u64>,
    pub max_attempts: Option<u32>,
    pub notify: Option<bool>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_steps: Option<u32>,
    /// Join the task that runs in the session at its next step. If there is
    /// none, or it ends first, this is an ordinary task.
    pub join: bool,
    /// Pictures that go to the model with the prompt.
    pub images: Vec<SentImage>,
    /// The prompt as far as a person typed it, with U+FFFC where something else
    /// stands. Whoever sends it can show a list of approvals.
    pub typed: Option<String>,
    /// Those of an earlier task, whose bytes the session has.
    #[serde(skip)]
    pub kept: Vec<Image>,
    #[serde(skip)]
    pub origin: String,
    #[serde(skip)]
    pub depth: u32,
}

/// What the turns of a session with this preset run as.
pub(crate) fn kind(preset: &str) -> &'static str {
    match preset {
        "investigation" => "investigate",
        "reporting" => "report",
        _ => "default",
    }
}

impl Server {
    pub fn submit(&self, p: Submit) -> Result<Value> {
        self.submit_from(p, None)
    }

    pub(crate) fn submit_from(&self, p: Submit, connection: Option<u64>) -> Result<Value> {
        let info = self.rt.sessions.get(&p.session)?;
        // Derived from the request, so that a repeated request is one task.
        let id = match &p.request_id {
            Some(r) => healix_client::proto::submitted_task(r),
            None => new_id("tsk"),
        };
        if let Some(t) = self.rt.db.row("SELECT * FROM agent_tasks WHERE id=?1", [&id])? {
            return Ok(self.task_json(&self.known(t)));
        }
        if self.ops.get().is_some_and(|o| o.disk_critical()) {
            bail!(Said::new("e.disk_critical"));
        }
        if p.prompt.trim().is_empty() {
            bail!(Said::new("e.the_prompt_is_empty"));
        }
        if info.status == "archived" || info.state == "stopped" {
            bail!(
                Said::new("e.session_is_restore_or_restart_it_first")
                    .with("name", info.label())
                    .with("state", if info.status == "archived" { "archived" } else { "stopped" })
            );
        }
        if self.safe_mode {
            return Err(RpcError::said(code::BUSY, Said::new("e.the_daemon_is_in_safe_mode_and")).into());
        }
        let limits = &self.rt.config.limits;
        if p.depth > limits.max_delegation_depth {
            bail!(
                Said::new("e.work_cannot_be_delegated_deeper_than_levels")
                    .with("max_delegation_depth", limits.max_delegation_depth)
            );
        }
        self.adopt(&info.id)?;
        self.require_readable(&info.id)?;
        if info.kind == "subagent" {
            // Refused now if nobody knows what limits it.
            self.session(&info, &Value::Null)?;
        }
        let queued = self
            .rt
            .db
            .count(&format!("SELECT count(*) FROM agent_tasks WHERE state IN ({WAITING},'recovering')"), [])?;
        if queued >= limits.max_queued_tasks as i64 {
            return Err(
                RpcError::said(code::BUSY, Said::new("e.tasks_are_already_waiting").with("queued", queued)).into()
            );
        }
        let effort = crate::server::effort(p.effort.as_deref())?;
        if let Some(m) = &p.model {
            self.rt.router.parse(m).map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        for (k, t) in [("not_before", &p.not_before), ("deadline", &p.deadline)] {
            if t.as_ref().is_some_and(|t| parse_time(t).is_none()) {
                bail!(Said::new("e.must_be_a_time_such_as_2030").with("field", k));
            }
        }
        let whole = |d: &String| Ok(self.task_row(d)?["id"].as_str().unwrap_or_default().to_string());
        let depends_on = p.depends_on.iter().map(whole).collect::<Result<Vec<_>>>()?;
        let mut pictures = vec![];
        for i in &p.images {
            let data = healix_platform::shell::unbase64(&i.data).context(Said::new("e.an_image_is_no_valid_base64"))?;
            let name = text::fit(i.name.trim(), 80);
            pictures.push((name, Picture::new(data)?.context(Said::new("e.only_png_jpeg_gif_and_webp_images"))?));
        }
        let norm = |t: Option<String>| t.and_then(|t| parse_time(&t)).map(fmt_time);
        let priority = p.priority.unwrap_or(if p.background { info.settings.priority } else { Priority::High });
        let title =
            if p.title.is_empty() { text::fit(p.prompt.trim().lines().next().unwrap_or(""), 80) } else { p.title };
        let state = if p.not_before.is_some() {
            "scheduled"
        } else if !depends_on.is_empty() {
            "waiting_for_dependency"
        } else {
            "queued"
        };
        let mut overrides = json!({"model": p.model, "max_steps": p.max_steps});
        if let Some(level) = &effort {
            overrides["effort"] = json!(level);
        }
        if p.join && state == "queued" && p.model.is_none() && effort.is_none() {
            overrides["join"] = json!(true);
        }
        let mut images = p.kept;
        for (name, i) in &pictures {
            images.push(self.rt.sessions.keep_sent(&info.id, name, i)?);
        }
        if !images.is_empty() {
            overrides["images"] = json!(images);
        }
        let origin = match (self.mode, p.origin.is_empty()) {
            (Mode::Standalone, _) => "standalone".to_string(),
            (_, true) => "operator".into(),
            _ => p.origin,
        };
        if let Some(t) = p.typed.filter(|_| by_person(&origin)) {
            // Anything else would count as typed that was not.
            let fits = t.len() <= MAX_TYPED && healix_agent::typed::is_from(&t, &p.prompt);
            overrides["typed"] = json!(if fits { redact(&t) } else { String::new() });
        }
        // Serialize admission with activation and dispatch, never infer consent
        // from persisted origin strings or a client-supplied task identifier.
        let admission = connection
            .filter(|_| {
                !p.background
                    && p.parent.is_none()
                    && state == "queued"
                    && self.opened(&info.id).is_some_and(|s| s.live().auto.active())
            })
            .map(|_| lock(&self.task_control));
        let eligible = admission.is_some() && self.tasks(&info.id, "active", 1)?.is_empty();
        let inserted = self.rt.db.exec(
            "INSERT INTO agent_tasks(id,session_id,parent_id,prompt,title,state,origin,background,priority,depth,depends_on,labels,not_before,deadline,
             timeout_secs,notify,overrides,max_attempts,created_at,updated_at)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?19
             WHERE NOT EXISTS (SELECT 1 FROM kv WHERE key='session.quarantine.'||?2)",
            params![
                id, info.id, p.parent, redact(&p.prompt), redact(&title), state, origin, p.background, priority as u8, p.depth,
                json!(depends_on).to_string(), json!(p.labels).to_string(), norm(p.not_before), norm(p.deadline),
                p.timeout_secs.map(|t| t as i64), p.notify.unwrap_or(p.background && info.settings.notify), overrides.to_string(),
                p.max_attempts.unwrap_or(1).clamp(1, 20), now()
            ],
        )?;
        if inserted == 0 {
            bail!(Said::new("e.session_quarantined"));
        }
        if let Some(l) = lock(&self.leases).get_mut(&info.id) {
            // An unused review must never span a different task.
            l.consent.admitted();
            if eligible
                && l.consent.owner == connection
                && let Some(s) = self.opened(&info.id)
            {
                s.live().auto.bind(&id);
            }
        }
        drop(admission);
        // So that nobody has to look for it in every prompt.
        if let Some(n) = healix_client::proto::image_numbers(&p.prompt).max() {
            self.rt.db.exec("UPDATE sessions SET pictures=max(pictures,?2) WHERE id=?1", params![info.id, n as i64])?;
        }
        let t = self.task(&id)?;
        self.hub.emit(&info.id, Some(&id), "task.created", t.clone());
        self.wake.notify_one();
        Ok(t)
    }

    fn task_row(&self, id: &str) -> Result<Value> {
        // Nearly always a whole id, which the index finds. The end of one
        // means a look at every row.
        let mut v = self.rt.db.rows("SELECT * FROM agent_tasks WHERE id=?1", [id])?;
        if v.is_empty() && id.len() >= 4 {
            v = self.rt.db.rows("SELECT * FROM agent_tasks WHERE id LIKE '%'||?1 LIMIT 2", [id])?;
        }
        match v.len() {
            1 => Ok(self.known(v.remove(0))),
            0 => bail!(Said::new("e.no_task").with("id", format!("{:?}", id))),
            _ => bail!(Said::new("e.matches_several_tasks").with("id", format!("{:?}", id))),
        }
    }
    /// A row of a task, with its end if that could not be stored yet.
    fn known(&self, row: Value) -> Value {
        let ends = lock(&self.ends);
        match row["id"].as_str().and_then(|id| ends.get(id)) {
            Some(e) if live(&row) || e.cancelled && !finished(row["state"].as_str().unwrap_or("")) => e.on(&row),
            _ => row,
        }
    }
    pub fn task(&self, id: &str) -> Result<Value> {
        let row = self.task_row(id)?;
        let mut t = self.task_json(&row);
        if t["state"] == "interrupted" {
            let commands = self.interrupted_commands(
                t["id"].as_str().unwrap_or_default(),
                t["attempt"].as_i64().unwrap_or_default(),
            )?;
            if !commands.is_empty() {
                t["interrupted_commands"] = json!(commands);
            }
        }
        if finished(row["state"].as_str().unwrap_or("")) {
            self.left_over(&mut t);
        }
        Ok(t)
    }

    /// What is still open of work that has ended, as the program knows it. The
    /// model may say that everything is done. This changes no state.
    fn left_over(&self, t: &mut Value) {
        let session = t["session"].as_str().unwrap_or("");
        let steps = self.rt.db.count(
            &format!(
                "SELECT count(*) FROM tasks WHERE session_id=?1 AND rewound IS NULL AND status NOT IN ({ENDED})
                 AND created_at<=?2"
            ),
            params![session, t["finished_at"].as_str().unwrap_or("")],
        );
        let approvals = healix_agent::grants::left_open(&self.rt.db, session, t["id"].as_str());
        // Unknown is not none.
        let known = |n: Result<i64>| n.map_or(Value::Null, |n| json!(n));
        (t["unfinished_steps"], t["open_approvals"]) = (known(steps), known(approvals));
    }

    /// Public form of a task row, with long texts shortened.
    pub(crate) fn task_json(&self, r: &Value) -> Value {
        let mut t = r.clone();
        outcome_fields(&mut t);
        for (k, n) in [("prompt", 2000), ("result", 4000), ("error", 1000)] {
            let (preview, shortened) = text::truncate_middle(r[k].as_str().unwrap_or(""), n);
            t[k] = Value::String(preview);
            if k == "result" {
                t["result_truncated"] = json!(shortened);
            }
        }
        t["session"] = r["session_id"].clone();
        t["session_name"] = json!(self.rt.sessions.get(r["session_id"].as_str().unwrap_or("")).map(|s| s.label()).ok());
        t["priority"] = json!(Priority::from_level(r["priority"].as_u64().unwrap_or(2) as u8));
        for k in ["background", "notify", "started"] {
            t[k] = json!(r[k] != 0);
        }
        if let Some(o) = t.as_object_mut() {
            o.remove("session_id");
            if !finished(r["state"].as_str().unwrap_or("")) {
                let a = lock(&self.activity).get(r["session_id"].as_str().unwrap_or("")).cloned().unwrap_or_default();
                if r["state"] == "running" {
                    o.insert("operation".into(), json!(if a.tool.is_empty() { a.activity } else { a.tool }));
                }
            }
        }
        t
    }

    /// Read an exact task attempt. Like task.get, include an end still waiting for disk.
    pub(crate) fn result_page(&self, p: &Value) -> Result<healix_client::proto::TaskResultPage> {
        let invalid = || Said::new("e.result_page");
        let id = p["id"].as_str().ok_or_else(invalid)?;
        let offset = p["offset"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(invalid)?;
        let attempt = p["attempt"].as_i64().ok_or_else(invalid)?;
        let row = self
            .rt
            .db
            .row("SELECT id, state, result FROM agent_tasks WHERE id=?1 AND attempt=?2", params![id, attempt])?
            .ok_or_else(invalid)?;
        let row = self.known(row);
        if row["state"] != "paused" && !finished(row["state"].as_str().unwrap_or("")) {
            bail!(invalid());
        }
        let result = row["result"].as_str().unwrap_or_default();
        let rest = result.get(offset..).ok_or_else(invalid)?;
        let text = rest[..text::floor_boundary(rest, 1024 * 1024)].to_owned();
        Ok(healix_client::proto::TaskResultPage { text, total: result.len() as u64 })
    }

    /// Dashboard rows in a stable order, with one extra row for continuation.
    /// Never load prompts, results, overrides or dependencies for this view.
    pub(crate) fn task_page(&self, out: &mut Value, cursor: &Value, limit: usize) -> Result<()> {
        let fetch = limit.min(1001);
        let limit = limit.min(1000);
        out["tasks"] = json!([]);
        if limit == 0 {
            return Ok(());
        }
        // Leave room for the JSON-RPC envelope, newline and the continuation key.
        let budget = healix_client::proto::MAX_FRAME - 4096;
        let mut used = serde_json::to_vec(out)?.len();
        if used > budget {
            bail!(Said::new("err.too_long"));
        }
        let (live, created, id) = if cursor.is_null() {
            (2, String::new(), String::new())
        } else {
            serde_json::from_value::<(i64, String, String)>(cursor.clone())?
        };
        let rows = self.rt.db.rows(
            &format!(
                "SELECT t.id, t.session_id AS session, coalesce(s.name,substr(s.id,-8)) AS session_name,
                        substr(t.title,1,160) AS title, substr(t.origin,1,120) AS origin, substr(t.error,1,160) AS error,
                        t.state, t.priority, t.attempt, t.created_at, t.updated_at, t.started_at, t.finished_at,
                        t.started, t.depth, substr(t.recovery,1,32) AS recovery, t.state IN ({LIVE}) AS is_live
                 FROM agent_tasks t JOIN sessions s ON s.id=t.session_id
                 WHERE (t.state IN ({LIVE}), t.created_at, t.id) <= (?1,?2,?3)
                 ORDER BY is_live DESC, t.created_at DESC, t.id DESC LIMIT ?4"
            ),
            params![live, created, id, fetch as i64],
        )?;
        let mut items = Vec::with_capacity(limit);
        for row in rows {
            let mut t = self.known(row);
            outcome_fields(&mut t);
            let live = t["is_live"].as_i64().unwrap_or_default();
            if let Some(o) = t.as_object_mut() {
                o.remove("is_live");
                o.remove("started");
                o.remove("depth");
                o.remove("recovery");
                // An end that was not yet stored may supply both fields.
                o.remove("result");
            }
            t["error"] = json!(t["error"].as_str().unwrap_or("").chars().take(160).collect::<String>());
            t["priority"] = json!(Priority::from_level(t["priority"].as_u64().unwrap_or(2) as u8));
            if t["state"] == "running" {
                let a = lock(&self.activity).get(t["session"].as_str().unwrap_or("")).cloned().unwrap_or_default();
                let op = if a.tool.is_empty() { a.activity } else { a.tool };
                t["operation"] = json!(op.chars().take(100).collect::<String>());
            }
            used += serde_json::to_vec(&t)?.len() + 1;
            if items.len() == limit || used > budget {
                out["tasks_next"] = json!([live, t["created_at"], t["id"]]);
                break;
            }
            items.push(t);
        }
        out["tasks"] = Value::Array(items);
        Ok(())
    }

    pub fn tasks(&self, session: &str, state: &str, limit: usize) -> Result<Vec<Value>> {
        let rows = self.rt.db.rows(
            &format!(
                "SELECT * FROM agent_tasks WHERE (?1='' OR session_id=?1) AND (?2='' OR state=?2 OR (?2='active' AND state NOT IN ('completed','failed','cancelled','interrupted')))
                 ORDER BY state IN ({LIVE}) DESC, created_at DESC LIMIT ?3"
            ),
            params![session, state, limit as i64],
        )?;
        let ended = |t: &Value| finished(t["state"].as_str().unwrap_or(""));
        let fits = |t: &Value| state.is_empty() || t["state"] == state || (state == "active" && !ended(t));
        Ok(rows.into_iter().map(|r| self.known(r)).filter(fits).map(|r| self.task_json(&r)).collect())
    }

    /// Change a task's state and announce it.
    pub(crate) fn mark(&self, id: &str, state: &str, error: &str) -> Result<()> {
        self.change_state(id, state, error, false)
    }

    /// A dispatch decision is based on a snapshot. It may only change work
    /// still in the queue, even when just updating dependencies or deadlines.
    fn mark_waiting(&self, id: &str, state: &str, error: &str) -> Result<()> {
        self.change_state(id, state, error, true)
    }

    fn change_state(&self, id: &str, state: &str, error: &str, waiting: bool) -> Result<()> {
        let end = finished(state).then(now);
        let n = self.rt.db.exec(
            &format!(
                "UPDATE agent_tasks SET state=?2, error=CASE WHEN ?3='' THEN error ELSE ?3 END,
                      updated_at=?4, finished_at=?5 WHERE id=?1 AND (?6=0 OR state IN ({WAITING}))"
            ),
            params![id, state, redact(error), now(), end, waiting],
        )?;
        if n == 0 {
            return Ok(());
        }
        // What a person decides counts from now on.
        lock(&self.ends).remove(id);
        self.announce(id, state)
    }

    fn announce(&self, id: &str, state: &str) -> Result<()> {
        let t = self.task(id)?;
        let session = t["session"].as_str().unwrap_or("").to_string();
        if (finished(state) || state == "paused")
            && let Some(s) = self.opened(&session)
        {
            s.live().auto.finish(id);
        }
        self.hub.emit(&session, Some(id), kind_of(state), t.clone());
        if finished(state) {
            self.wake.notify_one();
            if t["notify"] == true && self.mode == Mode::Daemon {
                self.task_ended(&t);
            }
            self.tell_end_to_hooks(&session, &t, state);
        }
        Ok(())
    }

    /// Hooks hear of the end of work that nobody follows, as after a schedule.
    fn tell_end_to_hooks(&self, session: &str, t: &Value, state: &str) {
        let followed = matches!(t["origin"].as_str(), Some("operator" | "standalone"));
        // Whoever gave this work may have left it.
        let open = healix_agent::grants::left_open(&self.rt.db, session, t["id"].as_str()).unwrap_or_default();
        let alone = t["background"] == true || t["notify"] == true || !followed || open > 0;
        let kind = match state {
            "failed" if t["limit_kind"].is_string() => "agent_needs_input",
            "interrupted" => "agent_needs_input",
            "completed" | "failed" if alone => "agent_completed",
            _ => return,
        };
        let title = t["title"].as_str().unwrap_or("");
        let end = if state == "completed" { &t["result"] } else { &t["error"] };
        let message = format!("{state}: {title}\n{}", text::truncate_middle(end.as_str().unwrap_or(""), 1500).0);
        let input = json!({"message": message, "title": title, "task_id": t["id"], "waiting_approvals": open,
            "unfinished_steps": t["unfinished_steps"]});
        self.tell_hooks(session, "Notification", kind, input);
    }

    /// Tell hooks of something in a session. The caller may hold any lock, so
    /// this only begins here.
    fn tell_hooks(&self, session: &str, event: &'static str, kind: &'static str, mut input: Value) {
        let (Some(me), Ok(on)) = (self.me.upgrade(), tokio::runtime::Handle::try_current()) else { return };
        input["notification_type"] = json!(kind);
        let session = session.to_string();
        on.spawn(async move {
            let known = me.opened(&session);
            let s = known.or_else(|| me.rt.sessions.get(&session).and_then(|i| me.session(&i, &Value::Null)).ok());
            if let Some(s) = s {
                me.rt.tell_hooks(Some(&s), event, kind, None, input);
            }
        });
    }

    // ---- operator actions ----

    pub fn cancel_task(&self, id: &str, by: &str) -> Result<Value> {
        let _control = lock(&self.task_control);
        let t = self.task_row(id)?;
        let id = t["id"].as_str().unwrap_or_default();
        let state = t["state"].as_str().unwrap_or("");
        if finished(state) {
            bail!(Said::new("e.the_task_has_already_ended").with("state", state));
        }
        if !self.interrupt(id, Stop::Operator(by.into())) {
            self.mark(id, "cancelled", &format!("cancelled by {by}"))?;
        }
        self.task(id)
    }

    /// Ask a running task to stop. Returns false if it is not running here.
    fn interrupt(&self, task: &str, why: Stop) -> bool {
        let running = lock(&self.running);
        let Some(r) = running.values().find(|r| r.task == task) else { return false };
        r.interrupt(why);
        true
    }
    pub(crate) fn interrupt_all(&self) {
        for r in lock(&self.running).values() {
            lock(&r.reason).get_or_insert(Stop::Shutdown);
            r.cancel.cancel();
        }
    }
    pub(crate) fn interrupt_session(&self, session: &str, by: &str, expected: Option<&str>) -> Option<String> {
        let task = lock(&self.running).get(session).map(|r| r.task.clone())?;
        if expected.is_some_and(|id| id != task) {
            return None;
        }
        self.interrupt(&task, Stop::Operator(by.into())).then_some(task)
    }

    /// Stop at the next point between two steps. A program or a model request
    /// that is running now finishes first.
    pub fn pause_task(&self, id: &str) -> Result<Value> {
        let _control = lock(&self.task_control);
        let t = self.task_row(id)?;
        let id = t["id"].as_str().unwrap_or_default();
        match t["state"].as_str().unwrap_or("") {
            "running" => {
                if let Some(r) = lock(&self.running).values().find(|r| r.task == id) {
                    r.session.pause.store(true, Ordering::Relaxed);
                }
            }
            "queued" | "scheduled" | "waiting_for_dependency" | "retrying" | "recovering" => {
                self.mark(id, "paused", "")?
            }
            s => {
                let said = Said::new("e.a_task_that_is_cannot_be_paused").with("state", s);
                return Err(RpcError::said(code::FAILED, said).into());
            }
        }
        self.task(id)
    }

    /// Continue a paused or interrupted task from its last completed step.
    pub fn resume_task(&self, id: &str) -> Result<Value> {
        // A session-wide resume may release paused work only.
        self.resume_reviewed(id, None, |_| bail!(Said::new("e.limit_unavailable")))
    }

    pub(crate) fn resume_reviewed(
        &self,
        id: &str,
        reviewed: Option<u64>,
        check: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Value> {
        let _control = lock(&self.task_control);
        let t = self.task_row(id)?;
        let id = t["id"].as_str().unwrap_or_default();
        let state = t["state"].as_str().unwrap_or("");
        if reviewed.is_some() && (reviewed != t["attempt"].as_u64() || limited(&t).is_none()) {
            bail!(Said::new("e.limit_changed"));
        }
        if let Some(kind) = limited(&t) {
            check(t["session_id"].as_str().unwrap_or(""))?;
            self.continue_task(&t, kind, reviewed)?;
        } else if state == "running"
            && let Some(r) = lock(&self.running).values().find(|r| r.task == id)
        {
            r.session.pause.store(false, Ordering::Relaxed);
        } else if matches!(state, "paused" | "interrupted") {
            self.adopt(t["session_id"].as_str().unwrap_or(""))?;
            let n = self.rt.db.exec(
                "UPDATE agent_tasks SET state='queued', recovery=NULL, recoveries=0, failures=0, error='',
                 origin='operator', updated_at=?2, finished_at=NULL WHERE id=?1 AND state=?3 AND attempt=?4
                 AND NOT EXISTS (SELECT 1 FROM kv WHERE key='session.quarantine.'||agent_tasks.session_id)",
                params![id, now(), state, t["attempt"].as_i64()],
            )?;
            if n == 0 {
                self.require_readable(t["session_id"].as_str().unwrap_or(""))?;
                bail!(Said::new("e.limit_changed"));
            }
            lock(&self.ends).remove(id);
            self.announce(id, "queued")?;
            self.wake.notify_one();
        } else {
            bail!(Said::new("e.a_task_that_is_cannot_be_resumed").with("state", state));
        }
        self.task(id)
    }

    fn continue_task(&self, t: &Value, kind: &str, reviewed: Option<u64>) -> Result<()> {
        if !resumable(t) || self.safe_mode {
            bail!(Said::new("e.limit_unavailable"));
        }
        let id = t["id"].as_str().unwrap_or_default();
        let attempt = t["attempt"].as_i64().unwrap_or_default();
        if reviewed.is_none() && matches!(kind, "loop" | "timeout") {
            let reason = if kind == "loop" { "e.review_loop" } else { "e.review_timeout" };
            bail!(Said::new(reason).with("attempt", attempt));
        }
        let sid = t["session_id"].as_str().unwrap_or_default();
        self.adopt(sid)?;
        self.require_readable(sid)?;
        let session = self.rt.sessions.get(sid)?;
        if session.settings.token_budget.is_some_and(|max| session.input_tokens + session.output_tokens >= max) {
            bail!(Said::new("e.session_budget"));
        }
        // Another process may have resumed the same stop. An old decision
        // must never reopen a subsequent attempt, or interrupt a newer turn.
        let n = self.rt.db.exec(
            "UPDATE agent_tasks SET state='queued', recovery='continuing', error='', result='',
               finished_at=NULL, updated_at=?2, failures=0, recoveries=0, origin='operator'
             WHERE id=?1 AND state='failed' AND attempt=?3 AND recovery=?4
               AND NOT EXISTS (SELECT 1 FROM kv WHERE key='session.quarantine.'||?5)
               AND (deadline IS NULL OR deadline>?2)
               AND NOT EXISTS (SELECT 1 FROM tool_executions WHERE session_id=?5 AND status='started' AND mutates=1)
               AND NOT EXISTS (SELECT 1 FROM agent_tasks x WHERE x.session_id=?5 AND x.id!=?1
                 AND (x.started_at>agent_tasks.finished_at OR x.state NOT IN ('completed','failed','interrupted','cancelled')))
               AND EXISTS (SELECT 1 FROM sessions WHERE id=?5 AND status='active' AND state NOT IN ('paused','stopped'))",
            params![id,now(),attempt,t["recovery"].as_str(),sid],
        )?;
        if n != 1 {
            bail!(Said::new("e.limit_changed"));
        }
        self.announce(id, "queued")?;
        self.wake.notify_one();
        Ok(())
    }

    /// Run the same prompt again as a new task.
    pub fn retry_task(&self, id: &str, request_id: Option<String>) -> Result<Value> {
        let t = self.task_row(id)?;
        if limited(&t).is_some() {
            bail!(Said::new("e.use_task_resume"));
        }
        if !finished(t["state"].as_str().unwrap_or("")) || t["state"] == "completed" {
            bail!(Said::new("e.only_a_failed_cancelled_or_interrupted_task"));
        }
        let s = |k: &str| t[k].as_str().unwrap_or_default().to_string();
        self.submit(Submit {
            request_id,
            session: s("session_id"),
            prompt: s("prompt"),
            title: s("title"),
            background: t["background"] != 0,
            priority: Some(Priority::from_level(t["priority"].as_u64().unwrap_or(2) as u8)),
            parent: t["parent_id"].as_str().map(String::from),
            labels: serde_json::from_value(t["labels"].clone()).unwrap_or_default(),
            timeout_secs: t["timeout_secs"].as_u64(),
            notify: Some(t["notify"] != 0),
            effort: t["overrides"]["effort"].as_str().map(String::from),
            model: t["overrides"]["model"].as_str().map(String::from),
            kept: serde_json::from_value(t["overrides"]["images"].clone()).unwrap_or_default(),
            ..Default::default()
        })
    }

    pub fn set_priority(&self, id: &str, p: Priority) -> Result<Value> {
        let t = self.task_row(id)?;
        let id = t["id"].as_str().unwrap_or_default();
        self.rt
            .db
            .exec("UPDATE agent_tasks SET priority=?2, updated_at=?3 WHERE id=?1", params![id, p as u8, now()])?;
        let t = self.task(id)?;
        self.hub.emit(t["session"].as_str().unwrap_or(""), Some(id), "task.progress", t.clone());
        self.wake.notify_one();
        Ok(t)
    }

    // ---- dispatching ----

    pub(crate) fn outcome_stats(&self) -> (usize, i64) {
        let ends = lock(&self.ends);
        let oldest = ends.values().map(|e| e.at.as_str()).min().and_then(parse_time);
        (ends.len(), oldest.map_or(0, |t| (chrono::Utc::now() - t).num_milliseconds().max(0)))
    }

    pub(crate) async fn dispatch(&self) -> Result<()> {
        let Some(_pass) = self.rt.gate.enter().await else { return Ok(()) };
        let _one = self.dispatching.lock().await;
        if self.stop.is_cancelled() || self.safe_mode || self.ops.get().is_some_and(|o| o.disk_critical()) {
            return Ok(());
        }
        let rows = self.rt.db.rows(
            &format!(
                "SELECT t.*, s.state AS session_state, s.workspace, (SELECT max(x.started_at) FROM agent_tasks x WHERE x.session_id=t.session_id) AS served
                 FROM agent_tasks t JOIN sessions s ON s.id=t.session_id
                 WHERE t.state IN ({WAITING}) AND s.status='active'
                 AND NOT EXISTS (SELECT 1 FROM kv WHERE key='session.quarantine.'||s.id)
                 ORDER BY t.priority, served, t.created_at, t.id LIMIT 1000"
            ),
            [],
        )?;
        let limits = &self.rt.config.limits;
        for t in rows {
            let s = |k: &str| t[k].as_str().unwrap_or_default();
            let (id, session) = (s("id"), s("session_id"));
            // Bound backlog growth without evicting an uncertain result.
            if lock(&self.ends).len() >= limits.max_running_tasks {
                break;
            }
            if lock(&self.ends).contains_key(id) {
                continue; // It was cancelled, which is not stored yet.
            }
            if self.mode == Mode::Standalone && !lock(&self.owned).contains(session) {
                continue;
            }
            if self.mode == Mode::Daemon && t["origin"] == "standalone" {
                continue; // Belongs to an interface that will run it itself.
            }
            let time = now();
            if t["deadline"].as_str().is_some_and(|d| d <= time.as_str()) {
                self.mark_waiting(id, "failed", "the deadline passed before the task could start")?;
                continue;
            }
            if t["not_before"].as_str().is_some_and(|n| n > time.as_str()) {
                continue;
            }
            match self.dependencies(&t["depends_on"])? {
                Some(true) => {}
                Some(false) => {
                    if s("state") != "waiting_for_dependency" {
                        self.mark_waiting(id, "waiting_for_dependency", "")?;
                    }
                    continue;
                }
                None => {
                    self.mark_waiting(id, "failed", "a task it depends on did not complete")?;
                    continue;
                }
            }
            if s("state") == "scheduled" || s("state") == "waiting_for_dependency" {
                self.mark_waiting(id, "queued", "")?;
            }
            if self.rt.subagents.working(&[session.into()]).is_some() {
                // Its own work comes first; two would mix up the conversation.
                continue;
            }
            let priority = Priority::from_level(t["priority"].as_u64().unwrap_or(2) as u8);
            let mut reserved = {
                let running = lock(&self.running);
                let urgent = priority <= Priority::High;
                let slots =
                    if urgent { limits.max_running_tasks } else { limits.max_running_tasks - limits.reserved_tasks };
                let pressure = !urgent && self.under_pressure.load(Ordering::Relaxed);
                if self.in_use(running.len()) >= slots || pressure || matches!(s("session_state"), "paused" | "stopped")
                {
                    continue;
                }
                drop(running);
                // Until the task counts as running.
                let Some(r) = self.try_reserve(session) else { continue };
                r
            };
            let since = clocks();
            if !reserved.claim()? {
                continue;
            }
            // The process may have lost an in-memory cancellation of a retry.
            // Check only after acquiring the session and guard against a newer attempt.
            let attempt = t["attempt"].as_i64().unwrap_or_default();
            if attempt > 0 && self.uncertain_path(id, attempt).try_exists().unwrap_or(true) {
                let n = self.rt.db.exec(
                    &format!(
                        "UPDATE agent_tasks SET state='interrupted', recovery='requires_verification',
                               finished_at=?3, updated_at=?3 WHERE id=?1 AND attempt=?2 AND state IN ({WAITING})"
                    ),
                    params![id, attempt, now()],
                )?;
                if n != 0 {
                    self.clear_uncertain(id, attempt);
                    self.announce(id, "interrupted")?;
                }
                continue;
            }
            if healix_agent::undo::unfinished(&self.rt.db, session)?.is_some() {
                // The task waits until the files are what they were.
                drop(reserved);
                self.settle_later(session);
                continue;
            }
            let dir = s("workspace");
            if self.workspace_policy(dir)? == "exclusive" {
                let busy = lock(&self.running)
                    .values()
                    .any(|r| crate::workspace::overlaps(&r.session.workspace.to_string_lossy(), dir));
                if busy {
                    continue;
                }
            }
            self.launch(&t, since)?;
        }
        Ok(())
    }

    /// All complete, still open, or one of them failed (`None`).
    fn dependencies(&self, ids: &Value) -> Result<Option<bool>> {
        let mut ready = true;
        for d in ids.as_array().into_iter().flatten().filter_map(Value::as_str) {
            let mut row = self.rt.db.row("SELECT state FROM agent_tasks WHERE id=?1", [d])?;
            if row.is_none() {
                // Older versions kept what was typed.
                row = self.rt.db.row("SELECT state FROM agent_tasks WHERE id LIKE '%'||?1", [d])?;
            }
            match row {
                Some(r) if r["state"] == "completed" => {}
                Some(r) if finished(r["state"].as_str().unwrap_or("")) => return Ok(None),
                Some(_) => ready = false,
                None => return Ok(None),
            }
        }
        Ok(Some(ready))
    }

    fn launch(&self, t: &Value, since: Confirmation) -> Result<()> {
        let _control = lock(&self.task_control);
        let id = t["id"].as_str().unwrap_or_default();
        // The claim itself changes which steps belong to the current task.
        let steps = self.steps_or_none(t["session_id"].as_str().unwrap_or_default());
        let claim = self.rt.db.tx(|c| Ok(c.execute(
            &format!("UPDATE agent_tasks SET state='running', attempt=attempt+1, started_at=coalesce(started_at,?2), updated_at=?2
                      WHERE id=?1 AND state IN ({WAITING}) AND attempt=?3
                      AND EXISTS (SELECT 1 FROM locks WHERE resource='session:'||agent_tasks.session_id
                                  AND owner=?4 AND expires_at>?2)
                      AND NOT EXISTS (SELECT 1 FROM kv WHERE key='session.quarantine.'||agent_tasks.session_id)
                      AND EXISTS (SELECT 1 FROM sessions WHERE id=agent_tasks.session_id
                                  AND status='active' AND state NOT IN ('paused','stopped'))"),
            params![id, now(), t["attempt"].as_i64(), self.owner()],
        )?));
        match claim {
            Ok(0) => Ok(()),
            Err(e) => self.mark_waiting(id, "failed", &format!("{e:#}")),
            Ok(_) => match self.start_claimed(t, &steps, since) {
                Ok(()) => Ok(()),
                Err(e) => self.mark(id, "failed", &format!("{e:#}")),
            },
        }
    }

    fn start_claimed(&self, t: &Value, steps: &Value, since: Confirmation) -> Result<()> {
        let me = self.me.upgrade().context("shutting down")?;
        let pass = self.rt.gate.try_enter().context("shutting down")?;
        let id = t["id"].as_str().unwrap_or_default().to_string();
        let info = self.rt.sessions.get(t["session_id"].as_str().unwrap_or(""))?;
        let session = self.session(&info, &t["overrides"])?;
        session.pause.store(false, Ordering::Relaxed);
        self.rt.sessions.repair(&info.id)?;
        if t["recovery"] == "continuing" {
            let notice = Message::notice(
                "The operator requested a new turn after a limit. Continue the unfinished work. \
                 Use recorded results, avoid repeating completed calls and verify uncertain changes before proceeding.",
            );
            self.rt.sessions.append(&info.id, &notice)?;
            self.rt.db.exec("UPDATE agent_tasks SET recovery=NULL WHERE id=?1 AND recovery='continuing'", [&id])?;
        }
        let first = (t["started"] == 0).then(|| {
            let text = |k: &str| t[k].as_str().unwrap_or("").to_string();
            (text("prompt"), text("origin"))
        });
        let at = Instant::now();
        let deadline = t["deadline"]
            .as_str()
            .and_then(parse_time)
            .map(|d| (at + (d - chrono::Utc::now()).to_std().unwrap_or_default(), Stop::Deadline));
        let timeout = t["timeout_secs"].as_u64().map(|s| (at + Duration::from_secs(s), Stop::Timeout));
        let ends = [deadline, timeout].into_iter().flatten().min_by_key(|(t, _)| *t);
        // The same after an interruption, so that all of the work is one.
        let prompt = t["prompt"].as_str().unwrap_or("");
        let mut turn = healix_agent::session::Turn::new(&id, &info.id, prompt);
        turn.attempt = t["attempt"].as_i64().map(|previous| previous + 1);
        turn.attended = by_person(t["origin"].as_str().unwrap_or(""));
        if turn.attended {
            healix_agent::grants::begin(&self.rt.db, &info.id, &id)?;
        }
        self.rt.db.begin_approved(&info.id, turn.attended, &id)?;
        session.live().turn = Some(turn);
        let cancel = CancellationToken::new();
        let reason = Arc::new(Mutex::new(None));
        let lost = CancellationToken::new();
        let running = Arc::new(Running {
            task: id.clone(),
            cancel: cancel.clone(),
            reason: reason.clone(),
            session: session.clone(),
            ends,
            lost: lost.clone(),
            confirmed: Mutex::new(since),
        });
        lock(&self.running).insert(info.id.clone(), running.clone());
        lock(&self.watches).push(Arc::downgrade(&running));
        if let Err(e) = self.announce(&id, "running") {
            // Nothing runs, and nothing else would ever let go of the session.
            lock(&self.running).remove(&info.id);
            return Err(e);
        }
        // What earlier work has finished is not part of this.
        self.tell_new_steps(&info.id, steps);
        {
            let mut activity = lock(&self.activity);
            let a = activity.entry(info.id.clone()).or_default();
            a.activity = "waiting_for_model".into();
            a.tool.clear();
            a.tools_running = 0;
            a.changed_files = Some(0);
        }
        if let Err(e) = self.set_state(&info.id, "running") {
            lock(&self.running).remove(&info.id);
            return Err(e);
        }

        let kind = kind(&info.preset);
        let stopped = cancel.clone();
        let mut row = t.clone();
        row["attempt"] = json!(t["attempt"].as_i64().unwrap_or(0) + 1);
        tokio::spawn(async move {
            let _pass = pass;
            running.check_time();
            if lost.is_cancelled() {
                me.gone(&info.id, &id);
                return;
            }
            let ui = Arc::new(HubUi::new(&me, &info.id, &id, row["attempt"].as_i64().unwrap_or_default()));
            // A separate task, so that a panic ends this turn and not the server.
            let (rt, s, u, c) = (me.rt.clone(), session, ui.clone(), cancel.clone());
            let (server, task) = (me.clone(), id.clone());
            let mut turn = tokio::spawn(async move {
                let shown: Arc<dyn Ui> = u.clone();
                if let Some((prompt, origin)) = first {
                    let u = shown;
                    rt.admit(&s, &prompt, &u, &c).await?;
                    server.enter(&s.id, &task, &prompt, &origin, None)?;
                    // Only what a person wrote names files; text from
                    // elsewhere could name any.
                    if by_person(&origin) {
                        rt.attach_all(kind, &s, (&task, &prompt), &u, &c).await;
                    }
                } else {
                    rt.attach_missing(kind, &s, server.missing_images(&s.id, &task)?, &shown);
                }
                rt.run_turn_for(kind, &s, "", u, &c).await
            });
            let r = tokio::select! {
                biased;
                // Not asked to stop: an answer that it gives now would stand
                // beside the one that the other process has written.
                _ = lost.cancelled() => {
                    turn.abort();
                    let _ = turn.await;
                    me.gone(&info.id, &id);
                    return;
                }
                r = &mut turn => r,
            };
            let r = r.unwrap_or_else(|e| Err(anyhow::anyhow!(Said::new("e.the_task_crashed").with("error", &e))));
            ui.flush();
            let why = lock(&reason).clone();
            let row = me.task_row(&id).ok().filter(|fresh| fresh["attempt"] == row["attempt"]).unwrap_or(row);
            if lost.is_cancelled() {
                me.gone(&info.id, &id);
                return;
            }
            let end = me.outcome(&info.id, &row, r, why);
            me.conclude(end, &row, &reason, &stopped).await;
            if me.mode == Mode::Daemon
                && !lock(&me.owned).contains(&info.id)
                && let Some(_guard) = me.try_reserve(&info.id)
            {
                let _ = me.rt.db.unlock(&format!("session:{}", info.id), &me.owner());
            }
            me.wake.notify_one();
            me.entitle(&info.id).await;
        });
        Ok(())
    }

    /// Give the session a title that fits what it is about by now.
    async fn entitle(&self, session: &str) {
        let done = self
            .rt
            .db
            .row("SELECT state FROM agent_tasks WHERE session_id=?1 AND state='completed' LIMIT 1", [session]);
        if self.stop.is_cancelled() || !matches!(done, Ok(Some(_))) {
            return;
        }
        let cancel = self.stop.child_token();
        let work = healix_agent::title::refresh(&self.rt, session, &cancel);
        match tokio::time::timeout(Duration::from_secs(60), work).await {
            Ok(Ok(true)) => {
                if let Err(e) = self.changed(session, "session.updated") {
                    tracing::warn!("{e:#}");
                }
            }
            Ok(Ok(false)) => {}
            // The first prompt remains the title.
            Ok(Err(e)) => tracing::info!("no title for {session}: {e:#}"),
            Err(_) => tracing::info!("no title for {session}: it took too long"),
        }
    }

    /// Pictures of a task, and of those that joined it, that are not in the
    /// conversation although their prompt is: the program ended in between.
    fn missing_images(&self, session: &str, id: &str) -> Result<Vec<Image>> {
        let tasks = self.rt.db.rows(
            "SELECT id FROM agent_tasks WHERE session_id=?1 AND started=1 AND json_extract(overrides,'$.images') IS NOT NULL
             AND (id=?2 OR state='completed' AND result=?3) ORDER BY started_at, created_at, id",
            params![session, id, joined_to(id)],
        )?;
        if tasks.is_empty() {
            return Ok(vec![]);
        }
        // Also what was compacted: the model has seen that.
        let history = self.rt.sessions.history(session)?;
        let mut out = vec![];
        for t in &tasks {
            let t = self.task_row(t["id"].as_str().unwrap_or(""))?;
            // The same picture may have come with an earlier prompt.
            let since = t["overrides"]["entered"].as_i64().unwrap_or(0);
            let there = |i: &Image| history.iter().any(|(q, m)| *q > since && m.images().iter().any(|h| h.same(i)));
            let images: Vec<Image> = serde_json::from_value(t["overrides"]["images"].clone()).unwrap_or_default();
            out.extend(images.into_iter().filter(|i| !there(i)));
        }
        Ok(out)
    }

    /// Put the prompt of a task into the conversation exactly once, even if the
    /// process dies right here. With `joined`, the task ends with that, as
    /// part of the one named. False if it is not waiting any more.
    fn enter(&self, session: &str, id: &str, prompt: &str, origin: &str, joined: Option<&str>) -> Result<bool> {
        let body = serde_json::to_string(&Message::user(prompt))?;
        let entered = self.rt.db.message_tx(session, &body, |c, put| {
            let current: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM locks l JOIN agent_tasks t ON l.resource='session:'||t.session_id
                 WHERE t.id=?1 AND t.session_id=?2 AND t.state='running' AND l.owner=?3 AND l.expires_at>?4)",
                params![joined.unwrap_or(id),session,self.owner(),now()],|r| r.get(0)
            )?;
            anyhow::ensure!(current, Said::new("e.task_lost_ownership"));
            let n = match joined {
                None => c.execute("UPDATE agent_tasks SET started=1 WHERE id=?1 AND started=0", [id])?,
                Some(to) => c.execute(
                    "UPDATE agent_tasks SET started=1, state='completed', result=?2, started_at=?3, finished_at=?3, updated_at=?3
                     WHERE id=?1 AND state='queued' AND started=0",
                    params![id, joined_to(to), now()],
                )?,
            };
            if n > 0 {
                let seq = put("user", &now())?;
                c.execute(
                    "UPDATE agent_tasks SET overrides=json_set(overrides,'$.entered',?2)
                     WHERE id=?1 AND json_extract(overrides,'$.images') IS NOT NULL",
                    params![id, seq],
                )?;
            }
            Ok(n > 0)
        })?;
        if entered {
            self.rt.sessions.set_objective(session, prompt)?;
            self.hub.emit(session, Some(id), "message.user", json!({"text": prompt, "origin": origin}));
            if joined.is_some() {
                self.hub.emit(session, Some(id), "task.completed", self.task(id)?);
            }
        }
        Ok(entered)
    }

    /// What came of the work of a task that ran. Said once, so that trying
    /// again to store it cannot make something else of it.
    fn outcome(&self, session: &str, t: &Value, r: Result<TurnOutcome>, stop: Option<Stop>) -> End {
        lock(&self.activity).entry(session.into()).and_modify(|a| {
            a.activity.clear();
            a.tools_running = 0;
            a.tool.clear();
        });
        lock(&self.questions).remove(session);
        self.hub.drop_deltas(session);
        let mut end = End {
            session: session.into(),
            task: t["id"].as_str().unwrap_or("").into(),
            attempt: t["attempt"].as_i64().unwrap_or_default(),
            at: now(),
            idle: "idle",
            steps: self.steps_or_none(session),
            ..Default::default()
        };
        if let Ok(o) = &r {
            end.result = Some(redact(&o.text));
            end.used = [o.steps as i64, o.input_tokens as i64, o.output_tokens as i64];
        }
        let (state, error) = match (r, stop) {
            (_, Some(Stop::Shutdown)) => {
                // Continues when a daemon starts again; another interface's
                // prompt waits for its operator.
                if self.mode == Mode::Daemon {
                    ("recovering", String::new())
                } else {
                    end.recovery = Some("safe_to_resume");
                    ("interrupted", "the program ended while the task was running".into())
                }
            }
            (Ok(o), None) if o.stop == StopKind::Completed => {
                // Keep the tool results. A warning is not an assistant message.
                if o.text.trim().is_empty() {
                    end.recovery = Some("empty_answer");
                }
                ("completed", String::new())
            }
            (Ok(o), None) if o.stop == StopKind::EmptyAnswer => {
                end.recovery = Some("empty_answer");
                ("failed", Said::new("browser.emptyAnswer").to_string())
            }
            (Ok(o), None) if o.stop == StopKind::Paused => ("paused", String::new()),
            (_, Some(Stop::Operator(by))) => ("cancelled", format!("cancelled by {by}")),
            (_, Some(Stop::Deadline)) => ("failed", "the deadline passed".into()),
            (_, Some(Stop::Timeout)) => {
                end.recovery = Some("limit.timeout");
                ("failed", Said::new("task.limit.timeout").to_string())
            }
            (Ok(o), None) if o.stop == StopKind::Incomplete => {
                ("failed", Said::new("reason.the_model_did_not_finish_the_answer").to_string())
            }
            (Ok(o), None) if o.stop == StopKind::Refused => {
                ("failed", Said::new("reason.the_model_declined_to_answer").to_string())
            }
            (Ok(o), None) => {
                end.recovery = o.stop.limit();
                let why = end
                    .recovery
                    .and_then(|k| k.strip_prefix("limit."))
                    .and_then(|k| healix_core::Lang::En.task_limit(k))
                    .unwrap_or_else(|| Said::new("e.task_stopped").to_string());
                ("failed", why)
            }
            (Err(e), None) => {
                let (n, max) = (t["failures"].as_i64().unwrap_or(0) + 1, t["max_attempts"].as_i64().unwrap_or(1));
                if n < max {
                    let wait = Duration::from_secs(5 * (1 << n.clamp(0, 6)));
                    end.not_before = Some(fmt_time(chrono::Utc::now() + wait));
                    ("retrying", format!("attempt {n} of {max}: {e:#}"))
                } else {
                    end.idle = "failed";
                    ("failed", format!("{e:#}"))
                }
            }
        };
        (end.state, end.error) = (state, redact(&error));
        end
    }

    // A marker can only inhibit automatic resumption. Never accept a result,
    // permission, path or instruction from a file. A new attempt has a new key.
    fn uncertain_path(&self, id: &str, attempt: i64) -> std::path::PathBuf {
        let key = healix_core::sha256_hex(format!("{id}:{attempt}"));
        self.rt.db.path().with_file_name(format!(".uncommitted-{key}"))
    }

    fn note_uncertain(&self, end: &End) {
        let p = self.uncertain_path(&end.task, end.attempt);
        if let Err(e) = std::fs::File::create_new(p).and_then(|file| file.sync_all())
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            tracing::error!(task = %end.task, "cannot mark a pending task outcome: {e}");
        }
    }

    fn clear_uncertain(&self, id: &str, attempt: i64) {
        if let Err(e) = std::fs::remove_file(self.uncertain_path(id, attempt))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(task = %id, "cannot remove task outcome marker: {e}");
        }
    }

    /// Store how a task ended, and announce it. After an error it can be
    /// called again: an outcome that is recorded, this one or another, stays.
    fn record(&self, end: &mut End, active: bool) -> Result<()> {
        let (session, id) = (end.session.as_str(), end.task.as_str());
        if !end.recorded {
            // Cover a process loss during the very first write, before
            // tell_end has a chance to buffer anything. Never trust file data.
            if finished(end.state) {
                self.note_uncertain(end);
            }
            let [steps, input, output] = end.used;
            let open = if end.cancelled { format!("{LIVE},{WAITING},'recovering','paused'") } else { LIVE.into() };
            // While running, never commit past a lost lease. When replaying a
            // buffered outcome after release, another process must not own it.
            let n = self.rt.db.critical_tx(|c| Ok(c.execute(
                &format!(
                    "UPDATE agent_tasks SET state=?2, error=CASE WHEN ?3='' THEN error ELSE ?3 END, updated_at=?4,
                     finished_at=?5, result=coalesce(?6,result), steps=steps+?7, input_tokens=input_tokens+?8,
                     output_tokens=output_tokens+?9, not_before=coalesce(?10,not_before), recovery=coalesce(?11,recovery),
                     failures=failures+(?2='retrying')
                     WHERE id=?1 AND state IN ({open}) AND attempt=?12
                       AND NOT EXISTS (SELECT 1 FROM locks WHERE resource='session:'||agent_tasks.session_id
                                       AND owner<>?13)
                       AND (NOT ?14 OR EXISTS (SELECT 1 FROM locks WHERE resource='session:'||agent_tasks.session_id
                                                AND owner=?13 AND expires_at>?15))"
                ),
                params![
                    id,
                    end.state,
                    end.error,
                    end.at,
                    finished(end.state).then_some(&end.at),
                    end.result,
                    steps,
                    input,
                    output,
                    end.not_before,
                    end.recovery,
                    end.attempt,
                    self.owner(),
                    active,
                    now()
                ],
            )?))?;
            end.recorded = true;
            end.used = [0; 3];
            lock(&self.ends).remove(id);
            if n != 0 && finished(end.state) {
                self.clear_uncertain(id, end.attempt);
            }
            if n == 0 {
                // A late result must not change the session of a newer attempt.
                return Ok(());
            }
            self.announce(id, end.state)?;
        }
        self.tell_new_steps(session, &end.steps);
        if self.rt.db.count("SELECT count(*) FROM sessions WHERE id=?1", [session])? == 0 {
            return Ok(()); // It was deleted.
        }
        {
            // Held, so that no other task starts between the look and the change.
            let running = lock(&self.running);
            let state = self.rt.sessions.get(session)?.state;
            let mine = running.get(session).is_none_or(|r| r.task == id);
            if mine && live(&json!({"state": state})) {
                self.rt.sessions.set_state(session, end.idle)?;
            }
        }
        self.changed(session, "session.updated")
    }

    /// The same if that is not possible, as on a full disk: whoever listens is
    /// told at once, and until it is stored this process answers with it.
    fn tell_end(&self, end: &End, t: &Value) {
        if !end.recorded {
            if finished(end.state) {
                self.note_uncertain(end);
            }
            lock(&self.ends).insert(end.task.clone(), end.clone());
        }
        let t = self.task(&end.task).unwrap_or_else(|_| self.task_json(&end.on(t)));
        self.hub.tell(&end.session, Some(&end.task), kind_of(end.state), t);
    }

    /// Store the end of a task, for a while also if that does not work at
    /// first, and let go of the session. Nothing else starts in it meanwhile.
    async fn conclude(&self, mut end: End, t: &Value, reason: &Mutex<Option<Stop>>, cancel: &CancellationToken) {
        if let Some(s) = self.opened(&end.session) {
            s.live().auto.finish(&end.task);
        }
        let until = Instant::now() + KEEP_TRYING;
        let mut pause = Duration::from_millis(250);
        let mut told = false;
        loop {
            // The work is over, but the person did not want it to go on later.
            if let Some(by) = unheard(&end, reason) {
                end.state = "cancelled";
                end.error = redact(&format!("cancelled by {by}"));
                (end.at, end.idle, end.not_before, end.recovery) = (now(), "idle", None, None);
                (end.cancelled, end.recorded, told) = (true, false, false);
            }
            let stored = self.record(&mut end, true);
            if let Err(e) = &stored {
                tracing::error!(task = %end.task, "recording the outcome failed: {e:#}");
                if !std::mem::replace(&mut told, true) {
                    self.tell_end(&end, t);
                }
            }
            if stored.is_ok() || self.stop.is_cancelled() || Instant::now() >= until {
                // Who cancels finds the task here, or not running any more.
                let mut running = lock(&self.running);
                if unheard(&end, reason).is_none() {
                    running.remove(&end.session);
                    return;
                }
                continue;
            }
            tokio::select! {
                _ = tokio::time::sleep(pause) => {}
                // One last time.
                _ = self.stop.cancelled() => {}
                _ = cancel.cancelled(), if !cancel.is_cancelled() => {}
            }
            pause = (pause * 2).min(Duration::from_secs(10));
        }
    }

    /// Work stopped because another process has the session. What that says of
    /// the task counts.
    fn gone(&self, session: &str, id: &str) {
        self.revoke_auto(session);
        self.hub.invalidate_preview(session);
        lock(&self.questions).remove(session);
        lock(&self.activity).remove(session);
        lock(&self.owned).remove(session);
        lock(&self.running).remove(session);
        self.invalidate_approvals(session, id);
        tracing::error!(task = %id, session = %session, "session ownership is no longer certain");
        // Nobody deals with it if the lease was only removed.
        if matches!(self.claim(session), Ok(true)) {
            if let Err(e) = self.recover(Some(session)) {
                tracing::error!(task = %id, "recovering it failed: {e:#}");
            }
            let _ = self.rt.db.unlock(&format!("session:{session}"), &self.owner());
        }
        match self.task(id) {
            Ok(t) => self.hub.tell(session, Some(id), kind_of(t["state"].as_str().unwrap_or("")), t),
            Err(e) => tracing::error!(task = %id, "{e:#}"),
        }
        self.wake.notify_one();
    }

    /// `crashed` counts it as an end that nobody wanted.
    fn recovery(&self, id: &str, class: &str, crashed: bool) -> Result<()> {
        self.rt.db.exec(
            "UPDATE agent_tasks SET recovery=?2, recoveries=recoveries+?3 WHERE id=?1",
            params![id, class, crashed],
        )?;
        Ok(())
    }

    /// Deal with tasks that were running when their process died. Whether a
    /// change in progress took effect is unknown, so such a task waits for a
    /// person; everything else continues after its last completed step.
    pub(crate) fn recover(&self, session: Option<&str>) -> Result<()> {
        // These have ended here. Another run would do their work twice.
        let ends: Vec<End> = lock(&self.ends).values().cloned().collect();
        for mut end in ends.into_iter().filter(|e| session.is_none_or(|s| s == e.session)) {
            if lock(&self.running).get(&end.session).is_some_and(|r| r.task == end.task) {
                continue;
            }
            if let Err(e) = self.record(&mut end, false) {
                tracing::error!(task = %end.task, "recording the outcome failed again: {e:#}");
            }
        }
        let rows = self.rt.db.rows(
            &format!(
                "SELECT * FROM agent_tasks WHERE state IN ({LIVE},'recovering') AND (?1 IS NULL OR session_id=?1)"
            ),
            [session],
        )?;
        for t in rows {
            let s = |k: &str| t[k].as_str().unwrap_or_default();
            let (id, sid) = (s("id"), s("session_id"));
            if lock(&self.running).get(sid).is_some_and(|r| r.task == id) {
                continue;
            }
            if lock(&self.ends).contains_key(id) {
                continue;
            }
            let Some(mut reserved) = self.try_reserve(sid) else { continue };
            if !reserved.claim()? {
                continue; // Alive here, or in another process.
            }
            // This snapshot may have survived a concurrent recovery or launch.
            if self.rt.db.count(
                &format!(
                    "SELECT count(*) FROM agent_tasks WHERE id=?1 AND attempt=?2 AND state IN ({LIVE},'recovering')"
                ),
                params![id, t["attempt"].as_i64()],
            )? == 0
            {
                continue;
            }
            let open = self.rt.db.count(
                "SELECT count(*) FROM tool_executions WHERE session_id=?1 AND status='started' AND mutates=1",
                [sid],
            )?;
            // Repair consumes the evidence (started rows and missing answers).
            // Keep the decision if we crash again before the task changes state.
            let mut verify = t["recovery"] == "requires_verification";
            let mut require_check = || {
                if !verify {
                    self.recovery(id, "requires_verification", false)?;
                    verify = true;
                }
                Ok(())
            };
            let attempt = t["attempt"].as_i64().unwrap_or_default();
            let uncertain = self.uncertain_path(id, attempt).try_exists().unwrap_or(true);
            // Safe reads may resume after confirmed exit. Never dispatch while a
            // command might still be active, even if it was classified as a read.
            if open > 0 || uncertain || self.interrupted_commands(id, attempt)?.iter().any(|c| c["state"] != "gone") {
                require_check()?;
            }
            let repaired = match self.rt.sessions.repair_guarded(sid, require_check) {
                Ok(n) => n,
                Err(error) => {
                    // Never turn a database error into a successful startup.
                    // Only isolate a confirmed, session-local read failure.
                    if error.is::<healix_storage::rusqlite::Error>() {
                        return Err(error);
                    }
                    let Some(reason) = self.transcript_issue(sid)? else { return Err(error) };
                    self.quarantine(sid, reason)?;
                    if uncertain {
                        self.clear_uncertain(id, attempt);
                    }
                    continue;
                }
            };
            // One that was stopped in good order waits as `recovering`.
            let crashed = t["state"] != "recovering";
            let crashes = t["recoveries"].as_i64().unwrap_or(0);
            let (class, state, why) = if verify {
                (
                    "requires_verification",
                    "interrupted",
                    "the process ended before a change was fully recorded. Check its effects before resuming this task",
                )
            } else if crashed && crashes >= MAX_RECOVERIES {
                ("requires_manual_intervention", "interrupted", "the process ended repeatedly while running this task")
            } else if t["origin"] == "standalone" {
                ("safe_to_resume", "interrupted", "the program ended while the task was running")
            } else {
                ("safe_to_resume", "queued", "")
            };
            self.recovery(id, class, crashed)?;
            self.mark(id, state, why)?;
            if uncertain {
                self.clear_uncertain(id, attempt);
            }
            self.rt.sessions.set_state(sid, if state == "queued" { "recovering" } else { "idle" })?;
            self.changed(sid, "session.recovered")?;
            self.rt.db.audit("system", "task.recovered", id, &json!({"class": class, "answered_calls": repaired}))?;
        }
        Ok(())
    }

    /// A person said something for the running work that is in no prompt of it.
    pub(crate) fn answered_in_work(&self, session: &str) -> Result<()> {
        let sql = "UPDATE agent_tasks SET overrides=json_set(overrides,'$.answered',json('true')) WHERE session_id=?1 AND state IN";
        self.rt.db.exec(&format!("{sql} ({LIVE})"), [session])?;
        Ok(())
    }

    /// Give the answer of an operator, or `None` to decline.
    pub fn answer(&self, session: &str, question: &str, text: Option<String>) -> Result<()> {
        let q = {
            let mut all = lock(&self.questions);
            match all.get(session) {
                Some(q) if q.id == question || question.is_empty() => {}
                _ => bail!(Said::new("e.this_question_is_no_longer_open")),
            }
            // Before the work hears of it.
            self.answered_in_work(session)?;
            all.remove(session).context("question")?
        };
        let shown = text.as_deref().map(redact);
        self.hub.emit(session, None, "input.resolved", json!({"id": q.id, "text": shown}));
        match q.reply {
            Reply::Text(answer) => drop(answer.send(text)),
            // From a client that does not know plans. It never agrees.
            Reply::Plan(p) => drop(p.answer.send(text.map_or(PlanAnswer::Unavailable, PlanAnswer::Declined))),
        }
        Ok(())
    }
}

/// Only a server-recorded boundary can permit continuation. Error prose
/// and the text of a model response have no bearing on this decision.
fn limited(row: &Value) -> Option<&str> {
    if row["state"] != "failed" {
        return None;
    }
    let kind = row["recovery"].as_str()?.strip_prefix("limit.")?;
    matches!(kind, "steps" | "tokens" | "time" | "loop" | "timeout").then_some(kind)
}

fn resumable(t: &Value) -> bool {
    t["started"] == 1 && t["depth"] == 0 && by_person(t["origin"].as_str().unwrap_or(""))
}

fn outcome_fields(t: &mut Value) {
    if t["recovery"] == "empty_answer" && matches!(t["state"].as_str(), Some("completed" | "failed")) {
        t["empty_answer"] = json!(true);
    }
    if let Some(kind) = limited(t) {
        t["limit_kind"] = json!(kind);
        t["can_resume"] = json!(resumable(t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{CreateSession, Options};
    use healix_agent::AgentEvent;
    use healix_core::{Config, Paths};
    use healix_storage::Db;

    #[tokio::test]
    async fn activity_summary_is_transient_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let session = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
        let ui = HubUi::new(&s, &session, "task", 1);
        s.set_state(&session, "running").unwrap();
        let filter = healix_client::Filter { session, kinds: vec!["thinking.".into()], ..Default::default() };
        let mut feed = s.hub.lost(&filter);
        let secret = "summary-secret-canary";
        healix_core::redact::register(secret);
        ui.public_summary(format!("visible text {secret}"));
        feed.look();
        let events = feed.among(vec![], false);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "thinking.summary");
        let text = events[0].payload["text"].as_str().unwrap();
        assert!(text.contains("visible text") && !text.contains(secret));
        assert!(s.hub.after(&filter, 0, 10).unwrap().is_empty());
        s.shutdown().await;
    }

    #[tokio::test]
    async fn preview_never_broadcasts_split_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let session = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
        let ui = HubUi::new(&s, &session, "task", 1);
        let known = "fake-key-delta-canary";
        healix_core::redact::register(known);
        let filter = healix_client::Filter::default();
        for (value, needle) in [
            (known, known),
            ("sk-abcdefghijklmnopqrstuvwxyz", "abcdefghijk"),
            ("ghp_abcdefghijklmnopqrst", "abcdefghijk"),
            ("AKIA0123456789ABCDEF", "012345678"),
            ("xoxb-abcdefghijk", "abcdefghij"),
            ("eyJabcdefghijk.abcdefghijk.abcdef", "abcdefghijk"),
            ("Authorization: Bearer abcdefghijklmnop", "abcdefghijk"),
            ("postgres://bob:fakepass123@host", "fakepass"),
            ("DB_PASSWORD=letmein12", "letmein"),
            ("-----BEGIN PRIVATE KEY-----\nconfidential\n-----END PRIVATE KEY-----", "confidential"),
        ] {
            for cut in 1..value.len() {
                let mut live = s.hub.previews();
                for piece in ["안전 ", &value[..cut], &value[cut..], " done"] {
                    ui.event(AgentEvent::Text { delta: piece.into() });
                    ui.flush();
                }
                // A sentinel lets the test drain precisely what was published.
                s.hub.preview("stop", "other", "end".into());
                let mut shown = String::new();
                loop {
                    let event = tokio::time::timeout(Duration::from_secs(2), live.next(&filter)).await.unwrap();
                    if event.session == "stop" {
                        break;
                    }
                    shown.push_str(event.payload["text"].as_str().unwrap());
                }
                assert!(shown.starts_with("안전 ") && !shown.contains(needle), "{cut}: {shown}");
                ui.event(AgentEvent::TextReset);
                s.hub.invalidate_preview("stop");
            }
        }
        s.shutdown().await;
    }

    #[tokio::test]
    async fn sparse_text_reaches_the_screen_without_another_event() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let session = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
        let ui = HubUi::new(&s, &session, "task", 1);
        let filter = healix_client::Filter { session: session.clone(), ..Default::default() };
        let mut live = s.hub.previews();
        for piece in ["first", "next"] {
            ui.event(AgentEvent::Text { delta: piece.into() });
            let event = tokio::time::timeout(Duration::from_secs(1), live.next(&filter)).await.unwrap();
            assert_eq!(event.payload["text"], piece);
        }
    }

    #[tokio::test]
    async fn a_sibling_tool_is_still_active_after_a_call_ends() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let session = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
        let ui = HubUi::new(&s, &session, "task", 1);
        s.set_state(&session, "running").unwrap();
        for name in ["read", "glob"] {
            ui.event(AgentEvent::ToolStarted {
                call_id: name.into(),
                tool: name.into(),
                summary: String::new(),
                risk: "R0".into(),
            });
            ui.event(AgentEvent::FileChanged { path: "one.rs".into() });
        }
        ui.event(AgentEvent::ToolFinished {
            call_id: "glob".into(),
            tool: "glob".into(),
            ok: true,
            preview: String::new(),
            lines: 0,
            brief: String::new(),
            diff: false,
            duration_ms: 0,
        });
        let row = s.summary(&s.rt.sessions.get(&session).unwrap()).unwrap();
        assert_eq!(row["tool"], "read");
        assert_eq!(row["tools_running"], 1);
        assert_eq!(row["changed_files"], 1);
        s.shutdown().await;
    }

    #[tokio::test]
    async fn a_dispatch_snapshot_cannot_revive_cancelled_or_paused_work() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let session = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
        // Hold the real dispatcher while stepping through one dispatch ourselves.
        let _one = s.dispatching.lock().await;
        for state in ["cancelled", "paused"] {
            let t = s
                .submit(Submit { session: session.clone(), prompt: "do not run".into(), ..Default::default() })
                .unwrap();
            let id = t["id"].as_str().unwrap();
            let snapshot = s.task_row(id).unwrap();
            assert_eq!(snapshot["state"], "queued");
            if state == "cancelled" {
                s.cancel_task(id, "tester").unwrap();
            } else {
                s.pause_task(id).unwrap();
            }
            s.mark_waiting(id, "queued", "").unwrap();
            s.mark_waiting(id, "waiting_for_dependency", "").unwrap();
            s.mark_waiting(id, "failed", "deadline").unwrap();
            assert!(s.claim(&session).unwrap());
            s.launch(&snapshot, clocks()).unwrap();
            let row = s.task_row(id).unwrap();
            assert_eq!(row["state"], state);
            assert_eq!(row["attempt"], 0);
            assert!(row["started_at"].is_null());
            assert!(!lock(&s.running).contains_key(&session));
            assert_eq!(s.rt.db.count("SELECT count(*) FROM tool_executions", []).unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn a_missing_conversation_isolated_across_recovery_passes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let db = Db::open(&paths.database()).unwrap();
        db.convert_transcripts(healix_storage::TranscriptMode::Files).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), db).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let _one = s.dispatching.lock().await;
        let mut tasks = vec![];
        let mut file = None;
        for n in 0..10 {
            let cwd = dir.path().to_string_lossy().into_owned();
            let session = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
            s.rt.sessions.append(&session, &Message::notice("previous work")).unwrap();
            if n == 0 {
                file = Some(
                    std::fs::read_dir(paths.database().with_file_name("sessions"))
                        .unwrap()
                        .next()
                        .unwrap()
                        .unwrap()
                        .path(),
                );
            }
            let t =
                s.submit(Submit { session: session.clone(), prompt: "old work".into(), ..Default::default() }).unwrap();
            let id = t["id"].as_str().unwrap().to_owned();
            s.rt.db.exec("UPDATE agent_tasks SET state='waiting_for_approval', attempt=1 WHERE id=?1", [&id]).unwrap();
            tasks.push((session, id));
        }
        let file = file.unwrap();
        let saved = file.with_extension("saved");
        std::fs::rename(&file, &saved).unwrap();
        let (session, id) = &tasks[0];
        let submit = || s.submit(Submit { session: session.clone(), prompt: "new work".into(), ..Default::default() });
        let queued = submit().unwrap();
        let queued_id = queued["id"].as_str().unwrap();
        let snapshot = s.task_row(queued_id).unwrap();
        for _ in 0..2 {
            s.recover(None).unwrap();
            assert_eq!(s.task(id).unwrap()["state"], "interrupted");
            assert_eq!(s.task(id).unwrap()["recovery"], "requires_verification");
            assert!(s.resume_task(id).is_err());
            assert!(submit().is_err());
            assert_eq!(s.recovery_required().unwrap(), 1);
            assert_eq!(s.check_transcript(session, None).unwrap()["issue"], "transcript_missing");
            // Even a late asynchronous hook must not re-create the file.
            assert!(s.rt.sessions.append_aside(session, &Message::notice("too late")).is_err());
            assert!(!file.exists());
            assert_eq!(
                s.rt.db.count("SELECT count(*) FROM locks WHERE resource=?1", [format!("session:{session}")]).unwrap(),
                0
            );
            for (healthy, task) in &tasks[1..] {
                assert_eq!(s.task(task).unwrap()["state"], "queued");
                assert_eq!(s.rt.sessions.active(healthy).unwrap().len(), 1);
            }
        }
        let mut reservation = s.try_reserve(session).unwrap();
        assert!(reservation.claim().unwrap());
        s.launch(&snapshot, clocks()).unwrap();
        assert_eq!(s.task_row(queued_id).unwrap()["attempt"], 0);
        drop(reservation);
    }

    #[tokio::test]
    async fn work_that_has_ended_is_recorded_and_not_done_again() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let ses = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
        // Too early for all of them, so that nothing starts by itself.
        let submit = |prompt: &str| {
            let t = Submit {
                session: ses.clone(),
                prompt: prompt.into(),
                not_before: Some("2999-01-01T00:00:00Z".into()),
                ..Default::default()
            };
            let t = s.submit(t).unwrap();
            s.rt.db.exec("UPDATE agent_tasks SET state='running', attempt=1 WHERE id=?1", [t["id"].as_str()]).unwrap();
            t["id"].as_str().unwrap().to_string()
        };
        let end = |id: &str| End {
            task: id.into(),
            attempt: 1,
            session: ses.clone(),
            at: now(),
            state: "completed",
            result: Some("done".into()),
            idle: "idle",
            steps: s.steps_or_none(&ses),
            ..Default::default()
        };
        let state = |id: &str| {
            s.rt.db.row("SELECT state FROM agent_tasks WHERE id=?1", [id]).unwrap().unwrap()["state"].clone()
        };
        // A crash during the first final write must leave evidence even before
        // the in-memory fallback runs.
        let first = submit("first failure");
        s.rt.db.exec("CREATE TRIGGER fail_end BEFORE UPDATE OF result ON agent_tasks BEGIN SELECT RAISE(FAIL,'disk full'); END", []).unwrap();
        assert!(s.record(&mut end(&first), false).is_err());
        s.rt.db.exec("DROP TRIGGER fail_end", []).unwrap();
        assert!(s.uncertain_path(&first, 1).exists());
        s.recover(None).unwrap();
        assert_eq!(state(&first), "interrupted");
        // Trying was given up, and the session let go.
        let one = submit("one");
        s.tell_end(&end(&one), &Value::Null);
        assert_eq!(s.outcome_stats().0, 1);
        assert!(std::fs::read(s.uncertain_path(&one, 1)).unwrap().is_empty());
        assert_eq!((state(&one), s.task(&one).unwrap()["state"].clone()), (json!("running"), json!("completed")));
        assert!(s.tasks(&ses, "active", 9).unwrap().is_empty());
        s.recover(None).unwrap();
        assert_eq!(state(&one), "completed");
        assert!(!s.uncertain_path(&one, 1).exists());
        assert!(lock(&s.ends).is_empty());
        // Another task may run in the session by now, or a person paused it.
        let is = |state: &str| assert_eq!(s.rt.sessions.get(&ses).unwrap().state, state);
        let late = submit("late");
        s.tell_end(&end(&late), &Value::Null);
        s.rt.sessions.set_state(&ses, "running").unwrap();
        lock(&s.running).insert(
            ses.clone(),
            Arc::new(Running {
                task: "other".into(),
                cancel: CancellationToken::new(),
                reason: Default::default(),
                session: s.session(&s.rt.sessions.get(&ses).unwrap(), &Value::Null).unwrap(),
                ends: None,
                lost: Default::default(),
                confirmed: Mutex::new(clocks()),
            }),
        );
        s.recover(None).unwrap();
        assert_eq!(state(&late), "completed");
        is("running");
        lock(&s.running).clear();
        for (was, then) in [("running", "idle"), ("waiting_for_input", "idle"), ("paused", "paused")] {
            let t = submit(was);
            s.tell_end(&end(&t), &Value::Null);
            s.rt.sessions.set_state(&ses, was).unwrap();
            s.recover(None).unwrap();
            assert_eq!(state(&t), "completed");
            is(then);
        }
        // Cancelled when it was to be tried again, and given up as well.
        let again = submit("again");
        s.rt.db.exec("UPDATE agent_tasks SET state='retrying', not_before=NULL WHERE id=?1", [&again]).unwrap();
        s.tell_end(&End { state: "cancelled", cancelled: true, ..end(&again) }, &Value::Null);
        assert_eq!(s.task(&again).unwrap()["state"], "cancelled");
        s.dispatch().await.unwrap();
        assert_eq!(state(&again), "retrying", "not started");
        s.recover(None).unwrap();
        assert_eq!(state(&again), "cancelled");
        // A buffered cancellation can also outlive the process.
        let cancelled = submit("pending cancellation");
        s.rt.sessions.set_state(&ses, "idle").unwrap();
        s.rt.db.exec("UPDATE agent_tasks SET state='retrying', not_before=NULL WHERE id=?1", [&cancelled]).unwrap();
        s.tell_end(&End { state: "cancelled", cancelled: true, ..end(&cancelled) }, &Value::Null);
        lock(&s.ends).clear();
        s.dispatch().await.unwrap();
        assert_eq!(state(&cancelled), "interrupted");
        // What is recorded stays, whatever comes later.
        let two = submit("two");
        s.rt.db.exec("UPDATE agent_tasks SET state='cancelled' WHERE id=?1", [&two]).unwrap();
        s.record(&mut end(&two), false).unwrap();
        assert_eq!(state(&two), "cancelled");
        // A late result must not complete a newer attempt or another owner's task.
        let stale = submit("stale");
        s.rt.db.exec("UPDATE agent_tasks SET attempt=2 WHERE id=?1", [&stale]).unwrap();
        s.record(&mut end(&stale), false).unwrap();
        assert_eq!(state(&stale), "running");
        let key = format!("session:{ses}");
        assert!(s.rt.db.lock(&key, "other", LEASE).unwrap());
        s.record(&mut End { attempt: 2, ..end(&stale) }, false).unwrap();
        assert_eq!(state(&stale), "running");
        s.rt.db.unlock(&key, "other").unwrap();
        s.record(&mut End { attempt: 2, ..end(&stale) }, true).unwrap();
        assert_eq!(state(&stale), "running", "a running task needs a lease");
        s.record(&mut End { attempt: 2, ..end(&stale) }, false).unwrap();
        assert_eq!(state(&stale), "completed");
        // A failed final write followed by process loss must not run the work again.
        let lost = submit("lost outcome");
        s.tell_end(&end(&lost), &Value::Null);
        lock(&s.ends).clear();
        s.recover(None).unwrap();
        assert_eq!(state(&lost), "interrupted");
        assert_eq!(s.task(&lost).unwrap()["recovery"], "requires_verification");
        s.recover(None).unwrap();
        assert_eq!(state(&lost), "interrupted");
        assert!(!s.uncertain_path(&lost, 1).exists());
        // Without an end it was a crash, and goes on.
        let three = submit("three");
        s.recover(None).unwrap();
        assert_eq!(state(&three), "queued");
        // Only crashes count as such, however often it was started again.
        let crash = "UPDATE agent_tasks SET state='running', attempt=attempt+20 WHERE id=?1";
        for expected in ["queued", "queued", "interrupted"] {
            s.rt.db.exec(crash, [&three]).unwrap();
            s.recover(None).unwrap();
            assert_eq!(state(&three), expected);
        }
        assert_eq!(s.task(&three).unwrap()["recovery"], "requires_manual_intervention");
        // A person who lets it go on allows as many again.
        s.resume_task(&three).unwrap();
        s.rt.db.exec(crash, [&three]).unwrap();
        s.recover(None).unwrap();
        assert_eq!(state(&three), "queued");
        s.shutdown().await;
    }

    #[tokio::test]
    async fn deadlines_and_uncertain_leases_stop_work_even_if_the_executor_and_writer_are_stuck() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
        let config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
        let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Standalone, safe_mode: false }).await.unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let info = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap();
        let make = |ends| {
            let r = Arc::new(Running {
                task: "work".into(),
                cancel: CancellationToken::new(),
                reason: Default::default(),
                session: s.session(&info, &Value::Null).unwrap(),
                ends,
                lost: Default::default(),
                confirmed: Mutex::new(clocks()),
            });
            lock(&s.watches).push(Arc::downgrade(&r));
            r
        };
        let late = make(Some((Instant::now() + Duration::from_millis(100), Stop::Timeout)));
        let asleep = make(None);
        let fresh = make(None);
        asleep.confirm((Instant::now(), chrono::Utc::now() - LEASE));
        // This is the only Tokio thread. No heartbeat can make progress.
        s.rt.db
            .tx(|_| {
                let _held = lock(&s.running);
                let end = Instant::now() + Duration::from_secs(5);
                while !late.cancel.is_cancelled() || !asleep.cancel.is_cancelled() {
                    assert!(Instant::now() < end);
                    std::thread::sleep(Duration::from_millis(20));
                }
                assert_eq!(*lock(&late.reason), Some(Stop::Timeout));
                assert!(!late.lost.is_cancelled());
                assert!(asleep.lost.is_cancelled());
                assert!(!fresh.cancel.is_cancelled());
                Ok(())
            })
            .unwrap();
        s.shutdown().await;
    }

    /// An interface that was held up for a minute, as by a laptop that slept.
    #[tokio::test]
    async fn a_session_that_another_process_took_is_let_go() {
        for taken in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths::under(&dir.path().join("home"));
            paths.ensure().unwrap();
            let script = dir.path().join("s.json");
            std::fs::write(&script, r#"[{"delay_ms": 20000, "text": "too late"}]"#).unwrap();
            let toml = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n";
            let mut config = Config::parse_toml(toml, &dir.path().join("c.toml")).unwrap();
            config.providers.get_mut("mock").unwrap().script = Some(script);
            let rt = healix_agent::Runtime::new(config, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
            let s = Server::start(rt, Options { mode: Mode::Standalone, safe_mode: false }).await.unwrap();
            let cwd = dir.path().to_string_lossy().into_owned();
            let ses = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap().id;
            let t = s.submit(Submit { session: ses.clone(), prompt: "go".into(), ..Default::default() }).unwrap();
            let id = t["id"].as_str().unwrap().to_string();
            while s.rt.sessions.history(&ses).unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            s.renew().unwrap();
            assert!(lock(&s.running).contains_key(&ses), "nothing happens to a lease that is in order");
            // What the recovery of a daemon does. It lets go of it afterwards.
            let db = &s.rt.db;
            db.exec("DELETE FROM locks", []).unwrap();
            if taken {
                assert!(db.lock(&format!("session:{ses}"), "daemon:other", Duration::from_secs(60)).unwrap());
            }
            db.exec("UPDATE agent_tasks SET state='interrupted' WHERE id=?1", [&id]).unwrap();
            s.renew().unwrap();
            for _ in 0..200 {
                if !lock(&s.running).contains_key(&ses) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!lock(&s.running).contains_key(&ses), "taken: {taken}");
            assert!(!lock(&s.owned).contains(&ses));
            assert_eq!(s.task(&id).unwrap()["state"], "interrupted", "it is what the other one says");
            assert_eq!(s.rt.sessions.history(&ses).unwrap().len(), 1, "nothing is added");
            assert_eq!(s.adopt(&ses).is_err(), taken);
            s.shutdown().await;
        }
    }
}
