//! Small OS queries and lifecycle helpers.
use std::path::Path;
use tokio_util::sync::CancellationToken;

/// Best effort only. Never put a login code in an argument or use a shell.
pub fn open_local_browser(url: &str) {
    use std::process::{Command, Stdio};
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("CI").is_some() {
        return;
    }
    #[cfg(target_os = "linux")]
    let launch = {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        "/usr/bin/xdg-open"
    };
    #[cfg(target_os = "macos")]
    let launch = {
        if !owner_of(Path::new("/dev/console")).is_some_and(same_user) {
            return;
        }
        "/usr/bin/open"
    };
    #[cfg(windows)]
    let launch = {
        if std::env::var_os("SESSIONNAME").is_none_or(|s| s.eq_ignore_ascii_case("Services")) {
            return;
        }
        let Some(windows) = std::env::var_os("SystemRoot") else { return };
        std::path::PathBuf::from(windows).join("explorer.exe")
    };
    let mut open = Command::new(launch);
    open.arg(url).env_remove("BROWSER").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    std::thread::spawn(move || {
        let _ = open.status();
    });
}

/// Whether the process has root or elevated administrator rights.
pub fn is_privileged() -> bool {
    #[cfg(unix)]
    {
        nix::unistd::geteuid().is_root()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        // SAFETY: plain Win32 calls with valid out-pointers of the documented size.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut len = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&raw mut e).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            );
            CloseHandle(token);
            ok != 0 && e.TokenIsElevated != 0
        }
    }
}

/// The account of this process, as the OS knows it. Environment variables
/// can say anything and must not end up in an audit record.
pub fn username() -> String {
    #[cfg(unix)]
    return user_name(nix::unistd::geteuid().as_raw());
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;
        let mut b = [0u16; 257];
        let mut n = b.len() as u32;
        // SAFETY: `b` holds `n` characters.
        if unsafe { GetUserNameW(b.as_mut_ptr(), &mut n) } != 0 {
            return String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]);
        }
        "unknown".into()
    }
}

/// Whether a process was started by the agent, directly or through others.
/// Such a process must not operate the agent on its own behalf. One that has
/// ended cannot be asked, and may have left its connection to another.
pub fn is_agent_child(pid: u32) -> bool {
    comes_from_agent(pid, Some(std::process::id()))
}

/// The same for this process, whatever its own environment says.
pub fn started_by_agent() -> bool {
    comes_from_agent(std::process::id(), None)
}

/// What the system says about a process.
struct Origin {
    marked: bool,
    parent: u32,
    /// Windows keeps the number of a parent that has ended, and gives it to
    /// others. No parent is younger than its child. Zero where it is not needed.
    started: u64,
}

