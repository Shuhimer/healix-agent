//! Operations run inside the server and reach clients through it.
use crate::server::{CreateSession, Mode, Server};
use crate::tasks::{Submit, finished};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use healix_core::config::Priority;
use healix_core::i18n::Said;
use healix_ops::{Host, Ops, Prompt};
use healix_platform::sandbox::real;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

#[async_trait]
impl Host for Server {
    fn emit(&self, kind: &str, payload: Value) {
        self.hub.emit("", None, kind, payload);
    }

    async fn prompt(&self, p: Prompt) -> Result<Value> {
        if let Some(t) = self.rt.db.row("SELECT * FROM agent_tasks WHERE id=?1", [format!("tsk_{}", p.key)])? {
            return Ok(self.task_json(&t));
        }
        let (origin, _) = p.origin.split_once(':').unwrap_or((&p.origin, ""));
        let name = match &p.session {
            Some(s) => s.clone(),
            None => {
                let s: String = p.name.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '-' }).collect();
                let s = s.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
                let id =
                    p.incident.as_deref().map(|i| format!("-{}", &i[i.len().saturating_sub(6)..])).unwrap_or_default();
                format!("{}{id}", s.chars().take(50).collect::<String>())
            }
        };
        let session = match self.rt.sessions.get(&name) {
            // Whatever its name says now, it must be where it was left for.
            Ok(s) => match &p.within {
                Some(w) if real(s.workspace.as_ref()) != real(w) => {
                    bail!(Said::new("e.sandbox_elsewhere").with("path", s.workspace).with("workspace", w.display()))
                }
                _ => s,
            },
            Err(e) if p.session.as_deref().is_some_and(|s| s.starts_with("ses_")) => return Err(e),
            Err(_) => self.create_session(CreateSession {
                name: Some(name),
                kind: origin.into(),
                profile: match origin {
                    "monitor" => "monitoring",
                    "incident" => "investigation",
                    _ => "automation",
                }
                .into(),
                cwd: p.within.map(|w| w.to_string_lossy().into_owned()).or(p.cwd).unwrap_or_default(),
                incident: p.incident.clone(),
                ..Default::default()
            })?,
        };
        self.submit(Submit {
            request_id: Some(p.key),
            session: session.id,
            prompt: p.text,
            title: p.name,
            background: true,
            // Operations tell their own story; see `Ops`.
            notify: Some(false),
            priority: (origin == "incident").then_some(Priority::High),
            timeout_secs: p.timeout_secs,
            labels: vec![origin.to_string()],
            origin: p.origin.clone(),
            ..Default::default()
        })
    }

    async fn wait(&self, task: &str) -> Result<Value> {
        let mut tip = self.hub.watch();
        loop {
            if self.stop.is_cancelled() {
                bail!("shutting down");
            }
            let t = self.task(task)?;
            if finished(t["state"].as_str().unwrap_or("")) {
                return Ok(t);
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), tip.changed()).await;
        }
    }

    fn busy(&self) -> bool {
        self.stop.is_cancelled() || self.safe_mode || self.under_pressure.load(Ordering::Relaxed)
    }
}

impl Server {
    pub(crate) fn start_ops(self: &Arc<Self>) -> Result<()> {
        let me: Weak<dyn Host> = Arc::downgrade(&(self.clone() as Arc<dyn Host>));
        let ops = Ops::new(self.rt.clone(), me, self.stop.child_token());
        // A standalone process can edit definitions; only the daemon acts on them.
        if self.mode == Mode::Daemon && !self.safe_mode {
            ops.run()?;
        }
        let _ = self.ops.set(ops);
        Ok(())
    }
    fn ops(&self) -> Result<&Arc<Ops>> {
        self.ops.get().context("starting")
    }
    pub(crate) fn ops_snapshot(&self, v: &mut Value) -> Result<()> {
        self.ops()?.snapshot(v)
    }
    pub(crate) async fn ops_call(&self, method: &str, p: &Value, by: &str) -> Result<Value> {
        self.ops()?.call(method, p, by).await
    }
    pub(crate) fn task_ended(&self, t: &Value) {
        if let Some(o) = self.ops.get() {
            o.task_ended(t);
        }
    }
    pub(crate) fn approval_waiting(&self, a: &Value) {
        if let Some(o) = self.ops.get() {
            o.approval_waiting(a);
        }
    }
    /// Announce operations that somebody can approve in advance. What waits as
    /// a request of its own was announced as that.
    pub(crate) fn list_waiting(&self, session: &str, l: &Value, new: &[&Value]) {
        let (Some(o), Some(first)) = (self.ops.get(), new.first()) else { return };
        let info = self.rt.sessions.get(session).ok();
        let more = if new.len() > 1 { format!(" (+{})", new.len() - 1) } else { String::new() };
        o.approval_waiting(&serde_json::json!({
            "id": l["fingerprint"],
            "command": format!("{} grant list --session {session}", healix_core::brand::BIN_NAME),
            "risk": new.iter().filter_map(|i| i["risk"].as_str()).max(),
            "session_name": info.as_ref().map(|i| i.label()),
            "context": {"summary": format!("{}{more}", first["summary"].as_str().unwrap_or("")), "workspace": info.map(|i| i.workspace)},
        }));
    }
}
