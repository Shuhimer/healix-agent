//! Host facts and resource usage.
use serde::{Deserialize, Serialize};
use sysinfo::{Disks, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Debug, Clone, Serialize)]
pub struct HostInfo {
    pub os: &'static str,
    pub os_version: String,
    pub arch: &'static str,
    pub hostname: String,
    pub cpus: usize,
    pub privileged: bool,
}

pub fn info() -> HostInfo {
    HostInfo {
        os: std::env::consts::OS,
        os_version: System::long_os_version().unwrap_or_default(),
        arch: std::env::consts::ARCH,
        hostname: System::host_name().unwrap_or_default(),
        cpus: std::thread::available_parallelism().map_or(1, usize::from),
        privileged: crate::sys::is_privileged(),
    }
}

/// Bytes available to this user and total bytes on the volume hosting
/// this directory. The fullest mounted disk may be an unrelated volume.
pub fn disk_space(dir: &std::path::Path) -> std::io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        // fsblkcnt_t is u32 on macOS and u64 on Linux.
        fn bytes(blocks: impl Into<u64>, size: impl Into<u64>) -> u64 {
            blocks.into().saturating_mul(size.into())
        }
        let fs = nix::sys::statvfs::statvfs(dir)?;
        let size = fs.fragment_size();
        Ok((bytes(fs.blocks_available(), size), bytes(fs.blocks(), size)))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut name: Vec<_> = dir.as_os_str().encode_wide().collect();
        if name.contains(&0) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        name.push(0);
        let (mut available, mut total) = (0, 0);
        // SAFETY: name is NUL terminated, both outputs are valid u64s and
        // the optional total free space pointer may be null.
        if unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut available, &mut total, std::ptr::null_mut()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((available, total))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub memory_available_mb: u64,
    pub cpu_percent: f64,
    pub memory_percent: f64,
    pub disk_percent: f64,
    /// Mount point of the fullest disk.
    pub disk: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub command: String,
    pub cpu_percent: f32,
    pub memory_mb: u64,
}

/// Keeps the previous CPU counters, so repeated calls give a rate.
pub struct Sampler {
    sys: System,
}

impl Sampler {
    pub fn new() -> anyhow::Result<Self> {
        let mut sys =
            System::new_with_specifics(sysinfo::RefreshKind::nothing()).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        sys.refresh_cpu_usage();
        Ok(Self { sys })
    }

    pub fn usage(&mut self) -> Usage {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        let total = self.sys.total_memory().max(1) as f64;
        let mut u = Usage {
            memory_available_mb: self.sys.available_memory() / 1024 / 1024,
            cpu_percent: round(f64::from(self.sys.global_cpu_usage())),
            memory_percent: round((total - self.sys.available_memory() as f64) / total * 100.0),
            ..Default::default()
        };
        if let Ok(disks) = Disks::new_with_refreshed_list() {
            for d in disks.iter().filter(|d| d.total_space() > 0 && !d.is_read_only()) {
                let p = (d.total_space() - d.available_space()) as f64 / d.total_space() as f64 * 100.0;
                if p >= u.disk_percent {
                    u.disk_percent = round(p);
                    u.disk = d.mount_point().display().to_string();
                }
            }
        }
        u
    }

    /// Processes whose name or command line contains `filter`, largest first.
    pub fn processes(&mut self, filter: &str) -> Vec<Proc> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_memory()
                .with_cpu()
                .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
                .without_tasks(),
        );
        let f = filter.to_lowercase();
        let mut v: Vec<Proc> = self
            .sys
            .processes()
            .values()
            .map(|p| Proc {
                pid: p.pid().as_u32(),
                name: p.name().to_string_lossy().into_owned(),
                command: p.cmd().iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" "),
                cpu_percent: p.cpu_usage(),
                memory_mb: p.memory() / 1024 / 1024,
            })
            .filter(|p| f.is_empty() || p.name.to_lowercase().contains(&f) || p.command.to_lowercase().contains(&f))
            .collect();
        v.sort_by_key(|p| std::cmp::Reverse(p.memory_mb));
        v
    }

    /// Resident memory of this process in MiB.
    pub fn own_rss_mb(&mut self) -> u64 {
        let pid = sysinfo::Pid::from_u32(std::process::id());
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        self.sys.process(pid).map_or(0, |p| p.memory() / 1024 / 1024)
    }
}