/// Look for the mark of the agent in a process and those it comes from. What
/// comes from `me` is the agent's without a mark.
fn comes_from_agent(pid: u32, me: Option<u32>) -> bool {
    let mark = format!("{}=1", healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX));
    let mut look = Processes::default();
    let mut p = pid;
    let mut child_started = 0;
    for n in 0..256 {
        // The first process of the system comes from nobody, and 0 is one of
        // another container.
        if p <= 1 {
            return false;
        }
        let found = look.at(p, &mark);
        if Some(p) == me {
            return p != pid && found.is_none_or(|o| child_started == 0 || o.started <= child_started);
        }
        let Some(o) = found else { return n == 0 };
        if child_started != 0 && o.started > child_started {
            return false;
        }
        if o.marked {
            return true;
        }
        (child_started, p) = (o.started, o.parent);
    }
    true
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct Processes(());
#[cfg(target_os = "linux")]
impl Processes {
    fn at(&mut self, p: u32, mark: &str) -> Option<Origin> {
        use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
        // First, because a process that is about to end has lost it before it
        // is gone. What is read next tells whether that was so.
        let env = std::fs::read(format!("/proc/{p}/environ")).unwrap_or_default();
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{p}/stat")) else {
            // Those of other accounts may be hidden.
            let gone = i32::try_from(p).is_ok_and(|p| kill(Pid::from_raw(p), None) == Err(Errno::ESRCH));
            return (!gone).then_some(Origin { marked: false, parent: 0, started: 0 });
        };
        // From the state on, without the name, which can hold anything.
        let f: Vec<&str> = stat.rsplit(')').next().unwrap_or("").split_whitespace().collect();
        let (state, parent, memory) = (f.first(), f.get(1), f.get(20));
        // Ending has begun, or only its parent has not looked yet.
        if matches!(state, Some(&("Z" | "X" | "x"))) || memory == Some(&"0") {
            return None;
        }
        let parent = parent.and_then(|s| s.parse().ok()).unwrap_or(0);
        Some(Origin { marked: env.split(|b| *b == 0).any(|v| v == mark.as_bytes()), parent, started: 0 })
    }
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
struct Processes(Option<sysinfo::System>);
#[cfg(not(target_os = "linux"))]
impl Processes {
    fn at(&mut self, p: u32, mark: &str) -> Option<Origin> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System, UpdateKind};
        if self.0.is_none() {
            self.0 = System::new_with_specifics(RefreshKind::nothing()).ok();
        }
        let sys = self.0.as_mut()?;
        let id = Pid::from_u32(p);
        let what = ProcessRefreshKind::nothing().with_environ(UpdateKind::Always);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, what);
        if sys.process(id)?.environ().is_empty() {
            // Not ours to read, or it is about to end and will be gone.
            std::thread::sleep(std::time::Duration::from_millis(50));
            sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, what);
        }
        let proc = sys.process(id)?;
        Some(Origin {
            marked: proc.environ().iter().any(|v| *v == *mark),
            parent: proc.parent().map_or(0, Pid::as_u32),
            started: if cfg!(windows) { proc.start_time() } else { 0 },
        })
    }
}

/// Whether names that differ only in case are usually the same file.
pub const CASE_INSENSITIVE_PATHS: bool = cfg!(any(windows, target_os = "macos"));

/// macOS keeps `/etc`, `/var` and `/tmp` in `/private`. The name that people
/// use for such a path, if there is one.
pub fn familiar_path(p: &Path) -> Option<std::path::PathBuf> {
    let rest = p.strip_prefix("/private").ok().filter(|_| cfg!(target_os = "macos"))?;
    Some(Path::new("/").join(rest))
}

/// The program file, also after an update has replaced it while it runs.
pub fn current_exe() -> std::io::Result<std::path::PathBuf> {
    let p = std::env::current_exe()?;
    let new = p.to_str().and_then(|s| s.strip_suffix(" (deleted)")).map(std::path::PathBuf::from);
    Ok(new.filter(|n| cfg!(target_os = "linux") && n.exists()).unwrap_or(p))
}

/// The file itself, if nobody but root can replace or change it. What root is
/// to run for good must be like that.
#[cfg(unix)]
pub fn only_root_can_change(program: &Path) -> anyhow::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let real = program.canonicalize()?;
    for p in real.ancestors() {
        let m = p.metadata()?;
        // Also with the sticky bit: files can be added, which is enough.
        if m.uid() != 0 || m.mode() & 0o022 != 0 {
            anyhow::bail!(
                healix_core::i18n::Said::new("e.can_be_changed_by_others_than_root").with("path", p.display())
            );
        }
    }
    Ok(real)
}

/// What changes when a file is changed, replaced or renamed over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    file: (u64, u64),
    len: u64,
    /// Seconds and nanoseconds. Programs can set the first, but not the second.
    modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    /// `None` where the system does not tell when a file was changed.
    #[cfg(unix)]
    pub fn of(m: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            file: (m.dev(), m.ino()),
            len: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
    #[cfg(not(unix))]
    pub fn of(_: &std::fs::Metadata) -> Option<Self> {
        None
    }

    /// Whether the last change is long enough ago that another one would have
    /// a different time.
    pub fn settled(&self) -> bool {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        self.changed.0.max(self.modified.0) + 2 < now
    }
}

