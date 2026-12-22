//! Durable conversations.
use anyhow::{Result, bail};
use healix_core::config::Profile;
use healix_core::{new_id, now};
use healix_providers::{Message, ToolCall, Usage};
use healix_storage::Db;
use healix_storage::rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A session that is open in this process.
pub struct Session {
    pub id: String,
    pub workspace: PathBuf,
    pub profile: Profile,
    pub incident: Option<String>,
    /// Nesting level of subagents.
    pub depth: u8,
    pub live: Mutex<Live>,
}

/// State that matters only while the session is open, except `activated`,
/// which is part of the checkpoint.
#[derive(Default)]
pub struct Live {
    /// On-demand tools the model has loaded.
    pub activated: BTreeSet<String>,
    /// Scopes the operator allowed for this session.
    pub allowed: HashSet<String>,
    /// Content hash of files as last seen by the model.
    pub seen: HashMap<PathBuf, String>,
}

impl Session {
    pub fn live(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub workspace: String,
    pub profile: Profile,
    pub status: String,
    pub objective: String,
    pub summary: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub created_at: String,
    pub updated_at: String,
}

fn profile_name(p: Profile) -> String {
    serde_json::to_value(p).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

#[derive(Clone)]
pub struct Sessions {
    pub db: Db,
}

impl Sessions {
    pub fn create(&self, kind: &str, workspace: &Path, profile: Profile, parent: Option<&str>) -> Result<SessionInfo> {
        let id = new_id("ses");
        let t = now();
        self.db.exec(
            "INSERT INTO sessions(id,parent_id,kind,workspace,profile,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
            params![id, parent, kind, workspace.to_string_lossy(), profile_name(profile), t],
        )?;
        self.get(&id)
    }

    const COLS: &str = "id,parent_id,kind,title,workspace,profile,status,objective,summary,input_tokens,output_tokens,created_at,updated_at";

    fn map(r: &healix_storage::rusqlite::Row) -> healix_storage::rusqlite::Result<SessionInfo> {
        let p: String = r.get(5)?;
        Ok(SessionInfo {
            id: r.get(0)?,
            parent_id: r.get(1)?,
            kind: r.get(2)?,
            title: r.get(3)?,
            workspace: r.get(4)?,
            profile: serde_json::from_value(json!(p)).unwrap_or(Profile::ReadOnly),
            status: r.get(6)?,
            objective: r.get(7)?,
            summary: r.get(8)?,
            input_tokens: r.get::<_, i64>(9)? as u64,
            output_tokens: r.get::<_, i64>(10)? as u64,
            created_at: r.get(11)?,
            updated_at: r.get(12)?,
        })
    }

    /// Find by full identifier or unique suffix, which is the varying part.
    pub fn get(&self, id: &str) -> Result<SessionInfo> {
        let sql =
            format!("SELECT {} FROM sessions WHERE id=?1 OR (length(?1)>=4 AND id LIKE '%'||?1) LIMIT 2", Self::COLS);
        let mut v: Vec<SessionInfo> = self.db.with(|c| c.prepare(&sql)?.query_map([id], Self::map)?.collect())?;
        match v.len() {
            1 => Ok(v.remove(0)),
            0 => bail!("no session {id:?}"),
            _ => bail!("{id:?} matches several sessions"),
        }
    }

    pub fn list(&self, limit: usize, archived: bool) -> Result<Vec<SessionInfo>> {
        let sql = format!(
            "SELECT {} FROM sessions WHERE status='active' OR ?2 ORDER BY updated_at DESC, id DESC LIMIT ?1",
            Self::COLS
        );
        self.db.with(|c| c.prepare(&sql)?.query_map(params![limit as i64, archived], Self::map)?.collect())
    }

    /// Most recent conversation started by a person.
    pub fn latest_chat(&self) -> Result<Option<SessionInfo>> {
        Ok(self.list(200, false)?.into_iter().find(|s| s.kind == "chat"))
    }

    pub fn append(&self, id: &str, m: &Message) -> Result<i64> {
        let role = match m {
            Message::User { .. } => "user",
            Message::Assistant { .. } => "assistant",
            Message::Tool { .. } => "tool",
        };
        let t = now();
        self.db.tx(|c| {
            c.execute(
                "INSERT INTO messages(session_id,role,body,created_at) VALUES(?1,?2,?3,?4)",
                params![id, role, serde_json::to_string(m)?, t],
            )?;
            let seq = c.last_insert_rowid();
            c.execute("UPDATE sessions SET updated_at=?2 WHERE id=?1", params![id, t])?;
            Ok(seq)
        })
    }

    /// Messages in model context, oldest first, with their sequence numbers.
    pub fn active(&self, id: &str) -> Result<Vec<(i64, Message)>> {
        self.load(id, "AND active=1")
    }
    /// The complete conversation, including compacted parts.
    pub fn history(&self, id: &str) -> Result<Vec<(i64, Message)>> {
        self.load(id, "")
    }
    fn load(&self, id: &str, filter: &str) -> Result<Vec<(i64, Message)>> {
        let rows: Vec<(i64, String)> = self.db.with(|c| {
            c.prepare(&format!("SELECT seq,body FROM messages WHERE session_id=?1 {filter} ORDER BY seq"))?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })?;
        rows.into_iter().map(|(s, b)| Ok((s, serde_json::from_str(&b)?))).collect()
    }

    pub fn set_objective(&self, id: &str, text: &str) -> Result<()> {
        self.db.exec(
            "UPDATE sessions SET objective=?2, title=CASE WHEN title='' THEN ?3 ELSE title END WHERE id=?1 AND objective=''",
            params![id, text, healix_core::text::fit(text, 60)],
        )?;
        Ok(())
    }
    pub fn set_title(&self, id: &str, title: &str) -> Result<()> {
        self.db.exec("UPDATE sessions SET title=?2 WHERE id=?1", params![id, title])?;
        Ok(())
    }
    pub fn add_usage(&self, id: &str, u: &Usage) -> Result<()> {
        self.db.exec(
            "UPDATE sessions SET input_tokens=input_tokens+?2, output_tokens=output_tokens+?3 WHERE id=?1",
            params![id, u.input as i64, u.output as i64],
        )?;
        Ok(())
    }
    pub fn archive(&self, id: &str, archived: bool) -> Result<()> {
        let s = if archived { "archived" } else { "active" };
        self.db.exec("UPDATE sessions SET status=?2 WHERE id=?1", params![id, s])?;
        Ok(())
    }

    /// Move everything up to `last_seq` out of the active context.
    pub fn compact(&self, id: &str, last_seq: i64, summary: &str) -> Result<()> {
        self.db.tx(|c| {
            c.execute("UPDATE messages SET active=0 WHERE session_id=?1 AND seq<=?2", params![id, last_seq])?;
            c.execute("UPDATE sessions SET summary=?2 WHERE id=?1", params![id, summary])?;
            Ok(())
        })
    }

    /// Copy a session so that both can continue independently.
    pub fn branch(&self, id: &str) -> Result<SessionInfo> {
        let s = self.get(id)?;
        let new = self.create(&s.kind, Path::new(&s.workspace), s.profile, Some(&s.id))?;
        self.db.tx(|c| {
            c.execute(
                "INSERT INTO messages(session_id,role,body,active,created_at)
                 SELECT ?2,role,body,active,created_at FROM messages WHERE session_id=?1 ORDER BY seq",
                params![s.id, new.id],
            )?;
            c.execute(
                "UPDATE sessions SET title=?2, objective=?3, summary=?4 WHERE id=?1",
                params![new.id, format!("{} (branch)", s.title), s.objective, s.summary],
            )?;
            Ok(())
        })?;
        self.repair(&new.id)?;
        self.get(&new.id)
    }

    /// Portable form without provider-internal reasoning.
    pub fn export(&self, id: &str) -> Result<Value> {
        let s = self.get(id)?;
        let messages: Vec<Value> = self
            .history(&s.id)?
            .into_iter()
            .map(|(_, m)| {
                let mut v = serde_json::to_value(m)?;
                if let Some(o) = v.as_object_mut() {
                    o.remove("meta");
                }
                Ok(v)
            })
            .collect::<Result<_>>()?;
        let tools = self.db.rows(
            "SELECT tool,risk,status,args,summary,duration_ms,started_at FROM tool_executions WHERE session_id=?1 ORDER BY started_at",
            [&s.id],
        )?;
        Ok(json!({"format": 1, "session": s, "messages": messages, "tool_executions": tools}))
    }

    /// Record how far a turn has come. Phase `idle` means nothing is running.
    pub fn checkpoint(&self, id: &str, phase: &str, step: u32, state: &Value) -> Result<()> {
        self.db.exec(
            "INSERT INTO checkpoints VALUES(?1,?2,?3,?4,?5) ON CONFLICT(session_id) DO UPDATE SET phase=?2,step=?3,state=?4,updated_at=?5",
            params![id, phase, step, state.to_string(), now()],
        )?;
        Ok(())
    }
    pub fn load_checkpoint(&self, id: &str) -> Result<Option<Value>> {
        self.db.row("SELECT phase,step,state,updated_at FROM checkpoints WHERE session_id=?1", [id])
    }
    /// Sessions whose turn never finished.
    pub fn interrupted(&self) -> Result<Vec<SessionInfo>> {
        let sql = format!(
            "SELECT {} FROM sessions WHERE status='active' AND id IN (SELECT session_id FROM checkpoints WHERE phase<>'idle')",
            Self::COLS
        );
        self.db.with(|c| c.prepare(&sql)?.query_map([], Self::map)?.collect())
    }

    /// Give every tool call an answer. A call without one was interrupted, and
    /// whether it took effect is unknown, so it is reported, not repeated.
    pub fn repair(&self, id: &str) -> Result<usize> {
        let msgs = self.active(id)?;
        let Some(at) = msgs.iter().rposition(|(_, m)| matches!(m, Message::Assistant { .. })) else { return Ok(0) };
        let Message::Assistant { tool_calls, .. } = &msgs[at].1 else { return Ok(0) };
        let answered: HashSet<&str> = msgs[at + 1..]
            .iter()
            .filter_map(|(_, m)| if let Message::Tool { call_id, .. } = m { Some(call_id.as_str()) } else { None })
            .collect();
        let open: Vec<&ToolCall> = tool_calls.iter().filter(|c| !answered.contains(c.id.as_str())).collect();
        for c in &open {
            let started = self.db.count(
                "SELECT count(*) FROM tool_executions WHERE session_id=?1 AND call_id=?2 AND status IN ('started','interrupted')",
                params![id, c.id],
            )? > 0;
            let content = if started {
                "INTERRUPTED: this call had started when the program stopped. Its effect is unknown. \
                 Inspect the current state before deciding whether to repeat it."
            } else {
                "NOT EXECUTED: the program stopped before this call started."
            };
            self.append(
                id,
                &Message::Tool { call_id: c.id.clone(), name: c.name.clone(), content: content.into(), is_error: true },
            )?;
        }
        self.db.exec(
            "UPDATE tool_executions SET status='interrupted', finished_at=?2 WHERE session_id=?1 AND status='started'",
            params![id, now()],
        )?;
        Ok(open.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Sessions {
        Sessions { db: Db::memory().unwrap() }
    }

    #[test]
    fn create_find_branch_export() {
        let s = sessions();
        let a = s.create("chat", Path::new("/작업"), Profile::Supervised, None).unwrap();
        s.set_objective(&a.id, "서버 점검").unwrap();
        s.set_objective(&a.id, "second is ignored").unwrap();
        s.append(&a.id, &Message::user("안녕")).unwrap();
        let meta = json!({"reasoning_content": "private thoughts"});
        s.append(&a.id, &Message::Assistant { text: "네".into(), tool_calls: vec![], meta }).unwrap();
        assert_eq!(s.get(&a.id[a.id.len() - 8..]).unwrap().id, a.id);
        assert!(s.get("zz").is_err());
        let b = s.branch(&a.id).unwrap();
        s.append(&b.id, &Message::user("only in branch")).unwrap();
        assert_eq!((s.active(&a.id).unwrap().len(), s.active(&b.id).unwrap().len()), (2, 3));
        assert_eq!((b.parent_id.as_deref(), b.profile), (Some(a.id.as_str()), Profile::Supervised));
        let e = s.export(&a.id).unwrap().to_string();
        assert!(e.contains("서버 점검") && !e.contains("private thoughts"));
    }

    #[test]
    fn repair_answers_interrupted_calls_once() {
        let s = sessions();
        let a = s.create("chat", Path::new("/"), Profile::Interactive, None).unwrap();
        let call = |i: &str| ToolCall::parse(i.into(), "exec".into(), "{}");
        s.append(
            &a.id,
            &Message::Assistant {
                text: "".into(),
                tool_calls: vec![call("1"), call("2"), call("3")],
                meta: Value::Null,
            },
        )
        .unwrap();
        s.append(
            &a.id,
            &Message::Tool { call_id: "1".into(), name: "exec".into(), content: "ok".into(), is_error: false },
        )
        .unwrap();
        s.db.exec("INSERT INTO tool_executions(id,session_id,call_id,tool,risk,args,status,started_at) VALUES('x',?1,'2','exec','R3','{}','started','t')", [&a.id]).unwrap();
        assert_eq!(s.repair(&a.id).unwrap(), 2);
        assert_eq!(s.repair(&a.id).unwrap(), 0);
        let m = s.active(&a.id).unwrap();
        assert!(m[2].1.text().starts_with("INTERRUPTED") && m[3].1.text().starts_with("NOT EXECUTED"));
    }
}
