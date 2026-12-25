//! Conversation bodies. SQLite owns ordering, visibility and transaction boundaries.
//! The store decides what goes in the body column. Shortened context stays inline.
use crate::Db;
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};

/// Store a serialized message, or read the original from its stored representation.
/// The connection is already held. Use it directly, never re-enter the database.
/// Writes run in the caller's immediate transaction. An implementation with
/// external data must tolerate rollback and must not return a missing reference.
pub trait SessionStore: Send + Sync {
    fn encode(&self, c: &Connection, session: &str, body: &str) -> Result<String>;
    fn decode(&self, c: &Connection, session: &str, stored: String) -> Result<String>;

    /// The lifetime of a query is a safe scope for reusing a file handle.
    fn reader<'a>(&'a self, c: &'a Connection, session: &'a str) -> Box<dyn FnMut(String) -> Result<String> + 'a> {
        Box::new(move |body| self.decode(c, session, body))
    }
}

/// Original database format. No migration or external files required.
pub struct InlineStore;

impl SessionStore for InlineStore {
    fn encode(&self, _: &Connection, _: &str, body: &str) -> Result<String> {
        Ok(body.into())
    }

    fn decode(&self, _: &Connection, _: &str, stored: String) -> Result<String> {
        Ok(stored)
    }
}

impl Db {
    pub fn session_store(&self) -> &dyn SessionStore {
        self.store.as_ref()
    }

    /// Active context uses the shorter version when present. History includes
    /// compacted messages in full. Neither includes messages taken back.
    pub fn messages(&self, session: &str, active: bool) -> Result<Vec<(i64, String)>> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let query = if active {
            "SELECT seq,coalesce(short,body),short IS NULL FROM messages
             WHERE session_id=?1 AND rewound IS NULL AND active=1 ORDER BY seq"
        } else {
            "SELECT seq,body,1 FROM messages WHERE session_id=?1 AND rewound IS NULL ORDER BY seq"
        };
        let mut stmt = c.prepare_cached(query)?;
        let mut rows = stmt.query([session])?;
        let mut read = self.store.reader(&c, session);
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let body = row.get(1)?;
            let text = if row.get(2)? { read(body)? } else { body };
            out.push((row.get(0)?, text));
        }
        Ok(out)
    }

    /// Find the latest user prompt without loading the whole conversation.
    /// Notices also have the user role. Read bodies only until a prompt matches.
    pub fn last_prompt_at(&self, session: &str, is_prompt: impl Fn(&str) -> Result<bool>) -> Result<Option<String>> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(
            "SELECT seq,created_at FROM messages WHERE session_id=?1 AND role='user' AND rewound IS NULL
             ORDER BY created_at DESC,seq DESC",
        )?;
        let mut one = c.prepare_cached("SELECT body FROM messages WHERE seq=?1")?;
        let mut rows = stmt.query([session])?;
        while let Some(row) = rows.next()? {
            let stored = one.query_row([row.get::<_, i64>(0)?], |r| r.get(0))?;
            let body = self.store.decode(&c, session, stored)?;
            if is_prompt(&body)? {
                return Ok(Some(row.get(1)?));
            }
        }
        Ok(None)
    }

    /// A single full message, including one shortened for the model.
    pub fn message(&self, seq: i64) -> Result<String> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let (session, body): (String, String) =
            c.query_row("SELECT session_id,body FROM messages WHERE seq=?1", [seq], |r| Ok((r.get(0)?, r.get(1)?)))?;
        self.store.decode(&c, &session, body)
    }

    pub fn replace_message(&self, seq: i64, body: &str) -> Result<()> {
        self.tx(|c| {
            let session: String = c.query_row("SELECT session_id FROM messages WHERE seq=?1", [seq], |r| r.get(0))?;
            let stored = self.store.encode(c, &session, body)?;
            c.execute("UPDATE messages SET body=?2 WHERE seq=?1", params![seq, stored])?;
            Ok(())
        })
    }

    pub fn shorten_message(&self, session: &str, seq: i64, short: &str) -> Result<()> {
        self.exec(
            "UPDATE messages SET short=?3 WHERE session_id=?1 AND seq=?2 AND active=1",
            params![session, seq, short],
        )?;
        Ok(())
    }
}