/// Numeric identifier of a local account.
#[cfg(unix)]
pub fn uid_of(user: &str) -> Option<u32> {
    user.parse().ok().or_else(|| Some(nix::unistd::User::from_name(user).ok()??.uid.as_raw()))
}
#[cfg(not(unix))]
pub fn uid_of(_: &str) -> Option<u32> {
    None
}

/// The account that a file belongs to. Where that is no number, that of the
/// system, so that nothing is refused.
pub fn owner_of(p: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        p.metadata().ok().map(|m| m.uid())
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        Some(0)
    }
}

/// Whether the owner of a file may tell an agent what to do in a workspace:
/// this account, the system, or who owns the workspace that a person chose.
pub fn may_instruct(owner: Option<u32>, workspace: Option<u32>) -> bool {
    owner.is_some_and(|o| o == 0 || same_user(o) || workspace == Some(o))
}

/// Whether an account is the one this process runs as.
pub fn same_user(uid: u32) -> bool {
    #[cfg(unix)]
    {
        nix::unistd::geteuid().as_raw() == uid
    }
    #[cfg(not(unix))]
    {
        let _ = uid;
        false
    }
}

/// Name of a local account.
pub fn user_name(uid: u32) -> String {
    #[cfg(unix)]
    if let Ok(Some(u)) = nix::unistd::User::from_uid(uid.into()) {
        return u.name;
    }
    uid.to_string()
}

/// Encoding of the Windows ANSI code page; `None` where UTF-8 is the norm.
pub fn legacy_encoding_label() -> Option<&'static str> {
    #[cfg(windows)]
    {
        // SAFETY: no preconditions.
        let cp = unsafe { windows_sys::Win32::Globalization::GetOEMCP() };
        Some(match cp {
            949 => "euc-kr",
            932 => "shift_jis",
            936 => "gbk",
            950 => "big5",
            65001 => return None,
            866 => "ibm866",
            _ => "windows-1252",
        })
    }
    #[cfg(not(windows))]
    None
}

/// Whether standard input is a file that somebody else is reading as well, such
/// as the list of a loop. What is taken from it is missing there.
pub fn stdin_is_shared() -> bool {
    use std::io::Seek;
    #[cfg(unix)]
    let own = std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned();
    #[cfg(windows)]
    let own = std::os::windows::io::AsHandle::as_handle(&std::io::stdin()).try_clone_to_owned();
    // The copy has the same position. Pipes have none.
    let Ok(mut f) = own.map(std::fs::File::from) else { return false };
    f.metadata().is_ok_and(|m| m.is_file()) && f.stream_position().is_ok_and(|p| p > 0)
}

