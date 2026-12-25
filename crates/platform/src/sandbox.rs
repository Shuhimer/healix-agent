//! Commands that can reach only a part of the system. Nothing is invented
//! here: Landlock and seccomp on Linux, Seatbelt on macOS. Windows has nothing
//! that would keep this promise, so there it is not available.
//!
//! Whoever asks for limits gets them or an error. A program never starts
//! without the limits that were asked for.
use healix_core::i18n::Said;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

#[cfg(target_os = "linux")]
mod linux;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod seatbelt;

/// What a command and everything that it starts may do. Reading is allowed
/// but for what is named here, writing only where it is named.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Limits {
    /// Directories and files that may be changed.
    pub write: Vec<PathBuf>,
    /// The same, although they are inside `own`.
    pub private: Vec<PathBuf>,
    /// The program's own files: neither read nor changed, but for `private`
    /// and `read`.
    pub own: Vec<PathBuf>,
    /// Read, although inside `own`.
    pub read: Vec<PathBuf>,
    /// Neither read nor changed. A directory in `write` that is inside of one
    /// of these stays open.
    pub no_read: Vec<PathBuf>,
    /// Not changed, also inside of `write`.
    pub no_write: Vec<PathBuf>,
    pub network: bool,
}

/// What this system can do for a sandbox.
#[derive(Debug, Clone, PartialEq)]
pub struct Support {
    pub means: &'static str,
    /// Whether programs outside cannot be sent signals.
    pub signals: bool,
    /// Whether devices that may be read cannot be given commands (ioctl).
    pub devices: bool,
}

/// Whether there is a sandbox here. Tried out once, not read from a version.
pub fn support() -> Result<Support, Said> {
    static SUPPORT: OnceLock<Result<Support, Said>> = OnceLock::new();
    SUPPORT.get_or_init(probe).clone()
}

fn probe() -> Result<Support, Said> {
    #[cfg(target_os = "linux")]
    return linux::probe();
    #[cfg(target_os = "macos")]
    return seatbelt::probe();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Err(Said::new("e.sandbox_not_on_this_system"))
}

/// The name of a place without links, also if its last parts do not exist.
pub fn real(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.into());
    for dir in p.ancestors() {
        let Ok(mut out) = dir.canonicalize() else { continue };
        for c in p.strip_prefix(dir).unwrap_or(Path::new("")).components() {
            match c {
                Component::ParentDir => drop(out.pop()),
                Component::CurDir => {}
                c => out.push(c),
            }
        }
        return out;
    }
    p
}

/// `Limits` with real names and without what cancels itself.
#[derive(Debug)]
struct Resolved {
    /// Where writing is allowed, each with what is excepted inside of it.
    write: Vec<(PathBuf, Vec<PathBuf>)>,
    /// What is closed, but for what follows and `write`.
    no_read: Vec<PathBuf>,
    read: Vec<PathBuf>,
}

impl Limits {
    fn resolve(&self) -> Resolved {
        let all = |l: &[PathBuf]| -> Vec<PathBuf> { l.iter().map(|p| real(p)).collect() };
        let (own, no_write) = (all(&self.own), all(&self.no_write));
        // What does not exist cannot be read either.
        let hidden: Vec<PathBuf> = all(&self.no_read).into_iter().filter(|p| p.exists()).collect();
        let within = |p: &Path, l: &[PathBuf]| l.iter().any(|d| p.starts_with(d));
        let inside = |root: &Path| -> Vec<PathBuf> {
            // What cannot be read cannot be moved to where it could be.
            let closed = own.iter().chain(&no_write).chain(hidden.iter().filter(|d| *d != root));
            closed.filter(|d| d.starts_with(root)).cloned().collect()
        };
        let mut write = vec![];
        for p in all(&self.write) {
            if p.exists() && !within(&p, &own) && !within(&p, &no_write) {
                write.push((p.clone(), inside(&p)));
            }
        }
        for p in all(&self.private) {
            if p.exists() && !within(&p, &no_write) {
                write.push((p.clone(), inside(&p).into_iter().filter(|d| *d != p).collect()));
            }
        }
        let read = all(&self.read).into_iter().filter(|p| p.exists() && !within(p, &hidden)).collect();
        Resolved { write, read, no_read: own.iter().chain(&hidden).cloned().collect() }
    }

    /// Directories that may be changed, but where nothing new can be made
    /// directly, because something protected is inside. Only Landlock needs it.
    pub fn closed(&self) -> Vec<PathBuf> {
        let mut out = vec![];
        if cfg!(target_os = "linux") {
            for (root, except) in self.resolve().write {
                for d in except.iter().flat_map(|e| e.ancestors().skip(1)).filter(|d| d.starts_with(&root)) {
                    if !out.contains(&d.to_path_buf()) {
                        out.push(d.into());
                    }
                }
            }
            out.sort();
        }
        out
    }

    /// Call `start`, which starts a program, so that the program is limited.
    /// `tty` is the terminal that it gets.
    #[cfg(target_os = "linux")]
    pub(crate) fn start<T: Send>(&self, tty: Option<&Path>, start: impl FnOnce() -> T + Send) -> io::Result<T> {
        support().map_err(io::Error::other)?;
        linux::start(self, tty, start)
    }

    /// The program and arguments that start `argv` with these limits.
    #[cfg(target_os = "macos")]
    pub(crate) fn wrap(&self, argv: &[String]) -> io::Result<Vec<String>> {
        support().map_err(io::Error::other)?;
        Ok(seatbelt::wrap(&self.resolve(), self.network, argv))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(crate) fn refuse(&self) -> io::Error {
        io::Error::other(support().err().unwrap_or(Said::new("e.sandbox_not_on_this_system")))
    }
}
