//! One unreadable transcript must not block recovery of other sessions.
use super::{LIVE, WAITING};
use crate::server::{Server, lock};
use anyhow::{Result, bail, ensure};
use healix_core::i18n::{Lang, Said};
use healix_core::now;
use healix_providers::Message;
use healix_storage::rusqlite::{Connection, params};
use serde_json::{Value, json};

fn held(c: &Connection, sid: &str, owner: &str) -> Result<()> {
    let owns: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM locks WHERE resource='session:'||?1 AND owner=?2 AND expires_at>?3)",
        params![sid, owner, now()],
        |r| r.get(0),
    )?;
    ensure!(owns, Said::new("e.the_session_is_in_use_by_another"));
    Ok(())
}

impl Server {
    pub(crate) fn recovery_required(&self) -> Result<i64> {
        self.rt.db.count("SELECT count(*) FROM kv WHERE key GLOB 'session.quarantine.*'", [])
    }

    pub(crate) fn require_readable(&self, sid: &str) -> Result<()> {
        if self.rt.db.get(&format!("session.quarantine.{sid}"))?.is_some() {
            bail!(Said::new("e.session_quarantined"));
        }
        Ok(())
    }

    pub(super) fn transcript_issue(&self, sid: &str) -> Result<Option<&'static str>> {
        self.rt.db.transcript_issue(sid, |s| serde_json::from_str::<Message>(s).is_ok())
    }

    /// Interrupt the whole queue in one transaction so restoring a file
    /// cannot start earlier requests. Nobody approved the outstanding calls.
    pub(super) fn quarantine(&self, sid: &str, reason: &str) -> Result<()> {
        let at = now();
        let ids = self.rt.db.tx(|c| {
            held(c, sid, &self.owner())?;
            c.execute("INSERT OR REPLACE INTO kv VALUES('session.quarantine.'||?1,?2,?3)", params![sid, reason, at])?;
            c.execute("UPDATE sessions SET state='failed', updated_at=?2 WHERE id=?1", params![sid,at])?;
            c.execute(
                "UPDATE approvals SET status='expired', decided_at=?2, context=json_set(context,'$.withdrawn',json('true'))
                 WHERE session_id=?1 AND status='pending'", params![sid, at],
            )?;
            healix_storage::audit_in(c, "system", "session.quarantined", sid, &json!({"reason":reason}))?;
            let mut q = c.prepare(&format!(
                "UPDATE agent_tasks SET state='interrupted', recovery='requires_verification',
                    error=?2, updated_at=?3, finished_at=?3
                 WHERE session_id=?1 AND state IN ({LIVE},{WAITING},'recovering') RETURNING id"
            ))?;
            Ok(q.query_map(params![sid, Lang::En.t("e.session_quarantined"), at], |r| r.get::<_,String>(0))?
                .collect::<Result<Vec<_>,_>>()?)
        })?;
        self.revoke_auto(sid);
        lock(&self.questions).remove(sid);
        tracing::warn!(session = sid, reason, "session needs a readable transcript");
        for id in ids {
            lock(&self.ends).remove(&id);
            self.announce(&id, "interrupted")?;
        }
        self.changed(sid, "session.updated")?;
        Ok(())
    }

    /// A read-only check reports the current issue separately from the
    /// durable gate. Recovery only releases the gate after a full read.
    pub(crate) fn check_transcript(&self, sid: &str, release_by: Option<&str>) -> Result<Value> {
        let key = format!("session.quarantine.{sid}");
        let issue = self.transcript_issue(sid)?;
        let mut isolated = self.rt.db.get(&key)?.is_some();
        let mut released = false;
        if let Some(by) = release_by
            && isolated
            && issue.is_none()
        {
            self.rt.db.tx(|c| {
                held(c, sid, &self.owner())?;
                c.execute("DELETE FROM kv WHERE key=?1", [&key])?;
                c.execute("UPDATE sessions SET state='idle' WHERE id=?1 AND state='failed'", [sid])?;
                healix_storage::audit_in(c, by, "session.transcript_restored", sid, &json!({}))?;
                Ok(())
            })?;
            isolated = false;
            released = true;
            self.changed(sid, "session.updated")?;
        }
        Ok(json!({"session": sid, "ok": issue.is_none(), "issue": issue, "isolated": isolated, "released": released}))
    }
}