impl dyn SessionStore + '_ {
    /// Append in the same transaction as the associated task or session change.
    pub fn append(&self, c: &Connection, session: &str, role: &str, body: &str, at: &str) -> Result<i64> {
        ensure!(!c.is_autocommit(), "appending a message requires a transaction");
        let stored = self.encode(c, session, body)?;
        c.execute(
            "INSERT INTO messages(session_id,role,body,created_at) VALUES(?1,?2,?3,?4)",
            params![session, role, stored, at],
        )?;
        Ok(c.last_insert_rowid())
    }

    /// Copy messages and only the pictures they mention. The branch must
    /// remain readable after the original session and its data are removed.
    pub fn fork(&self, c: &Connection, from: &str, to: &str, end: i64) -> Result<()> {
        ensure!(!c.is_autocommit() && from != to, "a fork needs a transaction and a separate session");
        let mut src = c.prepare(
            "SELECT role,body,short,active,created_at FROM messages
             WHERE session_id=?1 AND seq<?2 AND rewound IS NULL ORDER BY seq",
        )?;
        let mut insert =
            c.prepare("INSERT INTO messages(session_id,role,body,short,active,created_at) VALUES(?1,?2,?3,?4,?5,?6)")?;
        let mut images = c.prepare(
            "INSERT INTO images SELECT ?2,hash,data,at FROM images WHERE session_id=?1 AND hash IN (
                 SELECT json_extract(value,'$.hash') FROM json_each(?3,'$.images'))
             ON CONFLICT(session_id,hash) DO NOTHING",
        )?;
        let mut rows = src.query(params![from, end])?;
        while let Some(row) = rows.next()? {
            let body = self.decode(c, from, row.get(1)?)?;
            let stored = self.encode(c, to, &body)?;
            insert.execute(params![to, row.get_ref(0)?, stored, row.get_ref(2)?, row.get_ref(3)?, row.get_ref(4)?])?;
            images.execute(params![from, to, body])?;
        }
        Ok(())
    }

    /// Replay the remaining model and tool messages while rewinding a session.
    pub fn replay(
        &self,
        c: &Connection,
        session: &str,
        mut visit: impl FnMut(&str, String) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = c.prepare(
            "SELECT body,created_at FROM messages WHERE session_id=?1 AND rewound IS NULL AND role<>'user' ORDER BY seq",
        )?;
        let mut rows = stmt.query([session])?;
        while let Some(row) = rows.next()? {
            let body = self.decode(c, session, row.get(0)?)?;
            visit(&body, row.get(1)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use std::sync::Arc;

    // A body stored for one session cannot be read by another. The stored
    // representation is deliberately not JSON.
    struct Tagged;
    impl SessionStore for Tagged {
        fn encode(&self, c: &Connection, session: &str, body: &str) -> Result<String> {
            assert!(!c.is_autocommit());
            Ok(format!("{session}:{body}"))
        }

        fn decode(&self, _: &Connection, session: &str, stored: String) -> Result<String> {
            Ok(stored.strip_prefix(&format!("{session}:")).context("wrong session")?.into())
        }
    }

    fn setup() -> Result<Db> {
        let mut db = Db::memory()?;
        db.store = Arc::new(Tagged);
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('a','1','1'),('b','2','2')", [])?;
        Ok(db)
    }

    #[test]
    fn fork_copies_full_messages_inline_context_and_only_referenced_images() -> Result<()> {
        let db = setup()?;
        let store = db.session_store();
        let picture = r#"{"images":[{"hash":"used"}]}"#;
        let (first, next, end) = db.tx(|c| {
            let first = store.append(c, "a", "user", "{}", "1")?;
            let next = store.append(c, "a", "assistant", "{}", "2")?;
            let hidden = store.append(c, "a", "tool", "{}", "3")?;
            let end = store.append(c, "a", "user", "{}", "4")?;
            c.execute("UPDATE messages SET active=0 WHERE seq=?1", [first])?;
            c.execute("UPDATE messages SET rewound='5' WHERE seq=?1", [hidden])?;
            c.execute("INSERT INTO images VALUES('a','used',x'01','1'),('a','unused',x'02','2')", [])?;
            Ok((first, next, end))
        })?;
        db.replace_message(first, picture)?;
        db.replace_message(next, picture)?;
        db.shorten_message("a", next, "short")?;
        assert_eq!(db.message(next)?, picture);
        db.tx(|c| store.fork(c, "a", "b", end))?;
        db.exec("DELETE FROM sessions WHERE id='a'", [])?;
        assert_eq!(db.count("SELECT count(*) FROM images", [])?, 1);
        assert_eq!(db.count("SELECT count(*) FROM images WHERE session_id='b' AND hash='used'", [])?, 1);
        assert_eq!(db.last_prompt_at("b", |body| Ok(body == picture))?.as_deref(), Some("1"));
        assert!(db.last_prompt_at("b", |_| Ok(false))?.is_none());
        let all = db.messages("b", false)?;
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|(_, body)| body == picture));
        assert_eq!(db.messages("b", true)?, [(all[1].0, "short".to_owned())]);
        let mut seen = vec![];
        db.tx(|c| {
            store.replay(c, "b", |body, time| {
                seen.push((body.to_owned(), time));
                Ok(())
            })
        })?;
        assert_eq!(seen, [(picture.into(), "2".into())]);
        Ok(())
    }

    #[test]
    fn unreadable_messages_abort_replay_and_fork_without_partial_writes() -> Result<()> {
        let db = setup()?;
        let store = db.session_store();
        let seq = db.tx(|c| {
            store.append(c, "a", "user", "{}", "1")?;
            store.append(c, "a", "tool", "{}", "2")
        })?;
        db.exec("UPDATE messages SET body='bad' WHERE seq=?1", [seq])?;
        assert!(db.message(seq).is_err());
        assert!(db.messages("a", true).is_err());
        assert!(db.messages("a", false).is_err());
        assert!(db.tx(|c| store.replay(c, "a", |_, _| Ok(()))).is_err());
        assert!(db.tx(|c| store.fork(c, "a", "b", i64::MAX)).is_err());
        assert_eq!(db.count("SELECT count(*) FROM messages WHERE session_id='b'", [])?, 0);
        Ok(())
    }
}