/// Whether standard input is a pipe out of which nothing has come within `limit`.
/// It returns as soon as there is something to read, the end included.
///
/// Elsewhere this is always false, because a read that waits harms nobody.
/// On Windows such a read keeps all others from the pipe: even the question
/// whether it is a terminal is answered only when the read is over.
pub fn stdin_is_silent(limit: std::time::Duration) -> bool {
    #[cfg(windows)]
    {
        use std::ptr::null_mut;
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let end = std::time::Instant::now() + limit;
        // SAFETY: the handle stays open as long as the process, and only the
        // count of bytes is written.
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            if GetFileType(h) != FILE_TYPE_PIPE {
                return false;
            }
            loop {
                let mut n = 0;
                // It fails when the other side has closed the pipe.
                if PeekNamedPipe(h, null_mut(), 0, null_mut(), &mut n, null_mut()) == 0 || n > 0 {
                    return false;
                }
                if std::time::Instant::now() >= end {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = limit;
        false
    }
}

/// Make the console read and write UTF-8, as every other output does.
#[cfg(windows)]
pub fn utf8_console() {
    use windows_sys::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
    // SAFETY: no preconditions; without a console the calls fail harmlessly.
    unsafe {
        SetConsoleCP(65001);
        SetConsoleOutputCP(65001);
    }
}

/// The terminal that keys are read from: standard input, or else the one that
/// controls the process.
#[derive(Clone, Copy)]
pub struct KeyTerminal {
    #[cfg(unix)]
    input: bool,
}

impl KeyTerminal {
    pub fn now() -> Self {
        Self {
            #[cfg(unix)]
            input: std::io::IsTerminal::is_terminal(&std::io::stdin()),
        }
    }

    /// Whether it was closed, or the process is to end while somebody waits. Reading from it gives nothing without end then.
    /// Windows ends the process by itself.
    pub fn is_gone(&self) -> bool {
        #[cfg(unix)]
        {
            // macOS may still take a closed one for a terminal.
            if TOLD.load(std::sync::atomic::Ordering::SeqCst) != 0 {
                true
            } else if self.input {
                !std::io::IsTerminal::is_terminal(&std::io::stdin())
            } else {
                std::fs::File::open("/dev/tty").is_err()
            }
        }
        #[cfg(windows)]
        false
    }
}

/// The signal that came: `SIGHUP`, as the terminal was closed, or `SIGTERM`
/// during a `HoldEnd`.
#[cfg(unix)]
static TOLD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// For those who wait for keys and let nobody else listen to signals. While
/// there is such a value, `SIGHUP` and `SIGTERM` do not end the process but make
/// `KeyTerminal::is_gone` true, so that the terminal can be given back first.
/// After it the process ends as without this, or `shutdown_signal` tells of it
/// if that was in use. For one at a time.
#[derive(Default)]
pub struct HoldEnd {
    #[cfg(unix)]
    before: Vec<(nix::sys::signal::Signal, nix::sys::signal::SigAction)>,
}
impl HoldEnd {
    pub fn new() -> Self {
        #[cfg(unix)]
        {
            use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
            extern "C" fn note(s: i32) {
                TOLD.store(s, std::sync::atomic::Ordering::SeqCst);
            }
            let ours = SigAction::new(SigHandler::Handler(note), SaFlags::SA_RESTART, SigSet::empty());
            let hold = |s| {
                // SAFETY: the handler only stores into an atomic.
                let before = unsafe { sigaction(s, &ours) }.ok()?;
                if matches!(before.handler(), SigHandler::SigIgn) {
                    // As `nohup` wants it.
                    // SAFETY: what was there before comes back.
                    let _ = unsafe { sigaction(s, &before) };
                    return None;
                }
                Some((s, before))
            };
            Self { before: [Signal::SIGHUP, Signal::SIGTERM].into_iter().filter_map(hold).collect() }
        }
        #[cfg(windows)]
        Self::default()
    }
}
#[cfg(unix)]
impl Drop for HoldEnd {
    fn drop(&mut self) {
        use nix::sys::signal::{SigHandler, raise, sigaction};
        for (s, before) in self.before.drain(..) {
            // SAFETY: what was there before comes back.
            let _ = unsafe { sigaction(s, &before) };
            let came = TOLD.load(std::sync::atomic::Ordering::SeqCst) == s as i32;
            if came && matches!(before.handler(), SigHandler::SigDfl) {
                let _ = raise(s);
            }
        }
    }
}

/// Completes when the OS asks the process to end.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if TOLD.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return;
        }
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) =
            (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup()))
        else {
            return std::future::pending().await;
        };
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {}, _ = hup.recv() => TOLD.store(SignalKind::hangup().as_raw_value(), std::sync::atomic::Ordering::SeqCst) }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        let (Ok(mut c), Ok(mut b), Ok(mut cl), Ok(mut sh)) =
            (windows::ctrl_c(), windows::ctrl_break(), windows::ctrl_close(), windows::ctrl_shutdown())
        else {
            return std::future::pending().await;
        };
        tokio::select! { _ = c.recv() => {}, _ = b.recv() => {}, _ = cl.recv() => {}, _ = sh.recv() => {} }
    }
}

