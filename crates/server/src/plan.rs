//! Planning: nothing in a session is changed until a person has agreed to a
//! plan. What begins and ends it goes through here, one after the other, so
//! that an answer and a changed mode cannot cross.
use crate::server::{Question, Reply, Server, lock};
use anyhow::{Result, bail};
use healix_agent::policy::{Assessment, Decision, Risk};
use healix_agent::tools::FILE_EDITS;
use healix_agent::{PlanAnswer, SessionInfo};
use healix_core::config::Profile;
use healix_core::i18n::Said;
use healix_core::{new_id, sha256_hex};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::oneshot;

/// A plan that waits for a person.
pub(crate) struct Proposal {
    pub text: String,
    /// Of exactly this proposal. An answer must repeat it.
    pub fingerprint: String,
    /// What applies after a yes.
    pub after: Profile,
    /// Whether accepting edits would be more than that, and may be chosen.
    pub edits: bool,
    /// Whether changes are asked about after a plain yes.
    pub asks: bool,
    /// The setting that keeps a yes from having an effect.
    pub limit: Option<&'static str>,
    pub answer: oneshot::Sender<PlanAnswer>,
}

impl Proposal {
    pub(crate) fn json(&self) -> Value {
        json!({"text": self.text, "fingerprint": self.fingerprint, "permission_after": self.after,
            "can_accept_edits": self.edits, "asks_after": self.asks, "limited_by": self.limit})
    }
}

/// For clients that show it like any other question. Their answer never
/// agrees to anything.
fn as_question(plan: &str) -> String {
    format!(
        "{plan}\n\nThis is a plan. This client is too old to agree to it: an answer here says what should be different. \
         To agree, update the client or change the permission of the session."
    )
}

/// Closes a plan when nobody waits for its answer any more: the task was
/// cancelled, or it took too long.
struct Shown {
    server: std::sync::Weak<Server>,
    session: String,
    id: String,
}
impl Drop for Shown {
    fn drop(&mut self) {
        let Some(s) = self.server.upgrade() else { return };
        let mut all = lock(&s.questions);
        if all.get(&self.session).is_some_and(|q| q.id == self.id) {
            all.remove(&self.session);
            drop(all);
            s.resolved(&self.session, &self.id, None, "closed");
        }
    }
}

impl Server {
    /// Whether a session plans, shared by everything that runs in it.
    pub(crate) fn planning_flag(&self, session: &str) -> Arc<AtomicBool> {
        lock(&self.planning).entry(session.into()).or_default().clone()
    }

    fn resolved(&self, session: &str, id: &str, text: Option<&str>, plan: &str) {
        self.hub.emit(session, None, "input.resolved", json!({"id": id, "text": text, "plan": plan}));
    }

    /// The caller holds `modes`.
    pub(crate) fn begin_planning(&self, i: &SessionInfo) -> Result<()> {
        self.revoke_auto(&i.id);
        if i.kind == "subagent" {
            bail!(Said::new("e.a_subagent_plans_with_the_session_that"));
        }
        self.rt.sessions.set_planning(&i.id, true)?;
        self.planning_flag(&i.id).store(true, Ordering::SeqCst);
        Ok(())
    }

