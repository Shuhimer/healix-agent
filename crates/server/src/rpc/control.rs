//! Session control, participation in ongoing work and approval resolution.
use super::Conn;
use crate::server::{AttachMode, Lease, Server, lock};
use anyhow::{Context, Result, bail};
use healix_client::proto::{RpcError, code};
use healix_core::i18n::Said;
use healix_storage::rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Operators may answer from a dashboard, without taking control. A change of
/// controller while a decision waits for storage requires a fresh decision.
pub(crate) struct Approval {
    pub row: Value,
    connection: Option<u64>,
    control: Option<(String, String, Option<std::time::Instant>)>,
}

fn controller(l: &Lease) -> (String, String, Option<std::time::Instant>) {
    (l.client.clone(), l.user.clone(), l.gone_since)
}

impl Server {
    pub(crate) fn bind_approval(&self, row: Value) -> Approval {
        let control = lock(&self.leases).get(row["session"].as_str().unwrap_or_default()).map(controller);
        Approval { row, control, connection: None }
    }

    pub(super) fn awaiting_approval(&self, conn: &Conn, p: &Value) -> Result<Approval> {
        let id = p["id"].as_str().unwrap_or("");
        let mut request = self.bind_approval(self.read_approval(id)?);
        request.connection = Some(conn.no);
        Ok(request)
    }

    // A repeated call may reuse an open id. Bind the decision to what was
    // observed before waiting, including a transition to or from deferred.
    fn check_request(&self, c: &Connection, a: &Value) -> Result<()> {
        let stale = || Said::new("e.this_request_is_no_longer_pending");
        let context: String = c
            .query_row(
                "SELECT context FROM approvals WHERE id=?1 AND fingerprint=?2 AND status='pending' AND expires_at>?3",
                params![a["id"].as_str(), a["fingerprint"].as_str(), healix_core::now()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(stale)?;
        if serde_json::from_str::<Value>(&context)? != a["context"] {
            bail!(stale());
        }
        if !self.owns_request(c, a)? {
            bail!(Said::new("e.task_lost_ownership"));
        }
        Ok(())
    }

    fn owns_request(&self, c: &Connection, a: &Value) -> healix_storage::rusqlite::Result<bool> {
        let Some(attempt) = active_attempt(a) else { return Ok(true) };
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM locks l JOIN agent_tasks t ON l.resource='session:'||t.session_id
                 WHERE t.id=?1 AND t.session_id=?2 AND t.attempt=?3 AND t.started=1
                 AND t.state IN ('running','waiting_for_approval','waiting_for_input')
                 AND l.owner=?4 AND l.expires_at>?5)",
            params![
                a["context"]["caller"]["task"].as_str(),
                a["session"].as_str(),
                attempt,
                self.owner(),
                healix_core::now()
            ],
            |r| r.get(0),
        )
    }

    // The watchdog can stop a task before recovery can update SQLite. Do
    // not offer a live decision in a snapshot during that interval.
    fn visible_approval(&self, mut a: Value) -> Result<Value> {
        if a["status"] == "pending" && active_attempt(&a).is_some() {
            let missing = self.running.try_lock().is_ok_and(|running| {
                !running
                    .get(a["session"].as_str().unwrap_or_default())
                    .is_some_and(|r| a["context"]["caller"]["task"] == r.task && !r.lost.is_cancelled())
            });
            if missing || !self.rt.db.read(|c| self.owns_request(c, &a))? {
                a["status"] = json!("expired");
                a["lease_lost"] = json!(true);
                a["deny_options"] = json!(false);
            }
        }
        Ok(a)
    }

    pub(crate) fn invalidate_approvals(&self, session: &str, task: &str) {
        let requests = self.rt.db.rows(
            "SELECT id, context FROM approvals WHERE status='pending' AND json_extract(context,'$.caller.task')=?1",
            [task],
        );
        match requests {
            Ok(rows) => {
                for a in rows.iter().filter(|a| active_attempt(a).is_some()) {
                    self.hub.tell(session, Some(task), "approval.invalidated", json!({"id":a["id"]}));
                }
            }
            Err(error) => tracing::warn!(%error, "could not refresh approvals after lease loss"),
        }
    }