/// Start a process that outlives this one, with no terminal and its output
/// appended to `log`.
#[cfg(unix)]
pub fn spawn_detached(exe: &Path, args: &[String], log: &Path) -> std::io::Result<u32> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| nix::unistd::setsid().map(|_| ()).map_err(std::io::Error::from));
    }
    cmd.spawn().map(|c| c.id())
}

/// Start a process that outlives this one, with no terminal and its output
/// appended to `log`.
///
/// It gets exactly two handles. `std::process::Command` would pass on every
/// inheritable one, also those that this program got from its own parent
/// without knowing, and whoever reads such a pipe waits until the daemon exits.
#[cfg(windows)]
pub fn spawn_detached(exe: &Path, args: &[String], log: &Path) -> std::io::Result<u32> {
    use std::io::Error;
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        UpdateProcThreadAttribute,
    };
    // Quotes cannot occur in paths; backslashes before the closing quote must be doubled.
    let quote = |a: &str| {
        let tail = a.len() - a.trim_end_matches('\\').len();
        format!("\"{a}{}\"", "\\".repeat(tail))
    };
    if args.iter().any(|a| a.contains('"')) {
        return Err(Error::new(std::io::ErrorKind::InvalidInput, "argument contains a quote"));
    }
    let line: Vec<String> =
        std::iter::once(exe.to_string_lossy().into_owned()).chain(args.iter().cloned()).map(|a| quote(&a)).collect();
    let mut line: Vec<u16> = line.join(" ").encode_utf16().chain([0]).collect();
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    let nul = std::fs::File::open("NUL")?;
    let handles: [HANDLE; 2] = [out.as_raw_handle(), nul.as_raw_handle()];
    // SAFETY: every pointer refers to a local that outlives the calls, the
    // attribute list has the size the system asked for, and both returned
    // handles are closed once.
    unsafe {
        for h in handles {
            if SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
                return Err(Error::last_os_error());
            }
        }
        let mut size = 0;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        let mut memory = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = memory.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
            return Err(Error::last_os_error());
        }
        let mut result = Err(Error::other("not started"));
        if UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(),
            size_of_val(&handles),
            std::ptr::null_mut(),
            std::ptr::null(),
        ) == 0
        {
            result = Err(Error::last_os_error());
        } else {
            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = handles[1];
            si.StartupInfo.hStdOutput = handles[0];
            si.StartupInfo.hStdError = handles[0];
            si.lpAttributeList = list;
            let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | EXTENDED_STARTUPINFO_PRESENT;
            // Leaving the job of our parent is not always permitted.
            for flags in [flags | CREATE_BREAKAWAY_FROM_JOB, flags] {
                let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
                let ok = CreateProcessW(
                    app.as_ptr(),
                    line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    flags,
                    std::ptr::null(),
                    std::ptr::null(),
                    &si.StartupInfo,
                    &mut pi,
                );
                if ok != 0 {
                    CloseHandle(pi.hThread);
                    CloseHandle(pi.hProcess);
                    result = Ok(pi.dwProcessId);
                    break;
                }
                result = Err(Error::last_os_error());
            }
        }
        DeleteProcThreadAttributeList(list);
        result
    }
}

/// File lock held for the life of the value.
pub struct FileLock(std::fs::File);

impl FileLock {
    /// A daemon or offline operation needs exclusive access. Clients preparing
    /// to migrate may share the lock while SQLite serializes their writes.
    pub fn database(path: &Path, shared: bool) -> std::io::Result<Option<Self>> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let f = options.open(path)?;
        let result = if shared { f.try_lock_shared() } else { f.try_lock() };
        match result {
            Ok(()) => Ok(Some(Self(f))),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// `None` if another process holds the lock.
    pub fn acquire(path: &Path) -> std::io::Result<Option<Self>> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(Self(f))),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }
}

