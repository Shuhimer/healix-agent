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
    BpfProgram, SeccompAction,
    SeccompCmpArgLen::{Dword, Qword},
    SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule, TargetArch,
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
        ruleset(abi).map_err(io::Error::other).and_then(|r| enter(r, &filters(false)?))?;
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
        enter(r, &filters(l.network)?).map_err(why)?;
        Ok(start())
    })
}

/// What stays of the rights of an administrator. Everything else leads past the
/// rest: to the memory, files and lives of other programs, which Landlock
/// leaves to who has these rights, to other accounts, and to the kernel.
const KEPT: [u32; 4] = [
    1,  // CAP_DAC_OVERRIDE: a workspace may belong to somebody else. Landlock still decides.
    10, // CAP_NET_BIND_SERVICE
    11, // CAP_NET_BROADCAST
    14, // CAP_IPC_LOCK
];

/// Give up all but `KEPT`, for this thread and what it starts.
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
    // Rights that a later kernel adds are among them.
    let taken = || (0..64u32).filter(|c| !KEPT.contains(c));
    for c in taken().map(libc::c_ulong::from) {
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
    for c in taken() {
        now[c as usize / 32].iter_mut().for_each(|set| *set &= !(1 << (c % 32)));
    }
    // SAFETY: as above. What is not permitted cannot be ambient.
    last(unsafe { libc::syscall(libc::SYS_capset, &raw mut h, now.as_ptr()) })?;
    Ok(())
}

/// Limit this thread, for good.
fn enter(r: RulesetCreated, filters: &[BpfProgram; 3]) -> io::Result<()> {
    drop_rights()?;
    let status = r.restrict_self().map_err(io::Error::other)?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
        return Err(io::Error::other("Landlock was not enforced completely"));
    }
    filters.iter().try_for_each(|f| seccompiler::apply_filter(f).map_err(io::Error::other))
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

fn filters(network: bool) -> io::Result<[BpfProgram; 3]> {
    // `openat2` hides from a filter what it is asked for. Programs that find it
    // missing, as before Linux 5.6, use the older calls.
    let missing = [libc::SYS_openat2];
    // Attributes are more than names of a person's choice: access lists are among
    // them. `install` and `cp` do without if the disk has none.
    let without = [
        libc::SYS_setxattr,
        libc::SYS_lsetxattr,
        libc::SYS_fsetxattr,
        libc::SYS_removexattr,
        libc::SYS_lremovexattr,
        libc::SYS_fremovexattr,
        463, // setxattrat
        466, // removexattrat
    ];
    let all = |calls: &[i64]| calls.iter().map(|n| (*n, vec![])).collect();
    Ok([program(all(&missing), libc::ENOSYS)?, program(all(&without), libc::ENOTSUP)?, filter(network)?])
}

/// These calls fail with this error, all others work.
fn program(deny: BTreeMap<i64, Vec<SeccompRule>>, error: i32) -> io::Result<BpfProgram> {
    #[cfg(target_arch = "x86_64")]
    let deny = {
        // The same calls by their second number (x32), where ioctl has its own.
        const X32: i64 = 0x4000_0000;
        let second = |n| if n == libc::SYS_ioctl { 514 } else { n } | X32;
        let twice = |(n, rules): (i64, Vec<SeccompRule>)| [(second(n), rules.clone()), (n, rules)];
        deny.into_iter().flat_map(twice).collect::<BTreeMap<_, _>>()
    };
    #[cfg(target_arch = "x86_64")]
    let arch = TargetArch::x86_64;
    #[cfg(target_arch = "aarch64")]
    let arch = TargetArch::aarch64;
    // Programs for another architecture (32 bit) are ended.
    SeccompFilter::new(deny, SeccompAction::Allow, SeccompAction::Errno(error as u32), arch)
        .and_then(TryInto::try_into)
        .map_err(io::Error::other)
}

