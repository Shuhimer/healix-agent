//! Bounded actions an operator has approved in the configuration.
//!
//! An action goes through `checking`, `running`, `verifying` and ends as
//! `succeeded`, `failed`, `rolled_back`, `refused` or `needs_attention`.
use crate::{Ops, lock, text};
use anyhow::{Context, Result, bail};
use healix_agent::policy::KV_REMEDIATION_OFF;
use healix_core::config::RemediationAction;
use healix_core::i18n::Said;
use healix_core::redact::redact;
use healix_core::{fmt_time, new_id, now, text as tx};
use healix_platform::ExecSpec;
use healix_storage::rusqlite::params;
use serde_json::{Value, json};
use std::time::Duration;

/// Failures in a row after which the action is not tried again by itself.
const BREAKER: i64 = 2;

impl Ops {
    pub(crate) fn known_action(&self, name: Option<&str>) -> Result<Option<&RemediationAction>> {
        let Some(n) = name else { return Ok(None) };
        let all = &self.rt.config.remediation.actions;
        match all.iter().find(|a| a.name == n) {
            Some(a) => Ok(Some(a)),
            None => bail!(
                Said::new("e.there_is_no_remediation_action_configured")
                    .with("name", format!("{:?}", n))
                    .with("configured", all.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "))
            ),
        }
    }

    /// Why the action may not run now.
    fn refusal(&self, a: &RemediationAction) -> Result<Option<String>> {
        let c = &self.rt.config.remediation;
        let db = &self.rt.db;
        if !c.enabled || db.get(KV_REMEDIATION_OFF)?.is_some() {
            return Ok(Some("remediation is switched off".into()));
        }
        if self.rt.policy.paused() {
            return Ok(Some("the emergency pause is active".into()));
        }
        let ago = |s: i64| fmt_time(chrono::Utc::now() - chrono::Duration::seconds(s));
        let counted = "state NOT IN ('refused','checking')";
        let total =
            db.count(&format!("SELECT count(*) FROM remediation_runs WHERE started_at>?1 AND {counted}"), [ago(3600)])?;
        if total >= i64::from(c.max_total_per_hour) {
            return Ok(Some(format!("{total} actions ran within the last hour, which is the limit")));
        }
        let own = db.count(
            &format!("SELECT count(*) FROM remediation_runs WHERE action=?1 AND started_at>?2 AND {counted}"),
            params![a.name, ago(3600)],
        )?;
        if own >= i64::from(a.max_per_hour) {
            return Ok(Some(format!("{} ran {own} times within the last hour, which is its limit", a.name)));
        }
        let near = db.count(
            &format!("SELECT count(*) FROM remediation_runs WHERE action=?1 AND finished_at>?2 AND {counted}"),
            params![a.name, ago(a.cooldown_secs as i64)],
        )?;
        if near > 0 {
            return Ok(Some(format!("{} ran less than {}s ago", a.name, a.cooldown_secs)));
        }
        let last = db.rows(
            &format!("SELECT state FROM remediation_runs WHERE action=?1 AND started_at>?2 AND finished_at IS NOT NULL AND {counted} ORDER BY started_at DESC LIMIT {BREAKER}"),
            params![a.name, ago(24 * 3600)],
        )?;
        if last.len() as i64 == BREAKER && last.iter().all(|r| r["state"] != "succeeded") {
            return Ok(Some(format!("{} failed {BREAKER} times in a row; a person has to look at it", a.name)));
        }
        Ok(None)
    }

    fn move_to(&self, run: &str, incident: Option<&str>, state: &str, detail: &str) -> Result<()> {
        let end = matches!(state, "succeeded" | "failed" | "rolled_back" | "refused" | "needs_attention").then(now);
        let detail = redact(&tx::truncate_middle(detail, 2000).0);
        self.rt.db.exec(
            "UPDATE remediation_runs SET state=?2, detail=?3, updated_at=?4, finished_at=?5 WHERE id=?1",
            params![run, state, detail, now(), end],
        )?;
        let r = self.rt.db.row("SELECT * FROM remediation_runs WHERE id=?1", [run])?.unwrap_or_default();
        self.emit("remediation.updated", r.clone());
        if let Some(i) = incident {
            self.note(
                i,
                "remediation",
                "daemon",
                &format!("{}: {state}. {detail}", text(&r, "action")),
                json!({"run": run}),
            )?;
        }
        Ok(())
    }

    async fn step_command(&self, a: &RemediationAction, argv: &[String]) -> Result<(bool, String)> {
        let spec = self.rt.limit(ExecSpec::from_argv(argv)?, &self.rt.paths.data_dir, Some(a.timeout_secs));
        // Not cancelled half way: shutting down waits for a short action.
        let o = spec.run(&Default::default()).await?;
        let out = tx::strip_ansi(&format!("{}\n{}", o.stdout.trim(), o.stderr.trim()));
        Ok((o.success(), format!("{} {}", o.status_line(), out.trim())))
    }

    /// Whether the resource is well, trying several times.
    async fn verified(&self, a: &RemediationAction) -> Result<(bool, String)> {
        if a.verify.is_empty() {
            bail!(Said::new("e.has_no_verification").with("name", a.name.clone()));
        }
        let mut last = String::new();
        for n in 0..a.verify_attempts.max(1) {
            if n > 0 {
                tokio::time::sleep(Duration::from_secs(a.verify_delay_secs)).await;
            }
            let (ok, m) = self.step_command(a, &a.verify).await?;
            if ok {
                return Ok((true, m));
            }
            last = m;
        }
        Ok((false, last))
    }

    pub(crate) async fn remediate_as(
        &self,
        name: &str,
        incident: Option<&str>,
        by: &str,
        maker: Option<&crate::Maker>,
    ) -> Result<Value> {
        if maker.is_some_and(|m| !m.may_use(&self.rt, &["remediate"])) {
            bail!(Said::new("e.session_has_no_tool").with("what", "remediation"));
        }
        self.remediate(name, incident, by).await
    }

    /// Run an action by name with every safeguard. Never runs unknown commands.
    pub async fn remediate(&self, name: &str, incident: Option<&str>, by: &str) -> Result<Value> {
        let a = self.known_action(Some(name))?.context("action")?.clone();
        let incident = incident.map(|i| self.find("incidents", i).map(|r| text(&r, "id").to_string())).transpose()?;
        let i = incident.as_deref();
        let id = new_id("rem");
        self.rt.db.audit(by, "remediation.request", name, &json!({"incident": i, "run": id}))?;
        self.rt.db.exec(
            "INSERT INTO remediation_runs(id,action,resource,incident_id,state,started_at,updated_at) VALUES(?1,?2,?3,?4,'checking',?5,?5)",
            params![id, a.name, a.resource, i, now()],
        )?;
        let result =
            |me: &Self| Ok(me.rt.db.row("SELECT * FROM remediation_runs WHERE id=?1", [&id])?.unwrap_or_default());
        if let Some(why) = self.refusal(&a)? {
            self.move_to(&id, i, "refused", &why)?;
            if let Some(i) = i {
                self.escalate_repair(i, &why)?;
            }
            return result(self);
        }
        let (key, owner) = (format!("resource:{}", a.resource), format!("daemon:{id}"));
        let budget =
            a.timeout_secs * 3 + (a.timeout_secs + a.verify_delay_secs) * u64::from(a.verify_attempts.max(1)) + 60;
        if !self.rt.db.lock(&key, &owner, Duration::from_secs(budget))? {
            self.move_to(&id, i, "refused", &format!("another action is working on {}", a.resource))?;
            return result(self);
        }
        let r = self.run_action(&a, &id, i).await;
        self.rt.db.unlock(&key, &owner)?;
        if let Err(e) = r {
            self.move_to(&id, i, "failed", &format!("{e:#}"))?;
        }
        let r: Result<Value> = result(self);
        let r = r?;
        self.rt.db.audit(by, "remediation.result", name, &json!({"run": id, "state": r["state"]}))?;
        if let Some(i) = i {
            self.close_if_well(i)?;
        }
        if let Some(i) = i
            && r["state"] != "succeeded"
        {
            self.escalate_repair(i, &format!("{name}: {} {}", text(&r, "state"), text(&r, "detail")))?;
        }
        Ok(r)
    }

    /// The monitor may have seen the recovery while the action was verified.
    fn close_if_well(&self, incident: &str) -> Result<()> {
        let i = self.find("incidents", incident)?;
        if let Some(m) = i["monitor"].as_str()
            && let Ok(row) = self.find("monitors", m)
            && row["state"]["firing"] == false
        {
            self.monitor_recovered(m, text(&row["state"], "message"))?;
        }
        Ok(())
    }

    async fn run_action(&self, a: &RemediationAction, id: &str, i: Option<&str>) -> Result<()> {
        if !a.precondition.is_empty() {
            let (ok, m) = self.step_command(a, &a.precondition).await?;
            if !ok {
                return self.move_to(id, i, "refused", &format!("the precondition is not met: {m}"));
            }
        }
        if let Some(i) = i {
            self.step(i, "mitigating")?;
        }
        // Written before the command starts, so a crash is noticed.
        self.move_to(id, i, "running", &a.command.join(" "))?;
        let (ok, m) = self.step_command(a, &a.command).await?;
        self.move_to(id, i, "verifying", &m)?;
        let (well, v) = self.verified(a).await?;
        if well {
            if let Some(i) = i {
                self.step(i, "monitoring")?;
            }
            return self.move_to(id, i, "succeeded", &v);
        }
        let why = if ok { format!("not recovered: {v}") } else { format!("the command failed: {m}") };
        if a.rollback.is_empty() {
            return self.move_to(id, i, "failed", &why);
        }
        let (ok, m) = self.step_command(a, &a.rollback).await?;
        let state = if ok { "rolled_back" } else { "needs_attention" };
        self.move_to(id, i, state, &format!("{why}; rollback: {m}"))
    }

    /// Actions that were under way when the daemon ended. Whether they took
    /// effect is found out by verification, not assumed.
    pub(crate) fn recover_remediation(&self) -> Result<()> {
        let open = self.rt.db.rows("SELECT * FROM remediation_runs WHERE finished_at IS NULL", [])?;
        let me = self.me.upgrade().context("shutting down")?;
        drop(lock(&self.workers));
        for r in open {
            let (me, pass) = (me.clone(), self.rt.gate.try_enter());
            tokio::spawn(async move {
                let _pass = pass;
                if let Err(e) = me.recover_run(&r).await {
                    tracing::error!(run = text(&r, "id"), "{e:#}");
                }
            });
        }
        Ok(())
    }

    async fn recover_run(&self, r: &Value) -> Result<()> {
        let (id, i) = (text(r, "id"), r["incident_id"].as_str());
        if r["state"] == "checking" {
            return self.move_to(id, i, "refused", "interrupted before it started");
        }
        let Ok(Some(a)) = self.known_action(Some(text(r, "action"))) else {
            return self.move_to(id, i, "needs_attention", "interrupted, and the action is no longer configured");
        };
        let (well, m) = self.verified(a).await?;
        if well {
            return self.move_to(id, i, "succeeded", &format!("verified after an interruption: {m}"));
        }
        if a.idempotent && !self.rt.policy.paused() {
            self.move_to(id, i, "running", "repeated after an interruption")?;
            self.step_command(a, &a.command).await?;
            let (well, m) = self.verified(a).await?;
            return self.move_to(id, i, if well { "succeeded" } else { "failed" }, &m);
        }
        self.move_to(id, i, "needs_attention", &format!("interrupted, and the resource is not well: {m}"))?;
        if let Some(i) = i {
            self.escalate_repair(i, "a remediation was interrupted")?;
        }
        Ok(())
    }
}
