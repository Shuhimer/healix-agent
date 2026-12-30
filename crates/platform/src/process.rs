//! Long-running background processes started by the agent.
use crate::exec::{ExecSpec, whole};
use anyhow::{Result, bail};
use healix_core::i18n::Said;
use healix_core::text;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

const BUFFER: usize = 1024 * 1024;
const KEEP_FINISHED: usize = 32;

#[derive(Debug, Clone, Serialize)]
pub struct ProcessInfo {
    pub id: String,
    pub command: String,
    /// Session that started it.
    pub owner: String,
    pub pid: u32,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub runtime_secs: u64,
    /// Total bytes produced so far; pass as `since` to read only newer output.
    pub output_bytes: u64,
}

#[derive(Default)]
struct Output {
    buf: VecDeque<u8>,
    total: u64,
    // Public offsets count original bytes in publication order. Never expose
    // a prefix while the rest of that record is pending on either pipe.
    published: u64,
    discarded: u64,
    retained: usize,
    records: VecDeque<(u64, String, bool)>,
}

impl Output {
    fn append(&mut self, bytes: &[u8], batch: Option<(usize, String, bool)>) {
        self.total += bytes.len() as u64;
        self.buf.extend(bytes);
        self.buf.drain(..self.buf.len().saturating_sub(BUFFER));
        if let Some((size, text, partial)) = batch {
            self.published += size as u64;
            self.retained += text.len();
            self.records.push_back((self.published, text, partial));
            while self.retained > BUFFER || self.records.len() > 4096 {
                let (end, old, _) = self.records.pop_front().unwrap();
                self.discarded = end;
                self.retained -= old.len();
            }
        }
    }

    fn display(&self, since: u64) -> (String, u64, bool) {
        let mut text = String::new();
        let mut partial = self.published < self.total;
        if since < self.discarded {
            text.push_str(&format!("[... {} earlier bytes discarded ...]\n", self.discarded - since));
            partial = true;
        }
        let mut start = self.discarded;
        for (end, batch, clipped) in &self.records {
            if *end > since {
                // An arbitrary cursor inside a batch can only replay its
                // masked form. Cursors returned by this API always align.
                partial |= *clipped || since > start;
                text.push_str(batch);
            }
            start = *end;
        }
        (text, self.published, partial)
    }
}

#[derive(Default)]
struct Pipe {
    pending: Vec<u8>,
    skipped: usize,
    private: bool,
}

impl Pipe {
    // An empty read means EOF. Keep multiline key state independently of
    // both the other pipe and the retention window.
    fn read(&mut self, bytes: &[u8]) -> Option<(usize, String, bool)> {
        self.pending.extend(bytes);
        let cut = if bytes.is_empty() {
            self.pending.len()
        } else {
            bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| self.pending.len() - bytes.len() + i + 1)
        };
        if cut == 0 && !bytes.is_empty() {
            if self.pending.len() > BUFFER {
                // Leave an overlap for a marker split by this discard.
                // Escape sequences can obscure it, so err on the safe side.
                self.private |= self.pending.contains(&0x1b) || self.pending.windows(11).any(|w| w == b"-----BEGIN ");
                let discard = self.pending.len() - 11;
                self.skipped += discard;
                self.pending.drain(..discard);
            }
            return None;
        }
        let n = cut + std::mem::take(&mut self.skipped);
        if n == 0 {
            return None;
        }
        let fallback = crate::sys::legacy_encoding_label().and_then(text::encoding);
        let clean = text::strip_ansi(&text::decode(&self.pending[..cut], "auto", fallback));
        self.pending.drain(..cut);
        let mut partial = n != cut;
        let mut visible = String::new();
        for (i, line) in clean.split_inclusive('\n').enumerate() {
            if self.private || line.contains("-----BEGIN ") {
                self.private = !line.rsplit("-----BEGIN ").next().unwrap().contains("-----END ");
                visible.push_str(healix_core::redact::MASK);
                visible.push('\n');
                partial = true;
            } else if i == 0 && n != cut {
                visible.push_str("[... long line discarded ...]\n");
            } else {
                visible.push_str(line);
            }
        }
        Some((n, healix_core::redact::redact(&visible), partial))
    }

    #[cfg(test)]
    fn push(&mut self, output: &mut Output, bytes: &[u8]) {
        output.append(bytes, self.read(bytes));
    }
}

