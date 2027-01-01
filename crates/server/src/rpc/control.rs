//! Session control, participation in ongoing work and approval resolution.
use super::Conn;
use crate::server::{AttachMode, Lease, Server, lock};
use anyhow::{Context, Result, bail};
use healix_client::proto::{RpcError, code};
use healix_core::i18n::Said;
use serde_json::{Value, json};

impl Server {
    /// Refuse input for a session that somebody else controls.
    pub(super) fn check_control(&self, conn: &Conn, session: &str) -> Result<()> {
        let mode = lock(&self.conns).get(&conn.no).and_then(|c| c.attached.get(session).copied());
        if matches!(mode, Some(AttachMode::ReadOnly | AttachMode::Follow)) {
            return Err(RpcError::said(code::DENIED, Said::new("e.this_client_only_watches_the_session_take")).into());
        }
        if let Some(l) = lock(&self.leases).get(session)
            && l.client != conn.client
        {
            let mut e =
                RpcError::said(code::CONTROLLED, Said::new("e.the_session_is_controlled_by").with("name", &l.name));
            e.data["controller"] = json!(l.name);
            return Err(e.into());
        }
        Ok(())
    }

    // An optional target binds a busy action to the task a controller saw.
    // Existing callers that omit the field keep their session-wide behavior.
    pub(super) fn busy_target(&self, conn: &Conn, session: &str, p: &Value) -> Result<()> {
        self.check_control(conn, session)?;
        let controls = lock(&self.leases)
            .get(session)
            .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none());
        if !controls || !lock(&self.running).get(session).is_some_and(|r| p["expected_task"] == r.task) {
            bail!(Said::new("e.busy_task_changed"));
        }
        Ok(())
    }

    pub(super) fn take_control(&self, conn: &Conn, session: &str, force: bool) -> Result<bool> {
        let previous = {
            let mut l = lock(&self.leases);
            match l.get(session) {
                Some(x) if x.client == conn.client => return Ok(true),
                // A client that vanished gets time to return, except when the
                // same person continues elsewhere.
                Some(x) if x.gone_since.is_some() && x.user == conn.user => {}
                Some(_) if !force => return Ok(false),
                _ => {}
            }
            if let Some(old) = l.get_mut(session) {
                self.clear_auto(session, old);
            }
            let mine = Lease {
                consent: Default::default(),
                client: conn.client.clone(),
                name: conn.name.clone(),
                user: conn.user.clone(),
                gone_since: None,
            };
            l.insert(session.into(), mine).map(|l| l.name)
        };
        let reason = previous.as_ref().map(|p| format!("taken over from {p}"));
        self.hub.emit(
            session,
            None,
            "client.control",
            json!({"controller": conn.name, "client": conn.client, "reason": reason}),
        );
        Ok(true)
    }

    pub(super) fn release(&self, conn: &Conn, session: &str) {
        let held = {
            let mut l = lock(&self.leases);
            let held = l.get(session).is_some_and(|l| l.client == conn.client);
            if held && let Some(mut prev) = l.remove(session) {
                self.clear_auto(session, &mut prev);
            }
            held
        };
        if held {
            self.hub.emit(session, None, "client.control", json!({"controller": null, "reason": "released"}));
        }
    }

    // ---- approvals ----

    pub fn approval(&self, id: &str) -> Result<Value> {
        let _ = self.rt.db.approval_status(id);
        let r = self.rt.db.row("SELECT * FROM approvals WHERE id=?1 OR (length(?1)>=4 AND id LIKE '%'||?1)", [id])?;
        Ok(self.approval_json(r.with_context(|| Said::new("e.no_approval").with("id", format!("{:?}", id)))?))
    }
    fn approval_json(&self, mut a: Value) -> Value {
        // A subagent's request belongs to the session that started it.
        let mut root = a["session_id"].as_str().unwrap_or("").to_string();
        for _ in 0..8 {
            match self.rt.sessions.get(&root) {
                Ok(s) if s.kind == "subagent" => root = s.parent_id.unwrap_or_default(),
                _ => break,
            }
        }
        if let Some(child) = a["session_id"].as_str().filter(|&id| id != root)
            && let Some(status) = self.rt.subagents.for_session(child)
        {
            a["agent_id"] = json!(status.id);
            a["agent_role"] = json!(healix_core::redact::redact(&status.role));
        }
        let s = self.rt.sessions.get(&root).ok();
        a["session"] = json!(root);
        a["session_name"] = json!(s.as_ref().map(|s| s.label()));
        a["server_id"] = json!(self.server_id);
        a["hostname"] = json!(self.rt.host.hostname);
        // Older daemons and deferred requests only offer the original choices.
        a["deny_options"] = json!(
            a["status"] == "pending" && a["context"]["deferred"] != true && a["context"]["caller"]["task"].is_string()
        );
        a
    }
    pub(crate) fn agent_approval(&self, approval: &Value, pending: bool, task: Option<&str>) {
        let (Some(child), Some(id), Some(root)) =
            (approval["session_id"].as_str(), approval["id"].as_str(), approval["session"].as_str())
        else {
            return;
        };
        if child != root
            && let Some(status) = self.rt.subagents.approval(child, id, pending)
        {
            self.hub.emit(root, task, "agent.updated", json!(status));
        }
    }

    pub fn approvals(&self, pending: bool) -> Result<Vec<Value>> {
        let rows = if pending {
            // A snapshot never needs to update the expiry of every request.
            self.rt.db.rows(
                "SELECT * FROM approvals WHERE status='pending' AND expires_at>?1 ORDER BY requested_at DESC LIMIT 500",
                [healix_core::now()],
            )?
        } else {
            let _ = self.rt.db.approval_status("");
            self.rt
                .db
                .rows("SELECT * FROM approvals ORDER BY status='pending' DESC, requested_at DESC LIMIT 500", [])?
        };
        Ok(rows.into_iter().map(|a| self.approval_json(a)).collect())
    }

    /// A refusal with instructions for the active task requires control of
    /// that task. Nothing here grants permission, including the reason.
    fn deny_current(&self, conn: &Conn, a: &Value, p: &Value) -> Result<Value> {
        let session = a["session"].as_str().unwrap_or_default();
        let id = a["id"].as_str().unwrap_or_default();
        let task = p["expected_task"].as_str().unwrap_or_default();
        if a["deny_options"] != true || task.is_empty() || a["context"]["caller"]["task"] != task || p["nobody"] == true
        {
            bail!(Said::new("e.busy_task_changed"));
        }
        self.busy_target(conn, session, p)?;
        let stop = p["decision"] == "deny_stop";
        let reason = if stop {
            String::new()
        } else {
            let reason = p["reason"].as_str().unwrap_or_default().trim();
            if reason.is_empty() || reason.chars().count() > 512 || reason.contains(char::is_control) {
                bail!(Said::new("e.invalid_denial_reason"));
            }
            healix_core::redact::redact(reason)
        };
        // A pending id can be reused for another turn. Check the current
        // binding in the same transaction that records the refusal.
        let (running, connections, leases) = self.rt.db.tx(|c| {
            let changed = c.execute(
                "UPDATE approvals SET context=json_set(context,'$.denial_reason',?1,'$.stop_task',?2)
                 WHERE id=?3 AND status='pending' AND json_extract(context,'$.caller.task')=?4
                 AND COALESCE(json_extract(context,'$.deferred'),0)=0",
                healix_storage::rusqlite::params![reason, stop, id, task],
            )?;
            if changed != 1 || !healix_storage::decide_in(c, id, "denied", &conn.user)? {
                bail!(Said::new("e.this_request_is_no_longer_pending"));
            }
            // Do not wait for a mutex while owning the database writer:
            // recording a task's end takes those locks in the opposite order.
            // Revalidate after all queries and retain the guards through
            // commit and cancellation. A conflict rolls both writes back.
            let stale = || Said::new("e.busy_task_changed");
            let running = self.running.try_lock().map_err(|_| stale())?;
            let connections = self.conns.try_lock().map_err(|_| stale())?;
            let leases = self.leases.try_lock().map_err(|_| stale())?;
            if connections.get(&conn.no).and_then(|c| c.attached.get(session)) != Some(&AttachMode::Interactive)
                || !leases
                    .get(session)
                    .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
                || !running.get(session).is_some_and(|r| r.task == task && !r.cancel.is_cancelled())
            {
                bail!(stale());
            }
            Ok((running, connections, leases))
        })?;
        if stop {
            running[session].interrupt(crate::tasks::Stop::Operator(conn.user.clone()));
        }
        drop((running, connections, leases));
        self.resolved_approval(id)
    }

    pub(super) fn resolve_approval(&self, conn: &Conn, p: &Value) -> Result<Value> {
        let a = self.approval(p["id"].as_str().unwrap_or(""))?;
        let id = a["id"].as_str().unwrap_or_default();
        // The decision is about the operation that was shown, not about an id.
        if p["fingerprint"] != a["fingerprint"] {
            bail!(Said::new("e.the_approval_does_not_describe_the_operation"));
        }
        if a["status"] != "pending" {
            bail!(Said::new("e.this_request_is_already").with("state", a["status"].as_str().unwrap_or("closed")));
        }
        if matches!(p["decision"].as_str(), Some("deny_stop" | "deny_explain")) {
            return self.deny_current(conn, &a, p);
        }
        let yes = match p["decision"].as_str() {
            Some("approve") => true,
            Some("deny") => false,
            _ => bail!(Said::new("e.decision_must_be_approve_or_deny")),
        };
        // A client without a person can only refuse.
        let nobody = p["nobody"] == true;
        if yes && nobody {
            bail!(Said::new("e.nobody_is_there_to_approve"));
        }
        let done = if yes && p["grant"].is_object() {
            self.grant_from_approval(&a, &p["grant"], &conn.user)?
        } else if yes && p["remember"] == true {
            if a["context"]["rememberable"] != true {
                bail!(Said::new("e.this_action_can_only_be_approved_once"));
            }
            self.rt.db.approve_for_session(id, &conn.user)?
        } else if nobody {
            self.rt.db.tx(|c| {
                let done = healix_storage::decide_in(c, id, "denied", &conn.user)?;
                if done {
                    let sql = "UPDATE approvals SET context=json_set(context,'$.nobody',json('true')) WHERE id=?1";
                    c.execute(sql, [id])?;
                }
                Ok(done)
            })?
        } else {
            self.rt.db.decide_approval(id, yes, &conn.user)?
        };
        if !done {
            bail!(Said::new("e.this_request_is_no_longer_pending"));
        }
        let mut a = self.resolved_approval(id)?;
        if yes
            && p["suggest_rule"] == true
            && p["remember"] != true
            && !p["grant"].is_object()
            && let Ok(Some(rule)) = self.offer_rule(&a, &conn.user)
        {
            a["suggestion"] = json!(rule);
        }
        if yes && p["grant"].is_object() {
            self.settle_waiting(&conn.user)?;
        }
        Ok(a)
    }
}