/// What changes a file without opening it for writing, so that Landlock does
/// not see it. Changing the mode and the times stays possible, because hardly any
/// program works without: only what gives a file the rights of its owner is
/// refused.
fn metadata(deny: &mut BTreeMap<i64, Vec<SeccompRule>>) -> Result<(), seccompiler::BackendError> {
    use SeccompCmpOp::{MaskedEq, Ne};
    let is = |n: u8, op, v: u32| SeccompCondition::new(n, Dword, op, v.into());
    // Setuid and setgid, in the argument with this number. With `flags`, only
    // if that makes a file; otherwise the mode is whatever was there. O_TMPFILE
    // holds O_DIRECTORY, so only its own bit is asked for.
    const MAKING: [u32; 2] = [libc::O_CREAT as u32, (libc::O_TMPFILE & !libc::O_DIRECTORY) as u32];
    let modes = |mode: u8, flags: Option<u8>| -> Result<Vec<SeccompRule>, seccompiler::BackendError> {
        let mut rules = vec![];
        for bit in [libc::S_ISUID, libc::S_ISGID] {
            let set = || is(mode, MaskedEq(bit.into()), bit);
            match flags {
                None => rules.push(SeccompRule::new(vec![set()?])?),
                Some(f) => {
                    for m in MAKING {
                        rules.push(SeccompRule::new(vec![set()?, is(f, MaskedEq(m.into()), m)?])?);
                    }
                }
            }
        }
        Ok(rules)
    };
    // Programs that copy files say again who owns them. That is no change.
    let (user, group) = (nix::unistd::geteuid().as_raw(), nix::unistd::getegid().as_raw());
    let owner = |at: u8| -> Result<Vec<SeccompRule>, seccompiler::BackendError> {
        let other = |n, id| SeccompRule::new(vec![is(n, Ne, id)?, is(n, Ne, u32::MAX)?]);
        Ok(vec![other(at, user)?, other(at + 1, group)?])
    };
    deny.insert(libc::SYS_fchown, owner(1)?);
    deny.insert(libc::SYS_fchownat, owner(2)?);
    deny.insert(libc::SYS_fchmod, modes(1, None)?);
    deny.insert(libc::SYS_fchmodat, modes(2, None)?);
    deny.insert(452, modes(2, None)?); // fchmodat2
    deny.insert(libc::SYS_mknodat, modes(2, None)?);
    deny.insert(libc::SYS_openat, modes(3, Some(2))?);
    #[cfg(target_arch = "x86_64")]
    {
        deny.insert(libc::SYS_chown, owner(1)?);
        deny.insert(libc::SYS_lchown, owner(1)?);
        deny.insert(libc::SYS_chmod, modes(1, None)?);
        deny.insert(libc::SYS_creat, modes(1, None)?);
        deny.insert(libc::SYS_mknod, modes(1, None)?);
        deny.insert(libc::SYS_open, modes(2, Some(1))?);
    }
    // file_setattr, and files by a number instead of a path.
    for n in [469, libc::SYS_open_by_handle_at] {
        deny.insert(n, vec![]);
    }
    Ok(())
}

/// Commands to a file or directory that is open for reading only, and that
/// change it all the same.
const CHANGING: [u32; 19] = [
    0x4008_6602, // FS_IOC_SETFLAGS: can be neither changed nor deleted
    0x4004_6602, // FS_IOC32_SETFLAGS
    0x401c_5820, // FS_IOC_FSSETXATTR
    0x4008_7602, // FS_IOC_SETVERSION
    0x4004_7602, // FS_IOC32_SETVERSION
    0x4008_6604, // EXT4_IOC_SETVERSION
    0x4004_6604, // EXT4_IOC32_SETVERSION
    0x800c_6613, // FS_IOC_SET_ENCRYPTION_POLICY
    0x4080_6685, // FS_IOC_ENABLE_VERITY: never written again
    // Subvolumes of btrfs, which come and go like directories.
    0x5000_9401, // SNAP_CREATE
    0x5000_940e, // SUBVOL_CREATE
    0x5000_940f, // SNAP_DESTROY
    0x5000_9417, // SNAP_CREATE_V2
    0x5000_9418, // SUBVOL_CREATE_V2
    0x4008_941a, // SUBVOL_SETFLAGS
    0x5000_943f, // SNAP_DESTROY_V2
    0xc0c8_9425, // SET_RECEIVED_SUBVOL
    libc::TIOCSTI as u32,
    libc::TIOCLINUX as u32,
];

