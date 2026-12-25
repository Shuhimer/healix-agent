//! Append-only session transcripts. A SQLite immediate transaction serializes
//! writers. Commit the returned byte range only after append succeeds. A
//! rollback may leave a complete, unreferenced line, never reused as a record.
use anyhow::{Context, Result, ensure};
use healix_core::sha256_hex;
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[cfg(test)]
thread_local! {
    // Reader opens, writer opens and file syncs on the calling test thread.
    pub(crate) static IO_COUNTS: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) };
}

#[cfg(test)]
fn count(index: usize) {
    let mut counts = IO_COUNTS.get();
    counts[index] += 1;
    IO_COUNTS.set(counts);
}

/// One filesystem-safe name even for imported identifiers.
pub fn path(root: &Path, session: &str) -> PathBuf {
    root.join(format!("{}.jsonl", sha256_hex(session)))
}

fn open(root: &Path, session: &str, append: bool) -> Result<File> {
    ensure!(!session.is_empty(), "missing session identifier");
    #[cfg(test)]
    count(usize::from(append));
    let p = path(root, session);
    healix_platform::sys::private_log(root, p.file_name().context("transcript filename")?, append)
        .with_context(|| format!("opening transcript {}", p.display()))
}

fn prefix(session: &str) -> Result<String> {
    Ok(format!("{{\"session\":{},", serde_json::to_string(session)?))
}

// Keep the original JSON verbatim, including whitespace, key order and escapes.
// The wrapper also escapes any embedded newlines in pretty-printed JSON.
fn record(session: &str, offset: i64, body: &str) -> Result<String> {
    serde_json::from_str::<Value>(body).context("invalid message JSON")?;
    let data = format!("{}\"offset\":{offset},\"body\":{}", prefix(session)?, serde_json::to_string(body)?);
    Ok(format!("{data},\"sha256\":\"{}\"}}\n", sha256_hex(&data)))
}

/// Only an unterminated tail can belong to an interrupted append. The normal
/// case inspects one byte at EOF, regardless of the size of the conversation.
fn end(file: &mut File) -> Result<u64> {
    let mut pos = file.metadata()?.len();
    if pos == 0 {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(pos - 1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(pos);
    }
    let mut buf = [0; 8192];
    while pos > 0 {
        let n = pos.min(buf.len() as u64) as usize;
        pos -= n as u64;
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut buf[..n])?;
        if let Some(i) = buf[..n].iter().rposition(|b| *b == b'\n') {
            return Ok(pos + i as u64 + 1);
        }
    }
    Ok(0)
}

/// Append and sync a single record. The range includes the terminating LF.
pub fn append(root: &Path, session: &str, body: &str) -> Result<(i64, i64)> {
    append_after(root, session, body, 0)
}

pub(crate) fn append_after(root: &Path, session: &str, body: &str, committed: i64) -> Result<(i64, i64)> {
    let mut writer = Writer::open(root, session, committed)?;
    let range = writer.append(body)?;
    writer.finish()?;
    Ok(range)
}

/// One destination stream for a single SQLite write transaction. Ranges
/// returned by append are provisional until finish succeeds.
pub(crate) struct Writer {
    file: File,
    session: String,
    position: i64,
}

impl Writer {
    pub(crate) fn open(root: &Path, session: &str, committed: i64) -> Result<Self> {
        let mut file = open(root, session, true)?;
        let offset = end(&mut file)?;
        ensure!(offset >= u64::try_from(committed)?, "transcript truncated below committed range");
        if offset > 0 {
            let expected = prefix(session)?;
            let mut head = vec![0; expected.len()];
            file.rewind()?;
            file.read_exact(&mut head)?;
            ensure!(head == expected.as_bytes(), "transcript session mismatch");
        }
        if offset < file.metadata()?.len() {
            file.set_len(offset)?;
        }
        file.seek(SeekFrom::Start(offset))?;
        Ok(Self { file, session: session.into(), position: i64::try_from(offset)? })
    }

    pub(crate) fn append(&mut self, body: &str) -> Result<(i64, i64)> {
        let offset = self.position;
        let line = record(&self.session, offset, body)?;
        let length = i64::try_from(line.len())?;
        let next = offset.checked_add(length).context("transcript too large")?;
        self.file.write_all(line.as_bytes())?;
        self.position = next;
        Ok((offset, length))
    }

    pub(crate) fn finish(self) -> Result<i64> {
        self.file.sync_all()?;
        #[cfg(test)]
        count(2);
        Ok(self.position)
    }
}

