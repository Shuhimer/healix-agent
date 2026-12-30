//! Running child processes with deadlines, output limits, cancellation and
//! whole-tree termination.
use crate::process::{Foreground, Tap};
use crate::sandbox::Limits;
use healix_core::{brand, text};
use serde::Serialize;
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Stdio;
#[cfg(unix)]
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// How long after the main process exits its output pipes may stay open.
const PIPE_GRACE: Duration = Duration::from_millis(500);
/// Time between the polite and the forced termination signal.
const TERM_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct ExecSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Appended to the Windows command line without quoting.
    pub raw_tail: Option<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    /// Names or `*` patterns removed from the inherited environment, besides
    /// what only the launcher of the program is meant to read.
    pub scrub: Vec<String>,
    pub stdin: Option<String>,
    pub timeout: Duration,
    /// Between asking it to end and ending it.
    pub grace: Duration,
    pub max_output: usize,
    pub encoding: String,
    /// What the program and all that it starts may do. It does not start if
    /// that cannot be ensured.
    pub sandbox: Option<Limits>,
}

impl ExecSpec {
    pub fn new<S: Into<String>>(program: impl Into<String>, args: impl IntoIterator<Item = S>) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            raw_tail: None,
            cwd: None,
            env: vec![],
            scrub: vec![],
            stdin: None,
            timeout: Duration::from_secs(120),
            grace: TERM_GRACE,
            max_output: 8 * 1024 * 1024,
            encoding: "auto".into(),
            sandbox: None,
        }
    }

    /// Program and arguments from one list; fails if it is empty.
    pub fn from_argv(argv: &[String]) -> anyhow::Result<Self> {
        let (p, a) = argv.split_first().ok_or_else(|| anyhow::anyhow!("empty command"))?;
        Ok(Self::new(p.clone(), a.iter().cloned()))
    }

    fn command(&self) -> std::io::Result<Command> {
        #[allow(unused_mut)]
        let mut argv: Vec<String> = std::iter::once(&self.program).chain(&self.args).cloned().collect();
        #[cfg(target_os = "macos")]
        if let Some(l) = &self.sandbox {
            // Otherwise it would be the sandbox that does not find it.
            let elsewhere = self.env.iter().any(|(k, _)| k == "PATH") || self.program.contains('/');
            if !elsewhere && crate::which(&self.program).is_none() {
                return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
            }
            argv = l.wrap(&argv, None)?;
        }
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        #[cfg(windows)]
        {
            if let Some(raw) = &self.raw_tail {
                c.raw_arg(raw);
            }
            // New group so that Ctrl+C in our console is not delivered to it;
            // no console window when running as a service.
            c.creation_flags(0x200 | 0x0800_0000);
        }
        #[cfg(unix)]
        c.process_group(0);
        if let Some(d) = &self.cwd {
            c.current_dir(d);
        }
        for k in self.scrubbed_names() {
            c.env_remove(k);
        }
        c.envs(self.env.iter().map(|(k, v)| (k, v)));
        c.env(brand::env_name(brand::AGENT_CHILD_SUFFIX), "1");
        c.envs(crate::shell::only_from_path());
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.kill_on_drop(true);
        Ok(c)
    }

    /// Start what [`command`](Self::command) has prepared, within its limits.
    fn start(&self, cmd: &mut Command) -> std::io::Result<Child> {
        match &self.sandbox {
            None => cmd.spawn(),
            #[cfg(target_os = "linux")]
            Some(l) => {
                let runtime = tokio::runtime::Handle::current();
                l.start(None, move || {
                    let _on = runtime.enter();
                    cmd.spawn()
                })?
            }
            #[cfg(target_os = "macos")]
            Some(_) => cmd.spawn(),
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            Some(l) => Err(l.refuse()),
        }
    }

    /// Inherited variables that will not be passed on.
    pub fn scrubbed_names(&self) -> Vec<OsString> {
        std::env::vars_os().map(|(k, _)| k).filter(|k| self.is_scrubbed(k)).collect()
    }

    pub fn is_scrubbed(&self, name: &OsStr) -> bool {
        let n = name.to_string_lossy().to_uppercase();
        // With these, HEALIX and the launcher of its package talk to each other.
        if n.starts_with(&brand::env_name("NPM_")) {
            return true;
        }
        self.scrub.iter().any(|p| wildcard(&p.to_uppercase(), &n))
    }

    pub fn spawn(&self) -> std::io::Result<Running> {
        self.spawn_inner(self.stdin.is_some())
    }

    /// Like [`spawn`](Self::spawn), leaving an open pipe in `child.stdin`.
    pub fn spawn_with_stdin(&self) -> std::io::Result<Running> {
        self.spawn_inner(true)
    }

    fn spawn_inner(&self, stdin: bool) -> std::io::Result<Running> {
        if let Some(d) = &self.cwd
            && !d.is_dir()
        {
            let m = format!("working directory does not exist: {}", d.display());
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, m));
        }
        let named = |e: std::io::Error| std::io::Error::new(e.kind(), format!("cannot start {:?}: {e}", self.program));
        let mut cmd = self.command().map_err(named)?;
        cmd.stdin(if stdin { Stdio::piped() } else { Stdio::null() });
        let mut child = self.start(&mut cmd).map_err(named)?;
        let tree = Tree::attach(&child);
        let pid = child.id().unwrap_or(0);
        if let Some(input) = self.stdin.clone()
            && let Some(mut stdin) = child.stdin.take()
        {
            tokio::spawn(async move {
                let _ = stdin.write_all(input.as_bytes()).await;
            });
        }
        Ok(Running { child, tree, pid, started: Instant::now(), grace: self.grace })
    }

    pub async fn run(&self, cancel: &CancellationToken) -> std::io::Result<ExecOutput> {
        self.run_streaming(cancel, None).await
    }

    /// Give a program bytes and take up to `max` that it writes. Without `max`
    /// nothing is connected to its output, and what it leaves running after a
    /// success goes on. After the time limit or `max` everything is ended.
    pub async fn exchange(&self, input: &[u8], max: Option<usize>) -> std::io::Result<Vec<u8>> {
        use std::io::{Error, ErrorKind};
        let mut cmd = self.command()?;
        cmd.stdin(Stdio::piped()).stderr(Stdio::null());
        cmd.stdout(if max.is_some() { Stdio::piped() } else { Stdio::null() });
        let mut child = self.start(&mut cmd)?;
        let mut tree = Tree::attach(&child);
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let work = async {
            let write = async {
                // A program may end without reading everything.
                if let Some(mut w) = stdin {
                    let _ = w.write_all(input).await;
                }
            };
            let read = async {
                let mut out = vec![];
                if let (Some(r), Some(max)) = (stdout, max) {
                    r.take(max as u64 + 1).read_to_end(&mut out).await?;
                    if out.len() > max {
                        return Err(Error::from(ErrorKind::FileTooLarge));
                    }
                }
                Ok(out)
            };
            let ((), out) = tokio::join!(write, read);
            Ok((out?, child.wait().await?))
        };
        let r = tokio::time::timeout(self.timeout, work).await.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()));
        match r {
            Ok((out, status)) if status.success() => {
                tree.release();
                Ok(out)
            }
            r => {
                tree.kill();
                let _ = child.start_kill();
                let _ = tokio::time::timeout(TERM_GRACE, child.wait()).await;
                Err(r.map_or_else(|e| e, |(_, s)| Error::other(format!("{}: {s}", self.program))))
            }
        }
    }

    /// Run to completion. Output chunks are also offered to `live`; a slow
    /// consumer misses chunks rather than slowing the process down.
    pub async fn run_streaming(
        &self,
        cancel: &CancellationToken,
        live: Option<mpsc::Sender<String>>,
    ) -> std::io::Result<ExecOutput> {
        self.observe(cancel, live.clone().map(Sink::Prefix), live.map(Sink::Prefix)).await
    }

    /// An independently decoded stream for each pipe. Byte offsets allow
    /// the observer to discard unfinished lines after any gaps.
    pub async fn run_with_streams(
        &self,
        cancel: &CancellationToken,
        stdout: mpsc::Sender<Part>,
        stderr: mpsc::Sender<Part>,
    ) -> std::io::Result<ExecOutput> {
        self.observe(cancel, Some(Sink::Rolling(stdout)), Some(Sink::Rolling(stderr))).await
    }

    async fn observe(
        &self,
        cancel: &CancellationToken,
        stdout: Option<Sink>,
        stderr: Option<Sink>,
    ) -> std::io::Result<ExecOutput> {
        if cancel.is_cancelled() {
            return Ok(ExecOutput { cancelled: true, ..Default::default() });
        }
        self.observe_started(self.spawn()?, cancel, stdout, stderr, None).await
    }

    /// Keep the original process and both readers even if the foreground
    /// caller stops waiting. A timeout still counts from the original spawn.
    pub async fn run_started(
        &self,
        run: Running,
        cancel: &CancellationToken,
        stdout: mpsc::Sender<Part>,
        stderr: mpsc::Sender<Part>,
        ticket: Option<&Foreground>,
    ) -> std::io::Result<ExecOutput> {
        let out =
            self.observe_started(run, cancel, Some(Sink::Rolling(stdout)), Some(Sink::Rolling(stderr)), ticket).await;
        if let Some(t) = ticket {
            t.finish(out.as_ref().ok().and_then(|o| o.exit_code));
        }
        out
    }

    async fn observe_started(
        &self,
        mut run: Running,
        cancel: &CancellationToken,
        stdout: Option<Sink>,
        stderr: Option<Sink>,
        ticket: Option<&Foreground>,
    ) -> std::io::Result<ExecOutput> {
        let fallback = crate::sys::legacy_encoding_label().and_then(encoding);
        let out = Reader::start(
            run.child.stdout.take(),
            self.max_output,
            stdout,
            &self.encoding,
            ticket.map(Foreground::tap),
        );
        let err = Reader::start(
            run.child.stderr.take(),
            self.max_output,
            stderr,
            &self.encoding,
            ticket.map(Foreground::tap),
        );
        let (mut timed_out, mut cancelled) = (false, false);
        let stop = async {
            match ticket {
                Some(t) => t.cancelled(cancel).await,
                None => cancel.cancelled().await,
            }
        };
        let status = tokio::select! {
            s = run.child.wait() => Some(s?),
            _ = tokio::time::sleep(self.timeout.saturating_sub(run.started.elapsed())) => { timed_out = true; None }
            _ = stop => { cancelled = true; None }
        };
        if let Some(t) = ticket {
            t.ended();
        }
        let status = match status {
            Some(s) => Some(s),
            None => {
                run.terminate().await;
                run.child.try_wait().ok().flatten()
            }
        };
        let deadline = Instant::now() + PIPE_GRACE;
        let (stdout, open1) = out.finish(deadline).await;
        let (stderr, open2) = err.finish(deadline).await;
        let leaked = open1 || open2;
        if leaked || ticket.is_some_and(|t| t.id().is_some()) {
            // A background child still holds our pipes; do not leave it orphaned.
            run.tree.kill();
        } else {
            run.tree.release();
        }
        #[cfg(unix)]
        let signal = status.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s));
        #[cfg(not(unix))]
        let signal: Option<i32> = None;
        let truncated = stdout.truncated() || stderr.truncated();
        let dec = |mut c: Capture| {
            let omitted = c.omitted();
            if omitted == 0 {
                // The split between the two buffers can be inside a character.
                c.head.extend(c.tail);
                return text::decode(&c.head, &self.encoding, fallback);
            }
            let mut s = text::decode(&c.head, &self.encoding, fallback);
            s.push_str(&format!("\n[... {omitted} bytes not captured ...]\n"));
            s.push_str(&text::decode(c.tail.make_contiguous(), &self.encoding, fallback));
            s
        };
        Ok(ExecOutput {
            output_bytes: stdout.total + stderr.total,
            stdout: dec(stdout),
            stderr: dec(stderr),
            exit_code: status.and_then(|s| s.code()),
            signal,
            pid: run.pid,
            duration_ms: run.started.elapsed().as_millis() as u64,
            truncated,
            timed_out,
            cancelled,
            background_killed: leaked && !timed_out && !cancelled,
        })
    }
}