impl FileLock {
    /// Whether another process holds it. Creates nothing.
    pub fn held(path: &Path) -> bool {
        std::fs::File::open(path).is_ok_and(|f| match f.try_lock() {
            Ok(()) => {
                drop(Self(f));
                false
            }
            Err(e) => matches!(e, std::fs::TryLockError::WouldBlock),
        })
    }
}

/// Closing the file is not enough: a program that another thread is starting
/// has a copy of it for a moment, and with it the lock.
impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Tell systemd about readiness or liveness. Does nothing elsewhere.
pub fn sd_notify(state: &str) {
    #[cfg(target_os = "linux")]
    if let Some(path) = std::env::var_os("NOTIFY_SOCKET") {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};
        let bytes = path.as_bytes();
        let addr = match bytes.strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name),
            None => SocketAddr::from_pathname(&path),
        };
        if let (Ok(addr), Ok(sock)) = (addr, UnixDatagram::unbound()) {
            let _ = sock.send_to_addr(state.as_bytes(), &addr);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = state;
}

/// Whether opening this path can contact another computer because the path
/// names one: `\\host\share`, with either separator. Goes by the text alone.
pub fn names_host(path: &str) -> bool {
    let sep = |c| matches!(c, Some('\\' | '/'));
    let mut c = path.chars();
    sep(c.next()) && sep(c.next())
}

/// Run a possibly blocking filesystem operation with a deadline, so that a
/// dead network mount stalls one worker thread instead of the runtime.
pub async fn with_deadline<T: Send + 'static>(
    limit: std::time::Duration,
    cancel: &CancellationToken,
    f: impl FnOnce() -> T + Send + 'static,
) -> anyhow::Result<T> {
    tokio::select! {
        r = tokio::time::timeout(limit, tokio::task::spawn_blocking(f)) => match r {
            Ok(r) => Ok(r?),
            Err(_) => anyhow::bail!("filesystem operation did not finish within {}s", limit.as_secs()),
        },
        _ = cancel.cancelled() => anyhow::bail!("cancelled"),
    }
}

/// Open one regular file below a trusted data directory. The last directory
/// component and the filename must not be links. Writers create missing files.
pub fn private_log(root: &Path, name: &std::ffi::OsStr, append: bool) -> anyhow::Result<std::fs::File> {
    use healix_core::i18n::Said;
    use std::fs::{DirBuilder, OpenOptions};
    anyhow::ensure!(Path::new(name).file_name() == Some(name), Said::new("e.log_name"));
    if append && root.symlink_metadata().is_err() {
        let mut dir = DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
        dir.recursive(true).create(root)?;
    }
    #[cfg(unix)]
    {
        use nix::fcntl::{OFlag, openat};
        use nix::sys::stat::Mode;
        use std::fs::File;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let dir =
            OpenOptions::new().read(true).custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW).bits()).open(root)?;
        let flags = OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
        let access = if append { OFlag::O_RDWR | OFlag::O_APPEND | OFlag::O_CREAT } else { OFlag::O_RDONLY };
        // A racing first create can report ENOENT on macOS. Retry only
        // as an existing file in the same pinned directory, with all
        // no-follow, ownership and link checks still in force.
        let open = |access| openat(&dir, Path::new(name), flags | access, Mode::from_bits_truncate(0o600));
        let file = File::from(
            match open(access) {
                Err(nix::errno::Errno::ENOENT) if append => open(access - OFlag::O_CREAT),
                result => result,
            }
            .map_err(std::io::Error::from)?,
        );
        let m = file.metadata()?;
        anyhow::ensure!(
            m.is_file() && m.nlink() == 1 && m.uid() == nix::unistd::geteuid().as_raw() && m.mode() & 0o077 == 0,
            Said::new("e.log_private")
        );
        if append && m.len() == 0 {
            // Persist the directory entry before the first record can be indexed.
            dir.sync_all()?;
            let parent = root.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            File::open(parent)?.sync_all()?;
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};
        let dir = root.symlink_metadata()?;
        anyhow::ensure!(
            dir.is_dir() && dir.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            Said::new("e.log_directory")
        );
        // New files inherit the ACL of the private data directory.
        let file = OpenOptions::new()
            .read(true)
            .write(append)
            .create(append)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root.join(name))?;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the open file owns the handle and info is writable for the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        anyhow::ensure!(info.nNumberOfLinks == 1, Said::new("e.log_private"));
        let m = file.metadata()?;
        anyhow::ensure!(
            m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            Said::new("e.log_file")
        );
        Ok(file)
    }
}

