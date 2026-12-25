//! SQLite commits the reference, never a promise to write the bytes later.
//! A failed transaction may leave an unreferenced line. It is never replayed.
use crate::{Db, SessionStore, transcript};
use anyhow::{Context, Result, ensure};
use healix_core::{new_id, sha256_hex};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

const PREFIX: &str = "@jsonl1/";

pub(crate) struct Hybrid(pub PathBuf);

fn generation(c: &Connection) -> Result<String> {
    Ok(c.query_row("SELECT generation FROM transcript_config", [], |r| r.get(0))?)
}

impl Hybrid {
    fn write(&self, c: &Connection, id: &str, session: &str, body: &str) -> Result<String> {
        let end = c
            .query_row("SELECT committed FROM transcript_ends WHERE session_id=?1", [session], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let (offset, len) = transcript::append_after(&self.0, &format!("{id}/{session}"), body, end)?;
        c.execute("INSERT OR REPLACE INTO transcript_ends VALUES(?1,?2)", params![session, offset + len])?;
        Ok(format!("{PREFIX}{offset}/{len}/{}", sha256_hex(body)))
    }

    fn load(&self, stream: &str, reference: &str) -> Result<String> {
        Self::read_reference(&mut transcript::Reader::open(&self.0, stream)?, reference)
    }

    fn read_reference(reader: &mut transcript::Reader, reference: &str) -> Result<String> {
        let mut parts = reference.strip_prefix(PREFIX).context("unknown transcript format")?.split('/');
        let offset = parts.next().context("missing offset")?.parse()?;
        let len = parts.next().context("missing length")?.parse()?;
        let body = reader.read(offset, len)?;
        ensure!(parts.next() == Some(sha256_hex(&body).as_str()) && parts.next().is_none(), "wrong transcript record");
        Ok(body)
    }
}

impl SessionStore for Hybrid {
    fn encode(&self, c: &Connection, session: &str, body: &str) -> Result<String> {
        let id: Option<String> =
            c.query_row("SELECT generation FROM transcript_config WHERE live=1", [], |r| r.get(0)).optional()?;
        match id {
            Some(id) => {
                ensure!(!c.is_autocommit(), "transcript write outside transaction");
                self.write(c, id.as_str(), session, body)
            }
            None => Ok(body.to_owned()),
        }
    }

