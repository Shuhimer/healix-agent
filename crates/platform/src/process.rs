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

struct Output {
    buf: VecDeque<u8>,
    total: u64,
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
        let output = Arc::new(Mutex::new(Output { buf: VecDeque::new(), total: 0 }));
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
        let (bytes, base, running) = {
            let map = self.map();
            let Some(e) = map.get(id) else {
                bail!(Said::new("e.no_background_process").with("id", format!("{:?}", id)))
            };
            let o = e.output.lock().unwrap_or_else(|e| e.into_inner());
            let running = e.done.borrow().is_none();
            (o.buf.iter().copied().collect::<Vec<_>>(), o.total - o.buf.len() as u64, running)
        };
        let end = if running { bytes.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1) } else { bytes.len() };
        let mut begin = (since.saturating_sub(base).min(end as u64)) as usize;
        let mut partial = since < base || end < bytes.len();
        if begin < end && (begin == 0 && base > 0 || begin > 0 && bytes[begin - 1] != b'\n') {
            begin += bytes[begin..end].iter().position(|b| *b == b'\n').map_or(end - begin, |n| n + 1);
            partial = true;
        }
        let fallback = crate::sys::legacy_encoding_label().and_then(text::encoding);
        let clean = text::strip_ansi(&text::decode(&bytes[begin..end], "auto", fallback));
        let mut masked = healix_core::redact::redact(&clean);
        // Never publish an open private key block or its interior via a
        // user-supplied byte offset. The process can be read again at zero.
        if let Some(at) = masked.find("-----BEGIN ") {
            masked.truncate(at);
            masked.push_str(healix_core::redact::MASK);
            partial = true;
        }
        if begin > 0 && bytes[..begin].windows(11).any(|w| w == b"-----BEGIN ") {
            masked = healix_core::redact::MASK.into();
            partial = true;
        }
        if since < base {
            masked.insert_str(0, &format!("[... {} earlier bytes discarded ...]\n", base - since));
        }
        Ok((masked, base + end as u64, partial))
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
        while let Ok(n) = src.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            o.total += n as u64;
            o.buf.extend(&buf[..n]);
            let excess = o.buf.len().saturating_sub(BUFFER);
            o.buf.drain(..excess);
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
    fn the_oldest_goes_first_and_characters_stay_whole() {
        let out = |b: &[u8]| Output { buf: b.iter().copied().collect(), total: b.len() as u64 };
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
