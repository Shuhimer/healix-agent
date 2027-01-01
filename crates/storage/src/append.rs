//! The writer protects the append itself, including tail repair, so an older
//! process still sees the same locking protocol. Only the final transaction
//! may publish a reference. The potentially slow sync runs between them.
use crate::{Db, hybrid, transcript};
use anyhow::{Result, ensure};
use healix_core::sha256_hex;
use rusqlite::{Connection, OptionalExtension, params};

// Check both when staging and publishing. Even a late hook must not
// recreate a missing file or commit a message after isolation.
fn writable(c: &Connection, session: &str) -> Result<()> {
    let isolated: bool = c
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM kv WHERE key='session.quarantine.'||?1)")?
        .query_row([session], |r| r.get(0))?;
    ensure!(!isolated, healix_core::i18n::Said::new("e.session_quarantined"));
    Ok(())
}

fn stream(c: &Connection, session: &str) -> Result<Option<(String, String)>> {
    Ok(c.query_row(
        "SELECT generation,created_at FROM transcript_config,sessions WHERE live=1 AND sessions.id=?1",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?)
}

fn lease(c: &Connection, session: &str) -> Result<Option<String>> {
    let held = c
        .query_row("SELECT owner,expires_at FROM locks WHERE resource=?1", [format!("session:{session}")], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?;
    match held {
        Some((owner, end)) if end > healix_core::now() => Ok(Some(owner)),
        _ => Ok(None),
    }
}

impl Db {
    /// Run the admission decision and optional insert atomically. The callback
    /// is invoked at most once and must not re-enter this database.
    pub fn message_tx<T>(
        &self,
        session: &str,
        body: &str,
        f: impl FnOnce(&Connection, &mut dyn FnMut(&str, &str) -> Result<i64>) -> Result<T>,
    ) -> Result<T> {
        self.message_tx_with(session, body, transcript::Writer::finish, f)
    }

    fn message_tx_with<T>(
        &self,
        session: &str,
        body: &str,
        sync: impl FnOnce(transcript::Writer) -> Result<i64>,
        f: impl FnOnce(&Connection, &mut dyn FnMut(&str, &str) -> Result<i64>) -> Result<T>,
    ) -> Result<T> {
        let dir = hybrid::root(self.path());
        let staged = if self.path() == std::path::Path::new(":memory:") {
            None
        } else {
            self.tx(|c| {
                writable(c, session)?;
                let Some(identity) = stream(c, session)? else { return Ok(None) };
                let stream_id = format!("{}/{session}", identity.0);
                let end = c
                    .query_row("SELECT committed FROM transcript_ends WHERE session_id=?1", [session], |r| r.get(0))
                    .optional()?
                    .unwrap_or(0);
                let mut writer = transcript::Writer::open(&dir, &stream_id, end)?;
                let (offset, len) = writer.append(body)?;
                Ok(Some((identity, stream_id, writer, offset, len, lease(c, session)?)))
            })?
        };
        let prepared = match staged {
            Some((identity, key, writer, offset, len, owner)) => {
                let end = sync(writer)?;
                let reference = format!("{}{offset}/{len}/{}", hybrid::PREFIX, sha256_hex(body));
                Some((identity, key, offset, len, end, reference, owner))
            }
            None => None,
        };
        self.tx(|c| {
            writable(c, session)?;
            let mut used = false;
            f(c, &mut |role, at| {
                ensure!(!used, "message already inserted");
                used = true;
                let Some((identity, key, offset, len, end, reference, owner)) = &prepared else {
                    return self.session_store().append(c, session, role, body, at);
                };
                // A cleanup or conversion may have retired the stream while
                // we were syncing. Never publish bytes from a stale handle.
                ensure!(lease(c, session)?.as_ref() == owner.as_ref(), "session ownership changed during append");
                ensure!(stream(c, session)?.as_ref() == Some(identity), "transcript changed during append");
                ensure!(transcript::read(&dir, key, *offset, *len)? == body, "transcript changed during append");
                c.execute(
                    "INSERT INTO transcript_ends VALUES(?1,?2)
                    ON CONFLICT(session_id) DO UPDATE SET committed=max(committed,excluded.committed)",
                    params![session, end],
                )?;
                c.execute(
                    "INSERT INTO messages(session_id,role,body,created_at)
                    VALUES(?1,?2,?3,?4)",
                    params![session, role, reference, at],
                )?;
                Ok(c.last_insert_rowid())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_releases_both_writer_locks_and_never_publishes_early() -> Result<()> {
        let d = tempfile::tempdir()?;
        let db = Db::open(&d.path().join("db"))?;
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('a','1','1')", [])?;
        let other = Db::open(db.path())?;
        other.with(|c| c.busy_timeout(std::time::Duration::from_millis(100)))?;
        assert!(
            db.message_tx_with(
                "a",
                "{}",
                |w| {
                    let end = w.finish()?;
                    assert!(other.lock("session:a", "another", std::time::Duration::from_secs(60))?);
                    Ok(end)
                },
                |_, put| put("user", "0")
            )
            .is_err()
        );
        other.unlock("session:a", "another")?;
        let seq = db.message_tx_with(
            "a",
            "{}",
            |w| {
                other.set("progress", "yes")?;
                assert!(db.messages("a", false)?.is_empty());
                other.message_tx("a", "{\"n\":2}", |_, put| put("user", "2"))?;
                w.finish()
            },
            |_, put| put("user", "3"),
        )?;
        assert_eq!(db.message(seq)?, "{}");
        assert_eq!(db.messages("a", false)?.len(), 2);
        assert!(
            db.message_tx_with("a", "{}", |_| anyhow::bail!("sync failed"), |_, _| -> Result<()> { panic!() }).is_err()
        );
        assert!(
            db.message_tx("a", "{}", |_, put| -> Result<()> {
                put("user", "4")?;
                anyhow::bail!("rollback")
            })
            .is_err()
        );
        assert_eq!(db.messages("a", false)?.len(), 2);
        assert!(
            db.message_tx_with(
                "a",
                "{}",
                |w| {
                    let end = w.finish()?;
                    other.exec("UPDATE transcript_config SET generation='new'", [])?;
                    Ok(end)
                },
                |_, put| put("user", "5")
            )
            .is_err()
        );
        assert_eq!(db.count("SELECT count(*) FROM messages", [])?, 2);
        Ok(())
    }
}
