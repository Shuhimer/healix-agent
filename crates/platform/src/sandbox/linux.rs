//! Landlock decides about files, seccomp about sockets and what Landlock does
//! not know. Both belong to a thread and to all that it starts, and cannot be
//! taken off. So a thread of its own limits itself, starts the program and
//! ends. The rest of this process stays as it is, and terminals, whose library
//! starts programs itself, need nothing else.
use super::{Limits, Resolved, Support, real};
use healix_core::i18n::Said;
use landlock::{
    ABI, Access, AccessFs, BitFlags, CompatLevel, Compatible, PathBeneath, Ruleset, RulesetAttr, RulesetCreated,
    RulesetCreatedAttr, RulesetStatus, Scope, make_bitflags,
};
use nix::fcntl::{AT_FDCWD, OFlag, OpenHow, ResolveFlag, openat2};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen::Dword, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
    TargetArch,
};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Before version 3 (Linux 6.2) files elsewhere could be emptied.
const OLDEST: ABI = ABI::V3;
/// Those that were read about. A newer one has all of these.
const KNOWN: [ABI; 8] = [ABI::V10, ABI::V9, ABI::V8, ABI::V7, ABI::V6, ABI::V5, ABI::V4, OLDEST];

fn read() -> BitFlags<AccessFs> {
    make_bitflags!(AccessFs::{Execute | ReadFile})
}
/// No device files: the administrator could make a disk of one.
fn write() -> BitFlags<AccessFs> {
    make_bitflags!(AccessFs::{WriteFile | Truncate | MakeReg | MakeDir | MakeSym | MakeFifo | MakeSock | RemoveFile
        | RemoveDir | Refer})
}

fn ruleset(abi: ABI) -> Result<RulesetCreated, landlock::RulesetError> {
    let r = Ruleset::default().set_compatibility(CompatLevel::HardRequirement);
    let r = r.handle_access(AccessFs::from_all(abi))?;
    if abi >= ABI::V6 { r.scope(Scope::from_all(abi))?.create() } else { r.create() }
}

/// What the kernel has, found by asking it for the whole of each version.
fn abi() -> Option<ABI> {
    static ABI: OnceLock<Option<ABI>> = OnceLock::new();
    *ABI.get_or_init(find_abi)
}
fn find_abi() -> Option<ABI> {
    KNOWN.into_iter().find(|v| ruleset(*v).is_ok())
}

pub fn probe() -> Result<Support, Said> {
    let old = || {
        let release = nix::sys::utsname::uname().map(|u| u.release().to_string_lossy().into_owned());
        Said::new("e.sandbox_needs_landlock").with("release", release.unwrap_or_default())
    };
    let abi = abi().ok_or_else(old)?;
    // An emulated kernel may accept everything and do nothing.
    let holds = in_thread(|| {
        ruleset(abi).map_err(io::Error::other).and_then(|r| enter(r, &filter(false)?))?;
        let closed = |e: Option<io::Error>| e.is_some_and(|e| e.kind() == io::ErrorKind::PermissionDenied);
        Ok(closed(std::fs::File::open("/").err()) && closed(std::net::UdpSocket::bind("127.0.0.1:0").err()))
    });
    match holds {
        Ok(true) => Ok(Support { means: "Landlock + seccomp", signals: abi >= ABI::V6, devices: abi >= ABI::V5 }),
        Ok(false) => Err(Said::new("e.sandbox_does_not_hold").with("why", "it was accepted without effect")),
        Err(e) => Err(Said::new("e.sandbox_does_not_hold").with("why", e)),
    }
}

fn in_thread<T: Send>(f: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().name("sandbox".into()).spawn_scoped(s, f)?;
        t.join().unwrap_or_else(|_| Err(io::Error::other("the sandbox failed")))
    })
}

pub fn start<T: Send>(l: &Limits, tty: Option<&Path>, start: impl FnOnce() -> T + Send) -> io::Result<T> {
    let why = |e: io::Error| io::Error::new(e.kind(), Said::new("e.sandbox_does_not_hold").with("why", e));
    in_thread(|| {
        let abi = abi().ok_or_else(|| io::Error::other("no Landlock"))?;
        let r = rules(&l.resolve(), abi, tty).map_err(why)?;
        enter(r, &filter(l.network)?).map_err(why)?;
        Ok(start())
    })
}

