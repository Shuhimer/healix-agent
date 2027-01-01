//! Going back to an earlier point of a conversation.
//!
//! A point is a prompt; going back leads to just before it. What came after
//! stays stored, but the model, searches, exports and titles do not see it.
use crate::prompt::Frame;
use crate::runtime::Runtime;
use crate::session::Session;
use anyhow::{Context, Result, bail};
use healix_core::i18n::Said;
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
        rt.db.read(|c| c.prepare(sql)?.query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())?;
    let unknown = rt.db.count("SELECT max(seq) FROM compactions WHERE session_id=?1 AND summary IS NULL", [session])?;
    let lost = rt.db.count("SELECT changes_lost FROM sessions WHERE id=?1", [session])?;
    let changes: Vec<(i64, String)> = rt.db.read(|c| {
        c.prepare("SELECT after_seq,path FROM file_changes WHERE session_id=?1 AND undone IS NULL ORDER BY after_seq")?
            .query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    })?;
    let mut later = changes.into_iter().rev().peekable();
    let mut files = BTreeSet::new();
    let mut names = crate::undo::Names::default();
    let mut out = vec![];
    for (seq, m) in rt.sessions.history(session)?.into_iter().rev().filter(|(_, m)| m.is_request()) {
        while let Some((_, p)) = later.next_if(|(after, _)| *after >= seq) {
            files.insert(names.of(&p));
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
    Ok(m.context(Said::new("e.there_is_no_such_prompt_in_this"))?.1.text().to_string())
}

/// The newest message of a conversation, to notice that it went on.
pub fn newest(c: &Connection, session: &str) -> Result<i64> {
    let sql = "SELECT coalesce(max(seq),0) FROM messages WHERE session_id=?1 AND rewound IS NULL";
    Ok(c.query_row(sql, [session], |r| r.get(0))?)
}

/// Going back, after it was found to be possible.
pub struct Back {
    session: String,
    seq: i64,
    pub prompt: String,
    /// More than talk: it may have left something behind.
    work: bool,
    /// Prompts that stay.
    prompts: i64,
}

impl Back {
    /// Refuses a point whose context is not known any more.
    pub fn new(rt: &Runtime, session: &str, seq: i64) -> Result<Self> {
        let prompt = prompt(rt, session, seq)?;
        if rt.db.tx(|c| compacted(c, session, seq))?.is_some_and(|b| b.summary.is_none()) {
            bail!(Said::new("e.the_conversation_was_shortened_after_this_prompt"));
        }
        let all = rt.sessions.history(session)?;
        let work = all.iter().any(|(q, m)| *q >= seq && (matches!(m, Message::Tool { .. }) || m.is_notice()));
        let prompts = all.iter().filter(|(q, m)| *q < seq && m.is_request()).count() as i64;
        Ok(Self { session: session.into(), seq, prompt, work, prompts })
    }

    /// Make the conversation what it was before the prompt. `restored` are
    /// files that were taken back with it. True if nothing is left of it.
    pub fn apply(&self, store: &dyn healix_storage::SessionStore, c: &Connection, restored: &[String]) -> Result<bool> {
        let (id, seq, t) = (&self.session, self.seq, now());
        let at: String = c.query_row(
            "SELECT created_at FROM messages WHERE session_id=?1 AND seq=?2 AND rewound IS NULL",
            params![id, seq],
            |r| r.get(0),
        )?;
        if let Some(b) = compacted(c, id, seq)? {
            let cut: i64 = c.query_row(
                "SELECT coalesce(max(cut),0) FROM compactions WHERE session_id=?1 AND seq<?2",
                params![id, seq],
                |r| r.get(0),
            )?;
            c.execute("UPDATE messages SET active=1 WHERE session_id=?1 AND seq>?2", params![id, cut])?;
            c.execute("UPDATE sessions SET summary=?2, frame=?3 WHERE id=?1", params![id, b.summary, b.frame])?;
            c.execute("DELETE FROM compactions WHERE session_id=?1 AND seq>=?2", params![id, seq])?;
        }
        c.execute(
            "UPDATE messages SET rewound=?3 WHERE session_id=?1 AND seq>=?2 AND rewound IS NULL",
            params![id, seq, t],
        )?;
        crate::steps::back_to(store, c, id, &at)?;
        c.execute(
            "UPDATE tool_executions SET rewound=?3 WHERE session_id=?1 AND started_at>=?2 AND rewound IS NULL",
            params![id, at, t],
        )?;
        // What was told after the point has to be told again.
        let frame: String = c.query_row("SELECT frame FROM sessions WHERE id=?1", [id], |r| r.get(0))?;
        if let Ok(mut f) = serde_json::from_str::<Frame>(&frame) {
            f.back_to(seq);
            c.execute("UPDATE sessions SET frame=?2 WHERE id=?1", params![id, serde_json::to_string(&f)?])?;
        }
        // Nor does the model know any more what it had read or made.
        c.execute("UPDATE checkpoints SET state=json_remove(state,'$.seen','$.made') WHERE session_id=?1", [id])?;
        // A title from what is gone is written anew; without any prompt left
        // the next one is the first.
        c.execute(
            "UPDATE sessions SET updated_at=?3, titled=CASE WHEN titled>?2 THEN 0 ELSE titled END,
             objective=CASE WHEN ?2=0 THEN '' ELSE objective END,
             title=CASE WHEN ?2=0 AND titled>=0 THEN coalesce(name,'') ELSE title END WHERE id=?1",
            params![id, self.prompts, t],
        )?;
        let empty = c.query_row(
            "SELECT count(*)=0 FROM messages WHERE session_id=?1 AND active=1 AND rewound IS NULL",
            [id],
            |r| r.get(0),
        )?;
        if self.work {
            crate::undo::note(store, c, id, &notice(c, id, seq, &at, restored)?)?;
        }
        Ok(empty)
    }

    /// Forget what only this process remembers of the time that is gone.
    pub fn forget(s: &Session, empty: bool) {
        let mut live = s.live();
        live.frame = None;
        // The model does not know these files any more, so it has to read them
        // before it changes them.
        live.seen.clear();
        live.made.clear();
        live.inbox.clear();
        live.images.clear();
        if empty {
            live.greeted = false;
        }
    }
}

/// Take only the conversation back. Nothing may run in the session.
pub fn conversation(rt: &Runtime, s: &Session, seq: i64) -> Result<()> {
    let b = Back::new(rt, &s.id, seq)?;
    let empty = rt.db.tx(|c| b.apply(rt.db.session_store(), c, &[]))?;
    Back::forget(s, empty);
    Ok(())
}

/// What the model has to know about the time that it does not see.
fn notice(c: &Connection, session: &str, seq: i64, at: &str, restored: &[String]) -> Result<String> {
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
    // Also what was named before, when somebody went back to a later point, and
    // what subagents ran.
    let ran: Vec<String> = c
        .prepare(
            "WITH RECURSIVE below(id) AS (SELECT ?1 UNION SELECT s.id FROM sessions s JOIN below b ON s.parent_id=b.id
               WHERE s.kind='subagent')
             SELECT summary || CASE status WHEN 'interrupted' THEN ' (interrupted, effect unknown)' ELSE '' END
             FROM tool_executions WHERE session_id IN below AND started_at>=?2 AND mutates=1 AND status<>'denied'
             AND tool NOT IN ('write','edit') ORDER BY started_at DESC",
        )?
        .query_map([session, at], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    list("Files put back to how they were", restored);
    list("Files that you changed after it and that are still changed", &changed);
    list("Operations after it that were not taken back, latest first", &ran);
    Ok(out)
}