struct Entry {
    command: String,
    owner: String,
    pid: u32,
    started: Instant,
    output: Arc<Mutex<Output>>,
    done: watch::Receiver<Option<Option<i32>>>,
    stop: tokio_util::sync::CancellationToken,
    stdin: Arc<tokio::sync::Mutex<Option<tokio::process::ChildStdin>>>,
}

/// Owns every background process; dropping it stops them all.
#[derive(Default)]
pub struct ProcessManager {
    entries: Mutex<BTreeMap<String, Entry>>,
    next: std::sync::atomic::AtomicU32,
}

impl ProcessManager {
    pub fn start(&self, spec: ExecSpec, label: &str, owner: &str, max: usize) -> Result<ProcessInfo> {
        if self.list().iter().filter(|p| p.running).count() >= max {
            bail!("the limit of {max} background processes is reached; stop one first");
        }
        let mut run = spec.spawn_with_stdin()?;
        let output = Arc::new(Mutex::new(Output::default()));
        let out = pump(run.child.stdout.take(), output.clone());
        let err = pump(run.child.stderr.take(), output.clone());
        let stdin = Arc::new(tokio::sync::Mutex::new(run.child.stdin.take()));
        let stop = tokio_util::sync::CancellationToken::new();
        let (tx, done) = watch::channel(None);
        let pid = run.pid;
        let cancelled = stop.clone();
        tokio::spawn(async move {
            let code = tokio::select! {
                s = run.child.wait() => s.ok().and_then(|s| s.code()),
                _ = cancelled.cancelled() => {
                    run.terminate().await;
                    run.child.try_wait().ok().flatten().and_then(|s| s.code())
                }
            };
            run.tree.kill();
            for t in [out, err] {
                let _ = tokio::time::timeout(std::time::Duration::from_millis(500), t).await;
            }
            let _ = tx.send(Some(code));
        });
        let id = format!("proc_{}", self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
        let entry = Entry {
            command: label.into(),
            owner: owner.into(),
            pid,
            started: Instant::now(),
            output,
            done,
            stop,
            stdin,
        };
        let info = entry.info(&id);
        let mut map = self.map();
        if let Some(old) = oldest_finished(&map, KEEP_FINISHED) {
            map.remove(&old);
        }
        map.insert(id, entry);
        Ok(info)
    }

    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list(&self) -> Vec<ProcessInfo> {
        self.map().iter().map(|(id, e)| e.info(id)).collect()
    }

    pub fn status(&self, id: &str) -> Result<ProcessInfo> {
        match self.map().get(id) {
            Some(e) => Ok(e.info(id)),
            None => bail!(Said::new("e.no_background_process").with("id", format!("{:?}", id))),
        }
    }

    /// Output produced after byte offset `since`, and the new offset.
    pub fn output(&self, id: &str, since: u64) -> Result<(String, u64)> {
        let map = self.map();
        let Some(e) = map.get(id) else { bail!(Said::new("e.no_background_process").with("id", format!("{:?}", id))) };
        let o = e.output.lock().unwrap_or_else(|e| e.into_inner());
        let start = o.total - o.buf.len() as u64;
        let skip = since.saturating_sub(start).min(o.buf.len() as u64) as usize;
        let mut bytes: Vec<u8> = o.buf.iter().skip(skip).copied().collect();
        let fallback = crate::sys::legacy_encoding_label().and_then(|l| text::Encoding::for_label(l.as_bytes()));
        // The rest of a character may still come, and belongs to the next read.
        let held = if e.done.borrow().is_none() { bytes.len() - whole(&bytes, fallback) } else { 0 };
        bytes.truncate(bytes.len() - held);
        let mut s = text::decode(&bytes, "auto", fallback);
        if since < start {
            s.insert_str(0, &format!("[... {} earlier bytes discarded ...]\n", start - since));
        }
        Ok((s, o.total - held as u64))
    }

    /// Public output starts and ends on complete records. A caller cannot
    /// bypass masking by choosing an offset in the middle of a credential.
    pub fn display_output(&self, id: &str, since: u64) -> Result<(String, u64, bool)> {
        let output = {
            let map = self.map();
            let Some(e) = map.get(id) else {
                bail!(Said::new("e.no_background_process").with("id", format!("{:?}", id)))
            };
            e.output.clone()
        };
        Ok(output.lock().unwrap_or_else(|e| e.into_inner()).display(since))
    }

    pub async fn write_stdin(&self, id: &str, input: &str) -> Result<()> {
        let stdin = match self.map().get(id) {
            Some(e) => e.stdin.clone(),
            None => bail!(Said::new("e.no_background_process").with("id", format!("{:?}", id))),
        };
        match stdin.lock().await.as_mut() {
            Some(s) => Ok(s.write_all(input.as_bytes()).await?),
            None => bail!("standard input of {id} is closed"),
        }
    }

    pub async fn stop(&self, id: &str) -> Result<ProcessInfo> {
        let mut done = match self.map().get(id) {
            Some(e) => {
                e.stop.cancel();
                e.done.clone()
            }
            None => bail!(Said::new("e.no_background_process").with("id", format!("{:?}", id))),
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), done.wait_for(Option::is_some)).await;
        self.status(id)
    }