/// Rights of the administrator that lead past the rest: to the memory of other
/// programs, which Landlock leaves to who has these, and to the kernel.
const TAKEN: [u32; 12] = [
    12, // CAP_NET_ADMIN
    13, // CAP_NET_RAW
    16, // CAP_SYS_MODULE
    17, // CAP_SYS_RAWIO
    19, // CAP_SYS_PTRACE
    21, // CAP_SYS_ADMIN
    22, // CAP_SYS_BOOT
    25, // CAP_SYS_TIME
    27, // CAP_MKNOD
    34, // CAP_SYSLOG
    38, // CAP_PERFMON
    39, // CAP_BPF
];

/// Give up `TAKEN`, for this thread and what it starts.
fn drop_rights() -> io::Result<()> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    let last = |r: libc::c_long| if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) };
    let prctl = |what: libc::c_int, a: libc::c_ulong, b: libc::c_ulong| {
        // SAFETY: these take numbers only.
        last(unsafe { libc::prctl(what, a, b, 0, 0) }.into())
    };
    for c in TAKEN.map(libc::c_ulong::from) {
        // A kernel that does not know the right does not give it either.
        let there = prctl(libc::PR_CAPBSET_READ, c, 0).unwrap_or(0) == 1;
        // Without this an administrator would get it back with the next program.
        if there && nix::unistd::geteuid().is_root() {
            prctl(libc::PR_CAPBSET_DROP, c, 0)?;
        }
    }
    // Two halves of effective, permitted and inheritable rights each.
    let mut now = [[0u32; 3]; 2];
    let mut h = Header { version: 0x2008_0522, pid: 0 };
    // SAFETY: header and data have the form of version 3 of this call, and
    // process 0 is this thread.
    last(unsafe { libc::syscall(libc::SYS_capget, &raw mut h, now.as_mut_ptr()) })?;
    for c in TAKEN {
        now[c as usize / 32].iter_mut().for_each(|set| *set &= !(1 << (c % 32)));
    }
    // SAFETY: as above. What is not permitted cannot be ambient.
    last(unsafe { libc::syscall(libc::SYS_capset, &raw mut h, now.as_ptr()) })?;
    Ok(())
}

/// Limit this thread, for good.
fn enter(r: RulesetCreated, filter: &BpfProgram) -> io::Result<()> {
    drop_rights()?;
    let status = r.restrict_self().map_err(io::Error::other)?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
        return Err(io::Error::other("Landlock was not enforced completely"));
    }
    seccompiler::apply_filter(filter).map_err(io::Error::other)
}

fn rules(l: &Resolved, abi: ABI, tty: Option<&Path>) -> io::Result<RulesetCreated> {
    let mut r = ruleset(abi).map_err(io::Error::other)?;
    // Names can be listed everywhere, which Landlock cannot limit to one directory.
    r = allow(r, Path::new("/"), AccessFs::ReadDir.into())?;
    // Through devices one could read what is typed into other terminals.
    let hidden: Vec<PathBuf> = l.no_read.iter().cloned().chain(["/dev".into()]).collect();
    for p in carve(Path::new("/"), &hidden) {
        r = allow(r, &p, read())?;
    }
    for (root, except) in &l.write {
        for p in carve(root, except) {
            r = allow(r, &p, write())?;
        }
    }
    // Readable although something around it is not.
    for root in l.write.iter().map(|(p, _)| p).chain(&l.read) {
        let hidden: Vec<_> = l.no_read.iter().filter(|p| *p != root).cloned().collect();
        for p in carve(root, &hidden) {
            r = allow(r, &p, read())?;
        }
    }
    let mut device = make_bitflags!(AccessFs::{ReadFile | WriteFile | Truncate});
    if abi >= ABI::V5 {
        device |= AccessFs::IoctlDev;
    }
    let own = tty.into_iter().chain(tty.map(|_| Path::new("/dev/tty")));
    for d in ["null", "zero", "full", "random", "urandom"].map(|d| Path::new("/dev").join(d)) {
        r = allow(r, &d, device)?;
    }
    for d in own {
        r = allow(r, d, device)?;
    }
    Ok(r)
}

/// What is not there any more needs no rule.
fn allow(r: RulesetCreated, p: &Path, access: BitFlags<AccessFs>) -> io::Result<RulesetCreated> {
    // A link that takes the place of a directory meanwhile leads nowhere.
    let how = OpenHow::new().flags(OFlag::O_PATH | OFlag::O_CLOEXEC).resolve(ResolveFlag::RESOLVE_NO_SYMLINKS);
    let fd = match openat2(AT_FDCWD, p, how) {
        Ok(fd) => fd,
        Err(nix::Error::ENOENT | nix::Error::ELOOP | nix::Error::EACCES | nix::Error::ENOTDIR) => return Ok(r),
        Err(e) => return Err(io::Error::new(io::Error::from(e).kind(), format!("{}: {e}", p.display()))),
    };
    let dir = nix::sys::stat::fstat(&fd)?.st_mode & libc::S_IFMT == libc::S_IFDIR;
    let access = if dir { access } else { access & AccessFs::from_file(ABI::V5) };
    if access.is_empty() {
        return Ok(r);
    }
    r.add_rule(PathBeneath::new(fd, access)).map_err(io::Error::other)
}