fn encoding(label: &str) -> Option<&'static healix_core::text::Encoding> {
    healix_core::text::Encoding::for_label(label.as_bytes())
}

/// How much of it can be decoded now. Less than all if it ends within a
/// character, in UTF-8 or in the old encoding of the system.
pub(crate) fn whole(bytes: &[u8], old: Option<&'static healix_core::text::Encoding>) -> usize {
    let Err(e) = std::str::from_utf8(bytes) else { return bytes.len() };
    if e.error_len().is_none() {
        return e.valid_up_to();
    }
    let good = |n: &usize| old.is_some_and(|enc| !enc.decode_without_bom_handling(&bytes[..*n]).1);
    // The longest characters have four bytes.
    (bytes.len().saturating_sub(3)..=bytes.len()).rev().find(good).unwrap_or(bytes.len())
}

/// `*` matches any run of characters.
fn wildcard(pattern: &str, s: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == s,
        Some((pre, rest)) => {
            s.strip_prefix(pre).is_some_and(|s| (0..=s.len()).any(|i| s.is_char_boundary(i) && wildcard(rest, &s[i..])))
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ExecOutput {
    pub stdout: String,
    pub output_bytes: usize,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub pid: u32,
    pub duration_ms: u64,
    pub truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    /// Background children that kept the output open were terminated.
    pub background_killed: bool,
}

impl ExecOutput {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out && !self.cancelled
    }
    /// One-line result, e.g. `exit 1 in 23 ms`.
    pub fn status_line(&self) -> String {
        let what = if self.timed_out {
            "timed out".into()
        } else if self.cancelled {
            "cancelled".into()
        } else if let Some(c) = self.exit_code {
            format!("exit {c}")
        } else {
            format!("killed by signal {}", self.signal.unwrap_or(0))
        };
        format!("{what} in {} ms (pid {})", self.duration_ms, self.pid)
    }
}

/// Head and tail of a stream; the middle is counted and dropped.
#[derive(Default)]
pub(crate) struct Capture {
    pub head: Vec<u8>,
    pub tail: VecDeque<u8>,
    total: usize,
    max: usize,
}

impl Capture {
    fn push(&mut self, data: &[u8]) {
        self.total += data.len();
        let room = (self.max / 2).saturating_sub(self.head.len()).min(data.len());
        self.head.extend_from_slice(&data[..room]);
        self.tail.extend(&data[room..]);
        let excess = self.tail.len().saturating_sub(self.max - self.max / 2);
        self.tail.drain(..excess);
    }
    fn omitted(&self) -> usize {
        self.total - self.head.len() - self.tail.len()
    }
    fn truncated(&self) -> bool {
        self.omitted() > 0
    }
}

/// A decoded part of one pipe, with the range of original bytes it covers.
pub struct Part {
    pub offset: usize,
    pub end: usize,
    pub text: String,
}

enum Sink {
    Prefix(mpsc::Sender<String>),
    Rolling(mpsc::Sender<Part>),
}

impl Sink {
    fn send(&self, part: Part) -> bool {
        match self {
            Self::Prefix(tx) => tx.try_send(part.text).is_ok(),
            Self::Rolling(tx) => !matches!(tx.try_send(part), Err(mpsc::error::TrySendError::Closed(_))),
        }
    }
}

struct Reader {
    task: tokio::task::JoinHandle<()>,
    cap: std::sync::Arc<std::sync::Mutex<Capture>>,
}

impl Reader {
    fn start(
        src: Option<impl AsyncRead + Unpin + Send + 'static>,
        max: usize,
        live: Option<Sink>,
        label: &str,
        mut tap: Option<Tap>,
    ) -> Self {
        let label = label.to_string();
        let fallback = encoding(&label).or_else(|| crate::sys::legacy_encoding_label().and_then(encoding));
        let cap = std::sync::Arc::new(std::sync::Mutex::new(Capture { max, ..Default::default() }));
        let sink = cap.clone();
        let task = tokio::spawn(async move {
            let Some(mut src) = src else { return };
            let mut buf = vec![0; 16 * 1024];
            // The beginning of a character whose rest has not come yet.
            let mut live = live;
            let mut offset = 0;
            let mut open = vec![];
            while let Ok(n) = src.read(&mut buf).await {
                if let Some(tap) = &mut tap {
                    tap.write(&buf[..n]);
                }
                if n == 0 {
                    if let Some(tx) = live.filter(|_| !open.is_empty()) {
                        tx.send(Part { offset, end: offset + open.len(), text: text::decode(&open, &label, fallback) });
                    }
                    break;
                }
                sink.lock().unwrap_or_else(|e| e.into_inner()).push(&buf[..n]);
                if let Some(tx) = &live {
                    open.extend_from_slice(&buf[..n]);
                    let done: Vec<u8> = open.drain(..whole(&open, fallback)).collect();
                    let end = offset + done.len();
                    if !done.is_empty() && !tx.send(Part { offset, end, text: text::decode(&done, &label, fallback) }) {
                        live = None;
                    }
                    offset = end;
                }
            }
        });
        Self { task, cap }
    }

    /// Returns the capture and whether the pipe was still open at the deadline.
    async fn finish(mut self, deadline: Instant) -> (Capture, bool) {
        let open = tokio::time::timeout_at(deadline.into(), &mut self.task).await.is_err();
        self.task.abort();
        (std::mem::take(&mut *self.cap.lock().unwrap_or_else(|e| e.into_inner())), open)
    }
}

/// A started process and everything it starts.
pub struct Running {
    pub child: Child,
    pub tree: Tree,
    pub pid: u32,
    pub started: Instant,
    grace: Duration,
}

impl Running {
    /// Ask the tree to stop, then force it.
    pub async fn terminate(&mut self) {
        self.tree.request_stop();
        if tokio::time::timeout(self.grace, self.child.wait()).await.is_err() {
            self.tree.kill();
            let _ = self.child.start_kill();
            let _ = tokio::time::timeout(TERM_GRACE, self.child.wait()).await;
        }
        // Members that ignored the request or outlived the leader.
        self.tree.kill();
    }
}

/// The tree ends with this value, unless it was released.
#[cfg(unix)]
pub struct Tree {
    pgid: AtomicI32,
}

#[cfg(unix)]
impl Tree {
    pub fn attach(child: &Child) -> Self {
        Self { pgid: AtomicI32::new(child.id().unwrap_or(0) as i32) }
    }
    pub(crate) fn managed(&self) -> bool {
        self.pgid.load(Ordering::SeqCst) > 1
    }
    pub fn from_pid(pid: u32) -> Self {
        Self { pgid: AtomicI32::new(pid as i32) }
    }
    fn signal(pgid: i32, sig: nix::sys::signal::Signal) {
        if pgid > 1 {
            let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid), sig);
        }
    }
    pub fn request_stop(&self) {
        Self::signal(self.pgid.load(Ordering::SeqCst), nix::sys::signal::Signal::SIGTERM);
    }
    /// Only once: later the number can belong to somebody else.
    pub fn kill(&self) {
        Self::signal(self.pgid.swap(0, Ordering::SeqCst), nix::sys::signal::Signal::SIGKILL);
    }
    /// Give up ownership: children that detached deliberately keep running.
    pub fn release(&mut self) {
        self.pgid = AtomicI32::new(0);
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(windows)]
pub struct Tree {
    job: windows_sys::Win32::Foundation::HANDLE,
    managed: bool,
}

