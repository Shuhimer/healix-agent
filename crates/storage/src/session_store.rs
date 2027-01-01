//! Conversation bodies. SQLite owns ordering, visibility and transaction boundaries.
//! The store decides what goes in the body column. Shortened context stays inline.
use crate::Db;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};

/// Store a serialized message, or read the original from its stored representation.
/// The connection is already held. Use it directly, never re-enter the database.
/// Writes run in the caller's immediate transaction. An implementation with
/// external data must tolerate rollback and must not return a missing reference.
pub trait SessionStore: Send + Sync {
    fn encode(&self, c: &Connection, session: &str, body: &str) -> Result<String>;
    fn decode(&self, c: &Connection, session: &str, stored: String) -> Result<String>;

    /// Copy messages and only the pictures they mention. The branch must
    /// remain readable after the original session and its data are removed.
    fn fork(&self, c: &Connection, from: &str, to: &str, end: i64) -> Result<()> {
        copy(self, c, from, to, end, |body| self.encode(c, to, body))
    }

    /// The lifetime of a query is a safe scope for reusing a file handle.
    fn reader<'a>(&'a self, c: &'a Connection, session: &'a str) -> Box<dyn FnMut(String) -> Result<String> + 'a> {
        Box::new(move |body| self.decode(c, session, body))
    }
}

fn copy(
    store: &(impl SessionStore + ?Sized),
    c: &Connection,
    from: &str,
    to: &str,
    end: i64,
    mut encode: impl FnMut(&str) -> Result<String>,
) -> Result<()> {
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
    let mut read = store.reader(c, from);
    let mut rows = src.query(params![from, end])?;
    while let Some(row) = rows.next()? {
        let body = read(row.get(1)?)?;
        let stored = encode(&body)?;
        insert.execute(params![to, row.get_ref(0)?, stored, row.get_ref(2)?, row.get_ref(3)?, row.get_ref(4)?])?;
        images.execute(params![from, to, body])?;
    }
    Ok(())
}

