//! Event subscriptions, attachment snapshots and incremental picture counts.
use super::Conn;
use crate::server::{AttachMode, Server, lock};
use anyhow::{Context, Result, bail};
use healix_agent::grants;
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

// Group already available chat/output records only. Never hold a notification
// to fill a frame or advance the cursor past a decision, a preview or a reply.
const GROUP_BYTES: usize = 16 * 1024;
const GROUP_EVENTS: usize = 32;
fn grouped(
    id: &str,
    first: &proto::Event,
    pending: &mut std::vec::IntoIter<proto::Event>,
    after: &mut i64,
) -> Option<String> {
    let eligible = |e: &proto::Event| {
        e.seq > 0
            && e.session == first.session
            && matches!(e.kind.as_str(), "message.user" | "message.assistant" | "tool.output")
    };
    if !eligible(first) || !pending.as_slice().first().is_some_and(eligible) {
        return None;
    }
    let mut line = format!(r#"{{"jsonrpc":"2.0","method":"event.batch","params":{{"sub":{},"events":["#, json!(id));
    line.push_str(&serde_json::to_string(first).ok()?);
    let mut count = 1;
    for e in pending.as_slice().iter().take(GROUP_EVENTS - 1) {
        if !eligible(e) || line.len() >= GROUP_BYTES {
            break;
        }
        let part = serde_json::to_string(e).ok()?;
        if line.len() + 1 + part.len() + 3 > GROUP_BYTES {
            break;
        }
        line.push(',');
        line.push_str(&part);
        count += 1;
    }
    if count == 1 {
        return None;
    }
    line.push_str("]}}");
    *after = pending.nth(count - 2)?.seq;
    Some(line)
}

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
        let groups = p["batch_events"] == true && !filter.session.is_empty();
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
                    let mut line = groups
                        .then(|| grouped(&id, &e, &mut pending, &mut after))
                        .flatten()
                        .unwrap_or_else(|| proto::notification(&id, &e));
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
        let agents = self.attached_agents(&info.id, seq)?;
        let mut approvals: Vec<_> =
            self.approvals(true)?.into_iter().filter(|a| a["session"] == info.id.as_str()).collect();
        for a in &mut approvals {
            if let Some(agent) = agents.iter().find(|status| status["session"] == a["session_id"]) {
                a["agent_id"] = agent["id"].clone();
                a["agent_role"] = agent["role"].clone();
            }
        }
        Ok(json!({
            "pictures": pictures,
            "while_busy": self.rt.config.execution.while_busy, "running_task": running,
            "session": self.summary(&info)?, "mode": mode, "seq": seq, "events": events, "events_left_out": left,
            "tasks": self.tasks(&info.id, "active", 50)?, "steps": self.steps_or_none(&info.id),
            "agents": agents, "approvals": approvals,
            "question": lock(&self.questions).get(&info.id).map(|q| q.json()),
            "approval_list": grants::list_snapshot(&self.rt.db, &info.id)?.map_or(Value::Null, |l| grants::shown(&l)),
            "controller": lock(&self.leases).get(&info.id).map(|l| l.name.clone()),
            "permission": if info.planning { Profile::ReadOnly } else { info.profile }, "conversation_length": length,
        }))
    }

    /// Live children take precedence over the latest recorded status. A
    /// daemon restart leaves no token that could control a prior execution.
    pub(super) fn attached_agents(&self, root: &str, seq: i64) -> Result<Vec<Value>> {
        let below = self.rt.sessions.below(root)?;
        if below.is_empty() {
            return Ok(vec![]);
        }
        let mut current = self.rt.subagents.in_sessions(&below);
        current.sort_by(|a, b| (b.state == "running", &b.updated_at).cmp(&(a.state == "running", &a.updated_at)));
        let mut agents = vec![];
        let mut recent = 0;
        for status in current {
            if status.state != "running" {
                if recent >= 50 {
                    break;
                }
                recent += 1;
            }
            let mut row = json!(status);
            if let Some((_, preview)) = self.rt.subagents.preview(root, &status.id, &status.run_id) {
                row["preview"] = preview;
            }
            agents.push(healix_core::redact::redact_json(&row));
        }
        if recent < 50 {
            let rows = self.rt.db.rows(
                "SELECT payload FROM session_events WHERE seq IN (
                 SELECT max(seq) FROM session_events WHERE session_id=?1 AND seq<=?2 AND kind='agent.updated'
                 GROUP BY json_extract(payload,'$.session') ORDER BY max(seq) DESC LIMIT 50)
                 ORDER BY seq DESC",
                params![root, seq],
            )?;
            for mut row in rows {
                let mut status = row["payload"].take();
                let Some(session) = status["session"].as_str() else { continue };
                if !below.iter().any(|s| s == session) || agents.iter().any(|s| s["session"] == session) {
                    continue;
                }
                if status["state"] == "running" {
                    status["state"] = json!("unknown");
                    status["tool"] = json!("");
                    status["approval_id"] = Value::Null;
                }
                status["run_id"] = Value::Null;
                agents.push(status);
                recent += 1;
                if recent >= 50 {
                    break;
                }
            }
        }
        // The full result remains available separately, including when the
        // ordinary event tail was omitted to fit the attachment.
        for status in &mut agents {
            for key in ["task", "role", "result", "tool", "model"] {
                if let Some(text) = status[key].as_str()
                    && text.len() > 4096
                {
                    status[key] = json!(healix_core::text::truncate_middle(text, 4096).0);
                    status["truncated"] = json!(true);
                }
            }
        }
        Ok(agents)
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
            // The count above is complete. An omitted cache update only
            // makes a later attach scan these messages again.
            db.write_if_idle(|c| c.execute(
                "UPDATE sessions SET pictures=max(pictures,?2), pictures_seq=max(coalesce(pictures_seq,0),?3) WHERE id=?1",
                params![id, most as i64, last],
            ))?;
        }
        Ok((most, now["n"].as_u64().unwrap_or(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64) -> proto::Event {
        proto::Event {
            seq,
            session: "s".into(),
            at: String::new(),
            kind: "message.assistant".into(),
            task: None,
            payload: json!({"text":"한글 \n \""}),
            v: 1,
        }
    }

    #[test]
    fn replay_frames_preserve_the_next_record_and_do_not_wait_for_more() {
        let mut after = 1;
        let mut pending = (2..=40).map(event).collect::<Vec<_>>().into_iter();
        let id = "x\"\n";
        let line = grouped(id, &event(1), &mut pending, &mut after).unwrap();
        assert!(line.len() <= GROUP_BYTES && !line.contains('\n'));
        let got: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(got["method"], "event.batch");
        assert_eq!(got["params"]["sub"], id);
        assert_eq!(got["params"]["events"], json!((1..=32).map(event).collect::<Vec<_>>()));
        assert_eq!(after, 32);
        assert_eq!(pending.next().unwrap().seq, 33);
        let mut pending =
            vec![event(34), proto::Event { kind: "approval.requested".into(), ..event(35) }, event(36)].into_iter();
        grouped("s", &event(33), &mut pending, &mut after).unwrap();
        assert_eq!(after, 34);
        assert_eq!(pending.next().unwrap().kind, "approval.requested");
        for second in [
            event(0),
            proto::Event { session: "other".into(), ..event(35) },
            proto::Event { payload: json!({"text":"x".repeat(GROUP_BYTES)}), ..event(35) },
        ] {
            let mut pending = vec![second.clone()].into_iter();
            assert_eq!(grouped("s", &event(34), &mut pending, &mut after), None);
            assert_eq!(after, 34);
            assert_eq!(pending.next(), Some(second));
        }
    }
}
