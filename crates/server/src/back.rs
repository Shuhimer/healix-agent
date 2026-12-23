//! Taking back files and conversation, while nothing else happens in a session.
use crate::server::{Server, lock};
use anyhow::{Result, bail};
use healix_agent::SessionInfo;
use healix_agent::rewind::{self, Back};
use healix_agent::undo::{self, Order, What};
use healix_core::{now, text};
use healix_storage::rusqlite::{Connection, params};
use serde_json::{Value, json};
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
    pub(crate) async fn reserve(&self, session: &str) -> Result<Reserved> {
        for _ in 0..150 {
            if let Some(mut r) = self.try_reserve(session) {
                r.wake = true;
                if !r.claim()? {
                    bail!("the session is in use by another process");
                }
                self.settle(session).await;
                return Ok(r);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        bail!("something else is still going on in this session; nothing was changed, try again in a moment")
    }

    /// Finish what the end of a process has interrupted, in all sessions that
    /// no other process uses.
    pub(crate) async fn settle_all(&self) -> Result<()> {
        for r in self.rt.db.rows("SELECT session_id FROM undoing", [])? {
            self.settle_idle(r["session_id"].as_str().unwrap_or("")).await?;
        }
        Ok(())
    }

    pub(crate) async fn settle_idle(&self, session: &str) -> Result<()> {
        if undo::unfinished(&self.rt, session)?.is_some()
            && let Some(mut r) = self.try_reserve(session)
            && r.claim()?
        {
            r.wake = true;
            self.settle(session).await;
        }
        Ok(())
    }

    /// The same for one that the caller has reserved. Says how it ended.
    pub(crate) async fn settle(&self, session: &str) {
        let r = async {
            let Some(order) = undo::unfinished(&self.rt, session)? else { return Ok(()) };
            let i = self.rt.sessions.get(session)?;
            self.go_back(&i, &order, true, None, true).await.map(|_| ())
        };
        if let Err(e) = r.await {
            let m = format!("taking back changes was interrupted by the end of the program, and then: {e:#}");
            tracing::warn!("{session}: {m}");
            self.hub.emit(session, None, "notice", json!({"message": m}));
        }
    }

    /// Take back what was ordered, all of it or nothing. The caller has
    /// reserved the session. `last` is the newest message that the person knew.
    pub(crate) async fn go_back(
        &self,
        i: &SessionInfo,
        order: &Order,
        files: bool,
        last: Option<i64>,
        resumed: bool,
    ) -> Result<Value> {
        let open = self.session(i, &Value::Null)?;
        let (method, seq) = match order.what {
            What::Undo => ("session.undo", None),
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
            Some(a) => bail!("subagent {} of this session is still working; wait for it or cancel it first", a.id),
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
                bail!("the conversation went on after this list was made; look at it again");
            }
            let Some(b) = &back else {
                undo::note(c, &i.id, &format!("the operator {what}. Files: {}", json!(done)))?;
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
            b.apply(c, done)
        };
        let (done, empty) = if resumed {
            undo::resume(&self.rt, &i.id, order, also).await?
        } else if files {
            // Before the first file, and not only at the end.
            self.rt.db.tx(|c| match last {
                Some(l) if rewind::newest(c, &i.id)? != l => {
                    bail!("the conversation went on after this list was made; look at it again")
                }
                _ => Ok(()),
            })?;
            undo::take_back(&self.rt, &i.id, order, also).await?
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
        } else if resumed {
            let m = format!(
                "a change of files that the end of the program had interrupted was finished: {}",
                json!(done.files)
            );
            self.hub.emit(&i.id, None, "notice", json!({"message": m}));
        }
        self.changed(&i.id, "session.updated")?;
        Ok(v)
    }
}
