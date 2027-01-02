//! Child agents for independent pieces of work.
use crate::agents::Given;
use crate::runtime::{Runtime, StopKind};
use crate::session::Session;
use crate::ui::{AgentEvent, Approval, ApprovalRequest, Ui};
use anyhow::{Result, bail};
use async_trait::async_trait;
use healix_core::i18n::Said;
use healix_core::now;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

mod output;
use output::Output;

pub const MAX_DEPTH: u8 = 2;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentStatus {
    pub id: String,
    /// New when a completed child starts again, even in the same session.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    /// The subagent's own conversation, for looking at what it did.
    pub session: String,
    /// Session that started it, which may itself belong to a subagent.
    pub parent: String,
    pub depth: u8,
    pub role: String,
    /// It was started to only read, and never does more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    pub task: String,
    /// `running`, `completed`, `failed` or `cancelled`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_kind: Option<String>,
    /// Tool running now.
    pub tool: String,
    pub result: String,
    pub model: String,
    pub tokens: u64,
    pub started_at: String,
    pub updated_at: String,
}

/// What is to be started.
pub struct Who<'a> {
    /// Name of a definition.
    pub agent: Option<&'a str>,
    /// What it is called without one.
    pub role: &'a str,
    /// It never changes anything, whatever happens to its parent.
    pub read_only: bool,
}
impl<'a> From<(Option<&'a str>, &'a str)> for Who<'a> {
    fn from((agent, role): (Option<&'a str>, &'a str)) -> Self {
        Self { agent, role, read_only: false }
    }
}

/// The one of these ids that is meant, by all of it or by its end.
fn pick<'a>(ids: impl Iterator<Item = &'a String> + Clone, id: &str) -> Result<String> {
    let mut found = ids.clone().filter(|i| *i == id);
    let mut ends = ids.filter(|i| id.len() >= 4 && i.ends_with(id));
    match (found.next().or_else(|| ends.next()), ends.next()) {
        (Some(i), _) if i == id => Ok(i.clone()),
        (Some(i), None) => Ok(i.clone()),
        (None, _) => bail!(Said::new("e.no_such_subagent")),
        _ => bail!(Said::new("e.matches_several_subagents").with("id", format!("{id:?}"))),
    }
}

/// Finished subagents remembered for display.
const KEEP_FINISHED: usize = 200;

struct Child {
    status: AgentStatus,
    output: Option<Arc<Output>>,
    session: Arc<Session>,
    cancel: CancellationToken,
    queue: Vec<String>,
    /// The conversation of a person or a schedule that it works for in the end.
    root: String,
    /// Its parent has its result.
    told: bool,
    /// Its parent has cancelled it, so that is no news.
    given_up: bool,
}

#[derive(Default)]
pub struct Subagents {
    children: Mutex<BTreeMap<String, Child>>,
    /// Held while one is counted and begins, so that no others come between.
    begin: Mutex<()>,
}

/// The session at the top of those that started this one.
fn root(rt: &Runtime, session: &Session) -> Result<String> {
    let mut id = session.id.clone();
    for _ in 0..session.depth {
        match rt.sessions.get(&id)?.parent_id {
            Some(up) => id = up,
            None => break,
        }
    }
    Ok(id)
}

impl Child {
    fn is_news(&self, parent: &str) -> bool {
        let known = self.told || self.given_up && self.status.state == "cancelled";
        !known && self.status.parent == parent && self.status.state != "running"
    }
}

/// Passes approvals to the parent's operator but keeps the child's text out of
/// the parent's output.
struct ChildUi {
    output: std::sync::Weak<Output>,
    parent: Arc<dyn Ui>,
    rt: std::sync::Weak<Runtime>,
    id: String,
}