/// Only stop an independent foreground job. A session leader (for example
/// the terminal's login shell) has no controlling parent to resume it.
pub fn can_suspend() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: process and terminal queries use no pointers.
        unsafe {
            let group = nix::libc::getpgrp();
            let session = nix::libc::getsid(0);
            if session <= 0 || group <= 1 || group == session || nix::libc::tcgetpgrp(0) != group {
                return false;
            }
            // The npm launcher waits for its client. Only recognize it when
            // the kernel confirms our immediate parent leads this job.
            group == nix::libc::getpid()
                || (group == nix::libc::getppid()
                    && healix_core::brand::env("NPM_PID").and_then(|s| s.parse().ok()) == Some(group))
        }
    }
    #[cfg(not(unix))]
    false
}

/// Called with the key reader stopped and the terminal restored. If the
/// user runs bg, wait for fg before reading from the terminal again.
pub fn suspend_job() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, kill, raise};
        use nix::unistd::{getpgrp, getpid, getppid};
        if can_suspend() {
            let job = getpgrp();
            loop {
                if job != getpid() {
                    // Bash waits for Node, then resumes both with fg. Never
                    // signal an unrelated process that joins the same group.
                    if getppid() != job {
                        return Err(std::io::ErrorKind::NotConnected.into());
                    }
                    kill(job, Signal::SIGSTOP)?;
                }
                // Target this thread. A group signal can reach another
                // thread after this one has already restored raw mode.
                raise(Signal::SIGSTOP)?;
                // SAFETY: queries the foreground group of standard input.
                let group = unsafe { nix::libc::tcgetpgrp(0) };
                if group < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if group == nix::unistd::getpgrp().as_raw() {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_name_a_host() {
        for p in [r"\\host\share", "//host/share", r"/\host\share", r"\\?\UNC\host\share"] {
            assert!(names_host(p), "{p}");
        }
        for p in [r"C:\a", "C:/a", "/a//b", r"\a", "", "/"] {
            assert!(!names_host(p), "{p}");
        }
    }

    #[test]
    fn file_lock_is_exclusive() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("잠금.lock");
        let a = FileLock::acquire(&p).unwrap();
        assert!(a.is_some());
        assert!(FileLock::acquire(&p).unwrap().is_none());
        assert!(FileLock::held(&p));
        drop(a);
        assert!(!FileLock::held(&p) && !FileLock::held(&d.path().join("none")));
        assert!(FileLock::acquire(&p).unwrap().is_some());
        // A copy, as a program that is being started has it, holds nothing.
        let a = FileLock::acquire(&p).unwrap().unwrap();
        let copy = a.0.try_clone().unwrap();
        drop(a);
        assert!(!FileLock::held(&p));
        drop(copy);
    }

    #[test]
    fn programs_of_the_agent_are_recognized() {
        let mark = healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX);
        let start = |marked: bool| {
            let mut c = if cfg!(windows) {
                let mut c = std::process::Command::new("ping");
                c.args(["-n", "30", "127.0.0.1"]);
                c
            } else {
                let mut c = std::process::Command::new("sleep");
                c.arg("30");
                c
            };
            c.env_remove(&mark).stdout(std::process::Stdio::null());
            if marked {
                c.env(&mark, "1");
            }
            c.spawn().unwrap()
        };
        let (mut with, mut without) = (start(true), start(false));
        // The mark is not needed directly below this process.
        let found = [is_agent_child(with.id()), is_agent_child(without.id()), is_agent_child(std::process::id())];
        // Seen from elsewhere only the mark tells.
        let elsewhere = [comes_from_agent(with.id(), None), comes_from_agent(without.id(), None)];
        let _ = with.kill();
        // Ended, but on Unix still in the list until somebody waits for it.
        #[cfg(target_os = "linux")]
        wait_for(|| comes_from_agent(with.id(), None) && Processes::default().at(with.id(), "").is_none());
        for c in [&mut with, &mut without] {
            let _ = c.kill();
            let _ = c.wait();
        }
        let ended = without.id();
        drop(without);
        assert_eq!(found, [true, true, false]);
        // Unless these tests are run by the agent.
        assert_eq!(elsewhere, [true, started_by_agent()]);
        assert!(is_agent_child(ended), "nobody can say who holds its connection now");
    }

    /// The moment between being there and being gone must not be a way out.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_is_ending_keeps_its_mark() {
        let mark = healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX);
        for _ in 0..200 {
            let mut c = std::process::Command::new("sleep").arg("30").env(&mark, "1").spawn().unwrap();
            // Until it is `sleep` and not a copy of this program.
            wait_for(|| comes_from_agent(c.id(), None));
            c.kill().unwrap();
            for _ in 0..20 {
                assert!(comes_from_agent(c.id(), None));
            }
            c.wait().unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    fn wait_for(f: impl Fn() -> bool) {
        let start = std::time::Instant::now();
        while !f() {
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn private_logs_reject_hard_links() -> anyhow::Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("logs");
        private_log(&root, "log".as_ref(), true)?;
        std::fs::hard_link(root.join("log"), root.join("alias"))?;
        for append in [true, false] {
            assert!(private_log(&root, "alias".as_ref(), append).is_err());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_logs_reject_links_and_are_owner_only() -> anyhow::Result<()> {
        use std::os::unix::fs::{MetadataExt, symlink};
        let d = tempfile::tempdir()?;
        let root = d.path().join("logs");
        let file = private_log(&root, "log".as_ref(), true)?;
        assert_eq!(file.metadata()?.mode() & 0o777, 0o600);
        symlink(root.join("log"), root.join("link"))?;
        symlink(&root, d.path().join("alias"))?;
        std::fs::hard_link(root.join("log"), root.join("hard"))?;
        for append in [true, false] {
            assert!(private_log(&root, "link".as_ref(), append).is_err());
            assert!(private_log(&root, "hard".as_ref(), append).is_err());
            assert!(private_log(&d.path().join("alias"), "x".as_ref(), append).is_err());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_others_can_change_is_recognized() {
        use std::os::unix::fs::symlink;
        assert!(only_root_can_change(Path::new("/bin/sh")).is_ok());
        // Under a directory where everybody can write, or no longer there.
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("healix");
        assert!(only_root_can_change(&p).is_err());
        std::fs::write(&p, "").unwrap();
        assert!(only_root_can_change(&p).is_err());
        // A link is as good as what it leads to, which is what counts then.
        let l = d.path().join("link");
        symlink("/bin/sh", &l).unwrap();
        assert_eq!(only_root_can_change(&l).unwrap(), Path::new("/bin/sh").canonicalize().unwrap());
    }

    #[tokio::test]
    async fn blocked_filesystem_call_times_out() {
        let c = CancellationToken::new();
        let r = with_deadline(std::time::Duration::from_millis(50), &c, || {
            std::thread::sleep(std::time::Duration::from_millis(400))
        })
        .await;
        assert!(r.is_err());
    }
}
