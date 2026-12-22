//! Child agents for independent pieces of work.
use crate::runtime::{Runtime, StopKind};
use crate::session::Session;
use crate::ui::{AgentEvent, Approval, ApprovalRequest, Ui};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

pub const MAX_DEPTH: u8 = 2;

#[derive(Debug, Clone, Serialize)]
pub struct AgentStatus {
    pub id: String,
    pub task: String,
    /// `running`, `completed`, `failed` or `cancelled`.
    pub state: String,
    pub result: String,
}

struct Child {
    status: AgentStatus,
    session: Arc<Session>,
    cancel: CancellationToken,
    queue: Vec<String>,
}

#[derive(Default)]
pub struct Subagents {
    children: Mutex<BTreeMap<String, Child>>,
}

/// Passes approvals to the parent's operator but keeps the child's text out of
/// the parent's output.
struct ChildUi(Arc<dyn Ui>, String);

#[async_trait]
impl Ui for ChildUi {
    fn event(&self, e: AgentEvent) {
        if let AgentEvent::ApprovalPending { .. } | AgentEvent::ToolStarted { .. } = &e {
            self.0.event(match e {
                AgentEvent::ToolStarted { summary, .. } => {
                    AgentEvent::Notice { message: format!("[{}] {summary}", self.1) }
                }
                e => e,
            });
        }
    }
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.0.approve(r).await
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

impl Subagents {
    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Child>> {
        self.children.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start a child with at most its parent's permissions.
    pub fn spawn(
        &self,
        rt: &Arc<Runtime>,
        parent: &Session,
        ui: Arc<dyn Ui>,
        task: &str,
        parent_cancel: &CancellationToken,
    ) -> Result<AgentStatus> {
        if parent.depth >= MAX_DEPTH {
            bail!("subagents cannot be nested deeper than {MAX_DEPTH} levels");
        }
        let running = self.map().values().filter(|c| c.status.state == "running").count();
        if running >= rt.config.agent.max_subagents {
            bail!("{running} subagents are already running; wait for one to finish");
        }
        let info = rt.sessions.create_with(crate::session::NewSession {
            kind: "subagent".into(),
            workspace: parent.workspace.clone(),
            profile: parent.profile,
            parent: Some(parent.id.clone()),
            preset: "coding".into(),
            // Same tool restrictions and model as the parent.
            settings: parent.settings.clone(),
            ..Default::default()
        })?;
        let session = rt.open_with(&info, parent.incident.clone(), parent.depth + 1)?;
        let id = format!("agent_{}", &info.id[info.id.len() - 6..]);
        let cancel = parent_cancel.child_token();
        let status = AgentStatus { id: id.clone(), task: task.into(), state: "running".into(), result: String::new() };
        let child = Child { status: status.clone(), session: session.clone(), cancel: cancel.clone(), queue: vec![] };
        self.map().insert(id.clone(), child);
        self.drive(rt.clone(), id.clone(), session, Arc::new(ChildUi(ui, id)), task.into(), cancel);
        Ok(status)
    }

    fn drive(
        &self,
        rt: Arc<Runtime>,
        id: String,
        session: Arc<Session>,
        ui: Arc<dyn Ui>,
        first: String,
        cancel: CancellationToken,
    ) {
        tokio::spawn(async move {
            let mut input = first;
            loop {
                let r = rt.run_turn_for("subagent", &session, &input, ui.clone(), &cancel).await;
                let mut map = rt.subagents.map();
                let Some(c) = map.get_mut(&id) else { return };
                let (state, result) = match r {
                    Ok(o) if o.stop == StopKind::Completed => ("completed", o.text),
                    Ok(o) if o.stop == StopKind::Cancelled => ("cancelled", o.text),
                    Ok(o) => ("failed", format!("{:?}: {}", o.stop, o.text)),
                    Err(e) => ("failed", format!("{e:#}")),
                };
                if c.queue.is_empty() || cancel.is_cancelled() {
                    c.status.state = state.into();
                    c.status.result = result;
                    return;
                }
                input = c.queue.remove(0);
            }
        });
    }

    /// Give a child further instructions; restarts it if it had finished.
    pub fn message(&self, rt: &Arc<Runtime>, ui: Arc<dyn Ui>, id: &str, text: &str) -> Result<AgentStatus> {
        let mut map = self.map();
        let Some(c) = map.get_mut(id) else { bail!("no subagent {id:?}") };
        if c.status.state == "running" {
            c.queue.push(text.into());
            return Ok(c.status.clone());
        }
        if c.cancel.is_cancelled() {
            bail!("subagent {id} was cancelled");
        }
        c.status.state = "running".into();
        c.status.result.clear();
        let (session, cancel, status) = (c.session.clone(), c.cancel.clone(), c.status.clone());
        drop(map);
        self.drive(rt.clone(), id.into(), session, Arc::new(ChildUi(ui, id.into())), text.into(), cancel);
        Ok(status)
    }

    pub fn list(&self) -> Vec<AgentStatus> {
        self.map().values().map(|c| c.status.clone()).collect()
    }

    pub fn cancel(&self, id: &str) -> Result<()> {
        match self.map().get(id) {
            Some(c) => c.cancel.cancel(),
            None => bail!("no subagent {id:?}"),
        }
        Ok(())
    }

    /// Wait until the child finishes or `limit` passes.
    pub async fn wait(&self, id: &str, limit: std::time::Duration, cancel: &CancellationToken) -> Result<AgentStatus> {
        let end = tokio::time::Instant::now() + limit;
        loop {
            let Some(s) = self.map().get(id).map(|c| c.status.clone()) else { bail!("no subagent {id:?}") };
            if s.state != "running" || tokio::time::Instant::now() >= end || cancel.is_cancelled() {
                return Ok(s);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}
