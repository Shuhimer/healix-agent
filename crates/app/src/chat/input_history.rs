//! Local prompt recall, independent of the conversation transcript.
use super::copy;
use crate::connect::App;
use anyhow::Result;
use healix_core::config::{HistoryScope, InputHistory};
use healix_platform::sys::private_log;
use healix_tui::editor::{Attached, Text};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

const ROWS: usize = 1000;
const BYTES: usize = 4 * 1024 * 1024;

fn limit(c: &InputHistory) -> usize {
    if c.scope == HistoryScope::Off { 0 } else { c.retain_entries.unwrap_or(ROWS).min(ROWS) }
}

fn excluded(c: &InputHistory, s: &str) -> bool {
    c.exclude_prefixes.iter().any(|p| s.starts_with(p))
}

// Read one extra byte to recognize the first whole line of a partial file.
fn tail(file: &mut File) -> Result<Vec<u8>> {
    let len = file.metadata()?.len();
    let start = len.saturating_sub(BYTES as u64 + 1);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.take(len - start).read_to_end(&mut buf)?;
    if len > BYTES as u64 {
        let cut = buf.iter().position(|&b| b == b'\n').map_or(buf.len(), |i| i + 1);
        buf.drain(..cut);
    }
    Ok(buf)
}

fn recent(buf: &[u8], n: usize) -> impl Iterator<Item = &[u8]> {
    buf.strip_suffix(b"\n").unwrap_or(buf).rsplit(|&b| b == b'\n').take(n).filter(|l| !l.is_empty())
}

pub(crate) fn load(app: &App, session: &str) -> Result<(Vec<Text>, usize)> {
    let c = &app.config.execution.input_history;
    let mut out = Vec::new();
    if limit(c) == 0 || !app.paths.history().try_exists()? {
        return Ok((out, 0));
    }
    let mut file = private_log(&app.paths.data_dir, "history.txt".as_ref(), false)?;
    let buf = tail(&mut file)?;
    let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let mut bad = usize::from(end != buf.len());
    for line in recent(&buf[..end], limit(c)) {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            bad += 1;
            continue;
        };
        if v.as_str().or_else(|| v["text"].as_str()).is_none() {
            bad += 1;
            continue;
        }
        if (c.scope == HistoryScope::Session || v["private"] == true) && v["session"] != session {
            continue;
        }
        if let Some(t) = copy::from_value(v, session)
            && !excluded(c, &t.text)
        {
            out.push(t)
        }
    }
    out.reverse();
    Ok((out, bad))
}

// Lock a stable sibling so replacement cannot strand another writer on an
// unlinked inode. Contention must never indefinitely hold up a prompt.
fn writer(app: &App) -> Result<File> {
    // Serialize first opens within one client. Other processes still
    // coordinate through the file lock, including after replacement.
    static OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let start = Instant::now();
    let budget = Duration::from_secs(1);
    let mut file = {
        use std::sync::TryLockError;
        let _opening = loop {
            match OPEN.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) if start.elapsed() < budget => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into()),
            }
        };
        private_log(&app.paths.data_dir, "history.lock".as_ref(), true)?
    };
    loop {
        match file.try_lock() {
            Ok(()) => {
                // Avoid syncing the directory again on every open of an empty log.
                if file.metadata()?.len() == 0 {
                    file.write_all(b"1")?;
                }
                return Ok(file);
            }
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < budget => {
                std::thread::sleep(Duration::from_millis(2))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

pub(super) fn save(app: &App, session: &str, s: &str, with: &[Attached]) -> Result<()> {
    let c = &app.config.execution.input_history;
    if limit(c) == 0 || excluded(c, s) {
        return Ok(());
    }
    let text = healix_core::redact::redact(s);
    let mut line = copy::to_line(&text, session, with);
    if c.scope == HistoryScope::Session {
        let mut v: Value = serde_json::from_str(&line)?;
        if v.is_string() {
            v = json!({"session":session,"text":text});
        }
        v["private"] = json!(true);
        line = v.to_string();
    }
    line.push('\n');
    if line.len() > BYTES {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData).into());
    }
    let _lock = writer(app)?;
    let mut file = private_log(&app.paths.data_dir, "history.txt".as_ref(), true)?;
    if c.retain_entries.is_some() {
        let buf = tail(&mut file)?;
        let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let mut left = BYTES - line.len();
        let keep: Vec<_> = recent(&buf[..end], limit(c) - 1)
            .take_while(|l| {
                if l.len() >= left {
                    return false;
                }
                left -= l.len() + 1;
                true
            })
            .collect();
        drop(file);
        let mut tmp = tempfile::NamedTempFile::new_in(&app.paths.data_dir)?;
        for old in keep.into_iter().rev() {
            tmp.write_all(old)?;
            tmp.write_all(b"\n")?;
        }
        tmp.write_all(line.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(app.paths.history())?;
    } else {
        let len = file.seek(SeekFrom::End(0))?;
        if len > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.insert_str(0, "!\n");
            }
        }
        file.write_all(line.as_bytes())?;
    }
    Ok(())
}

// Recall is optional. Admit work without waiting for another terminal's
// history lock. One bounded FIFO per chat preserves order across replacements.
pub(super) struct Recall {
    prior: std::sync::Mutex<std::sync::mpsc::Receiver<Vec<Text>>>,
    queue: std::sync::mpsc::SyncSender<(String, Vec<Attached>)>,
    worker: tokio::task::JoinHandle<()>,
}

impl Recall {
    pub(super) fn start(
        app: &App,
        session: &str,
        tx: tokio::sync::mpsc::UnboundedSender<super::Msg>,
        load_prior: bool,
    ) -> Self {
        let (send, prior) = std::sync::mpsc::channel();
        let (queue, rx) = std::sync::mpsc::sync_channel::<(String, Vec<Attached>)>(8);
        let app = app.clone();
        let session = session.to_owned();
        let worker = tokio::task::spawn_blocking(move || {
            if load_prior {
                let _ = send.send(copy::history(&app, &session));
            }
            drop(send);
            let mut warned = false;
            for (s, with) in rx {
                if save(&app, &session, &s, &with).is_err() && !warned {
                    let _ = tx.send(super::Msg::HistoryWarning);
                    warned = true;
                }
            }
        });
        Self { prior: std::sync::Mutex::new(prior), queue, worker }
    }

    pub(super) fn load(&mut self) -> Vec<Text> {
        self.prior.get_mut().unwrap_or_else(|e| e.into_inner()).recv().unwrap_or_default()
    }

    pub(super) fn enqueue(&self, s: &str, with: &[Attached]) -> bool {
        s.len() <= BYTES && self.queue.try_send((s.to_owned(), with.to_vec())).is_ok()
    }

    pub(super) async fn finish(self) {
        drop(self.queue);
        let _ = self.worker.await;
    }
}