    /// The caller holds `modes`. The profile stays the one from before.
    pub(crate) fn end_planning(&self, session: &str, accept_edits: bool) -> Result<()> {
        self.rt.sessions.set_planning(session, false)?;
        let i = &self.rt.sessions.get(session)?;
        if accept_edits {
            // Remembered with an open session, as always.
            self.open_session(i, &Value::Null)?;
        }
        if let Some(s) = self.opened(&i.id) {
            let mut live = s.live();
            live.accept_edits = accept_edits;
            if !accept_edits {
                // Allowed once for the session. Whoever agrees now is told that
                // changes are asked about.
                live.allowed.remove(FILE_EDITS);
            }
        }
        if !accept_edits {
            self.rt.subagents.forget(&self.rt.sessions.below(session)?, Some(FILE_EDITS));
        }
        self.planning_flag(&i.id).store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Take away a plan that waits, because a person changed the mode instead
    /// of answering. The caller holds `modes`.
    pub(crate) fn close_plan(&self, session: &str) {
        let q = {
            let mut all = lock(&self.questions);
            match all.get(session) {
                Some(Question { reply: Reply::Plan(_), .. }) => all.remove(session),
                _ => None,
            }
        };
        if let Some(Question { id, reply: Reply::Plan(p), .. }) = q {
            self.resolved(session, &id, None, "left");
            let _ = p.answer.send(PlanAnswer::Left);
        }
    }

    /// The decision of a person about the plan that they saw. This and a
    /// changed mode are the only ways out of planning.
    pub(crate) fn answer_plan(&self, i: &SessionInfo, p: &Value, by: &str) -> Result<()> {
        let agreed = match p["answer"].as_str() {
            Some("accept_edits") => Some(true),
            Some("yes") => Some(false),
            Some("no") => None,
            _ => bail!(Said::new("e.answer_must_be_yes_accept_edits_or")),
        };
        let _one = lock(&self.modes);
        let q = {
            let mut all = lock(&self.questions);
            let Some(Question { id, reply: Reply::Plan(x), .. }) = all.get(&i.id) else {
                bail!(Said::new("e.this_plan_is_no_longer_open"))
            };
            if p["id"] != id.as_str() || p["fingerprint"] != x.fingerprint.as_str() {
                bail!(Said::new("e.this_is_not_the_plan_that_waits"));
            }
            // Its task may have been cancelled a moment ago.
            if x.answer.is_closed() || !self.rt.sessions.get(&i.id)?.planning {
                bail!(Said::new("e.this_plan_is_no_longer_open"));
            }
            if agreed == Some(true) && !x.edits {
                bail!(Said::new("e.accepting_edits_cannot_be_chosen_in_this"));
            }
            if agreed.is_none() || p["text"].as_str().is_some_and(|t| !t.trim().is_empty()) {
                self.answered_in_work(&i.id)?;
            }
            all.remove(&i.id)
        };
        let Some(Question { id, reply: Reply::Plan(x), .. }) = q else {
            bail!(Said::new("e.this_plan_is_no_longer_open"))
        };
        let text = healix_core::redact::redact(p["text"].as_str().unwrap_or("").trim());
        let (word, answer) = match agreed {
            Some(edits) => {
                // Before the tool hears of it, so that the end of the process
                // right now cannot leave the model with a yes that is not so.
                self.end_planning(&i.id, edits)?;
                (if edits { "accept_edits" } else { "yes" }, PlanAnswer::Agreed)
            }
            None => ("no", PlanAnswer::Declined(text.clone())),
        };
        let detail = json!({"plan": x.fingerprint, "answer": word});
        self.rt.db.audit(&format!("user:{by}"), "plan.answered", &i.id, &detail)?;
        self.resolved(&i.id, &id, Some(&text).filter(|t| !t.is_empty()).map(String::as_str), word);
        let _ = x.answer.send(answer);
        self.changed(&i.id, "session.updated")
    }

    /// Whether an ordinary edit is not simply done, and whether accepting edits
    /// for the session would change that. The rules of the settings count.
    fn asks_about_edits(&self, after: Profile, workspace: &Path) -> (bool, bool) {
        let file = workspace.join("a file");
        let edit = Assessment::new(Risk::R2, "edit").writes(file);
        let all = ["write", "edit"].map(|tool| self.rt.policy.decide(tool, &edit, after, workspace));
        // Autonomous work runs commands unasked, whatever is said about edits.
        let asks = after != Profile::Autonomous && all.iter().any(|d| *d != Decision::Allow);
        let helps = all.iter().any(|d| matches!(d, Decision::Ask { always: false, .. }));
        (asks, asks && helps && after != Profile::ReadOnly)
    }

    /// Show a plan of a running task and wait. Work that nobody follows gets
    /// no answer: its plan is the result.
    pub(crate) async fn propose(
        self: Arc<Self>,
        session: &str,
        task: &str,
        plan: &str,
        shown: impl FnOnce(&Self),
    ) -> Result<PlanAnswer> {
        let t = self.task(task)?;
        if t["background"] == true || !matches!(t["origin"].as_str(), Some("operator" | "standalone")) {
            return Ok(PlanAnswer::Unavailable);
        }
        let (rx, _shown) = {
            let _one = lock(&self.modes);
            let i = self.rt.sessions.get(session)?;
            if i.kind == "subagent" {
                // Its session plans with the one above, where a person decides.
                return Ok(PlanAnswer::Unavailable);
            }
            if !i.planning {
                return Ok(PlanAnswer::Left);
            }
            let fixed = self.workspace_policy(&i.workspace)? == "read_only";
            let after = if fixed { Profile::ReadOnly } else { i.profile };
            let (asks, edits) = self.asks_about_edits(after, std::path::Path::new(&i.workspace));
            let limit = (self.ceiling(&i.kind) == Profile::ReadOnly).then_some(match i.kind.as_str() {
                "chat" if self.rt.config.shared.plans_only => "healix.policy.plan",
                "chat" => "healix.policy.profile",
                _ => "healix.policy.daemon_profile",
            });
            let (answer, rx) = oneshot::channel();
            let id = new_id("qst");
            let fingerprint = sha256_hex(format!("{session}\n{id}\n{plan}").as_bytes());
            let reply = Reply::Plan(Proposal { text: plan.into(), fingerprint, after, edits, asks, limit, answer });
            let q = Question { id: id.clone(), question: as_question(plan), options: vec![], reply };
            let payload = q.json();
            lock(&self.questions).insert(session.into(), q);
            self.hub.emit(session, Some(task), "input.requested", payload);
            (rx, Shown { server: self.me.clone(), session: session.into(), id })
        };
        shown(&self);
        let away = self.step_aside(task);
        drop(self);
        let answer = rx.await.unwrap_or(PlanAnswer::Left);
        away.back().await;
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CreateSession, Mode, Options};
    use healix_agent::Runtime;
    use healix_core::{Config, Paths};

    /// A task that is about to start has read its session a moment ago.
    #[tokio::test]
    async fn what_was_read_before_a_change_does_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        let db = healix_storage::Db::open(&paths.database()).unwrap();
        let rt = Runtime::new(Config::default(), paths, db).unwrap();
        let s = Server::start(rt, Options { mode: Mode::Daemon, safe_mode: false }).await.unwrap();
        let cwd = dir.path().display().to_string();
        let old = s.create_session(CreateSession { cwd, ..Default::default() }).unwrap();
        s.rt.db.exec("UPDATE sessions SET profile='read_only' WHERE id=?1", [&old.id]).unwrap();
        assert_eq!(old.profile, Profile::Interactive);
        assert_eq!(s.session(&old, &Value::Null).unwrap().permission(), Profile::ReadOnly);
        s.rt.db.exec("UPDATE sessions SET profile='interactive' WHERE id=?1", [&old.id]).unwrap();
        s.rt.sessions.set_planning(&old.id, true).unwrap();
        let open = s.session(&old, &Value::Null).unwrap();
        assert_eq!((open.permission(), open.permission_after()), (Profile::ReadOnly, Profile::Interactive));
    }
}
