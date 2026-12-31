//! Taking back files and conversation, while nothing else happens in a session.
use crate::server::{Server, lock};
use anyhow::{Result, bail};
use healix_agent::SessionInfo;
use healix_agent::rewind::{self, Back};
use healix_agent::undo::{self, Order, What};
use healix_client::proto::{RpcError, code};
use healix_core::i18n::Said;
use healix_core::{now, text};
use healix_storage::rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Keeps tasks from starting in a session until it is dropped.
pub(crate) struct Reserved {
    server: Arc<Server>,
    session: String,
    claimed: bool,
    /// A task may have been kept waiting.
    wake: bool,
}

fn unsettled(session: &str, why: &str) -> String {
    format!(
        "Taking back changes was interrupted by the end of the program, and the files cannot be put back now: {why}. \
         Until then no task starts in this session. It is tried again by itself. `{} session undo {session} \
         --leave-files` leaves them as they are.",
        healix_core::brand::BIN_NAME
    )
}

impl Reserved {
    /// Keep other processes out as well.
    pub fn claim(&mut self) -> Result<bool> {
        self.claimed = self.server.claim(&self.session)?;
        Ok(self.claimed)
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let s = &self.server;
        {
            let running = lock(&s.running);
            lock(&s.reserved).remove(&self.session);
            let kept = running.contains_key(&self.session) || lock(&s.owned).contains(&self.session);
            if self.claimed && !kept {
                let _ = s.rt.db.unlock(&format!("session:{}", self.session), &s.owner());
            }
        }
        if self.wake {
            s.wake.notify_one();
        }
    }
}

impl Server {
    /// Nothing if a task runs in the session or somebody else has reserved it.
    pub(crate) fn try_reserve(&self, session: &str) -> Option<Reserved> {
        let server = self.me.upgrade()?;
        let running = lock(&self.running);
        if running.contains_key(session) || !lock(&self.reserved).insert(session.into()) {
            return None;
        }
        drop(running);
        Some(Reserved { server, session: session.into(), claimed: false, wake: false })
    }