// SAFETY: a job handle may be used from any thread.
#[cfg(windows)]
unsafe impl Send for Tree {}
#[cfg(windows)]
unsafe impl Sync for Tree {}

#[cfg(windows)]
impl Tree {
    pub fn attach(child: &Child) -> Self {
        Self::from_handle(child.raw_handle())
    }

    /// Put a process in a new job that dies with its handle. Children started
    /// before the assignment would escape; the window is the few microseconds
    /// after process creation.
    pub fn from_handle(process: Option<std::os::windows::io::RawHandle>) -> Self {
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: null attributes and name are allowed; `process` is a live handle.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut t = Self { job, managed: false };
            let protected = t.kill_on_close(true);
            if let Some(h) = process {
                t.managed = AssignProcessToJobObject(job, h as _) != 0 && protected;
            }
            t
        }
    }

    pub(crate) fn managed(&self) -> bool {
        self.managed
    }
    fn kill_on_close(&self, on: bool) -> bool {
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: the struct is plain data and the size matches the class.
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            if on {
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            }
            SetInformationJobObject(
                self.job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
        }
    }

    /// Console-less Windows processes have no polite stop request.
    pub fn request_stop(&self) {
        self.kill();
    }
    pub fn kill(&self) {
        // SAFETY: `job` is owned by self.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1) };
    }
    pub fn release(&mut self) {
        self.kill_on_close(false);
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: closing the handle we own, once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.job) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Shell;

    fn sh(unix: &str, windows: &str) -> ExecSpec {
        Shell::select("auto").unwrap().command(if cfg!(windows) { windows } else { unix })
    }

    #[test]
    fn wildcards() {
        for (p, s, want) in [
            ("*_API_KEY", "X_API_KEY", true),
            ("*_SECRET_*", "AWS_SECRET_KEY", true),
            ("HOME", "HOMES", false),
            ("*", "", true),
        ] {
            assert_eq!(wildcard(p, s), want, "{p} {s}");
        }
    }

    #[tokio::test]
    async fn capture_split_is_not_a_character_boundary() {
        let mut spec = sh("echo 한글", "Write-Output '한글'");
        spec.max_output = 10;
        let o = spec.run(&CancellationToken::new()).await.unwrap();
        assert_eq!(o.stdout.trim(), "한글");
    }

    #[tokio::test]
    async fn captures_output_exit_code_and_unicode() {
        let c = CancellationToken::new();
        let o = sh("echo 안녕; echo err >&2; exit 3", "Write-Output '안녕'; [Console]::Error.WriteLine('err'); exit 3")
            .run(&c)
            .await
            .unwrap();
        assert_eq!((o.stdout.trim(), o.stderr.trim(), o.exit_code), ("안녕", "err", Some(3)));
        assert!(!o.success() && !o.timed_out);
    }

    #[tokio::test]
    async fn direct_arguments_are_not_interpreted() {
        let c = CancellationToken::new();
        let me = std::env::current_exe().unwrap();
        let o = ExecSpec::new(me.to_string_lossy(), ["--list", "no such; test && $(x)"]).run(&c).await.unwrap();
        assert!(o.success(), "{o:?}");
        assert!(ExecSpec::new("no-such-program-xyz", [""; 0]).run(&c).await.is_err());
    }

    #[tokio::test]
    async fn timeout_kills_the_whole_tree() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("alive");
        let unix = format!("(sleep 1.5; echo x > '{}') & sleep 30", f.display());
        let win = format!(
            "Start-Process -NoNewWindow powershell -ArgumentList '-Command','Start-Sleep 3; Set-Content ''{}'' x'; Start-Sleep 30",
            f.display()
        );
        let mut s = sh(&unix, &win);
        s.timeout = Duration::from_millis(if cfg!(windows) { 1500 } else { 300 });
        let o = s.run(&CancellationToken::new()).await.unwrap();
        assert!(o.timed_out);
        tokio::time::sleep(Duration::from_secs(if cfg!(windows) { 4 } else { 2 })).await;
        assert!(!f.exists(), "grandchild survived");
    }

    #[tokio::test]
    async fn cancellation_is_prompt() {
        let c = CancellationToken::new();
        let c2 = c.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            c2.cancel();
        });
        let t = Instant::now();
        let o = sh("sleep 30", "Start-Sleep 30").run(&c).await.unwrap();
        assert!(o.cancelled && t.elapsed() < Duration::from_secs(8));
    }

    #[tokio::test]
    async fn output_is_bounded_and_keeps_both_ends() {
        let mut s =
            sh("echo FIRST; yes 0123456789 | head -c 3000000; echo LAST", "'FIRST'; '0123456789' * 300000; 'LAST'");
        s.max_output = 10_000;
        let o = s.run(&CancellationToken::new()).await.unwrap();
        assert!(o.truncated && o.stdout.len() < 11_000);
        assert!(o.stdout.starts_with("FIRST") && o.stdout.trim_end().ends_with("LAST"));
    }

    #[tokio::test]
    async fn environment_is_scrubbed() {
        // PATH is always present; scrub something harmless that also is.
        let var = if cfg!(windows) { "SystemDrive" } else { "PATH" };
        let mut s = sh("echo \"[$PATH][$EXTRA]\"", "Write-Output \"[$env:SystemDrive][$env:EXTRA]\"");
        s.scrub = vec![var.into()];
        s.env = vec![("EXTRA".into(), "값".into())];
        let o = s.run(&CancellationToken::new()).await.unwrap();
        let inherited = std::env::var(var).unwrap();
        assert!(!o.stdout.contains(&inherited) && o.stdout.contains("[값]"), "{o:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bytes_are_exchanged_within_limits() {
        let sh = |script: &str| ExecSpec::new("sh", ["-c", script]);
        let bytes = b"\0\xff\r\n\x1b".repeat(50_000);
        assert_eq!(sh("cat").exchange(&bytes, Some(bytes.len())).await.unwrap(), bytes);
        let kind = |r: std::io::Result<Vec<u8>>| r.unwrap_err().kind();
        assert_eq!(kind(sh("cat").exchange(&bytes, Some(bytes.len() - 1)).await), std::io::ErrorKind::FileTooLarge);
        assert!(sh("exit 1").exchange(&bytes, Some(9)).await.is_err());
        // One that hangs is ended with all it has started.
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("alive");
        let t = Instant::now();
        let script = format!("(sleep 5; echo x > '{}') & sleep 30", f.display());
        let mut hangs = sh(&script);
        hangs.timeout = Duration::from_millis(500);
        assert_eq!(kind(hangs.exchange(b"", Some(9)).await), std::io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(20));
        // What a successful one leaves behind goes on, as xclip has to.
        let g = d.path().join("left");
        sh(&format!("(sleep 1; echo x > '{}') &", g.display())).exchange(b"", None).await.unwrap();
        while !g.exists() && t.elapsed() < Duration::from_secs(60) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(g.exists());
        tokio::time::sleep(Duration::from_secs(6).saturating_sub(t.elapsed())).await;
        assert!(!f.exists());
    }

    #[test]
    fn a_character_is_not_torn_apart() {
        let korean = encoding("euc-kr");
        let cut = |b: &[u8], e| b.len() - whole(b, e);
        for (text, held) in [("abc", 0), ("한글", 0)] {
            assert_eq!(cut(text.as_bytes(), korean), held);
        }
        for n in 1..3 {
            assert_eq!(cut(&"한글".as_bytes()[..6 - n], korean), 3 - n);
        }
        let (old, _, _) = korean.unwrap().encode("한글");
        assert_eq!((cut(&old, korean), cut(&old[..3], korean)), (0, 1));
        // What is no text at all is not held back for ever.
        assert_eq!(cut(b"\xff\xfe\xfa\xff\xff", None), 0);
    }

    #[tokio::test]
    async fn live_output_keeps_characters_whole() {
        use tokio::io::AsyncWriteExt;
        let (mut w, r) = tokio::io::duplex(64);
        let (tx, mut rx) = mpsc::channel(9);
        let reader = Reader::start(Some(r), 100, Some(Sink::Prefix(tx)), "auto", None);
        let bytes = "가나".as_bytes();
        for part in [&bytes[..4], &bytes[4..]] {
            w.write_all(part).await.unwrap();
            w.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        drop(w);
        reader.finish(Instant::now() + Duration::from_secs(5)).await;
        let mut all = String::new();
        while let Some(s) = rx.recv().await {
            all += &s;
        }
        assert_eq!(all, "가나");
    }

    /// A monitor or a check that is given up is dropped and not asked to end.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_dropped_program_has_started_ends_with_it() {
        let d = tempfile::tempdir().unwrap();
        let pid = d.path().join("pid");
        let run = sh(&format!("sleep 60 & echo $! > '{0}.new'; mv '{0}.new' '{0}'; wait", pid.display()), "").spawn();
        let t = Instant::now();
        while !pid.exists() {
            assert!(t.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let child: i32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
        // It can stay as a zombie where nothing collects it.
        let ends = || {
            let o = std::process::Command::new("ps").args(["-o", "stat=", "-p", &child.to_string()]).output().unwrap();
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            s.is_empty() || s.starts_with('Z')
        };
        assert!(!ends());
        drop(run);
        let t = Instant::now();
        while !ends() {
            assert!(t.elapsed() < Duration::from_secs(5), "it goes on");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_child_holding_pipes_does_not_hang() {
        let t = Instant::now();
        let o = sh("sleep 20 & echo done", "").run(&CancellationToken::new()).await.unwrap();
        assert!(o.success() && o.background_killed && t.elapsed() < Duration::from_secs(5));
    }
}