/// Landlock only knows what is allowed, always with everything below it. To
/// leave something out, everything beside it is allowed instead of what
/// contains it.
fn carve(root: &Path, except: &[PathBuf]) -> Vec<PathBuf> {
    let except: Vec<&PathBuf> = except.iter().filter(|e| e.starts_with(root)).collect();
    if except.is_empty() {
        return vec![root.into()];
    }
    if except.iter().any(|e| *e == root) {
        return vec![];
    }
    let mut out = vec![];
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        // What a link leads to is allowed in its own place, or not.
        if e.file_type().is_ok_and(|t| !t.is_symlink()) && !except.iter().any(|x| x.starts_with(e.path())) {
            out.push(e.path());
        }
    }
    let mut next: Vec<PathBuf> =
        except.iter().filter_map(|e| Some(root.join(e.strip_prefix(root).ok()?.components().next()?))).collect();
    next.sort();
    next.dedup();
    out.extend(
        next.iter()
            .filter(|n| real(n) == **n)
            .flat_map(|n| carve(n, &except.iter().map(|e| e.to_path_buf()).collect::<Vec<_>>())),
    );
    out
}

/// A list of what is refused. Everything else is a matter of Landlock.
fn filter(network: bool) -> io::Result<BpfProgram> {
    let is = |n: u8, op, v: i64| SeccompCondition::new(n, Dword, op, v as u32 as u64);
    let build = || -> Result<BpfProgram, seccompiler::BackendError> {
        use SeccompCmpOp::{Eq, MaskedEq, Ne};
        let mut deny: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
        // Unix sockets lead to programs that would do things for the command
        // outside: a container service, the service manager, this daemon.
        // Without a network there is not even one within this computer.
        let sockets = if network {
            let families = [libc::AF_INET, libc::AF_INET6, libc::AF_NETLINK];
            let none = families.into_iter().map(|f| is(0, Ne, f.into())).collect::<Result<_, _>>()?;
            vec![SeccompRule::new(none)?]
        } else {
            vec![]
        };
        deny.insert(libc::SYS_socket, sockets);
        // Pairs are pipes. Those for datagrams could still send elsewhere.
        deny.insert(
            libc::SYS_socketpair,
            vec![
                SeccompRule::new(vec![is(0, Ne, libc::AF_UNIX.into())?])?,
                SeccompRule::new(vec![is(1, MaskedEq(0xf), libc::SOCK_DGRAM.into())?])?,
                SeccompRule::new(vec![is(1, MaskedEq(0xf), libc::SOCK_RAW.into())?])?,
            ],
        );
        // It opens sockets past this list.
        deny.insert(libc::SYS_io_uring_setup, vec![]);
        // Typing into the terminal in which this program runs.
        let typing = [libc::TIOCSTI, libc::TIOCLINUX];
        let typing: Vec<_> =
            typing.into_iter().map(|t| SeccompRule::new(vec![is(1, Eq, t as i64)?])).collect::<Result<_, _>>()?;
        deny.insert(libc::SYS_ioctl, typing.clone());
        // For the administrator, who could change the kernel itself.
        for n in [
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
            libc::SYS_kexec_load,
            // kexec_file_load, which libc does not know for all.
            if cfg!(target_arch = "x86_64") { 320 } else { 294 },
            libc::SYS_bpf,
        ] {
            deny.insert(n, vec![]);
        }
        #[cfg(target_arch = "x86_64")]
        {
            // The same calls by their second number (x32), where ioctl has its own.
            const X32: i64 = 0x4000_0000;
            for (n, rules) in deny.clone() {
                deny.insert(n | X32, rules);
            }
            deny.insert(514 | X32, typing);
        }
        #[cfg(target_arch = "x86_64")]
        let arch = TargetArch::x86_64;
        #[cfg(target_arch = "aarch64")]
        let arch = TargetArch::aarch64;
        // Programs for another architecture (32 bit) are ended.
        SeccompFilter::new(deny, SeccompAction::Allow, SeccompAction::Errno(libc::EPERM as u32), arch)?.try_into()
    };
    build().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Take Landlock away from this thread, as on a kernel without it.
    fn without_landlock() {
        // landlock_create_ruleset, the same number everywhere.
        let deny = [(444, vec![])].into_iter().collect();
        let (allow, errno) = (SeccompAction::Allow, SeccompAction::Errno(libc::ENOSYS as u32));
        let arch = if cfg!(target_arch = "x86_64") { TargetArch::x86_64 } else { TargetArch::aarch64 };
        let f: BpfProgram = SeccompFilter::new(deny, allow, errno, arch).unwrap().try_into().unwrap();
        seccompiler::apply_filter(&f).unwrap();
    }

    #[test]
    fn without_landlock_nothing_starts() {
        assert!(abi().is_some(), "NOT RUN: this kernel has no Landlock");
        std::thread::spawn(|| {
            without_landlock();
            assert_eq!(find_abi(), None);
            let mut started = false;
            // Also if it was there when the program began.
            let r = start(&Limits::default(), None, || started = true);
            assert!(r.is_err() && !started, "{r:?}");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn everything_beside_what_is_excepted() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path().canonicalize().unwrap();
        for p in ["a/keep", "a/other", "b"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        std::os::unix::fs::symlink(d.join("a/keep"), d.join("link")).unwrap();
        let sorted = |mut v: Vec<PathBuf>| {
            v.sort();
            v
        };
        assert_eq!(sorted(carve(&d, &[d.join("a/keep")])), [d.join("a/other"), d.join("b")]);
        assert_eq!(sorted(carve(&d, &[d.join("a/new/x")])), [d.join("a/keep"), d.join("a/other"), d.join("b")]);
        assert_eq!(carve(&d, &["/elsewhere".into()]), vec![d.clone()]);
        assert!(carve(&d, std::slice::from_ref(&d)).is_empty());
    }

    /// A command could replace a directory by a link while the next one starts.
    #[test]
    fn a_link_in_place_of_a_directory_opens_nothing() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path().canonicalize().unwrap();
        std::fs::create_dir(d.join("outside")).unwrap();
        std::os::unix::fs::symlink(d.join("outside"), d.join("ws")).unwrap();
        // As if the link had been put there after the names were resolved.
        let l = Resolved { write: vec![(d.join("ws"), vec![])], no_read: vec![], read: vec![] };
        let r = rules(&l, abi().expect("NOT RUN: no Landlock"), None).unwrap();
        in_thread(|| {
            enter(r, &filter(false)?)?;
            assert!(std::fs::write(d.join("ws/x"), "x").is_err() && std::fs::write(d.join("outside/x"), "x").is_err());
            Ok(())
        })
        .unwrap();
    }

    /// The numbers by which some kernels know the same calls a second time.
    #[test]
    fn the_filter_knows_all_calls() {
        in_thread(|| {
            enter(ruleset(abi().expect("NOT RUN: no Landlock")).map_err(io::Error::other)?, &filter(false)?)?;
            let call = |n: i64, a: i64, b: i64| {
                // SAFETY: calls that open or do nothing; the pointers are null.
                let r = unsafe { libc::syscall(n, a, b, 0, 0) };
                (r, io::Error::last_os_error().raw_os_error())
            };
            let refused = (-1, Some(libc::EPERM));
            assert_eq!(call(libc::SYS_socket, libc::AF_UNIX.into(), libc::SOCK_STREAM.into()), refused);
            assert_eq!(call(libc::SYS_socketpair, libc::AF_UNIX.into(), libc::SOCK_DGRAM.into()), refused);
            assert_eq!(
                call(libc::SYS_socketpair, libc::AF_UNIX.into(), (libc::SOCK_RAW | libc::SOCK_CLOEXEC).into()),
                refused
            );
            assert_eq!(call(libc::SYS_io_uring_setup, 8, 0), refused);
            assert_eq!(call(libc::SYS_ioctl, 0, libc::TIOCSTI as i64), refused);
            // The upper half is ignored by the kernel, so it must not matter here.
            assert_eq!(call(libc::SYS_ioctl, 0, libc::TIOCSTI as i64 | 1 << 40), refused);
            assert_eq!(call(libc::SYS_bpf, 0, 0), refused);
            #[cfg(target_arch = "x86_64")]
            for n in [libc::SYS_socket, libc::SYS_io_uring_setup, 514] {
                let second = if n == 514 { libc::TIOCSTI as i64 } else { 1 };
                assert_eq!(call(n | 0x4000_0000, 1, second), refused, "{n}");
            }
            assert!(std::os::unix::net::UnixStream::pair().is_ok());
            Ok(())
        })
        .unwrap();
    }
}