/// A list of what is refused. Everything else is a matter of Landlock.
fn filter(network: bool) -> io::Result<BpfProgram> {
    let is = |n: u8, op, v: i64| SeccompCondition::new(n, Dword, op, v as u32 as u64);
    let build = || -> Result<BTreeMap<i64, Vec<SeccompRule>>, seccompiler::BackendError> {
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
        // Also typing into the terminal in which this program runs.
        let changing = CHANGING.into_iter().map(|c| SeccompRule::new(vec![is(1, Eq, c.into())?]));
        deny.insert(libc::SYS_ioctl, changing.collect::<Result<_, _>>()?);
        metadata(&mut deny)?;
        // Limits of another program: one of no time ends it. The number of a
        // process may be its own, but nobody here can tell. Asking is allowed.
        let others = vec![is(0, Ne, 0)?, SeccompCondition::new(2, Qword, Ne, 0)?];
        deny.insert(libc::SYS_prlimit64, vec![SeccompRule::new(others)?]);
        // The keys that the kernel keeps for the account.
        for n in [libc::SYS_add_key, libc::SYS_request_key, libc::SYS_keyctl] {
            deny.insert(n, vec![]);
        }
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
        Ok(deny)
    };
    program(build().map_err(io::Error::other)?, libc::EPERM)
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
            enter(r, &filters(false)?)?;
            assert!(std::fs::write(d.join("ws/x"), "x").is_err() && std::fs::write(d.join("outside/x"), "x").is_err());
            Ok(())
        })
        .unwrap();
    }

    fn errno() -> i32 {
        io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    /// A file can also begin with the rights of its owner.
    #[test]
    fn no_file_is_made_with_the_rights_of_its_owner() {
        use std::os::unix::fs::OpenOptionsExt;
        let d = tempfile::tempdir().unwrap();
        let d = d.path().canonicalize().unwrap();
        let l = Resolved { write: vec![(d.clone(), vec![])], no_read: vec![], read: vec![] };
        let r = rules(&l, abi().expect("NOT RUN: no Landlock"), None).unwrap();
        in_thread(|| {
            enter(r, &filters(false)?)?;
            let make = |name: &str, mode| {
                std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(d.join(name)).is_ok()
            };
            assert!(make("plain", 0o755) && !make("user", 0o4755) && !make("group", 0o2755));
            // A file without a name can get one afterwards.
            let nameless = |mode| {
                let f = std::fs::OpenOptions::new().write(true).custom_flags(libc::O_TMPFILE).mode(mode).open(&d);
                f.map(|_| ()).map_err(|e| e.raw_os_error())
            };
            assert_eq!(nameless(0o755), Ok(()));
            assert_eq!([nameless(0o4755), nameless(0o2755)], [Err(Some(libc::EPERM)); 2]);
            Ok(())
        })
        .unwrap();
    }

    /// The numbers by which some kernels know the same calls a second time.
    #[test]
    fn the_filter_knows_all_calls() {
        in_thread(|| {
            enter(ruleset(abi().expect("NOT RUN: no Landlock")).map_err(io::Error::other)?, &filters(false)?)?;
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
            for n in [libc::SYS_add_key, libc::SYS_request_key, libc::SYS_keyctl, libc::SYS_open_by_handle_at] {
                assert_eq!(call(n, 0, 0), refused, "{n}");
            }
            for c in CHANGING {
                assert_eq!(call(libc::SYS_ioctl, 0, c.into()), refused, "{c:x}");
            }
            for n in [libc::SYS_setxattr, libc::SYS_lremovexattr, 463, 466] {
                assert_eq!(call(n, 0, 0), (-1, Some(libc::ENOTSUP)), "{n}");
            }
            assert_eq!(call(469, 0, 0), refused);
            // As before Linux 5.6, so that programs use the calls that can be judged.
            assert_eq!(call(libc::SYS_openat2, 0, 0), (-1, Some(libc::ENOSYS)));
            // Of a file that is not open: refused before anybody looks for it.
            let none = |r: (i64, Option<i32>)| r == (-1, Some(libc::EBADF));
            for mode in [0o4755, 0o2755, 0o6000] {
                assert_eq!(call(libc::SYS_fchmod, 999, mode), refused, "{mode:o}");
            }
            assert!(none(call(libc::SYS_fchmod, 999, 0o1777)));
            let me = i64::from(nix::unistd::geteuid().as_raw());
            assert_eq!(call(libc::SYS_fchown, 999, me + 1), refused);
            // SAFETY: nothing is open with this number.
            unsafe {
                assert_eq!((libc::fchown(999, u32::MAX, u32::MAX), errno()), (-1, libc::EBADF));
                assert_eq!((libc::fchown(999, me as u32, u32::MAX), errno()), (-1, libc::EBADF));
                assert_eq!(
                    (libc::fchown(999, u32::MAX, nix::unistd::getegid().as_raw() + 1), errno()),
                    (-1, libc::EPERM)
                );
            }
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
