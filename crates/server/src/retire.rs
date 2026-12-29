//! Making room for a newer version of the program, if nothing is in progress.
//! The daemon decides that itself: from outside, something could begin between
//! the question and the end.
use crate::rpc::Conn;
use crate::server::{Mode, Server, lock};
use healix_agent::gate::Pass;
use healix_core::{brand, now, version};
use healix_storage::rusqlite::params_from_iter;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How the daemon was started. Without this nobody knows how to start it again.
pub struct Started {
    /// The program file, as it was called then.
    pub program: PathBuf,
    /// In the background by the program itself, and not by a terminal, a
    /// container or another supervisor, which would miss it.
    pub detached: bool,
}

/// For what is about to end anyway, such as the last connection of a client
/// that has just left.
const PATIENCE: Duration = Duration::from_millis(400);
/// A schedule this close to its time is not kept waiting for a start.
const SOON: chrono::Duration = chrono::Duration::seconds(15);

impl Server {
    /// Why this daemon is not to be replaced by the program that asks, whatever
    /// it does at the moment.
    fn stays(&self, conn: &Conn, p: &Value) -> Option<&'static str> {
        let Some(started) = self.started.get().filter(|_| self.mode == Mode::Daemon) else { return Some("start") };
        // Never the same version, and never an older one.
        if !version::newer(p["version"].as_str().unwrap_or(""), brand::version()) {
            return Some("version");
        }
        // Root may stop it, but would start one of its own.
        if !conn.own {
            return Some("account");
        }
        if !p["program"].as_str().is_some_and(|f| started.program.as_os_str() == f) {
            return Some("program");
        }
        // A service starts what is registered, as it did before.
        let service = p["service"] == true;
        if !started.detached && !service {
            return Some("start");
        }
        let set = |v: &Value| v.as_str().is_some_and(|n| std::env::var_os(n).is_some());
        if !service && p["unset"].as_array().is_some_and(|names| names.iter().any(set)) {
            return Some("environment");
        }
        // Somebody chose this, or it is there to be looked at.
        self.safe_mode.then_some("safe_mode")
    }

    /// What is in progress, or would be lost. Whoever can change this goes
    /// through the gate, except clients that come and go.
    fn in_progress(&self) -> anyhow::Result<Vec<&'static str>> {
        let (db, time) = (&self.rt.db, now());
        let some = |sql: &str, p: &[&str]| anyhow::Ok(db.count(sql, params_from_iter(p))? > 0);
        let mut why = vec![];
        let mut add = |what, is: bool| {
            if is {
                why.push(what);
            }
        };
        // Each lock only for a moment, and never two.
        add("tasks", !lock(&self.running).is_empty());
        add("tasks", !lock(&self.ends).is_empty());
        // Those of a standalone process are not ours. It has a lock while it lives.
        let open = "SELECT count(*) FROM agent_tasks WHERE origin<>'standalone'
                    AND state NOT IN ('completed','failed','cancelled','interrupted')";
        add("tasks", some(open, &[])?);
        let locks = "SELECT count(*) FROM locks WHERE owner<>?1 AND expires_at>?2";
        add("other_process", some(locks, &[&self.owner(), &time])?);
        add("questions", !lock(&self.questions).is_empty());
        let asked = "SELECT count(*) FROM approvals WHERE status='pending' AND expires_at>?1";
        add("approvals", some(asked, &[&time])?);
        add("subagents", self.rt.subagents.list().iter().any(|a| a.state == "running"));
        add("processes", self.rt.procs.list().iter().any(|p| p.running));
        add("commands", !lock(&self.shells).is_empty());
        add("files", !lock(&self.reserved).is_empty());
        add("files", some("SELECT count(*) FROM undoing", &[])?);
        add("schedules", some("SELECT count(*) FROM schedule_runs WHERE status='running'", &[])?);
        let soon = healix_core::fmt_time(chrono::Utc::now() + SOON);
        add("schedules", some("SELECT count(*) FROM schedules WHERE enabled=1 AND next_run<=?1", &[&soon])?);
        add("remediation", some("SELECT count(*) FROM remediation_runs WHERE finished_at IS NULL", &[])?);
        add("hooks", self.rt.hooks_running());
        add("logins", self.rt.mcp.logged_in());
        add("logins", self.guests.get().is_some_and(|g| g()));
        // Also one that has just vanished and may come back.
        add("control", !lock(&self.leases).is_empty());
        why.dedup();
        Ok(why)
    }

    /// End, if a newer version asks and nothing is in progress. Otherwise
    /// nothing changes. `own` is the pass of this request.
    pub(crate) async fn retire(self: &Arc<Self>, conn: &Conn, own: &Pass, p: &Value) -> anyhow::Result<Value> {
        let no = |why: Vec<&str>| Ok(json!({"stopping": false, "because": why}));
        if let Some(why) = self.stays(conn, p) {
            return no(vec![why]);
        }
        let end = Instant::now() + PATIENCE;
        loop {
            // Without this a daemon that is at work would keep everybody waiting.
            let busy = self.in_progress()?;
            if !busy.is_empty() {
                return no(busy);
            }
            let left = end.saturating_duration_since(Instant::now());
            let Some(held) = self.rt.gate.hold(own, left).await else { return no(vec!["changes"]) };
            let busy = self.in_progress()?;
            if !busy.is_empty() {
                return no(busy);
            }
            {
                // Who greets does it with this lock, and is refused after it.
                let conns = lock(&self.conns);
                if conns.len() == 1 && conns.contains_key(&conn.no) {
                    held.close();
                    break;
                }
            }
            drop(held);
            if Instant::now() >= end {
                return no(vec!["clients"]);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tracing::info!(version = brand::version(), by = p["version"].as_str(), "making room for a newer version");
        self.stop_soon();
        Ok(json!({"stopping": true, "pid": std::process::id()}))
    }

    /// After the answer has reached the client.
    pub(crate) fn stop_soon(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            me.stop.cancel();
        });
    }
}