    // A momentarily busy reader is not evidence of a changed controller.
    // None is allowed only before any decision statement. Release the
    // empty transaction and all partial guards before yielding the writer.
    fn guard_decision<T>(&self, mut enter: impl FnMut(&Connection) -> Result<Option<T>>) -> Result<T> {
        use std::time::{Duration, Instant};
        let end = Instant::now() + Duration::from_millis(200);
        loop {
            if let Some(value) = self.rt.db.tx(&mut enter)? {
                return Ok(value);
            }
            if Instant::now() >= end {
                bail!(Said::new("e.the_daemon_is_busy"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(crate) fn decision_tx(
        &self,
        request: &Approval,
        decide: impl FnOnce(&Connection) -> Result<bool>,
    ) -> Result<bool> {
        let a = &request.row;
        let session = a["session"].as_str().unwrap_or_default();
        let mut decide = Some(decide);
        let (done, _guards) = self.guard_decision(|c| {
            self.check_request(c, a)?;
            // Never wait on a mutex while holding the writer. Keep the guards
            // through COMMIT just as for a refusal that interrupts the task.
            let stale = || Said::new("e.busy_task_changed");
            let connections = if let Some(no) = request.connection {
                let Ok(connections) = self.conns.try_lock() else { return Ok(None) };
                if !connections.contains_key(&no) {
                    bail!(stale());
                }
                Some(connections)
            } else {
                None
            };
            let Ok(leases) = self.leases.try_lock() else { return Ok(None) };
            if leases.get(session).map(controller) != request.control {
                bail!(stale());
            }
            let running = if active_attempt(a).is_some() {
                let Ok(running) = self.running.try_lock() else { return Ok(None) };
                let r = running.get(session).ok_or_else(stale)?;
                r.check_time();
                if a["context"]["caller"]["task"] != r.task || r.cancel.is_cancelled() || r.lost.is_cancelled() {
                    bail!(stale());
                }
                Some(running)
            } else {
                None
            };
            let done = decide.take().expect("a decision runs once")(c)?;
            if let Some(r) = running.as_ref().and_then(|tasks| tasks.get(session)) {
                r.check_time();
                if r.cancel.is_cancelled() || r.lost.is_cancelled() || !self.owns_request(c, a)? {
                    bail!(stale());
                }
            }
            Ok(Some((done, (connections, leases, running))))
        })?;
        Ok(done)
    }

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
        self.visible_approval(self.read_approval(id)?)
    }

    fn read_approval(&self, id: &str) -> Result<Value> {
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
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let a = self.visible_approval(self.approval_json(row))?;
            if !pending || a["status"] == "pending" {
                out.push(a);
            }
        }
        Ok(out)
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
        let (running, connections, leases) = self.guard_decision(|c| {
            self.check_request(c, a)?;
            let Ok(running) = self.running.try_lock() else { return Ok(None) };
            let Ok(connections) = self.conns.try_lock() else { return Ok(None) };
            let Ok(leases) = self.leases.try_lock() else { return Ok(None) };
            let changed = c.execute(
                "UPDATE approvals SET context=json_set(context,'$.denial_reason',?1,'$.stop_task',?2)
                 WHERE id=?3 AND status='pending' AND json_extract(context,'$.caller.task')=?4
                 AND COALESCE(json_extract(context,'$.deferred'),0)=0",
                healix_storage::rusqlite::params![reason, stop, id, task],
            )?;
            if changed != 1 || !healix_storage::decide_in(c, id, "denied", &conn.user)? {
                bail!(Said::new("e.this_request_is_no_longer_pending"));
            }
            let stale = || Said::new("e.busy_task_changed");
            if connections.get(&conn.no).and_then(|c| c.attached.get(session)) != Some(&AttachMode::Interactive)
                || !leases
                    .get(session)
                    .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
                || !running.get(session).is_some_and(|r| r.task == task && !r.cancel.is_cancelled())
            {
                bail!(stale());
            }
            Ok(Some((running, connections, leases)))
        })?;
        if stop {
            running[session].interrupt(crate::tasks::Stop::Operator(conn.user.clone()));
        }
        drop((running, connections, leases));
        self.resolved_approval(id)
    }

    pub(super) fn resolve_approval(&self, conn: &Conn, p: &Value, request: Approval) -> Result<Value> {
        let a = &request.row;
        let id = a["id"].as_str().unwrap_or_default();
        // The decision is about the operation that was shown, not about an id.
        if p["fingerprint"] != a["fingerprint"] {
            bail!(Said::new("e.the_approval_does_not_describe_the_operation"));
        }
        if a["status"] != "pending" {
            bail!(Said::new("e.this_request_is_already").with("state", a["status"].as_str().unwrap_or("closed")));
        }
        if matches!(p["decision"].as_str(), Some("deny_stop" | "deny_explain")) {
            return self.deny_current(conn, a, p);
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
        // The initial insert precedes the caller and operation details.
        if yes && !a["context"]["caller"]["session"].is_string() {
            bail!(Said::new("e.this_request_is_no_longer_pending"));
        }
        let done = if yes && p["grant"].is_object() {
            self.grant_from_approval(&request, &p["grant"], &conn.user)?
        } else if yes && p["remember"] == true {
            if a["context"]["rememberable"] != true {
                bail!(Said::new("e.this_action_can_only_be_approved_once"));
            }
            self.decision_tx(&request, |c| {
                if !healix_storage::decide_in(c, id, "approved", &conn.user)? {
                    return Ok(false);
                }
                c.execute("UPDATE approvals SET remember=1 WHERE id=?1", [id])?;
                Ok(true)
            })?
        } else if nobody {
            self.decision_tx(&request, |c| {
                let done = healix_storage::decide_in(c, id, "denied", &conn.user)?;
                if done {
                    let sql = "UPDATE approvals SET context=json_set(context,'$.nobody',json('true')) WHERE id=?1";
                    c.execute(sql, [id])?;
                }
                Ok(done)
            })?
        } else {
            self.decision_tx(&request, |c| {
                healix_storage::decide_in(c, id, if yes { "approved" } else { "denied" }, &conn.user)
            })?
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

// Deferred and explicit advance requests can legitimately outlive a turn.
fn active_attempt(a: &Value) -> Option<i64> {
    let context = &a["context"];
    if context["deferred"] == true || !context["rememberable"].is_boolean() || !context["caller"]["task"].is_string() {
        return None;
    }
    // An old live request without a claim cannot belong to this dispatch.
    Some(context["attempt"].as_i64().unwrap_or(-1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_brief_lease_lookup_is_not_a_change_of_controller() {
        let root = tempfile::tempdir().unwrap();
        let paths = healix_core::Paths::under(root.path());
        paths.ensure().unwrap();
        let db = healix_storage::Db::open(&paths.database()).unwrap();
        let config = healix_core::Config::parse_toml(
            "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n",
            &root.path().join("config"),
        )
        .unwrap();
        let rt = healix_agent::Runtime::new(config, paths, db).unwrap();
        let s = Server::start(rt, crate::Options { mode: crate::Mode::Standalone, safe_mode: false }).await.unwrap();
        s.rt.db
            .exec(
                "INSERT INTO approvals(id,tool,args,risk,fingerprint,context,requested_at,expires_at)
            VALUES('sample','write','{}','R3','original','{}','2020','9999')",
                [],
            )
            .unwrap();
        let a = s.bind_approval(json!({"id":"sample","session":"s","fingerprint":"original","context":{}}));
        let other = s.clone();
        let (held, ready) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let _guard = other.leases.lock().unwrap();
            held.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(40));
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut calls = 0;
        let result = s.decision_tx(&a, |c| {
            calls += 1;
            healix_storage::decide_in(c, "sample", "denied", "operator")
        });
        reader.join().unwrap();
        assert!(result.unwrap());
        assert_eq!(calls, 1);
        assert_eq!(s.rt.db.approval_status("sample").unwrap(), "denied");
        assert!(s.decision_tx(&a, |_| panic!("a completed decision must not be repeated")).is_err());
        s.shutdown().await;
    }
}
