//! SQLite commits the reference, never a promise to write the bytes later.
//! A failed transaction may leave an unreferenced line. It is never replayed.
use crate::{Db, SessionStore, transcript};
use anyhow::{Context, Result, ensure};
use healix_core::{new_id, sha256_hex};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) const PREFIX: &str = "@jsonl1/";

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
    fn fork(&self, c: &Connection, from: &str, to: &str, end: i64) -> Result<()> {
        crate::session_store::fork_transcript(self, c, from, to, end, PREFIX)
    }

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
fn convert(
    c: &Connection,
    store: &Hybrid,
    mode: TranscriptMode,
    mut missing: Option<&mut BTreeMap<String, usize>>,
) -> Result<usize> {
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
            match store.load(&stream, &body) {
                Ok(body) => body,
                Err(error) => {
                    // Only the temporary backup may substitute a message. Do not
                    // impersonate a user or invent a tool call or its result.
                    let Some(counts) = missing.as_mut() else { return Err(error) };
                    *counts.entry(session).or_default() += 1;
                    c.execute("UPDATE messages SET role='assistant',short=NULL WHERE seq=?1", [seq])?;
                    serde_json::json!({
                        "role": "assistant",
                        "text": healix_core::i18n::screen().t("backup.unreadable_message")
                    })
                    .to_string()
                }
            }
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
        let n = self.tx(|c| convert(c, &store, mode, None))?;
        self.clean_transcripts()?;
        Ok(n)
    }

    pub(crate) fn verify_transcripts(&self) -> Result<()> {
        let c = self.reader()?;
        let mut stmt = c.prepare("SELECT session_id,body FROM messages WHERE body GLOB '@jsonl1/*'")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            self.store.decode(&c, &r.get::<_, String>(0)?, r.get(1)?)?;
        }
        Ok(())
    }

    pub(crate) fn expand_transcripts(&self, rows: &mut [serde_json::Value]) -> Result<()> {
        let c = self.reader()?;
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

    pub(super) fn pin_transcripts(&self) -> Result<Option<healix_platform::sys::FileLock>> {
        if self.path == Path::new(":memory:") {
            return Ok(None);
        }
        // Cleanup holds the exclusive pin for one file. Wait before
        // opening a snapshot, without holding a database connection.
        use std::time::{Duration, Instant};
        let path = self.path.with_file_name("transcript-cleanup.lock");
        let end = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(pin) = healix_platform::sys::FileLock::database(&path, true)? {
                return Ok(Some(pin));
            }
            let left = end.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), healix_core::i18n::Said::new("e.the_daemon_is_busy"));
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
    }

    // Delete only after the transaction retiring the references has committed.
    // Keep failures queued for the next prune, even across a process restart.
    pub fn clean_transcripts(&self) -> Result<()> {
        use healix_core::i18n::{Said, screen};
        use std::io::{ErrorKind, Write};

        // A session id may be reused between batches. Never separate the
        // reuse check from unlink, but release the writer after each file.
        let mut cursor = String::new();
        let dir = root(&self.path);
        loop {
            let mut warning = None;
            let more = self.transaction(crate::Class::Maintenance, |c| {
                let mut next =
                    c.prepare_cached("SELECT stream FROM transcript_cleanup WHERE stream>?1 ORDER BY stream LIMIT 1")?;
                let Some(stream) = next.query_row([&cursor], |r| r.get::<_, String>(0)).optional()? else {
                    return Ok(false);
                };
                // A backup holds a shared pin from snapshot to materialization.
                // Defer cleanup rather than waiting while holding the writer.
                let _exclusive = if self.path == Path::new(":memory:") {
                    None
                } else {
                    let Some(guard) = healix_platform::sys::FileLock::database(
                        &self.path.with_file_name("transcript-cleanup.lock"),
                        false,
                    )?
                    else {
                        return Ok(false);
                    };
                    Some(guard)
                };
                cursor = stream;
                let (id, session) = cursor.split_once('/').context("invalid stream identifier")?;
                let reused: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM transcript_config WHERE generation=?1)
                     AND EXISTS(SELECT 1 FROM sessions WHERE id=?2)",
                    params![id, session],
                    |r| r.get(0),
                )?;
                if !reused {
                    let file = transcript::path(&dir, &cursor);
                    let result = match dir.symlink_metadata() {
                        Ok(m) => {
                            // A substituted directory is unsafe for the entire queue.
                            ensure!(m.is_dir(), Said::new("e.transcript_directory"));
                            std::fs::remove_file(&file)
                        }
                        Err(e) => Err(e),
                    };
                    if let Err(e) = result
                        && e.kind() != ErrorKind::NotFound
                    {
                        warning = Some((file, e));
                        return Ok(true);
                    }
                }
                c.execute("DELETE FROM transcript_cleanup WHERE stream=?1", [&cursor])?;
                Ok(true)
            })?;
            if !more {
                return Ok(());
            }
            if let Some((file, e)) = warning {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let warning =
                    screen().tf("e.transcript_cleanup_deferred", &[("file", &name), ("error", &e.to_string())]);
                let _ = writeln!(std::io::stderr(), "{warning}");
            }
            std::thread::yield_now();
        }
    }
}