/// Verify the indexed range, identity and checksum and return the exact JSON.
/// The index is authoritative. Neither a missing file nor a short read is EOF.
pub fn read(root: &Path, session: &str, offset: i64, length: i64) -> Result<String> {
    Reader::open(root, session)?.read(offset, length)
}

pub(crate) struct Reader {
    file: File,
    size: u64,
    prefix: String,
}

impl Reader {
    pub(crate) fn open(root: &Path, session: &str) -> Result<Self> {
        let file = open(root, session, false)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size, prefix: prefix(session)? })
    }

    pub(crate) fn read(&mut self, offset: i64, length: i64) -> Result<String> {
        ensure!(offset >= 0 && length > 0, "invalid transcript range");
        let limit = offset.checked_add(length).context("transcript range overflow")?;
        ensure!(limit as u64 <= self.size, "short transcript");
        self.file.seek(SeekFrom::Start(offset as u64))?;
        let mut line = String::new();
        (&mut self.file).take(length as u64).read_to_string(&mut line)?;
        ensure!(line.len() as i64 == length && line.ends_with('\n'), "incomplete transcript record");
        // Verify the original bytes before decoding the string. Avoid parsing and
        // serializing a second copy of each message when displaying history.
        let (data, tail) = line.rsplit_once(r#","sha256":""#).context("missing checksum")?;
        ensure!(tail == format!("{}\"}}\n", sha256_hex(data)), "transcript checksum mismatch");
        let header = format!(r#"{}"offset":{offset},"body":"#, self.prefix);
        let value = data.strip_prefix(&header).context("transcript identity mismatch")?;
        Ok(serde_json::from_str(value)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn indexed_records_survive_reopen_and_preserve_exact_json() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("sessions");
        let session = "../한글\\CON:\n";
        let p = path(&root, session);
        assert_eq!(p.parent(), Some(root.as_path()));
        assert_ne!(p, path(&root, "../한글\\con:\n"));
        let first = "{\n  \"한글\": \"안녕\\n!\", \"b\": 1\n} ";
        let second = r#"{"role":"tool","content":"ok"}"#;
        let (a, n) = append(&root, session, first)?;
        let (b, m) = append(&root, session, second)?;
        assert_eq!((a, b), (0, n));
        assert_eq!(read(&root, session, a, n)?, first);
        assert_eq!(read(&root, session, b, m)?, second);
        assert!(append(&root, session, "{").is_err());
        let file = fs::read_to_string(&p)?;
        assert_eq!(file.len() as i64, n + m);
        assert_eq!(file.lines().count(), 2);
        for line in file.lines() {
            assert_eq!(serde_json::from_str::<Value>(line)?["session"], session);
        }
        Ok(())
    }

    #[test]
    fn recovery_discards_only_an_unterminated_tail() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let p = path(root, "s");
        let (_, n) = append(root, "s", "1")?;
        // A complete orphan after rollback stays in place. An interrupted
        // write spanning several blocks may end inside a UTF-8 character.
        let (_, m) = append(root, "s", "2")?;
        fs::OpenOptions::new().append(true).open(&p)?.write_all(&vec![0xf0; 20000])?;
        let (c, k) = append(root, "s", "3")?;
        assert_eq!(c, n + m);
        assert_eq!(read(root, "s", 0, n)?, "1");
        assert_eq!(read(root, "s", n, m)?, "2");
        assert_eq!(read(root, "s", c, k)?, "3");
        assert_eq!(fs::metadata(p)?.len(), (c + k) as u64);
        Ok(())
    }

    #[test]
    fn wrong_identity_corruption_and_invalid_ranges_are_errors() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let p = path(root, "s");
        let (_, n) = append(root, "s", "1")?;
        let (_, m) = append(root, "s", "2")?;
        for (offset, length) in [(-1, n), (0, -1), (0, 0), (0, n - 1), (0, n + m), (n, m + 1), (n, i64::MAX)] {
            assert!(read(root, "s", offset, length).is_err());
        }
        let other = path(root, "other");
        fs::copy(&p, &other)?;
        assert!(read(root, "other", 0, n).is_err());
        assert!(append(root, "other", "3").is_err());
        let bytes = fs::read(&p)?;
        fs::write(&p, [&bytes[..n as usize], &bytes[..n as usize]].concat())?;
        assert!(read(root, "s", n, n).is_err());
        let text = String::from_utf8(bytes)?.replace("\"body\":\"1\"", "\"body\":\"9\"");
        fs::write(&p, text)?;
        assert!(read(root, "s", 0, n).is_err());
        assert_eq!(read(root, "s", n, m)?, "2");
        Ok(())
    }
}