mod identity;
pub use identity::process_identity;

/// Old background rows recorded epoch seconds and the executable name.
/// Accept an exact legacy match for display only. Never permit this fallback
/// for foreground commands or as authority to send a signal.
pub fn background_matches(pid: u32, saved: &str) -> bool {
    if saved.split_once(':').is_some_and(|(stamp, _)| stamp.parse::<u64>().is_ok()) {
        legacy_identity(pid).as_deref() == Some(saved)
    } else {
        process_identity(pid).as_deref() == Some(saved)
    }
}

fn legacy_identity(pid: u32) -> Option<String> {
    let mut sys = System::new_with_specifics(sysinfo::RefreshKind::nothing()).ok()?;
    let pid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    let process = sys.process(pid)?;
    if matches!(process.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead)
        || process.start_time() == 0
        || process.name().is_empty()
    {
        return None;
    }
    Some(format!("{}:{}", process.start_time(), process.name().to_string_lossy()))
}

/// Positive evidence only. A permissions failure is not evidence of exit.
pub fn process_gone(pid: u32) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
        kill(Pid::from_raw(pid as i32), None) == Err(Errno::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        // SAFETY: Check the handle before use, never wait, close once.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return GetLastError() == ERROR_INVALID_PARAMETER;
            }
            let exited = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
            CloseHandle(handle);
            exited
        }
    }
}

/// Revalidate at the point of use. A PID on its own is never a target.
/// Success acknowledges a request, not an outcome of the interrupted work.
pub fn stop_verified(pid: u32, identity: &str) -> bool {
    if pid <= 1 || pid == std::process::id() || pid > i32::MAX as u32 {
        return false;
    }
    let same = || process_identity(pid).as_deref() == Some(identity);
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::{Pid, getpgid};
        let group = Pid::from_raw(pid as i32);
        // ExecSpec spawns its own process group. Never follow a command
        // into another group or escalate a signal after a delayed timer.
        getpgid(Some(group)) == Ok(group) && same() && killpg(group, Signal::SIGTERM).is_ok()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        // SAFETY: Keep the handle pinned across the final identity check.
        // It is never shared and a successful open has exactly one close.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                return false;
            }
            let requested = same() && TerminateProcess(handle, 1) != 0;
            CloseHandle(handle);
            requested
        }
    }
}

fn round(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_is_measured_on_the_requested_volume() {
        let dir = tempfile::tempdir().unwrap();
        let (available, total) = disk_space(dir.path()).unwrap();
        assert!(total > 0 && available <= total);
        assert!(disk_space(&dir.path().join("absent")).is_err());
    }

    #[test]
    fn background_compatibility_does_not_relax_matching() {
        let pid = std::process::id();
        let saved = process_identity(pid).unwrap();
        let old = legacy_identity(pid).unwrap();
        assert_ne!(saved, old);
        assert!(background_matches(pid, &saved));
        assert!(background_matches(pid, &old));
        assert!(!background_matches(pid, ""));
        assert!(!background_matches(pid, &format!("{saved}1")));
        assert!(!background_matches(pid, &format!("{old}1")));
    }

    #[test]
    fn samples_are_plausible() {
        let mut s = Sampler::new().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(250));
        let u = s.usage();
        assert!((0.0..=100.0).contains(&u.cpu_percent) && u.memory_percent > 0.0 && u.memory_percent <= 100.0, "{u:?}");
        assert!(s.own_rss_mb() > 0);
        assert!(s.processes("").iter().any(|p| p.pid == std::process::id()));
    }
}

#[cfg(all(test, unix))]
mod exec_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    #[test]
    fn identity_survives_an_exec_in_place() {
        // Observe the shell both before and after a guaranteed exec, without sleeps.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "echo ready; read go; exec cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(output.next().unwrap().unwrap(), "ready");
        let before = process_identity(child.id()).unwrap();
        writeln!(input, "go\nafter").unwrap();
        assert_eq!(output.next().unwrap().unwrap(), "after");
        let after = process_identity(child.id()).unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
        assert_eq!(before, after);
        assert_eq!(process_identity(child.id()), None);
    }
}