    pub async fn stop_all(&self) {
        let ids: Vec<String> = self.list().into_iter().filter(|p| p.running).map(|p| p.id).collect();
        for id in &ids {
            if let Some(e) = self.map().get(id) {
                e.stop.cancel();
            }
        }
        for id in &ids {
            let _ = self.stop(id).await;
        }
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        for e in self.map().values() {
            if e.done.borrow().is_none() {
                #[cfg(unix)]
                crate::exec::Tree::from_pid(e.pid).kill();
                e.stop.cancel();
            }
        }
    }
}

/// The first to go if at least `keep` have ended. The order of their names is
/// not that of their numbers.
fn oldest_finished(map: &BTreeMap<String, Entry>, keep: usize) -> Option<String> {
    let done: Vec<&String> = map.iter().filter(|(_, e)| e.done.borrow().is_some()).map(|(k, _)| k).collect();
    let number = |id: &&&String| id.trim_start_matches("proc_").parse::<u32>().unwrap_or(0);
    done.iter().min_by_key(number).filter(|_| done.len() >= keep).map(|id| id.to_string())
}

impl Entry {
    fn info(&self, id: &str) -> ProcessInfo {
        let done = *self.done.borrow();
        ProcessInfo {
            id: id.into(),
            command: self.command.clone(),
            owner: self.owner.clone(),
            pid: self.pid,
            running: done.is_none(),
            exit_code: done.flatten(),
            runtime_secs: self.started.elapsed().as_secs(),
            output_bytes: self.output.lock().unwrap_or_else(|e| e.into_inner()).total,
        }
    }
}