    fn reader<'a>(&'a self, c: &'a Connection, session: &'a str) -> Box<dyn FnMut(String) -> Result<String> + 'a> {
        let mut file = None;
        Box::new(move |stored| {
            if !stored.starts_with(PREFIX) {
                return Ok(stored);
            }
            let reader = match &mut file {
                Some(reader) => reader,
                None => file.insert(transcript::Reader::open(&self.0, &format!("{}/{session}", generation(c)?))?),
            };
            Self::read_reference(reader, &stored)
        })
    }

    fn decode(&self, c: &Connection, session: &str, stored: String) -> Result<String> {
        if !stored.starts_with(PREFIX) {
            return Ok(stored);
        }
        self.load(&format!("{}/{session}", generation(c)?), &stored)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TranscriptMode {
    Compacted,
    Files,
    Inline,
}

// Walk in key order with bounded memory, including rewound branches. Never
// mutate an open result set. A failed conversion rolls the whole index back.
fn convert(c: &Connection, store: &Hybrid, mode: TranscriptMode) -> Result<usize> {
    let existing: Option<(String, bool)> =
        c.query_row("SELECT generation,live FROM transcript_config", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let existing_live = existing.as_ref().is_some_and(|(_, live)| *live);
    let id = match existing {
        None if mode == TranscriptMode::Inline => return Ok(0),
        None => new_id("stream"),
        Some((id, _)) => id,
    };
    let mut n = 0;
    let mut seq = 0i64;
    let mut next = c.prepare(
        "SELECT seq,session_id,body FROM messages WHERE seq>?1 AND (?2 OR active=0)
         AND (body GLOB '@jsonl1/*')=?3 ORDER BY seq LIMIT 1",
    )?;
    let mut replace = c.prepare("UPDATE messages SET body=?1 WHERE seq=?2")?;
    while let Some((key, session, body)) = next
        .query_row(params![seq, mode != TranscriptMode::Compacted, mode == TranscriptMode::Inline], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })
        .optional()?
    {
        seq = key;
        let stream = format!("{id}/{session}");
        let value = if mode == TranscriptMode::Inline {
            store.load(&stream, &body)?
        } else {
            let reference = store.write(c, &id, &session, &body)?;
            ensure!(store.load(&stream, &reference)? == body, "transcript verification failed");
            reference
        };
        replace.execute(params![value, seq])?;
        n += 1;
    }
    if mode == TranscriptMode::Inline {
        c.execute("INSERT OR IGNORE INTO transcript_cleanup SELECT ?1 || '/' || id FROM sessions", [&id])?;
        c.execute("DELETE FROM transcript_ends", [])?;
        c.execute("DELETE FROM transcript_config", [])?;
    } else {
        c.execute(
            "INSERT OR REPLACE INTO transcript_config VALUES(1,?1,?2)",
            params![id, mode == TranscriptMode::Files || existing_live],
        )?;
    }
    Ok(n)
}

impl Db {
    pub fn convert_transcripts(&self, mode: TranscriptMode) -> Result<usize> {
        ensure!(self.path != Path::new(":memory:"), "transcripts need a database path");
        let store = Hybrid(root(&self.path));
        if mode != TranscriptMode::Inline {
            self.exec("INSERT OR IGNORE INTO transcript_config VALUES(1,?1,0)", [new_id("stream")])?;
        }
        let n = self.tx(|c| convert(c, &store, mode))?;
        self.clean_transcripts()?;
        Ok(n)
    }

    pub(crate) fn verify_transcripts(&self) -> Result<()> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT session_id,body FROM messages WHERE body GLOB '@jsonl1/*'")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            self.store.decode(&c, &r.get::<_, String>(0)?, r.get(1)?)?;
        }
        Ok(())
    }

    pub(crate) fn expand_transcripts(&self, rows: &mut [serde_json::Value]) -> Result<()> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        for row in rows {
            if let Some(stored) = row["body"].as_str().filter(|s| s.starts_with(PREFIX)) {
                row["body"] = self
                    .store
                    .decode(&c, row["session_id"].as_str().context("missing session")?, stored.into())?
                    .into();
            }
        }
        Ok(())
    }

    // Delete only after the transaction retiring the references has committed.
    // Keep failures queued for the next prune, even across a process restart.
    pub fn clean_transcripts(&self) -> Result<()> {
        self.tx(|c| {
            let mut next = c.prepare("SELECT stream FROM transcript_cleanup LIMIT 1")?;
            let current =
                c.query_row("SELECT generation FROM transcript_config", [], |r| r.get::<_, String>(0)).optional()?;
            let dir = root(&self.path);
            while let Some(stream) = next.query_row([], |r| r.get::<_, String>(0)).optional()? {
                let (id, session) = stream.split_once('/').context("invalid stream identifier")?;
                let reused = current.as_deref() == Some(id)
                    && c.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)", [session], |r| {
                        r.get::<_, bool>(0)
                    })?;
                if !reused {
                    if let Ok(m) = dir.symlink_metadata() {
                        ensure!(m.is_dir(), "invalid transcript directory");
                    }
                    match std::fs::remove_file(transcript::path(&dir, &stream)) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                        _ => {}
                    }
                }
                c.execute("DELETE FROM transcript_cleanup WHERE stream=?1", [&stream])?;
            }
            Ok(())
        })
    }
}

pub(crate) fn root(path: &Path) -> PathBuf {
    path.with_file_name("sessions")
}

