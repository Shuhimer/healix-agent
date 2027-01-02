//! Process names change across exec. Use the kernel's creation record instead.
//! The PID is supplied separately by the caller and bound into the launch event.

/// A missing or untrustworthy creation record cannot identify a signal target.
pub fn process_identity(pid: u32) -> Option<String> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    native(pid)
}

#[cfg(target_os = "linux")]
fn native(pid: u32) -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let boot = boot.trim();
    if boot.len() != 36
        || !boot.bytes().enumerate().all(
            |(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() }
            },
        )
    {
        return None;
    }
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let ticks = start_ticks(pid, &stat)?;
    Some(format!("linux:{boot}:{ticks}"))
}

#[cfg(target_os = "linux")]
fn start_ticks(pid: u32, stat: &[u8]) -> Option<u64> {
    // proc_pid_stat(5) field 2 is unescaped and may itself contain spaces,
    // right parentheses, newlines or non-UTF-8 bytes. Field 3 follows its last ')'.
    if !stat.starts_with(format!("{pid} (").as_bytes()) {
        return None;
    }
    let end = stat.iter().rposition(|&b| b == b')')?;
    let mut fields = std::str::from_utf8(&stat[end + 1..]).ok()?.split_ascii_whitespace();
    match fields.next()? {
        "R" | "S" | "D" | "T" | "t" | "I" => (),
        _ => return None,
    }
    // Field 22 is counted in kernel clock ticks since boot.
    fields.nth(22 - 4)?.parse::<u64>().ok().filter(|t| *t != 0)
}

#[cfg(target_os = "macos")]
fn native(pid: u32) -> Option<String> {
    use nix::libc::{PROC_PIDTBSDINFO, SZOMB, proc_bsdinfo, proc_pidinfo};
    let mut info = std::mem::MaybeUninit::<proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<proc_bsdinfo>() as i32;
    // SAFETY: the flavor matches the output type and we require a complete
    // structure from the kernel before accessing any field.
    let info = unsafe {
        if proc_pidinfo(pid as i32, PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) != size {
            return None;
        }
        info.assume_init()
    };
    if info.pbi_pid != pid
        || info.pbi_status == SZOMB
        || info.pbi_status == 0
        || info.pbi_start_tvsec == 0
        || info.pbi_start_tvusec >= 1_000_000
    {
        return None;
    }
    Some(format!("darwin:{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec))
}

#[cfg(windows)]
fn native(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    let mut start = FILETIME::default();
    let mut end = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the query and nonblocking liveness check use one valid process
    // handle. Each output has separate storage and the handle is closed once.
    let alive = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return None;
        }
        let ok = GetProcessTimes(handle, &mut start, &mut end, &mut kernel, &mut user) != 0
            && WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        ok
    };
    let ticks = (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime);
    (alive && ticks != 0).then(|| format!("windows:{ticks}"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn native(_pid: u32) -> Option<String> {
    None
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn reused_pid_and_replaced_image_are_distinct_cases() {
        let record =
            |name: &str, state: &str, ticks: u64| format!("32 ({name}) {state} {}{ticks} 0 0", "0 ".repeat(18));
        let shell = start_ticks(32, record("bash", "S", 5670).as_bytes()).unwrap();
        let replacement = record("a )\n (b", "R", 5670);
        assert_eq!(start_ticks(32, replacement.as_bytes()), Some(shell));
        assert_eq!(start_ticks(32, record("bash", "S", 5671).as_bytes()), Some(shell + 1));
        assert_eq!(start_ticks(32, record("bash", "Z", 5670).as_bytes()), None);
        assert_eq!(start_ticks(33, replacement.as_bytes()), None);
        assert_eq!(start_ticks(32, b"32 (bad) S 0"), None);
    }
}
