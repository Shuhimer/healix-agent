//! Event subscriptions, attachment snapshots and incremental picture counts.
use super::Conn;
use crate::server::{AttachMode, Server, lock};
use anyhow::{Context, Result, bail};
use healix_client::proto::{self, Filter, Role};
use healix_core::config::Profile;
use healix_core::i18n::Said;
use healix_storage::rusqlite::params;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Most that the events in the answer to `session.attach` may have.
const ATTACH_EVENTS: usize = proto::MAX_FRAME / 2;

impl Server {
    pub(super) fn subscribe(self: &Arc<Self>, conn: &Arc<Conn>, p: &Value) -> Result<Value> {
        let id = p["sub"].as_str().filter(|s| !s.is_empty() && s.len() < 64).context("sub is required")?.to_string();
        let mut filter: Filter = serde_json::from_value(p["filter"].clone()).context("filter")?;
        if !filter.session.is_empty() {
            filter.session = self.rt.sessions.get(&filter.session)?.id;
        }
        if filter.kinds.len() + filter.exclude.len() > 50 {
            bail!(Said::new("e.too_many_event_kinds"));
        }
        let mut after = p["after"].as_i64().unwrap_or(0);
        let stop = CancellationToken::new();
        {
            let mut subs = lock(&conn.subs);
            if subs.len() >= 100 {
                bail!(Said::new("e.too_many_subscriptions_on_this_connection"));
            }
            subs.insert(id.clone(), stop.clone());
        }
        let (hub, out, batch) = (self.hub.clone(), conn.out.clone(), self.rt.config.limits.event_batch.clamp(1, 5000));
        let server_stop = self.stop.clone();
        // From the moment of the answer on; these cannot be read later.
        let mut lost = hub.lost(&filter);
        let mut previews = hub.previews();
        previews.remote = p["batch_previews"] == true;
        tokio::spawn(async move {
            let mut tip = hub.watch();
            loop {
                tip.borrow_and_update();
                lost.look();
                let events = match hub.after(&filter, after, batch) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::error!("reading events: {e:#}");
                        vec![]
                    }
                };
                let full = events.len() == batch;
                let mut pending = lost.among(events, full).into_iter();
                // Drain completed records first. Only a durable event or a
                // periodic check for other processes needs another SQL read.
                let check = tokio::time::sleep(Duration::from_secs(1));
                tokio::pin!(check);
                loop {
                    let e = match pending.next() {
                        Some(e) => e,
                        None if full => break,
                        None => tokio::select! {
                            biased;
                            _ = stop.cancelled() => return,
                            _ = server_stop.cancelled() => return,
                            _ = tip.changed() => break,
                            _ = &mut check => break,
                            e = previews.next(&filter) => e,
                        },
                    };
                    if e.seq > 0 {
                        after = e.seq;
                    }
                    let mut line = proto::notification(&id, &e);
                    if line.len() >= proto::MAX_FRAME {
                        // The client would lose the connection over it again and again.
                        let left_out = json!({"left_out": line.len()});
                        line = proto::notification(&id, &proto::Event { payload: left_out, ..e });
                    }
                    let sent = tokio::select! { r = out.send(line) => r.is_ok(), _ = stop.cancelled() => false };
                    if !sent {
                        return;
                    }
                }
            }
        });
        Ok(json!({}))
    }

    pub(super) fn attach(&self, conn: &Conn, p: &Value) -> Result<Value> {
        let info = self.rt.sessions.get(p["session"].as_str().unwrap_or(""))?;
        let mode: AttachMode = serde_json::from_value(p["mode"].clone()).unwrap_or(AttachMode::ReadOnly);
        let mut mode =
            if conn.role == Role::Observer && mode == AttachMode::Interactive { AttachMode::ReadOnly } else { mode };
        if mode == AttachMode::Interactive {
            self.adopt(&info.id)?;
            if !self.take_control(conn, &info.id, p["takeover"] == true)? {
                if p["or_readonly"] != true {
                    self.check_control(conn, &info.id)?;
                }
                mode = AttachMode::ReadOnly;
            }
        }
        if let Some(c) = lock(&self.conns).get_mut(&conn.no) {
            c.attached.insert(info.id.clone(), mode);
            if mode != AttachMode::Interactive
                && let Some(l) = lock(&self.leases).get_mut(&info.id)
                && l.consent.belongs_to(conn.no)
            {
                self.clear_auto(&info.id, l);
            }
        }
        self.hub.emit(
            &info.id,
            None,
            "client.attached",
            json!({"client": conn.client, "name": conn.name, "mode": mode}),
        );
        // Everything up to `seq` is in this answer; subscribe after it.
        let seq = self.hub.tip()?;
        let n = p["tail"].as_u64().unwrap_or(200).min(5000) as usize;
        let filter = Filter { session: info.id.clone(), ..Default::default() };
        let (since, most) = (p["since"].as_str(), if n == 0 { 5000 } else { n });
        let events = if n == 0 && p["since"].is_null() {
            vec![]
        } else if p["without_steps"] == true {
            self.hub.conversation(&filter, seq, since, most)?
        } else {
            self.hub.latest(&filter, seq, since, most)?
        };
        // The newest ones. A session has to open whatever is in it.
        let mut size = 0;
        let keep = events.iter().rev().take_while(|e| {
            size += json!(e).to_string().len();
            size <= ATTACH_EVENTS
        });
        let left = events.len() - keep.count();
        let events = &events[left..];
        let (pictures, length) = self.pictures(&info.id)?;
        let running = lock(&self.running).get(&info.id).map(|r| r.task.clone());
        Ok(json!({
            "pictures": pictures,
            "while_busy": self.rt.config.execution.while_busy, "running_task": running,
            "session": self.summary(&info)?, "mode": mode, "seq": seq, "events": events, "events_left_out": left,
            "tasks": self.tasks(&info.id, "active", 50)?, "steps": self.steps_or_none(&info.id),
            "approvals": self.approvals(true)?.into_iter().filter(|a| a["session"] == info.id.as_str()).collect::<Vec<_>>(),
            "question": lock(&self.questions).get(&info.id).map(|q| q.json()),
            "approval_list": self.approval_list(&info.id)?,
            "controller": lock(&self.leases).get(&info.id).map(|l| l.name.clone()),
            "permission": if info.planning { Profile::ReadOnly } else { info.profile }, "conversation_length": length,
        }))
    }

    /// The highest number of a picture in a conversation, and how many messages
    /// it has. Reads only messages that came since somebody asked last.
    fn pictures(&self, id: &str) -> Result<(u64, u64)> {
        let db = &self.rt.db;
        let known = db.row("SELECT pictures, pictures_seq FROM sessions WHERE id=?1", [id])?.unwrap_or_default();
        let sql = "SELECT max(seq) last, count(*) n FROM messages WHERE session_id=?1 AND rewound IS NULL";
        let now = db.row(sql, [id])?.unwrap_or_default();
        let (seen, last) = (known["pictures_seq"].as_i64(), now["last"].as_i64().unwrap_or(0));
        let mut most = known["pictures"].as_u64().unwrap_or(0);
        if seen.is_none_or(|s| s < last) {
            let new = match seen {
                Some(s) => db.rows(
                    "SELECT seq FROM messages WHERE session_id=?1 AND rewound IS NULL AND seq>?2 LIMIT 201",
                    params![id, s],
                )?,
                None => vec![],
            };
            let messages = if seen.is_some() && new.len() <= 200 {
                let one = |r: &Value| Ok(serde_json::from_str(&db.message(r["seq"].as_i64().unwrap_or(0))?)?);
                new.iter().map(one).collect::<Result<Vec<healix_providers::Message>>>()?
            } else {
                self.rt.sessions.history(id)?.into_iter().map(|(_, m)| m).collect()
            };
            let highest = |t: &str| proto::image_numbers(t).max().unwrap_or(0) as u64;
            most = messages.iter().map(|m| highest(m.text())).max().unwrap_or(0).max(most);
            if seen.is_none() {
                // Prompts that wait or were gone back over have used up numbers
                // too. Later ones count when they are sent.
                let sql = "SELECT prompt FROM agent_tasks WHERE session_id=?1 AND prompt LIKE '%'||?2||'%'";
                let prompts = db.rows(sql, [id, proto::IMAGE])?;
                most = prompts.iter().filter_map(|p| p["prompt"].as_str()).map(highest).max().unwrap_or(0).max(most);
            }
            db.exec(
                "UPDATE sessions SET pictures=max(pictures,?2), pictures_seq=max(coalesce(pictures_seq,0),?3) WHERE id=?1",
                params![id, most as i64, last],
            )?;
        }
        Ok((most, now["n"].as_u64().unwrap_or(0)))
    }
}
