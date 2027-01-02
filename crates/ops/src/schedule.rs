//! Work at given times.
use crate::{Maker, Ops, Prompt, lock, notify, text};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use healix_agent::sandbox::Origin;
use healix_agent::tool::resolve;
use healix_core::i18n::Said;
use healix_core::{fmt_time, new_id, now, parse_time, text as tx};
use healix_storage::rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum When {
    /// Five fields: minute, hour, day, month, weekday.
    Cron(String),
    EverySecs(u64),
    At(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Prompt {
        prompt: String,
        /// Continue this session; otherwise the schedule has its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Report {
        kind: String,
    },
    Remediation {
        action: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Misfire {
    /// Forget runs that were due while the daemon was down.
    Skip,
    /// Catch up with a single run.
    #[default]
    Once,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub name: String,
    pub when: When,
    /// IANA name; UTC if absent.
    #[serde(default = "utc")]
    pub timezone: String,
    pub action: Action,
    #[serde(default)]
    pub misfire: Misfire,
    #[serde(default)]
    pub retries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_by: String,
    /// An agent has made this with a sandbox, in the workspace that `cwd` names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox: bool,
    /// What the session that made it was allowed. Not known of those that were
    /// made before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<Maker>,
}
fn utc() -> String {
    "UTC".into()
}

/// Later than this is a misfire rather than a busy moment.
const LATE: i64 = 90;

impl Spec {
    pub fn parse(v: &Value) -> Result<Self> {
        let s: Self = serde_json::from_value(v.clone()).context(Said::new("e.schedule_definition"))?;
        if s.name.trim().is_empty() || s.name.len() > 100 {
            bail!(Said::new("e.the_schedule_needs_a_short_name"));
        }
        s.zone()?;
        match &s.when {
            When::Cron(c) => {
                if c.split_whitespace().count() != 5 && !c.starts_with('@') {
                    bail!(Said::new("e.a_cron_expression_has_five_fields_minute"));
                }
                croner::Cron::from_str(c).map_err(|e| {
                    anyhow::anyhow!(
                        Said::new("e.invalid_cron_expression").with("expression", format!("{:?}", c)).with("error", &e)
                    )
                })?;
            }
            When::EverySecs(n) if *n < 1 => bail!(Said::new("e.the_interval_is_empty")),
            When::At(t) if parse_time(t).is_none() => bail!(Said::new("e.at_must_be_a_time_such_as")),
            _ => {}
        }
        match &s.action {
            Action::Prompt { prompt, .. } if prompt.trim().is_empty() => bail!(Said::new("e.the_prompt_is_empty")),
            Action::Report { kind } if !crate::report::KINDS.contains(&kind.as_str()) || kind == "incident" => {
                bail!(Said::new("e.there_is_no_scheduled_report").with("kind", format!("{:?}", kind)))
            }
            _ => {}
        }
        if s.expires_at.as_ref().is_some_and(|t| parse_time(t).is_none()) {
            bail!(Said::new("e.expires_at_must_be_a_time"));
        }
        Ok(s)
    }
    fn zone(&self) -> Result<chrono_tz::Tz> {
        self.timezone.parse().map_err(|_| {
            anyhow::anyhow!(
                Said::new("e.unknown_time_zone_use_a_name_such").with("timezone", format!("{:?}", self.timezone))
            )
        })
    }

    /// First time after `t`, or `None` if there is none.
    pub fn next(&self, t: DateTime<Utc>, anchor: DateTime<Utc>) -> Result<Option<DateTime<Utc>>> {
        let n = match &self.when {
            When::Cron(c) => {
                let c = croner::Cron::from_str(c).map_err(|e| anyhow::anyhow!("{e}"))?;
                c.find_next_occurrence(&t.with_timezone(&self.zone()?), false).ok().map(|n| n.with_timezone(&Utc))
            }
            When::EverySecs(n) => {
                let n = *n as i64;
                let k = (t - anchor).num_seconds().div_euclid(n) + 1;
                Some(anchor + chrono::Duration::seconds(k * n))
            }
            When::At(a) => parse_time(a).filter(|a| *a > t),
        };
        let end = self.expires_at.as_deref().and_then(parse_time);
        Ok(n.filter(|n| end.is_none_or(|e| *n <= e)))
    }
}

impl Ops {
    fn schedule_row(&self, r: &Value) -> Value {
        let last = self
            .rt
            .db
            .row(
                "SELECT status,detail,denied_count FROM schedule_runs WHERE schedule_id=?1 ORDER BY started_at DESC LIMIT 1",
                [text(r, "id")],
            )
            .ok()
            .flatten()
            .unwrap_or_default();
        let Ok(s) = serde_json::from_value::<Spec>(r["spec"].clone()) else {
            return json!({"id": r["id"], "name": r["name"], "enabled": false, "last_error": "unreadable definition"});
        };
        let when = match &s.when {
            When::Cron(c) => format!("{c} {}", s.timezone),
            When::EverySecs(n) => format!("every {n}s"),
            When::At(t) => format!("at {t}"),
        };
        // A named session already has a workspace. A missing path in an
        // existing definition still means the host account's home.
        let cwd = match &s.action {
            Action::Prompt { session, cwd, .. } => session
                .as_deref()
                .and_then(|name| self.rt.sessions.get(name).ok())
                .map(|info| PathBuf::from(info.workspace))
                .or_else(|| cwd.as_deref().filter(|p| !p.is_empty()).map(|p| resolve(std::path::Path::new("."), p)))
                .or_else(healix_core::settings::session_home),
            _ => None,
        };
        let what = match &s.action {
            Action::Prompt { prompt, .. } => format!("prompt: {}", tx::fit(prompt.lines().next().unwrap_or(""), 80)),
            Action::Report { kind } => format!("report: {kind}"),
            Action::Remediation { action } => format!("action: {action}"),
        };
        json!({"id": r["id"], "name": r["name"], "enabled": r["enabled"] == 1, "type": "schedule", "cwd": cwd, "when": when, "what": what, "target": what,
            "next_run": r["next_run"], "next_run_at": r["next_run"], "last_run": r["last_run"], "last_run_at": r["last_run"],
            "last_status": last["status"], "last_denied_count": last["denied_count"], "last_error": if last["status"] == "failed" { last["detail"].clone() } else { Value::Null }, "spec": s})
    }

    pub fn schedules(&self) -> Result<Vec<Value>> {
        Ok(self.rt.db.rows("SELECT * FROM schedules ORDER BY name", [])?.iter().map(|r| self.schedule_row(r)).collect())
    }
    pub fn schedule_runs(&self, key: &str, limit: usize) -> Result<Vec<Value>> {
        let r = self.find("schedules", key)?;
        self.rt.db.rows(
            "SELECT * FROM schedule_runs WHERE schedule_id=?1 ORDER BY started_at DESC LIMIT ?2",
            params![text(&r, "id"), limit as i64],
        )
    }

    /// With a sandbox a prompt of the agent stays in its workspace: a session of
    /// another one has other limits, or none. `old`: what the agent changes.
    fn keep_inside(&self, s: &mut Spec, by: &str, old: Option<Spec>) -> Result<()> {
        s.sandbox = false;
        if let Some(m) = &s.maker {
            match &mut s.action {
                Action::Remediation { .. } if !m.may_use(&self.rt, &["remediate"]) => {
                    bail!(Said::new("e.session_has_no_tool").with("what", "remediation"));
                }
                Action::Prompt { session, cwd, .. } => {
                    match session.as_ref().and_then(|i| self.rt.sessions.get(i).ok()) {
                        // Looked at again when it runs.
                        Some(i) => m.check(&self.rt, &i)?,
                        None => *cwd = Some(m.dir(cwd.as_deref().unwrap_or(""))),
                    }
                }
                _ => {}
            }
        }
        let (Action::Prompt { cwd, session, .. }, true) = (&mut s.action, by.starts_with("agent:")) else {
            return Ok(());
        };
        let mut works: Vec<PathBuf> = vec![];
        if let Some(Spec { sandbox: true, action: Action::Prompt { cwd: Some(c), .. }, .. }) = old {
            works.push(c.into());
        }
        works.extend(self.workspace_of(by)?.filter(|w| self.limited(w)));
        for w in works {
            *cwd = Some(crate::same(&w, &resolve(&w, cwd.as_deref().unwrap_or("")))?);
            if let Some(i) = session.as_ref().and_then(|s| self.rt.sessions.get(s).ok()) {
                crate::same(&w, i.workspace.as_ref())?;
            }
            s.sandbox = true;
        }
        *cwd = cwd.take().filter(|c| !c.is_empty());
        Ok(())
    }

    /// Where the session must work, if an agent has made this with a sandbox or
    /// there is one now.
    fn within(&self, s: &Spec, cwd: Option<&str>) -> Result<Option<PathBuf>> {
        if !s.created_by.starts_with("agent:") {
            return Ok(None);
        }
        let known = if s.sandbox { cwd.map(PathBuf::from) } else { self.workspace_of(&s.created_by)? };
        let w = self.place(&Origin { workspaces: known.into_iter().collect(), sandbox: s.sandbox })?;
        if let Some(w) = &w {
            crate::same(w, &resolve(w, cwd.unwrap_or("")))?;
        }
        Ok(w)
    }

    pub fn create_schedule(&self, spec: &Value, by: &str) -> Result<Value> {
        self.create_schedule_as(spec, by, None)
    }
    /// `maker`: the session as it is now, if one does this.
    pub(crate) fn create_schedule_as(&self, spec: &Value, by: &str, maker: Option<Maker>) -> Result<Value> {
        let mut s = Spec::parse(spec)?;
        s.maker = self.maker(by, maker, None)?;
        s.created_by = by.into();
        self.keep_inside(&mut s, by, None)?;
        if let Action::Remediation { action } = &s.action {
            self.known_action(Some(action))?;
        }
        if self.rt.db.count("SELECT count(*) FROM schedules WHERE name=?1", [&s.name])? > 0 {
            bail!(Said::new("e.there_is_already_a_schedule_named").with("name", format!("{:?}", s.name)));
        }
        let t = Utc::now();
        let next = s.next(t, t)?.context(Said::new("e.this_schedule_would_never_run"))?;
        let id = new_id("sch");
        self.rt.db.exec(
            "INSERT INTO schedules(id,name,spec,next_run,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?5)",
            params![id, s.name, serde_json::to_string(&s)?, fmt_time(next), fmt_time(t)],
        )?;
        self.schedule_changed(&id, "schedule.created", by, "schedule.create")
    }
    pub fn update_schedule(&self, key: &str, spec: &Value, by: &str) -> Result<Value> {
        self.update_schedule_as(key, spec, by, None)
    }
    pub(crate) fn update_schedule_as(&self, key: &str, spec: &Value, by: &str, maker: Option<Maker>) -> Result<Value> {
        let r = self.find("schedules", key)?;
        let mut v = r["spec"].clone();
        for (k, x) in spec.as_object().context("spec")? {
            v[k.as_str()] = x.clone();
        }
        let mut s = Spec::parse(&v)?;
        s.created_by = by.into();
        let old: Option<Spec> = serde_json::from_value(r["spec"].clone()).ok();
        s.maker = self.maker(by, maker, old.as_ref().and_then(|o| o.maker.clone()))?;
        self.keep_inside(&mut s, by, old)?;
        if let Action::Remediation { action } = &s.action {
            self.known_action(Some(action))?;
        }
        let t = Utc::now();
        let next = s.next(t, t)?.context(Said::new("e.this_schedule_would_never_run"))?;
        self.rt.db.exec(
            "UPDATE schedules SET name=?2, spec=?3, next_run=?4, created_at=?5, updated_at=?5 WHERE id=?1",
            params![text(&r, "id"), s.name, serde_json::to_string(&s)?, fmt_time(next), fmt_time(t)],
        )?;
        self.schedule_changed(text(&r, "id"), "schedule.updated", by, "schedule.update")
    }
    fn schedule_changed(&self, id: &str, event: &str, by: &str, action: &str) -> Result<Value> {
        let v = self.schedule_row(&self.find("schedules", id)?);
        if !action.is_empty() {
            self.rt.db.audit(by, action, text(&v, "name"), &v["spec"])?;
        }
        self.emit(event, v.clone());
        Ok(v)
    }
    pub fn enable_schedule(&self, key: &str, on: bool, by: &str) -> Result<Value> {
        self.enable_schedule_as(key, on, by, None)
    }
    pub(crate) fn enable_schedule_as(&self, key: &str, on: bool, by: &str, maker: Option<Maker>) -> Result<Value> {
        let r = self.find("schedules", key)?;
        let mut s: Spec = serde_json::from_value(r["spec"].clone())?;
        // Enabling alone can start work defined by a more privileged operator.
        let spec = if on && by.starts_with("agent:") {
            let old = s.clone();
            s.maker = self.maker(by, maker, old.maker.clone())?;
            s.created_by = by.into();
            self.keep_inside(&mut s, by, Some(old))?;
            Some(serde_json::to_string(&s)?)
        } else {
            None
        };
        let anchor = parse_time(text(&r, "created_at")).unwrap_or_else(Utc::now);
        // Runs missed while it was off are not made up for.
        let next = if on {
            Some(s.next(Utc::now(), anchor)?.context(Said::new("e.this_schedule_has_no_further_runs"))?)
        } else {
            None
        };
        self.rt.db.exec(
            "UPDATE schedules SET enabled=?2, next_run=?3, updated_at=?4, spec=coalesce(?5,spec) WHERE id=?1",
            params![text(&r, "id"), on, next.map(fmt_time), now(), spec],
        )?;
        self.schedule_changed(
            text(&r, "id"),
            "schedule.updated",
            by,
            if on { "schedule.enable" } else { "schedule.disable" },
        )
    }
    pub fn remove_schedule(&self, key: &str, by: &str) -> Result<Value> {
        let r = self.find("schedules", key)?;
        self.rt.db.exec("DELETE FROM schedules WHERE id=?1", [text(&r, "id")])?;
        self.rt.db.audit(by, "schedule.remove", text(&r, "name"), &Value::Null)?;
        let v = json!({"id": r["id"], "name": r["name"]});
        self.emit("schedule.removed", v.clone());
        Ok(v)
    }
    pub fn run_schedule_now(&self, key: &str, by: &str) -> Result<Value> {
        let r = self.find("schedules", key)?;
        self.rt.db.audit(by, "schedule.run", text(&r, "name"), &Value::Null)?;
        self.start_run(&r, Utc::now())?.context(Said::new("e.the_previous_run_has_not_ended"))
    }

    pub(crate) async fn schedule_engine(self: Arc<Self>) -> Result<()> {
        self.resume_runs()?;
        loop {
            tokio::select! { _ = self.stop.cancelled() => return Ok(()), _ = tokio::time::sleep(Duration::from_millis(500)) => {} }
            let Some(_pass) = self.rt.gate.enter().await else {
                self.stop.cancelled().await;
                return Ok(());
            };
            // Leave the due time for the schedule's normal misfire policy.
            if self.disk_critical() {
                continue;
            }
            let due = self.rt.db.rows(
                "SELECT id,name,created_at,updated_at,next_run,spec AS definition
                 FROM schedules WHERE enabled=1 AND next_run<=?1",
                [now()],
            )?;
            for r in due {
                if let Err(e) = self.due(&r) {
                    tracing::error!(schedule = text(&r, "name"), "{e:#}");
                }
            }
        }
    }

    fn due(&self, r: &Value) -> Result<()> {
        enum Claim {
            Stale,
            Recorded,
            Start,
        }
        let definition = text(r, "definition");
        let id = text(r, "id");
        let t = Utc::now();
        let plan = || -> Result<_> {
            let s: Spec = serde_json::from_str(definition)?;
            let due = parse_time(text(r, "next_run")).context("next_run")?;
            let next = s.next(t, parse_time(text(r, "created_at")).unwrap_or(due))?;
            Ok((s, due, next))
        };
        let (s, due, next) = match plan() {
            Ok(plan) => plan,
            Err(e) => {
                // Quarantine only invalid definitions. Storage errors must leave the time due.
                self.rt.db.exec(
                    "UPDATE schedules SET enabled=0 WHERE id=?1 AND enabled=1 AND next_run=?2 AND updated_at=?3 AND spec=?4",
                    params![id, text(r, "next_run"), text(r, "updated_at"), definition],
                )?;
                return Err(e);
            }
        };
        let run = new_id("run");
        let own = self.own(&run);
        let claim = self.rt.db.tx(|c| {
            // A schedule may have been edited, disabled or claimed since the scan.
            let changed = c.execute(
                "UPDATE schedules SET next_run=?2, last_run=?3, enabled=CASE WHEN ?2 IS NULL THEN 0 ELSE enabled END
                 WHERE id=?1 AND enabled=1 AND next_run=?4 AND updated_at=?5 AND spec=?6",
                params![id, next.map(fmt_time), fmt_time(t), text(r, "next_run"), text(r, "updated_at"), definition],
            )?;
            if changed == 0 {
                return Ok(Claim::Stale);
            }
            // A manual run can occupy the same millisecond.
            let (recorded, active): (bool, bool) = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM schedule_runs WHERE schedule_id=?1 AND due_at=?2),
                        EXISTS(SELECT 1 FROM schedule_runs WHERE schedule_id=?1 AND status='running')",
                params![id, fmt_time(due)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if recorded {
                return Ok(Claim::Recorded);
            }
            let skip = if (t - due).num_seconds() > LATE && s.misfire == Misfire::Skip {
                Some("missed while the daemon was not running")
            } else if active {
                Some("the previous run had not ended")
            } else {
                None
            };
            let status = if skip.is_some() { "skipped" } else { "running" };
            let written = c.execute(
                "INSERT INTO schedule_runs(id,schedule_id,due_at,status,detail,started_at,finished_at,denied_count)
                 VALUES(?1,?2,?3,?4,?5,?6,CASE WHEN ?4='skipped' THEN ?6 END,0)",
                params![run, id, fmt_time(due), status, skip.unwrap_or_default(), fmt_time(t)],
            )?;
            anyhow::ensure!(written == 1, Said::new("e.schedule_run_not_recorded"));
            Ok(if skip.is_some() { Claim::Recorded } else { Claim::Start })
        })?;
        match claim {
            Claim::Stale => return Ok(()),
            Claim::Recorded => {}
            Claim::Start => {
                let me = self.me.upgrade().context("shutting down")?;
                let sid = id.to_owned();
                tokio::spawn(async move {
                    let _own = own;
                    me.execute_run(&s, &sid, &run, 1).await
                });
            }
        }
        self.schedule_changed(id, "schedule.updated", "", "")?;
        Ok(())
    }

    /// `None` if the previous run is still active.
    fn start_run(&self, r: &Value, due: DateTime<Utc>) -> Result<Option<Value>> {
        let (sid, id) = (text(r, "id").to_string(), new_id("run"));
        let own = self.own(&id);
        let n = self.rt.db.exec(
            "INSERT OR IGNORE INTO schedule_runs(id,schedule_id,due_at,status,started_at,denied_count)
             SELECT ?1,?2,?3,'running',?4,0 WHERE NOT EXISTS (SELECT 1 FROM schedule_runs WHERE schedule_id=?2 AND status='running')",
            params![id, sid, fmt_time(due), now()],
        )?;
        if n == 0 {
            return Ok(None);
        }
        let s: Spec = serde_json::from_value(r["spec"].clone())?;
        let me = self.me.upgrade().context("shutting down")?;
        let run = id.clone();
        tokio::spawn(async move {
            let _own = own;
            me.execute_run(&s, &sid, &run, 1).await
        });
        Ok(Some(json!({"id": id, "schedule": r["name"], "status": "running"})))
    }

    async fn execute_run(&self, s: &Spec, schedule: &str, run: &str, first: u32) {
        let mut attempt = first;
        let r = loop {
            // The attempt is part of the task key. Never dispatch a new key
            // that a restart would be unable to reconstruct.
            let mut pause = Duration::from_secs(1);
            loop {
                if self.stop.is_cancelled() {
                    return;
                }
                match self
                    .rt
                    .db
                    .exec("UPDATE schedule_runs SET attempt=?2 WHERE id=?1 AND status='running'", params![run, attempt])
                {
                    Ok(0) => return,
                    Ok(_) => break,
                    Err(_) => tracing::error!(run, attempt, "cannot save the scheduled attempt"),
                }
                tokio::select! { _ = tokio::time::sleep(pause) => {}, _ = self.stop.cancelled() => return }
                pause = (pause * 2).min(Duration::from_secs(60));
            }
            let r = self.perform(s, schedule, run, attempt).await;
            if self.stop.is_cancelled() {
                // Continued by the next daemon.
                return;
            }
            match r {
                Err(e) if attempt <= s.retries => {
                    tracing::warn!(schedule = s.name, attempt, "{e:#}");
                    let wait = Duration::from_secs(5u64.saturating_mul(1 << attempt.min(8)).min(900));
                    tokio::select! { _ = tokio::time::sleep(wait) => {}, _ = self.stop.cancelled() => return }
                    attempt += 1;
                }
                r => break r,
            }
        };
        let (status, detail) = match r {
            Ok(outcome) => outcome,
            Err(e) => ("failed", format!("{e:#}")),
        };
        let detail = healix_core::redact::redact(&tx::truncate_middle(&detail, 2000).0);
        // While it counts as running, no other run of the schedule starts.
        let end = now();
        let mut wait = Duration::from_secs(1);
        let store = || {
            self.rt.db.exec(
                "UPDATE schedule_runs SET status=?2, detail=?3, finished_at=?4 WHERE id=?1",
                params![run, status, detail, end],
            )
        };
        while let Err(e) = store() {
            tracing::error!(run, "the end of a run cannot be stored: {e:#}");
            tokio::select! { _ = tokio::time::sleep(wait) => {}, _ = self.stop.cancelled() => return }
            wait = (wait * 2).min(Duration::from_secs(60));
        }
        if matches!(status, "failed" | "interrupted") {
            self.notify(notify::Message {
                severity: "P3",
                title: ("notify.schedule_failed", vec![("name", s.name.clone())]),
                body: detail,
                dedup: run.into(),
                ..Default::default()
            });
        }
        let _ = self.schedule_changed(schedule, "schedule.updated", "", "");
    }

    async fn perform(&self, s: &Spec, schedule: &str, run: &str, attempt: u32) -> Result<(&'static str, String)> {
        match &s.action {
            Action::Prompt { prompt, session, cwd } => {
                let host = self.host()?;
                let within = self.within(s, cwd.as_deref())?;
                // The key names the attempt, so a restart finds the same task.
                let t = host
                    .prompt(Prompt {
                        key: format!("{run}-{attempt}"),
                        session: session.clone(),
                        schedule_id: session.is_none().then(|| schedule.to_owned()),
                        name: format!("schedule: {}", s.name),
                        cwd: cwd.clone(),
                        within,
                        maker: s.maker.clone(),
                        text: prompt.clone(),
                        origin: format!("schedule:{}", s.name),
                        ..Default::default()
                    })
                    .await?;
                let t = host.wait(text(&t, "id")).await?;
                if t["state"] == "completed" {
                    return Ok(("completed", text(&t, "result").into()));
                }
                let detail = Said::new("e.task")
                    .with("id", text(&t, "id"))
                    .with("state", text(&t, "state"))
                    .with("error", text(&t, "error"));
                // Another attempt creates another task. Respect cancellation
                // and leave a potentially changed system for a person to check.
                match text(&t, "state") {
                    "failed" if t["limit_kind"].is_string() || t["empty_answer"] == true => {
                        Ok(("failed", detail.to_string()))
                    }
                    "interrupted" => Ok(("interrupted", detail.to_string())),
                    "cancelled" => Ok(("cancelled", detail.to_string())),
                    _ => bail!(detail),
                }
            }
            Action::Report { kind } => {
                let r = self.generate(&json!({"kind": kind})).await?;
                self.notify(notify::Message {
                    severity: "P4",
                    title: ("notify.report", vec![("title", text(&r, "title").into())]),
                    body: tx::truncate_middle(text(&r, "content"), 3000).0,
                    dedup: text(&r, "id").into(),
                    ..Default::default()
                });
                Ok(("completed", text(&r, "path").into()))
            }
            Action::Remediation { action } => {
                let r = self.remediate_as(action, None, &format!("schedule:{}", s.name), s.maker.as_ref()).await?;
                if r["state"] != "succeeded" {
                    bail!(
                        Said::new("e.action_failed")
                            .with("action", action)
                            .with("state", text(&r, "state"))
                            .with("detail", text(&r, "detail"))
                    );
                }
                Ok(("completed", text(&r, "detail").into()))
            }
        }
    }

    /// While the result is held, a restarted engine leaves this run alone.
    fn own(&self, run: &str) -> Own {
        lock(&self.runs).insert(run.into());
        Own(self.me.clone(), run.into(), self.rt.gate.try_enter())
    }

    /// Runs that were active when the daemon ended, or whose work here has.
    fn resume_runs(&self) -> Result<()> {
        for r in self.rt.db.rows(
            "SELECT r.*, s.spec FROM schedule_runs r JOIN schedules s ON s.id=r.schedule_id WHERE r.status='running'",
            [],
        )? {
            if lock(&self.runs).contains(text(&r, "id")) {
                continue;
            }
            let Ok(s) = serde_json::from_value::<Spec>(r["spec"].clone()) else {
                // Do not restart the whole engine over a damaged definition.
                // A person can inspect the interrupted run and repair the schedule.
                self.rt.db.exec(
                    "UPDATE schedule_runs SET status='interrupted', detail=?2, finished_at=?3
                     WHERE id=?1 AND status='running'",
                    params![text(&r, "id"), self.rt.config.language.notification().t("e.schedule_unreadable"), now()],
                )?;
                continue;
            };
            if matches!(s.action, Action::Remediation { .. }) {
                // Remediation has its own recovery; never start it again from here.
                self.rt.db.exec(
                    "UPDATE schedule_runs SET status='interrupted', detail='the daemon ended during the run', finished_at=?2 WHERE id=?1",
                    params![text(&r, "id"), now()],
                )?;
                continue;
            }
            let me = self.me.upgrade().context("shutting down")?;
            let (sid, run) = (text(&r, "schedule_id").to_string(), text(&r, "id").to_string());
            let attempt = r["attempt"].as_u64().unwrap_or(1) as u32;
            let own = self.own(&run);
            tokio::spawn(async move {
                let _own = own;
                me.execute_run(&s, &sid, &run, attempt).await
            });
        }
        Ok(())
    }
}

/// A run that this process works on.
struct Own(std::sync::Weak<Ops>, String, #[allow(dead_code)] Option<healix_agent::gate::Pass>);
impl Drop for Own {
    fn drop(&mut self) {
        if let Some(o) = self.0.upgrade() {
            lock(&o.runs).remove(&self.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_time_respects_zone_daylight_saving_and_end() {
        let t = |s: &str| parse_time(s).unwrap();
        let s = |when: Value, more: Value| {
            let mut v = json!({"name": "x", "when": when, "action": {"type": "report", "kind": "daily"}});
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            Spec::parse(&v).unwrap()
        };
        let next = |s: &Spec, a: &str| s.next(t(a), t("2026-01-01T00:00:00Z")).unwrap().map(fmt_time);
        let seoul = s(json!({"cron": "0 9 * * 1-5"}), json!({"timezone": "Asia/Seoul"}));
        // Friday evening in Seoul: the next working day is Monday.
        assert_eq!(next(&seoul, "2026-01-02T10:00:00Z").unwrap()[..16], *"2026-01-05T00:00");
        let ny = s(json!({"cron": "30 2 * * *"}), json!({"timezone": "America/New_York"}));
        // 02:30 does not exist on 8 March 2026; it still moves forward.
        let n = next(&ny, "2026-03-08T00:00:00Z").unwrap();
        assert!(n[..10] >= *"2026-03-08" && n[..10] <= *"2026-03-09", "{n}");
        let every = s(json!({"every_secs": 600}), json!({}));
        assert_eq!(next(&every, "2026-01-01T00:10:00Z").unwrap()[..16], *"2026-01-01T00:20");
        let end = s(json!({"cron": "0 0 * * *"}), json!({"expires_at": "2026-01-03T00:00:00Z"}));
        assert!(next(&end, "2026-01-02T12:00:00Z").is_some() && next(&end, "2026-01-03T00:00:00Z").is_none());
    }
}