#[async_trait]
impl Ui for ChildUi {
    fn child_preview(&self, id: &str, run: &str) {
        self.parent.child_preview(id, run);
    }
    fn command(
        &self,
        _call: &str,
        _tool: &str,
        _summary: &str,
        _pid: u32,
        _cancel: CancellationToken,
        _handoff: Option<crate::ui::Handoff>,
    ) -> Option<Arc<dyn crate::ui::CommandWatch>> {
        self.output.upgrade().map(|o| o.command())
    }
    fn event(&self, e: AgentEvent) {
        let set = |f: &dyn Fn(&mut AgentStatus)| {
            let Some(rt) = self.rt.upgrade() else { return };
            let status = {
                let mut map = rt.subagents.map();
                let Some(c) = map.get_mut(&self.id) else { return };
                f(&mut c.status);
                c.status.updated_at = now();
                c.status.clone()
            };
            self.parent.event(AgentEvent::Agent { status: Box::new(status) });
        };
        match e {
            AgentEvent::Text { delta } => {
                if let Some(o) = self.output.upgrade() {
                    o.text(&delta, false);
                }
            }
            AgentEvent::Message { text } => {
                if let Some(o) = self.output.upgrade() {
                    o.text(&text, true);
                }
            }
            AgentEvent::TextReset => {
                if let Some(o) = self.output.upgrade() {
                    o.reset();
                }
            }
            AgentEvent::ToolStarted { tool, .. } => set(&|s| s.tool = tool.clone()),
            AgentEvent::ToolFinished { .. } => set(&|s| s.tool.clear()),
            AgentEvent::Usage { model, input, output, .. } => set(&|s| {
                s.model = model.clone();
                s.tokens = input + output;
            }),
            e @ (AgentEvent::ApprovalPending { .. }
            | AgentEvent::Proposed { .. }
            | AgentEvent::Granted { .. }
            | AgentEvent::ApprovalWithdrawn { .. }
            | AgentEvent::FileChanged { .. }
            | AgentEvent::Agent { .. }) => self.parent.event(e),
            // Its steps are its own, not the list that people see.
            _ => {}
        }
    }
    async fn approve(&self, r: &ApprovalRequest) -> Approval {
        self.parent.approve(r).await
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

impl Subagents {
    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Child>> {
        self.children.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start a child with at most its parent's permissions, as `agent` describes
    /// it if that is given. Also returns what could not be as described.
    pub async fn spawn(
        &self,
        rt: &Arc<Runtime>,
        parent: &Session,
        ui: Arc<dyn Ui>,
        who: impl Into<Who<'_>>,
        task: &str,
        parent_cancel: &CancellationToken,
    ) -> Result<(AgentStatus, Vec<String>)> {
        let Who { agent, role, read_only } = who.into();
        // What follows has to see the others that begin at the same time.
        let described = match agent {
            Some(name) => Some(crate::agents::named(rt, &parent.workspace, name).await?),
            None => None,
        };
        if parent.depth >= MAX_DEPTH {
            bail!("subagents cannot be nested deeper than {MAX_DEPTH} levels");
        }
        let root = root(rt, parent)?;
        let _begin = self.begin.lock().unwrap_or_else(|e| e.into_inner());
        self.room(rt, &root)?;
        // Of a parent that plans, the child stays read-only for good.
        let given = Given::new(rt, parent, described.as_ref(), read_only)?;
        let info = rt.sessions.create_with(crate::session::NewSession {
            kind: "subagent".into(),
            workspace: parent.workspace.clone(),
            profile: given.profile,
            parent: Some(parent.id.clone()),
            preset: "coding".into(),
            settings: given.settings,
            ..Default::default()
        })?;
        let session = rt.open_with(&info, parent.incident.clone(), parent.depth + 1)?;
        session.live().turn = parent.live().turn.clone();
        session.live().activated.extend(given.loaded);
        session.follow(parent);
        let id = format!("agent_{}", &info.id[info.id.len() - 6..]);
        let cancel = parent_cancel.child_token();
        let status = AgentStatus {
            id: id.clone(),
            run_id: healix_core::new_id("run"),
            session: info.id.clone(),
            parent: parent.id.clone(),
            depth: session.depth,
            role: agent.unwrap_or(role).into(),
            read_only: info.only_reads(),
            task: task.into(),
            state: "running".into(),
            started_at: now(),
            updated_at: now(),
            ..Default::default()
        };
        let child = Child {
            status: status.clone(),
            output: None,
            session: session.clone(),
            cancel: cancel.clone(),
            queue: vec![],
            root,
            told: false,
            given_up: false,
        };
        {
            let mut map = self.map();
            let mut done: Vec<(bool, String)> =
                map.iter().filter(|(_, c)| c.status.state != "running").map(|(k, c)| (!c.told, k.clone())).collect();
            // First those whose result nobody waits for.
            done.sort();
            if done.len() >= KEEP_FINISHED {
                map.remove(&done[0].1);
            }
            map.insert(id.clone(), child);
        }
        ui.event(AgentEvent::Agent { status: Box::new(status.clone()) });
        self.drive(rt.clone(), id, session, ui.clone(), task.into(), cancel);
        // Once in a session.
        let fresh = |n: &String| parent.live().remarks.insert(n.clone());
        let notes: Vec<String> = given.notes.into_iter().filter(fresh).collect();
        for n in &notes {
            ui.event(AgentEvent::Notice { message: n.clone() });
        }
        Ok((status, notes))
    }

    /// Whether one more may run for this conversation.
    fn room(&self, rt: &Runtime, root: &str) -> Result<()> {
        let map = self.map();
        let running = || map.values().filter(|c| c.status.state == "running");
        let (ours, all) = (running().filter(|c| c.root == root).count(), running().count());
        if ours >= rt.config.agent.max_subagents {
            bail!("{ours} subagents of this session are already running; wait for one to finish");
        }
        if all >= rt.config.agent.max_subagents_total {
            bail!("{all} subagents are running for all sessions together; do this part yourself");
        }
        Ok(())
    }

    /// The results of subagents that have finished and of which their parent
    /// has not heard, each once. It is told; it does not have to ask.
    pub(crate) fn news(&self, parent: &Session, max: usize) -> Vec<String> {
        let mut map = self.map();
        let mut new: Vec<&mut Child> = map.values_mut().filter(|c| c.is_news(&parent.id)).collect();
        let max = max / new.len().max(1);
        new.sort_by(|a, b| a.status.updated_at.cmp(&b.status.updated_at));
        let tell = |c: &mut Child| {
            c.told = true;
            let s = &c.status;
            let (text, cut) = healix_core::text::truncate_middle(s.result.trim(), max);
            let what = if s.state == "cancelled" { "was cancelled" } else { &s.state };
            let more = if cut { " It is shortened here; agent_status has all of it." } else { "" };
            let role = healix_core::text::fit(&s.role, 60);
            let body = if text.is_empty() {
                "It left no result.".into()
            } else {
                format!("Its result:{more}\n{}", crate::prompt::untrusted(&format!("subagent {}", s.id), &text))
            };
            format!("your subagent {} ({role}) has finished: {what}. {body}", s.id)
        };
        new.into_iter().map(tell).collect()
    }
    pub(crate) fn has_news(&self, parent: &Session) -> bool {
        self.map().values().any(|c| c.is_news(&parent.id))
    }

    /// Whether there is a result that nobody has heard. It is only here.
    pub fn unheard(&self) -> bool {
        self.map().values().any(|c| c.is_news(&c.status.parent))
    }
    pub fn sessions(&self) -> Vec<Arc<Session>> {
        self.map().values().map(|c| c.session.clone()).collect()
    }

    /// `caller` cancels it. If it finishes before that takes effect, its result
    /// still counts.
    pub(crate) fn give_up(&self, caller: &Session, id: &str) -> Result<()> {
        if let Some(c) = self.map().get_mut(id).filter(|c| c.status.parent == caller.id) {
            c.given_up = true;
        }
        self.cancel(id)
    }

    /// `caller` has just got these results by asking.
    pub(crate) fn told(&self, caller: &Session, results: &[AgentStatus]) {
        let mut map = self.map();
        for r in results.iter().filter(|r| r.parent == caller.id && r.state != "running") {
            // Not if it has done something else since.
            if let Some(c) = map.get_mut(&r.id).filter(|c| c.status.updated_at == r.updated_at) {
                c.told = true;
            }
        }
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
        let parent = ui.clone();
        let output = {
            let mut children = self.map();
            let Some(child) = children.get_mut(&id) else {
                return;
            };
            let live = Output::new(ui.clone(), id.clone(), child.status.run_id.clone());
            let output = Arc::downgrade(&live);
            child.output = Some(live);
            output
        };
        let ui = Arc::new(ChildUi { parent: ui, rt: Arc::downgrade(&rt), id: id.clone(), output });
        // Whoever starts it is inside, so there is always one.
        let pass = rt.gate.try_enter();
        tokio::spawn(async move {
            let _pass = pass;
            let mut input = first;
            loop {
                let r = rt.run_turn_for("subagent", &session, &input, ui.clone(), &cancel).await;
                let mut map = rt.subagents.map();
                let Some(c) = map.get_mut(&id) else { return };
                let (state, result) = match r {
                    Ok(o) if o.stop == StopKind::Completed => ("completed", o.text),
                    Ok(o) if o.stop == StopKind::Cancelled => ("cancelled", o.text),
                    Ok(o) => {
                        let reason = if let Some(kind) = o.stop.limit().and_then(|s| s.strip_prefix("limit.")) {
                            c.status.limit_kind = Some(kind.into());
                            rt.config.language.interface().task_limit(kind).unwrap_or_else(|| kind.to_owned())
                        } else {
                            format!("{:?}", o.stop)
                        };
                        ("failed", format!("{reason} {}", healix_core::redact::redact(&o.text)))
                    }
                    Err(e) => ("failed", format!("{e:#}")),
                };
                if c.status.limit_kind.is_some() || c.queue.is_empty() || cancel.is_cancelled() {
                    c.output = None;
                    c.status.state = state.into();
                    c.status.result = result;
                    c.status.approval_id = None;
                    c.status.tool.clear();
                    c.status.updated_at = now();
                    let status = c.status.clone();
                    drop(map);
                    parent.event(AgentEvent::Agent { status: Box::new(status) });
                    return;
                }
                input = c.queue.remove(0);
            }
        });
    }

    /// Fails unless `caller` started this subagent, or one of its subagents
    /// did. Another session may permit it more than the caller has.
    pub fn own(&self, rt: &Runtime, caller: &Session, id: &str) -> Result<()> {
        match self.below(rt, caller)?.iter().any(|a| a.id == id) {
            true => Ok(()),
            false => bail!("this session has no subagent {id:?}"),
        }
    }

    /// Those that work for a session, also indirectly.
    pub fn below(&self, rt: &Runtime, caller: &Session) -> Result<Vec<AgentStatus>> {
        let below = rt.sessions.below(&caller.id)?;
        Ok(self.in_sessions(&below))
    }

    pub fn in_sessions(&self, sessions: &[String]) -> Vec<AgentStatus> {
        self.map().values().filter(|c| sessions.contains(&c.status.session)).map(|c| c.status.clone()).collect()
    }

    /// `parent` was opened anew: what it started before follows it from now on.
    pub fn follow(&self, parent: &Session) {
        for c in self.map().values().filter(|c| c.status.parent == parent.id) {
            c.session.follow(parent);
        }
    }

    /// Take back what was allowed for these sessions, or only one scope of it.
    pub fn forget(&self, sessions: &[String], scope: Option<&str>) {
        for c in self.map().values().filter(|c| sessions.contains(&c.status.session)) {
            let mut live = c.session.live();
            match scope {
                Some(s) => drop(live.allowed.remove(s)),
                None => live.allowed.clear(),
            }
        }
    }

    /// The open session of a subagent that this process started. There must
    /// not be a second one that knows other limits.
    pub fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.map().values().find(|c| c.status.session == id).map(|c| c.session.clone())
    }

    /// Give a child further instructions; restarts it if it had finished.
    pub fn message(
        &self,
        rt: &Arc<Runtime>,
        parent: &Session,
        ui: Arc<dyn Ui>,
        id: &str,
        text: &str,
    ) -> Result<AgentStatus> {
        self.own(rt, parent, id)?;
        let root = root(rt, parent)?;
        let _begin = self.begin.lock().unwrap_or_else(|e| e.into_inner());
        let room = self.room(rt, &root);
        let mut map = self.map();
        // The caller may have been opened anew since it started this one.
        let mut at = id.to_string();
        while let Some(c) = map.get(&at) {
            if c.status.parent == parent.id {
                c.session.follow(parent);
                break;
            }
            let Some((up, _)) = map.iter().find(|(_, x)| x.status.session == c.status.parent) else { break };
            at = up.clone();
        }
        let Some(c) = map.get_mut(id) else { bail!("no subagent {id:?}") };
        if c.status.state == "running" {
            c.queue.push(text.into());
            return Ok(c.status.clone());
        }
        if c.status.limit_kind.is_some() {
            bail!(Said::new("e.child_limit"));
        }
        if c.cancel.is_cancelled() {
            bail!("subagent {id} was cancelled");
        }
        room?;
        c.told = false;
        c.status.state = "running".into();
        c.status.result.clear();
        c.status.run_id = healix_core::new_id("run");
        c.status.started_at = now();
        c.status.updated_at = c.status.started_at.clone();
        let (session, cancel, status) = (c.session.clone(), c.cancel.clone(), c.status.clone());
        drop(map);
        session.live().turn = parent.live().turn.clone();
        ui.event(AgentEvent::Agent { status: Box::new(status.clone()) });
        self.drive(rt.clone(), id.into(), session, ui, text.into(), cancel);
        Ok(status)
    }

    /// One of these sessions in which a subagent works now.
    pub fn working(&self, sessions: &[String]) -> Option<AgentStatus> {
        let map = self.map();
        let mut all = map.values().map(|c| &c.status);
        all.find(|s| s.state == "running" && sessions.contains(&s.session)).cloned()
    }

    /// Count nested work under the session a person can actually join.
    pub fn running_roots(&self) -> BTreeMap<String, usize> {
        let mut roots = BTreeMap::new();
        for child in self.map().values().filter(|c| c.status.state == "running") {
            *roots.entry(child.root.clone()).or_default() += 1;
        }
        roots
    }

    /// Scope a volatile preview to one live run at its verified root. The
    /// weak lifetime in the preview feed expires when that run finishes.
    pub fn preview(&self, root: &str, id: &str, run: &str) -> Option<(Arc<()>, serde_json::Value)> {
        let output = {
            let children = self.map();
            children
                .get(id)
                .filter(|c| c.root == root && c.status.state == "running" && c.status.run_id == run)?
                .output
                .clone()?
        };
        Some((output.token.clone(), output.snapshot()?))
    }

    pub fn list(&self) -> Vec<AgentStatus> {
        self.map().values().map(|c| c.status.clone()).collect()
    }

    /// The whole id of the one that a person means, who may give the end of it.
    pub fn find(&self, id: &str) -> Result<String> {
        pick(self.map().keys(), id)
    }

    pub fn for_session(&self, session: &str) -> Option<AgentStatus> {
        self.map().values().find(|c| c.status.session == session).map(|c| c.status.clone())
    }

    /// The request belongs to the actual caller, even for a nested agent.
    pub fn approval(&self, session: &str, id: &str, pending: bool) -> Option<AgentStatus> {
        let mut children = self.map();
        let status = &mut children.values_mut().find(|c| c.status.session == session)?.status;
        if status.state != "running" || !pending && status.approval_id.as_deref() != Some(id) {
            return None;
        }
        status.approval_id = pending.then(|| id.to_owned());
        status.updated_at = now();
        Some(status.clone())
    }

    pub fn owner(&self, id: &str) -> Result<String> {
        self.map().get(id).map(|c| c.root.clone()).ok_or_else(|| Said::new("e.no_such_subagent").into())
    }

    /// Validate the full identity while holding the lock that fences restarts.
    pub fn cancel_owned(&self, root: &str, id: &str, run: Option<&str>) -> Result<()> {
        let children = self.map();
        let Some(child) = children.get(id).filter(|c| c.root == root) else {
            bail!(Said::new("e.no_such_subagent"));
        };
        if let Some(run) = run
            && (child.status.run_id != run || child.status.state != "running" || child.cancel.is_cancelled())
        {
            bail!(Said::new("e.busy_task_changed"));
        }
        child.cancel.cancel();
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_an_id_is_enough_if_only_one_has_it() {
        let ids = ["agent_1552fb", "agent_9952fb", "agent_aaaaaa"].map(String::from);
        let find = |id: &str| pick(ids.iter(), id).map_err(|e| e.to_string());
        for id in ["agent_1552fb", "t_1552fb", "1552fb", "552fb"] {
            assert_eq!(find(id).unwrap(), "agent_1552fb", "{id}");
        }
        assert!(find("52fb").unwrap_err().contains("several"));
        for id in ["", "aaa", "agent", "1552f"] {
            assert_eq!(find(id).unwrap_err(), "no such subagent", "{id}");
        }
        // All of one is no doubt, whatever else ends so.
        let ids = ["x_agent_1", "agent_1"].map(String::from);
        assert_eq!(pick(ids.iter(), "agent_1").unwrap(), "agent_1");
    }
}
