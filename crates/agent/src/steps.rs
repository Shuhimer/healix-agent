//! The steps that the agent notes for longer work (table `tasks`).
//!
//! A copy of a conversation has copies of its steps. The model knows them by
//! the identifiers in the messages, so a copy is `ORIGINAL~SESSION`, and both
//! names lead to it.
use anyhow::Result;
use healix_providers::Message;
use healix_storage::rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::HashMap;

/// The step `?1` of the session `?2`.
pub const THIS: &str = "session_id=?2 AND rewound IS NULL
    AND substr(id,1,instr(id||'~','~')-1)=substr(?1,1,instr(?1||'~','~')-1)";

/// What is over, whatever came of it.
pub const ENDED: &str = "'completed','failed','cancelled'";

/// Whether steps were noted or taken up again since `at`. To cancel what is
/// left of earlier work is neither.
pub fn noted_since(db: &healix_storage::Db, session: &str, at: &str) -> Result<bool> {
    let sql = "SELECT count(*) FROM tasks WHERE session_id=?1 AND rewound IS NULL
         AND (created_at>=?2 OR updated_at>=?2 AND status<>'cancelled')";
    Ok(db.count(sql, [session, at])? > 0)
}

fn original(id: &str) -> &str {
    id.split('~').next().unwrap_or(id)
}

/// Give the copy of a conversation its own steps.
pub fn copy(c: &Connection, from: &str, to: &str) -> Result<()> {
    c.execute(
        "INSERT INTO tasks(id,session_id,title,description,status,result,created_at,updated_at)
         SELECT substr(id,1,instr(id||'~','~')-1)||'~'||?2,?2,title,description,status,result,created_at,updated_at
         FROM tasks WHERE session_id=?1 AND rewound IS NULL ORDER BY created_at,rowid",
        params![from, to],
    )?;
    Ok(())
}

/// Make the steps what they were at `at`, after the messages since then were
/// marked. The table knows only the latest state; the calls that are left in
/// the conversation tell the one before.
pub fn back_to(store: &dyn healix_storage::SessionStore, c: &Connection, session: &str, at: &str) -> Result<()> {
    c.execute(
        "UPDATE tasks SET rewound=?3 WHERE session_id=?1 AND created_at>=?2 AND rewound IS NULL",
        params![session, at, healix_core::now()],
    )?;
    let changed: Vec<(String, String)> = c
        .prepare("SELECT id,created_at FROM tasks WHERE session_id=?1 AND rewound IS NULL AND updated_at>=?2")?
        .query_map([session, at], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if changed.is_empty() {
        return Ok(());
    }
    let mut was: HashMap<&str, (String, String, String)> =
        changed.iter().map(|(id, t)| (original(id), ("pending".into(), String::new(), t.clone()))).collect();
    let mut open: HashMap<String, Value> = HashMap::new();
    store.replay(c, session, |body, time| {
        match serde_json::from_str(body)? {
            Message::Assistant { tool_calls, .. } => {
                let calls = tool_calls.into_iter().filter(|c| c.name == "task_update");
                open = calls.map(|c| (c.id, c.arguments)).collect();
            }
            Message::Tool { call_id, is_error: false, .. } => {
                let Some(a) = open.remove(&call_id) else { return Ok(()) };
                let Some(w) = a["id"].as_str().and_then(|id| was.get_mut(original(id))) else { return Ok(()) };
                if let Some(s) = a["status"].as_str() {
                    w.0 = s.into();
                }
                if let Some(r) = a["result"].as_str() {
                    // The conversation keeps it as the model wrote it.
                    w.1 = healix_core::redact::redact(r);
                }
                w.2 = time;
            }
            _ => {}
        }
        Ok(())
    })?;
    for (id, _) in &changed {
        let (status, result, time) = &was[original(id)];
        c.execute(
            "UPDATE tasks SET status=?2, result=?3, updated_at=?4 WHERE id=?1",
            params![id, status, result, time],
        )?;
    }
    Ok(())
}