// Work on the private temporary copy. Never publish a backup with external pointers.
pub(crate) fn portable(path: &Path, source: &Path, restore: bool) -> Result<()> {
    let mut copy = Connection::open(path)?;
    if copy.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 13 {
        return Ok(());
    }
    let tx = copy.transaction()?;
    if restore {
        ensure!(
            !tx.query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE body GLOB '@jsonl1/*')", [], |r| r
                .get::<_, bool>(0))?,
            "use a portable data backup"
        );
        tx.execute("UPDATE transcript_config SET generation=?1", [new_id("stream")])?;
    } else {
        let live: Option<bool> = tx.query_row("SELECT live FROM transcript_config", [], |r| r.get(0)).optional()?;
        convert(&tx, &Hybrid(root(source)), TranscriptMode::Inline)?;
        if let Some(live) = live {
            tx.execute("INSERT INTO transcript_config VALUES(1,?1,?2)", params![new_id("stream"), live])?;
        }
    }
    tx.execute("DELETE FROM transcript_cleanup", [])?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptMode::*;

    const BODY: &str = r#"{"role":"user","text":"안녕"}"#;

    fn open(dir: &Path) -> Db {
        let db = Db::open(&dir.join("healix.db")).unwrap();
        db.exec("INSERT OR IGNORE INTO sessions(id,created_at,updated_at) VALUES('a','2000','2000')", []).unwrap();
        db
    }

    fn append(db: &Db) -> Result<i64> {
        db.tx(|c| db.session_store().append(c, "a", "user", BODY, "2000"))
    }

    fn file(db: &Db) -> PathBuf {
        let id = db.tx(generation).unwrap();
        transcript::path(&root(db.path()), &format!("{id}/a"))
    }

    #[test]
    fn files_are_default_and_rollback_does_not_replay_uncommitted_lines() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        let first = append(&db)?;
        assert!(file(&db).exists());
        assert_eq!(db.count("SELECT count(*) FROM messages WHERE body LIKE '%안녕%'", [])?, 0);
        let failed: Result<()> = db.tx(|c| {
            db.session_store().append(c, "a", "user", "{}", "2000")?;
            anyhow::bail!("simulated rollback")
        });
        assert!(failed.is_err());
        drop(db);
        let db = open(dir.path());
        let second = append(&db)?;
        assert_eq!(db.messages("a", false)?, vec![(first, BODY.into()), (second, BODY.into())]);
        assert_eq!(db.export()?["messages"][0]["body"], BODY);
        let path = file(&db);
        db.retention(0, 0, 0)?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn staged_conversion_and_rollback_keep_visibility_and_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        db.convert_transcripts(Inline)?;
        let first = append(&db)?;
        db.exec("UPDATE messages SET active=0", [])?;
        let second = append(&db)?;
        let third = append(&db)?;
        db.exec("UPDATE messages SET rewound='now' WHERE seq=?1", [third])?;
        assert_eq!(db.convert_transcripts(Compacted)?, 1);
        assert_eq!(db.convert_transcripts(Compacted)?, 0);
        assert_eq!(db.convert_transcripts(Files)?, 2);
        assert_eq!(db.messages("a", true)?, vec![(second, BODY.into())]);
        assert_eq!(db.messages("a", false)?, vec![(first, BODY.into()), (second, BODY.into())]);
        let path = file(&db);
        assert_eq!(db.convert_transcripts(Inline)?, 3);
        assert!(!path.exists());
        assert_eq!(db.message(third)?, BODY);
        append(&open(dir.path()))?;
        assert_eq!(db.count("SELECT count(*) FROM messages WHERE body=?1", [BODY])?, 4);
        Ok(())
    }

    #[test]
    fn portable_backup_survives_missing_transcripts_and_corruption_fails_closed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        let seq = append(&db)?;
        let backup = dir.path().join("copy.db");
        db.backup(&backup)?;
        std::fs::write(file(&db), b"broken")?;
        assert!(append(&db).is_err());
        assert!(!db.integrity()?.is_empty());
        assert!(db.convert_transcripts(Inline).is_err());
        assert!(db.backup(&backup).is_err());
        assert!(db.message(seq).is_err());
        drop(db);
        Db::restore(&dir.path().join("healix.db"), &backup)?;
        let restored = open(dir.path());
        assert_eq!(restored.message(seq)?, BODY);
        append(&restored)?;
        assert!(file(&restored).exists());
        Ok(())
    }

    #[test]
    fn concurrent_connections_serialize_session_appends() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        let other = open(dir.path());
        let writer = std::thread::spawn(move || {
            for _ in 0..10 {
                append(&other).unwrap();
            }
        });
        for _ in 0..10 {
            append(&db)?;
        }
        writer.join().unwrap();
        assert_eq!(db.messages("a", true)?.len(), 20);
        Ok(())
    }
}
