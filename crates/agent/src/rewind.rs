//! Going back to an earlier point of a conversation.
//!
//! A point is a prompt; going back leads to just before it. What came after
//! stays stored, but the model, searches, exports and titles do not see it.
use crate::prompt::Frame;
use crate::runtime::Runtime;
use crate::session::Session;
use anyhow::{Context, Result, bail};
use healix_core::{now, text};
use healix_providers::Message;
use healix_storage::rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Commands and files named to the model.
const NAMED: usize = 20;

/// The context that a compaction replaced.
struct Before {
    summary: Option<String>,
    frame: String,
}

/// The first compaction since a point. Its summary knows what came after the
/// point, so what it replaced has to come back.
fn compacted(c: &Connection, session: &str, seq: i64) -> Result<Option<Before>> {
    let sql = "SELECT summary,frame FROM compactions WHERE session_id=?1 AND seq>=?2 ORDER BY seq LIMIT 1";
    let map = |r: &healix_storage::rusqlite::Row| Ok(Before { summary: r.get(0)?, frame: r.get(1)? });
    Ok(c.query_row(sql, params![session, seq], map).optional()?)
}

/// The prompts of a conversation, newest first, and what can go back.
pub fn points(rt: &Runtime, session: &str) -> Result<Vec<Value>> {
    let sql = "SELECT seq,created_at FROM messages WHERE session_id=?1 AND role='user' AND rewound IS NULL";
    let at: std::collections::HashMap<i64, String> =
        rt.db.with(|c| c.prepare(sql)?.query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())?;
    let unknown = rt.db.count("SELECT max(seq) FROM compactions WHERE session_id=?1 AND summary IS NULL", [session])?;
    let lost = rt.db.count("SELECT changes_lost FROM sessions WHERE id=?1", [session])?;
    let changes: Vec<(i64, String)> = rt.db.with(|c| {
        c.prepare("SELECT after_seq,path FROM file_changes WHERE session_id=?1 AND undone IS NULL ORDER BY after_seq")?
            .query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    })?;
    let mut later = changes.into_iter().rev().peekable();
    let mut files = BTreeSet::new();
    let mut out = vec![];
    for (seq, m) in rt.sessions.history(session)?.into_iter().rev().filter(|(_, m)| m.is_request()) {
        while let Some((_, p)) = later.next_if(|(after, _)| *after >= seq) {
            files.insert(p);
        }
        out.push(json!({"point": seq, "prompt": m.text(), "at": at.get(&seq), "files": if seq > lost { files.len() } else { 0 },
            "conversation": seq > unknown}));
    }
    Ok(out)
}

/// The prompt at a point, if it is one.
pub fn prompt(rt: &Runtime, session: &str, seq: i64) -> Result<String> {
    let all = rt.sessions.history(session)?;
    let m = all.into_iter().find(|(s, m)| *s == seq && m.is_request());
    Ok(m.context("there is no such prompt in this conversation")?.1.text().to_string())
}

/// Refuse a point whose context is not known any more.
pub fn check(rt: &Runtime, session: &str, seq: i64) -> Result<()> {
    prompt(rt, session, seq)?;
    if rt.db.tx(|c| compacted(c, session, seq))?.is_some_and(|b| b.summary.is_none()) {
        bail!(
            "the conversation was shortened after this prompt, and what the model knew before that was not kept; \
             choose a later prompt"
        );
    }
    Ok(())
}