/// The destination may already have a committed prefix. A failed copy
/// rolls back its new rows and leaves the previous high water mark intact.
pub(crate) fn fork_transcript(
    store: &crate::hybrid::Hybrid,
    c: &Connection,
    from: &str,
    to: &str,
    end: i64,
    prefix: &str,
) -> Result<()> {
    let target = c
        .query_row(
            "SELECT generation,coalesce(committed,0) FROM transcript_config
             LEFT JOIN transcript_ends ON session_id=?1 WHERE live=1",
            [to],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    let Some((id, committed)) = target else {
        return copy(store, c, from, to, end, |body| Ok(body.into()));
    };
    let mut writer = None;
    copy(store, c, from, to, end, |body| {
        let out = match &mut writer {
            Some(out) => out,
            None => writer.insert(crate::transcript::Writer::open(&store.0, &format!("{id}/{to}"), committed)?),
        };
        let (offset, len) = out.append(body)?;
        Ok(format!("{prefix}{offset}/{len}/{}", healix_core::sha256_hex(body)))
    })?;
    if let Some(writer) = writer {
        let committed = writer.finish()?;
        c.execute("INSERT OR REPLACE INTO transcript_ends VALUES(?1,?2)", params![to, committed])?;
    }
    Ok(())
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

    /// Check the entire transcript, including rewound and compacted messages.
    /// Keep at most one row in memory. A busy reader or database error is not
    /// evidence of a damaged session and must propagate to the caller.
    pub fn transcript_issue(&self, session: &str, valid: impl Fn(&str) -> bool) -> Result<Option<&'static str>> {
        let c = self.reader()?;
        let mut query = c.prepare("SELECT body,short FROM messages WHERE session_id=?1 ORDER BY seq")?;
        let mut rows = query.query([session])?;
        let mut read = self.store.reader(&c, session);
        while let Some(row) = rows.next()? {
            let body = match read(row.get(0)?) {
                Ok(body) => body,
                Err(e) if e.is::<rusqlite::Error>() => return Err(e),
                Err(e) => {
                    use std::io::ErrorKind;
                    return Ok(Some(match e.downcast_ref::<std::io::Error>().map(|e| e.kind()) {
                        Some(ErrorKind::NotFound) => "transcript_missing",
                        Some(ErrorKind::PermissionDenied) => "transcript_access",
                        _ => "transcript_invalid",
                    }));
                }
            };
            if !valid(&body) || row.get::<_, Option<String>>(1)?.is_some_and(|short| !valid(&short)) {
                return Ok(Some("transcript_invalid"));
            }
        }
        Ok(None)
    }

    /// Active context uses the shorter version when present. History includes
    /// compacted messages in full. Neither includes messages taken back.
    pub fn messages(&self, session: &str, active: bool) -> Result<Vec<(i64, String)>> {
        let c = self.reader()?;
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

    /// Last full records strictly before the cursor, oldest first. Never
    /// decode earlier pages or use the shortened model-facing body.
    pub fn history_page(&self, session: &str, before: i64, limit: usize) -> Result<Vec<(i64, String)>> {
        let c = self.reader()?;
        let mut stmt=c.prepare_cached(
            "SELECT seq,body FROM messages WHERE session_id=?1 AND seq<?2 AND rewound IS NULL ORDER BY seq DESC LIMIT ?3"
        )?;
        let mut rows = stmt.query(params![session, before, i64::try_from(limit)?])?;
        let mut read = self.store.reader(&c, session);
        let mut page = Vec::new();
        while let Some(row) = rows.next()? {
            page.push((row.get(0)?, read(row.get(1)?)?));
        }
        page.reverse();
        Ok(page)
    }

    /// Find the latest user prompt without loading the whole conversation.
    /// Notices also have the user role. Read bodies only until a prompt matches.
    pub fn last_prompt_at(&self, session: &str, is_prompt: impl Fn(&str) -> Result<bool>) -> Result<Option<String>> {
        let c = self.reader()?;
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
        let c = self.reader()?;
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
    fn fork_opens_each_transcript_once_and_syncs_before_commit() -> Result<()> {
        use crate::transcript::IO_COUNTS;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("healix.db");
        let db = Db::open(&path)?;
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('a','1','1'),('b','2','2')", [])?;
        let store = db.session_store();
        let payload = "x".repeat(128);
        db.tx(|c| {
            for i in 0..2000 {
                let body = format!(r#"{{"role":"user","text":"{i}-{payload}"}}"#);
                store.append(c, "a", "user", &body, "1")?;
            }
            Ok(())
        })?;
        IO_COUNTS.set([0; 3]);
        let start = std::time::Instant::now();
        let counts = db.tx(|c| {
            store.fork(c, "a", "b", i64::MAX)?;
            Ok(IO_COUNTS.get())
        })?;
        eprintln!("fork of 2000 messages including commit: {:?}, counts: {counts:?}", start.elapsed());
        assert_eq!(counts, [1, 1, 1]);
        db.exec("DELETE FROM sessions WHERE id='a'", [])?;
        db.clean_transcripts()?;
        drop(db);
        let copied = Db::open(&path)?.messages("b", false)?;
        assert_eq!(copied.len(), 2000);
        for (i, (_, body)) in copied.iter().enumerate() {
            assert_eq!(*body, format!(r#"{{"role":"user","text":"{i}-{payload}"}}"#));
        }
        Ok(())
    }

    #[test]
    fn a_failed_fork_keeps_committed_ranges_and_recovers_an_unfinished_tail() -> Result<()> {
        use crate::transcript::{IO_COUNTS, path};
        let dir = tempfile::tempdir()?;
        let database = dir.path().join("healix.db");
        let db = Db::open(&database)?;
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('a','1','1'),('b','2','2')", [])?;
        let store = db.session_store();
        let stream: String =
            db.with(|c| c.query_row("SELECT generation || '/b' FROM transcript_config", [], |r| r.get(0)))?;
        let file = path(&crate::hybrid::root(&database), &stream);
        let first = db.tx(|c| {
            store.append(c, "a", "user", "1", "1")?;
            store.append(c, "a", "assistant", "2", "2")?;
            store.append(c, "b", "user", "0", "0")
        })?;
        let committed = std::fs::read(&file)?;
        db.exec(
            "CREATE TEMP TRIGGER fail_copy BEFORE INSERT ON messages WHEN NEW.role='assistant'
             BEGIN SELECT RAISE(ABORT,'interrupted fork'); END",
            [],
        )?;
        IO_COUNTS.set([0; 3]);
        assert!(db.tx(|c| store.fork(c, "a", "b", i64::MAX)).is_err());
        assert_eq!(IO_COUNTS.get(), [1, 1, 0]);
        assert_eq!(db.messages("b", false)?, [(first, "0".to_owned())]);
        let high = db.count("SELECT committed FROM transcript_ends WHERE session_id='b'", [])?;
        assert_eq!(high as usize, committed.len());
        drop(db);
        // An interrupted write left one whole orphan and part of the second.
        let unfinished = std::fs::OpenOptions::new().write(true).open(&file)?;
        unfinished.set_len(unfinished.metadata()?.len() - 4)?;
        drop(unfinished);
        let db = Db::open(&database)?;
        db.tx(|c| db.session_store().fork(c, "a", "b", i64::MAX))?;
        let contents = std::fs::read(&file)?;
        assert!(contents.starts_with(&committed));
        let copied = db.messages("b", false)?;
        assert_eq!(copied.iter().map(|(_, body)| body.as_str()).collect::<Vec<_>>(), ["0", "1", "2"]);
        let high = db.count("SELECT committed FROM transcript_ends WHERE session_id='b'", [])?;
        assert_eq!(high as usize, contents.len());
        // Missing committed bytes cannot be treated as an unfinished append.
        std::fs::write(&file, &contents[..contents.len() - 1])?;
        assert!(db.tx(|c| db.session_store().fork(c, "a", "b", i64::MAX)).is_err());
        assert_eq!(std::fs::read(&file)?, contents[..contents.len() - 1]);
        Ok(())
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