fn pump(src: Option<impl AsyncRead + Unpin + Send + 'static>, out: Arc<Mutex<Output>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut src) = src else { return };
        let mut buf = vec![0; 8192];
        let mut pipe = Pipe::default();
        loop {
            let n = src.read(&mut buf).await.unwrap_or(0);
            let batch = pipe.read(&buf[..n]);
            out.lock().unwrap_or_else(|e| e.into_inner()).append(&buf[..n], batch);
            if n == 0 {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Shell;
    use std::time::Duration;

    fn sh(unix: &str, win: &str) -> ExecSpec {
        Shell::select("auto").unwrap().command(if cfg!(windows) { win } else { unix })
    }

    async fn wait_for(pm: &ProcessManager, id: &str, needle: &str) -> String {
        for _ in 0..200 {
            let (s, _) = pm.output(id, 0).unwrap();
            if s.contains(needle) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no {needle:?} in {:?}", pm.output(id, 0));
    }

    #[tokio::test]
    async fn lifecycle_output_and_stop() {
        let pm = ProcessManager::default();
        let p = pm.start(sh("echo ready; sleep 60", "'ready'; Start-Sleep 60"), "svc", "", 1).unwrap();
        wait_for(&pm, &p.id, "ready").await;
        assert!(pm.start(sh("true", "1"), "second", "", 1).is_err(), "limit enforced");
        let (_, off) = pm.output(&p.id, 0).unwrap();
        assert_eq!(pm.output(&p.id, off).unwrap().0, "");
        let s = pm.stop(&p.id).await.unwrap();
        assert!(!s.running);
        assert!(pm.status("proc_999").is_err());
    }

    #[test]
    fn display_masks_each_pipe_before_interleaving_or_eviction() {
        let (mut out, mut stdout, mut stderr) = (Output::default(), Pipe::default(), Pipe::default());
        stdout.push(&mut out, b"sk-testfake");
        stderr.push(&mut out, b"warning\n");
        let (s, cursor, partial) = out.display(0);
        assert_eq!(s, "warning\n");
        assert!(partial);
        stdout.push(&mut out, b"credentials123456789\n");
        let (s, next, partial) = out.display(cursor);
        assert_eq!(s.trim(), healix_core::redact::MASK);
        assert!(!partial);
        assert_eq!(next, out.total);
        stdout.push(&mut out, b"-----BEGIN PRIVATE KEY-----\n");
        for _ in 0..130 {
            stderr.push(&mut out, &[b"x".repeat(8192), vec![b'\n']].concat());
        }
        stdout.push(&mut out, b"sensitive material\n-----END PRIVATE KEY-----\nready\n");
        let (s, next, partial) = out.display(0);
        assert!(partial && s.ends_with("ready\n"));
        assert!(!s.contains("sensitive"));
        assert_eq!(next, out.total);
    }

    #[test]
    fn oversized_unfinished_records_do_not_hide_later_lines() {
        let mut out = Output::default();
        let mut pipe = Pipe::default();
        pipe.push(&mut out, &vec![b'x'; BUFFER + 1]);
        pipe.push(&mut out, b"hidden fragment\nready");
        let (s, cursor, partial) = out.display(0);
        assert!(partial && !s.contains("fragment") && !s.contains("ready"));
        pipe.push(&mut out, b"");
        assert_eq!(out.display(cursor), ("ready".into(), out.total, false));
    }

    #[test]
    fn the_oldest_goes_first_and_characters_stay_whole() {
        let out = |b: &[u8]| {
            let mut out = Output::default();
            Pipe::default().push(&mut out, b);
            out
        };
        let entry = |b: &[u8], running: bool| {
            let (tx, done) = watch::channel((!running).then_some(Some(0)));
            std::mem::forget(tx);
            let output = Arc::new(Mutex::new(out(b)));
            let (command, owner) = (String::new(), String::new());
            Entry {
                command,
                owner,
                pid: 0,
                started: Instant::now(),
                output,
                done,
                stop: Default::default(),
                stdin: Default::default(),
            }
        };
        let pm = ProcessManager::default();
        for n in [2, 9, 10, 100] {
            pm.map().insert(format!("proc_{n}"), entry(b"", n == 2));
        }
        assert_eq!(oldest_finished(&pm.map(), 3).as_deref(), Some("proc_9"));
        assert_eq!(oldest_finished(&pm.map(), 4), None);
        let token = b"sk-testfakecredentials123456789";
        pm.map().insert("proc_5".into(), entry(token, true));
        assert_eq!(pm.display_output("proc_5", 0).unwrap(), (String::new(), 0, true));
        *pm.map()["proc_5"].output.lock().unwrap() = out(&[token.as_slice(), b"\nready\n"].concat());
        for since in 0..token.len() {
            let (s, _, _) = pm.display_output("proc_5", since as u64).unwrap();
            assert!(s.contains("ready") && !s.contains("fakecredentials"), "{s}");
        }
        pm.map().remove("proc_5");
        let bytes = "가나".as_bytes();
        pm.map().insert("proc_3".into(), entry(&bytes[..4], true));
        let (s, at) = pm.output("proc_3", 0).unwrap();
        assert_eq!((s.as_str(), at), ("가", 3));
        *pm.map()["proc_3"].output.lock().unwrap() = out(bytes);
        assert_eq!(pm.output("proc_3", at).unwrap(), ("나".into(), 6));
        // Nothing more comes, so the rest is shown as it is.
        pm.map().insert("proc_4".into(), entry(&bytes[..4], false));
        assert_eq!(pm.output("proc_4", 3).unwrap().1, 4);
        pm.map().remove("proc_2");
        pm.map().clear();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdin_and_exit_code() {
        let pm = ProcessManager::default();
        let p = pm.start(sh("read x; echo got $x; exit 4", ""), "r", "", 4).unwrap();
        pm.write_stdin(&p.id, "한글\n").await.unwrap();
        wait_for(&pm, &p.id, "got 한글").await;
        for _ in 0..100 {
            if !pm.status(&p.id).unwrap().running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pm.status(&p.id).unwrap().exit_code, Some(4));
    }
}