pub(crate) fn root(path: &Path) -> PathBuf {
    path.with_file_name("sessions")
}

// Work on the private temporary copy. Never publish a backup with external pointers.
pub(crate) fn portable(path: &Path, source: &Path, restore: bool) -> Result<BTreeMap<String, usize>> {
    let mut missing = BTreeMap::new();
    let mut copy = Connection::open(path)?;
    if copy.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 13 {
        return Ok(missing);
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
        convert(&tx, &Hybrid(root(source)), TranscriptMode::Inline, Some(&mut missing))?;
        if let Some(live) = live {
            tx.execute("INSERT INTO transcript_config VALUES(1,?1,?2)", params![new_id("stream"), live])?;
        }
    }
    tx.execute("DELETE FROM transcript_cleanup", [])?;
    tx.commit()?;
    Ok(missing)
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
    fn a_backup_waits_for_an_in_progress_cleanup_before_copying() -> Result<()> {
        use std::time::Duration;
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        append(&db)?;
        let dest = dir.path().join("copy.db");
        let busy =
            healix_platform::sys::FileLock::database(&db.path().with_file_name("transcript-cleanup.lock"), false)?
                .unwrap();
        let target = dest.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let copy = std::thread::spawn(move || {
            tx.send(()).unwrap();
            db.backup(&target)
        });
        rx.recv_timeout(Duration::from_secs(5))?;
        std::thread::sleep(Duration::from_millis(50));
        let early = copy.is_finished();
        drop(busy);
        copy.join().unwrap()?;
        assert!(!early, "backup did not wait for the cleanup pin");
        let saved = Connection::open(&dest)?;
        let body: String = saved.query_row("SELECT body FROM messages", [], |r| r.get(0))?;
        assert_eq!(body, BODY);
        Ok(())
    }

    #[test]
    fn backup_pin_defers_cleanup_until_external_messages_are_copied() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        append(&db)?;
        let retired = file(&db);
        let other = Db::open(db.path())?;
        let pin = db.pin_transcripts()?;
        other.retention(0, 0, 0)?;
        assert!(retired.exists());
        assert_eq!(other.count("SELECT count(*) FROM transcript_cleanup", [])?, 1);
        drop(pin);
        other.clean_transcripts()?;
        assert!(!retired.exists());
        Ok(())
    }

    #[test]
    fn cleanup_retries_failed_files_without_blocking_retention_or_later_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        append(&db)?;
        let retired = file(&db);
        // The first entry cannot be removed as a file, even with elevated rights.
        let blocked = transcript::path(&root(db.path()), "0/blocked");
        std::fs::create_dir(&blocked)?;
        db.exec("INSERT INTO transcript_cleanup VALUES('0/blocked')", [])?;
        let pruned = db.retention(0, 0, 0)?;
        assert_eq!(pruned["sessions"], 1);
        assert!(!retired.exists());
        assert!(blocked.is_dir());
        assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup", [])?, 1);
        drop(db);

        // Once the file can be removed, the next prune clears the durable queue.
        std::fs::remove_dir(&blocked)?;
        std::fs::write(&blocked, "retired")?;
        let db = Db::open(&dir.path().join("healix.db"))?;
        assert_eq!(db.retention(0, 0, 0)?["sessions"], 0);
        assert!(!blocked.exists());
        assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup", [])?, 0);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_never_follows_a_linked_transcript_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        append(&db)?;
        let original = root(db.path());
        let elsewhere = dir.path().join("elsewhere");
        let transcript = elsewhere.join(file(&db).file_name().unwrap());
        std::fs::rename(&original, &elsewhere)?;
        std::os::unix::fs::symlink(&elsewhere, &original)?;
        assert!(db.retention(0, 0, 0).is_err());
        assert!(transcript.is_file());
        assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup", [])?, 1);
        Ok(())
    }

    #[test]
    fn cleanup_preserves_a_reused_session_and_accepts_missing_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        let seq = append(&db)?;
        db.exec("INSERT INTO transcript_cleanup SELECT generation || '/a' FROM transcript_config", [])?;
        db.exec("INSERT INTO transcript_cleanup VALUES('0/missing')", [])?;
        db.clean_transcripts()?;
        assert_eq!(db.message(seq)?, BODY);
        assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup", [])?, 0);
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
    fn missing_session_does_not_block_backup_or_pre_migration_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        let missing = [append(&db)?, append(&db)?];
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('b','2000','2000')", [])?;
        let good = db.tx(|c| db.session_store().append(c, "b", "user", BODY, "2000"))?;
        let path = file(&db);
        std::fs::remove_file(&path)?;
        let backup = dir.path().join("copy.db");
        db.backup(&backup)?;
        let raw = dir.path().join("raw.db");
        db.with(|c| c.backup("main", &raw, None::<fn(rusqlite::backup::Progress)>))?;
        assert_eq!(portable(&raw, db.path(), false)?, BTreeMap::from([("a".into(), 2)]));
        let pre = dir.path().join("pre.bak");
        assert!(db.backup_of(&pre, Some(db.schema_version()?))?);
        for copy in [backup, pre] {
            let saved = Db::open(&copy)?;
            assert_eq!(saved.message(good)?, BODY);
            assert_eq!(saved.count("SELECT count(*) FROM messages WHERE body GLOB '@jsonl1/*'", [])?, 0);
            for seq in missing {
                let marker: serde_json::Value = serde_json::from_str(&saved.message(seq)?)?;
                assert_eq!(marker["role"], "assistant");
                assert_eq!(marker["text"], healix_core::i18n::screen().t("backup.unreadable_message"));
            }
        }
        assert!(!path.exists());
        assert!(db.messages("a", false).is_err());
        assert!(db.convert_transcripts(Inline).is_err());
        assert_eq!(db.message(good)?, BODY);
        Ok(())
    }

    #[test]
    fn backup_recovers_good_records_on_both_sides_of_a_bad_checksum() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path());
        let first = append(&db)?;
        let middle = append(&db)?;
        let last = append(&db)?;
        let mut bytes = std::fs::read(file(&db))?;
        let start = bytes.iter().position(|&b| b == b'\n').unwrap() + 1;
        let i = start + bytes[start..].windows(4).position(|s| s == b"user").unwrap();
        bytes[i] = b'X';
        std::fs::write(file(&db), &bytes)?;
        db.shorten_message("a", middle, BODY)?;
        let backup = dir.path().join("partial.db");
        db.backup(&backup)?;
        let restored = dir.path().join("restored.db");
        Db::restore(&restored, &backup)?;
        let saved = Db::open(&restored)?;
        assert_eq!(saved.message(first)?, BODY);
        assert_eq!(saved.message(last)?, BODY);
        let marker = saved.message(middle)?;
        assert_eq!(saved.messages("a", true)?[1].1, marker);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&marker)?["role"], "assistant");
        assert_eq!(saved.count("SELECT count(*) FROM messages WHERE role='assistant'", [])?, 1);
        assert!(db.message(middle).is_err());
        assert!(db.convert_transcripts(Inline).is_err());
        assert_eq!(std::fs::read(file(&db))?, bytes);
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
        let partial = dir.path().join("partial.db");
        db.backup(&partial)?;
        let saved = Db::open(&partial)?;
        let marker: serde_json::Value = serde_json::from_str(&saved.message(seq)?)?;
        assert_eq!(marker["role"], "assistant");
        assert_eq!(marker["text"], healix_core::i18n::screen().t("backup.unreadable_message"));
        assert_eq!(std::fs::read(file(&db))?, b"broken");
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