    /// The same for something that a person asked for. A task is marked as
    /// ended a moment before it lets go of its session.
    pub(crate) async fn hold(&self, session: &str) -> Result<Reserved> {
        for _ in 0..150 {
            if let Some(mut r) = self.try_reserve(session) {
                r.wake = true;
                if !r.claim()? {
                    bail!(Said::new("e.the_session_is_in_use_by_another"));
                }
                return Ok(r);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        bail!(Said::new("e.something_else_is_still_going_on_in"))
    }

    /// And only if no files are in the middle of going back.
    pub(crate) async fn reserve(&self, session: &str) -> Result<Reserved> {
        let r = self.hold(session).await?;
        if let Err(e) = self.settle(session).await {
            let why = format!("{e:#}");
            let mut e = RpcError::said(
                code::FAILED,
                Said::new("e.nothing_was_changed_unsettled").with("why", unsettled(session, &why)),
            );
            e.data["reason"] = json!("unsettled");
            e.data["why"] = json!(why);
            return Err(e.into());
        }
        Ok(r)
    }

    /// Put back what the end of a process has left in the middle, in all
    /// sessions that no other process uses. Waits for none of them.
    pub(crate) fn settle_all(&self) -> Result<()> {
        for r in self.rt.db.rows("SELECT session_id FROM undoing", [])? {
            self.settle_later(r["session_id"].as_str().unwrap_or(""));
        }
        Ok(())
    }

    pub(crate) fn settle_later(&self, session: &str) -> tokio::task::JoinHandle<()> {
        let (me, session) = (self.me.upgrade(), session.to_string());
        tokio::spawn(async move {
            let Some(s) = me else { return };
            let Some(_pass) = s.rt.gate.enter().await else { return };
            let r = async {
                if undo::unfinished(&s.rt.db, &session)?.is_some()
                    && let Some(mut r) = s.try_reserve(&session)
                    && r.claim()?
                {
                    // Tasks wait for this.
                    r.wake = s.settle(&session).await.is_ok();
                }
                anyhow::Ok(())
            };
            if let Err(e) = r.await {
                tracing::error!("{session}: {e:#}");
            }
        })
    }

    /// The same for one that the caller has reserved. An error says why files
    /// may still be in the middle; nothing may begin in the session then.
    async fn settle(&self, session: &str) -> Result<()> {
        let Some(told) = undo::unfinished(&self.rt.db, session)? else { return Ok(()) };
        let i = self.rt.sessions.get(session)?;
        let r = async {
            if self.workspace_policy(&i.workspace)? == "read_only" {
                bail!(Said::new("e.the_workspace_is_read_only").with("workspace", &i.workspace));
            }
            undo::restore(&self.rt, Path::new(&i.workspace), session).await
        };
        match r.await {
            Ok(r) => {
                let mut m = String::from(
                    "Taking back changes was interrupted by the end of the program. The files are again as before it.",
                );
                if !r.left.is_empty() {
                    m.push_str(&format!(" These were changed since and stay as they are: {}", r.left.join(", ")));
                }
                self.rt.db.audit("system", "session.restored", session, &json!({"files": r.files, "left": r.left}))?;
                self.hub.emit(session, None, "notice", json!({"message": m, "code": "restored", "left": r.left}));
                Ok(())
            }
            Err(e) => {
                let why = format!("{e:#}");
                tracing::warn!("{session}: files stay in the middle of going back: {why}");
                // It is tried again and again, and said once.
                if told.is_empty() {
                    undo::told(&self.rt.db, session, &why)?;
                    let v = json!({"message": unsettled(session, &why), "code": "unsettled", "why": why});
                    self.hub.emit(session, None, "notice", v);
                }
                Err(e)
            }
        }
    }

    /// Leave files in the middle of going back, because a person says so.
    pub(crate) async fn leave_files(&self, session: &str, by: &str) -> Result<Value> {
        let _reserved = self.hold(session).await?;
        let v = json!({"files": undo::give_up(&self.rt, session)?});
        self.rt.db.audit(&format!("user:{by}"), "session.leave_files", session, &v)?;
        self.changed(session, "session.updated")?;
        Ok(v)
    }

    /// A file preview grants no rights. Look again when applying it.
    pub(crate) fn can_undo_file(&self, i: &SessionInfo) -> Result<bool> {
        Ok(i.kind == "chat"
            && i.status == "active"
            && !i.planning
            && i.profile != healix_core::config::Profile::ReadOnly
            && !self.safe_mode
            && !self.rt.policy.paused()
            && self.workspace_policy(&i.workspace)? != "read_only")
    }

    /// Take back what was ordered, all of it or nothing. The caller has
    /// reserved the session. `last` is the newest message that the person knew.
    pub(crate) async fn go_back(
        &self,
        i: &SessionInfo,
        order: &Order,
        files: bool,
        last: Option<i64>,
    ) -> Result<Value> {
        let open = self.session(i, &Value::Null)?;
        let steps = self.steps_or_none(&i.id);
        let (method, seq) = match order.what {
            What::Undo => ("session.undo", None),
            What::File(_) => ("session.undo_file", None),
            What::Redo => ("session.redo", None),
            What::Since(seq) => ("session.rewind", Some(seq)),
        };
        let prompt = match seq {
            Some(seq) => rewind::prompt(&self.rt, &i.id, seq)?,
            None => String::new(),
        };
        let back = match seq.filter(|_| order.conversation) {
            Some(seq) => Some(Back::new(&self.rt, &i.id, seq)?),
            None => None,
        };
        // They go on after the task that started them, and change files.
        let below = self.rt.sessions.below(&i.id)?;
        let alone = || match self.rt.subagents.working(&below) {
            Some(a) => bail!(Said::new("e.subagent_of_this_session_is_still_working").with("id", &a.id)),
            None => Ok(()),
        };
        alone()?;
        let what = if order.what == What::Redo {
            "has put back changes that were undone"
        } else {
            "has undone changes of yours"
        };
        let mut stopped: Vec<String> = vec![];
        let mut also = |c: &Connection, done: &[String]| {
            alone()?;
            if last.is_some_and(|l| rewind::newest(c, &i.id).is_ok_and(|n| n != l)) {
                bail!(Said::new("e.the_conversation_went_on_after_this_list"));
            }
            let Some(b) = &back else {
                undo::note(
                    self.rt.db.session_store(),
                    c,
                    &i.id,
                    &format!("the operator {what}. Files: {}", json!(done)),
                )?;
                return Ok(false);
            };
            // Going on with these would need what is about to go. One that
            // waits again was resumed just now.
            let which =
                "session_id=?1 AND (state='interrupted' AND finished_at>=(SELECT created_at FROM messages WHERE seq=?2)
                         OR started=1 AND state NOT IN ('interrupted','completed','failed','cancelled'))";
            stopped = c
                .prepare(&format!("SELECT id FROM agent_tasks WHERE {which}"))?
                .query_map(params![i.id, seq], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            c.execute(
                &format!("UPDATE agent_tasks SET state='cancelled', finished_at=?3 WHERE {which}"),
                params![i.id, seq, now()],
            )?;
            b.apply(self.rt.db.session_store(), c, done)
        };
        let (done, empty) = if files {
            // Before the first file, and not only at the end.
            self.rt.db.tx(|c| match last {
                Some(l) if rewind::newest(c, &i.id)? != l => {
                    bail!(Said::new("e.the_conversation_went_on_after_this_list"))
                }
                _ => Ok(()),
            })?;
            undo::take_back(&self.rt, Path::new(&i.workspace), &i.id, order, also).await.map_err(|e| {
                let Some(o) = e.downcast_ref::<undo::Outside>() else { return e };
                let mut r = RpcError::new(code::FAILED, o.to_string());
                r.data = json!({"reason": "outside", "files": o.files});
                r.into()
            })?
        } else {
            (undo::Done { prompt: String::new(), files: vec![] }, self.rt.db.tx(|c| also(c, &[]))?)
        };
        if back.is_some() {
            Back::forget(&open, empty);
        }
        for t in stopped {
            self.mark(&t, "cancelled", "the conversation went back to a point before its end")?;
        }
        let v = match seq {
            Some(seq) => json!({"point": seq, "conversation": order.conversation, "files": done.files}),
            None => json!({"prompt": done.prompt, "files": done.files}),
        };
        self.rt.db.audit(&format!("user:{}", order.by), method, &i.id, &v)?;
        if seq.is_some() {
            let mut e = v.clone();
            e["prompt"] = json!(text::fit(&prompt.replace(char::is_control, " "), 80));
            e["by"] = json!(order.by);
            self.hub.emit(&i.id, None, "context.rewound", e);
            self.tell_new_steps(&i.id, &steps);
        }
        self.changed(&i.id, "session.updated")?;
        Ok(v)
    }
}