/// Make the conversation what it was before the prompt `seq`. Nothing may run
/// in the session. `restored` are files that were taken back with it.
pub fn conversation(rt: &Runtime, s: &Session, seq: i64, restored: &[String]) -> Result<()> {
    check(rt, &s.id, seq)?;
    let all = rt.sessions.history(&s.id)?;
    // More than talk: it may have left something behind.
    let work = all.iter().any(|(q, m)| *q >= seq && (matches!(m, Message::Tool { .. }) || m.is_notice()));
    let prompts = all.iter().filter(|(q, m)| *q < seq && m.is_request()).count() as i64;
    let t = now();
    let empty = rt.db.tx(|c| {
        let at: String =
            c.query_row("SELECT created_at FROM messages WHERE session_id=?1 AND seq=?2", params![s.id, seq], |r| {
                r.get(0)
            })?;
        if let Some(b) = compacted(c, &s.id, seq)? {
            let cut: i64 = c.query_row(
                "SELECT coalesce(max(cut),0) FROM compactions WHERE session_id=?1 AND seq<?2",
                params![s.id, seq],
                |r| r.get(0),
            )?;
            c.execute("UPDATE messages SET active=1 WHERE session_id=?1 AND seq>?2", params![s.id, cut])?;
            c.execute("UPDATE sessions SET summary=?2, frame=?3 WHERE id=?1", params![s.id, b.summary, b.frame])?;
            c.execute("DELETE FROM compactions WHERE session_id=?1 AND seq>=?2", params![s.id, seq])?;
        }
        c.execute(
            "UPDATE messages SET rewound=?3 WHERE session_id=?1 AND seq>=?2 AND rewound IS NULL",
            params![s.id, seq, t],
        )?;
        for (table, since) in [("tasks", "created_at"), ("tool_executions", "started_at")] {
            c.execute(
                &format!("UPDATE {table} SET rewound=?3 WHERE session_id=?1 AND {since}>=?2 AND rewound IS NULL"),
                params![s.id, at, t],
            )?;
        }
        // What was told after the point has to be told again.
        let frame: String = c.query_row("SELECT frame FROM sessions WHERE id=?1", [&s.id], |r| r.get(0))?;
        if let Ok(mut f) = serde_json::from_str::<Frame>(&frame) {
            f.back_to(seq);
            c.execute("UPDATE sessions SET frame=?2 WHERE id=?1", params![s.id, serde_json::to_string(&f)?])?;
        }
        // A title from what is gone is written anew; without any prompt left
        // the next one is the first.
        c.execute(
            "UPDATE sessions SET updated_at=?3, titled=CASE WHEN titled>?2 THEN 0 ELSE titled END,
             objective=CASE WHEN ?2=0 THEN '' ELSE objective END,
             title=CASE WHEN ?2=0 AND titled>=0 THEN coalesce(name,'') ELSE title END WHERE id=?1",
            params![s.id, prompts, t],
        )?;
        let empty = c.query_row(
            "SELECT count(*)=0 FROM messages WHERE session_id=?1 AND active=1 AND rewound IS NULL",
            [&s.id],
            |r| r.get(0),
        )?;
        if work {
            let m = Message::notice(&healix_core::redact::redact(&notice(c, &s.id, seq, &t, restored)?));
            c.execute(
                "INSERT INTO messages(session_id,role,body,created_at) VALUES(?1,'user',?2,?3)",
                params![s.id, serde_json::to_string(&m)?, t],
            )?;
        }
        Ok(empty)
    })?;
    let mut live = s.live();
    live.frame = None;
    // The model does not know these files any more, so it has to read them
    // before it changes them.
    live.seen.clear();
    live.inbox.clear();
    live.images.clear();
    if empty {
        live.greeted = false;
    }
    Ok(())
}

/// What the model has to know about the time that it does not see.
fn notice(c: &Connection, session: &str, seq: i64, rewound: &str, restored: &[String]) -> Result<String> {
    let mut out = String::from(
        "the operator took this conversation back to this point. What came after it is no longer shown, and its \
         effects may remain. Look at the present state before you rely on what was read above.",
    );
    let mut list = |title: &str, all: &[String]| {
        if !all.is_empty() {
            let more = if all.len() > NAMED { format!("\n- and {} more", all.len() - NAMED) } else { String::new() };
            let named: String = all.iter().take(NAMED).map(|l| format!("\n- {}", text::fit(l, 300))).collect();
            out.push_str(&format!("\n{title}:{named}{more}"));
        }
    };
    let changed: Vec<String> = c
        .prepare("SELECT DISTINCT path FROM file_changes WHERE session_id=?1 AND undone IS NULL AND after_seq>=?2 ORDER BY path")?
        .query_map(params![session, seq], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let ran: Vec<String> = c
        .prepare(
            "SELECT summary || CASE status WHEN 'interrupted' THEN ' (interrupted, effect unknown)' ELSE '' END
             FROM tool_executions WHERE session_id=?1 AND rewound=?2 AND mutates=1 AND status<>'denied'
             AND tool NOT IN ('write','edit') ORDER BY started_at DESC",
        )?
        .query_map([session, rewound], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    list("Files put back to how they were", restored);
    list("Files that you changed after it and that are still changed", &changed);
    list("Operations after it that were not taken back, latest first", &ran);
    Ok(out)
}
