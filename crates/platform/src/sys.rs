//! Small OS queries and lifecycle helpers.
use std::path::Path;
use tokio_util::sync::CancellationToken;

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
/// Such a process must not operate the agent on its own behalf.
pub fn is_agent_child(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mark = format!("{}=1", healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX));
        let me = std::process::id();
        let mut p = pid;
        for _ in 0..64 {
            if p <= 1 || p == me {
                break;
            }
            let env = std::fs::read(format!("/proc/{p}/environ")).unwrap_or_default();
            if env.split(|b| *b == 0).any(|v| v == mark.as_bytes()) {
                return true;
            }
            let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).unwrap_or_default();
            let parent = stat.rsplit(')').next().and_then(|r| r.split_whitespace().nth(1)).and_then(|s| s.parse().ok());
            p = parent.unwrap_or(0);
        }
        // A direct descendant of this process that cleared its environment.
        p == me && pid != me
    }
    #[cfg(not(target_os = "linux"))]
    marked_or_below(pid, std::process::id())
}

/// Whether a process or one that it comes from has the mark of the agent, or
/// comes from the process `me`.
#[cfg(not(target_os = "linux"))]
fn marked_or_below(pid: u32, me: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System, UpdateKind};
    let mark = format!("{}=1", healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX));
    let Ok(mut sys) = System::new_with_specifics(RefreshKind::nothing()) else { return true };
    let what = ProcessRefreshKind::nothing().with_environ(UpdateKind::Always);
    let mut p = pid;
    let mut child_started = u64::MAX;
    for _ in 0..64 {
        // Not one of the first processes of the system, which come from nobody.
        if p <= 1 {
            return false;
        }
        let id = Pid::from_u32(p);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, what);
        let Some(proc) = sys.process(id) else { return p == me && pid != me };
        // Windows keeps the number of a parent that has ended, and gives it to
        // others. No parent is younger than its child.
        if proc.start_time() > child_started {
            return false;
        }
        if p == me {
            return pid != me;
        }
        if proc.environ().iter().any(|v| *v == *mark) {
            return true;
        }
        if proc.start_time() != 0 {
            child_started = proc.start_time();
        }
        p = proc.parent().map_or(0, Pid::as_u32);
    }
    false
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
            anyhow::bail!("{} can be changed by others than root", p.display());
        }
    }
    Ok(real)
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

/// Completes when the OS asks the process to end.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) =
            (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup()))
        else {
            return std::future::pending().await;
        };
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {}, _ = hup.recv() => {} }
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

/// Exclusive lock held for the life of the value.
pub struct FileLock(#[allow(dead_code)] std::fs::File);

impl FileLock {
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
        std::fs::File::open(path).is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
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
        #[cfg(not(target_os = "linux"))]
        let elsewhere = [marked_or_below(with.id(), 0), marked_or_below(without.id(), 0)];
        for c in [&mut with, &mut without] {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert_eq!(found, [true, true, false]);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(elsewhere, [true, false]);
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
