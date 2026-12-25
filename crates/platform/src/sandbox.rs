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
///
/// What opens something for writing is named without links ([`real`]). A name
/// that has become a link since then opens nothing, because an earlier command
/// may have made it. What closes something may be a link. Then it closes the
/// link as well, or another command could take that away.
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

/// The links that a name leads over, each named without other links, and where
/// it ends. As in [`real`], the last parts need not exist.
pub fn links(p: &Path) -> (Vec<PathBuf>, PathBuf) {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.into());
    let mut todo: Vec<PathBuf> = p.components().rev().map(|c| PathBuf::from(c.as_os_str())).collect();
    let (mut at, mut links) = (PathBuf::new(), vec![]);
    while let Some(c) = todo.pop() {
        if c.as_os_str() == ".." {
            at.pop();
            continue;
        }
        let next = at.join(&c);
        match std::fs::read_link(&next) {
            // More than any system follows: a circle, which ends nowhere.
            Ok(_) if links.len() > 64 => break,
            Ok(to) => {
                links.push(next);
                // An absolute one begins anew, because `join` does.
                todo.extend(to.components().rev().map(|c| PathBuf::from(c.as_os_str())));
            }
            Err(_) => at = next,
        }
    }
    (links, real(&at))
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
        let mut links = vec![];
        let mut closed = |l: &[PathBuf]| -> Vec<PathBuf> {
            let ways = l.iter().map(|p| self::links(p));
            ways.map(|(l, end)| (links.extend(l), end).1).collect()
        };
        let (own, no_write, mut hidden) = (closed(&self.own), closed(&self.no_write), closed(&self.no_read));
        let within = |p: &Path, l: &[PathBuf]| l.iter().any(|d| p.starts_with(d));
        let opened = |l: &[PathBuf]| -> Vec<PathBuf> {
            l.iter().filter(|p| p.exists() && real(p) == **p && !within(p, &no_write)).cloned().collect()
        };
        let (mut shared, private) = (opened(&self.write), opened(&self.private));
        shared.retain(|p| !within(p, &own));
        // What does not exist cannot be read. But a command could make it, and
        // keep a way to what is written there later.
        hidden.retain(|p| p.exists() || within(p, &shared) || within(p, &private));
        let inside = |root: &Path| -> Vec<PathBuf> {
            // What cannot be read cannot be moved to where it could be.
            let closed = own.iter().chain(&no_write).chain(&links).chain(hidden.iter().filter(|d| *d != root));
            closed.filter(|d| d.starts_with(root)).cloned().collect()
        };
        let mut write: Vec<_> = shared.iter().map(|p| (p.clone(), inside(p))).collect();
        write.extend(private.iter().map(|p| (p.clone(), inside(p).into_iter().filter(|d| d != p).collect())));
        let all = |l: &[PathBuf]| -> Vec<PathBuf> { l.iter().map(|p| real(p)).collect() };
        let read = all(&self.read).into_iter().filter(|p| p.exists() && !within(p, &hidden)).collect();
        Resolved { write, read, no_read: own.iter().chain(&hidden).cloned().collect() }
    }

    /// Directories that may be changed, but where nothing new can be made
    /// directly, because something protected is inside. Only Landlock needs it.
    /// Each with what that is, the first if there are several.
    pub fn closed(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut out: Vec<(PathBuf, PathBuf)> = vec![];
        if cfg!(target_os = "linux") {
            for (root, except) in self.resolve().write {
                for e in &except {
                    for d in e.ancestors().skip(1).filter(|d| d.starts_with(&root)) {
                        if !out.iter().any(|(o, _)| o == d) {
                            out.push((d.into(), e.clone()));
                        }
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

    /// The program and arguments that start `argv` with these limits. `tty` is
    /// the terminal that it gets.
    #[cfg(target_os = "macos")]
    pub(crate) fn wrap(&self, argv: &[String], tty: Option<&Path>) -> io::Result<Vec<String>> {
        support().map_err(io::Error::other)?;
        let why = |e: io::Error| io::Error::other(Said::new("e.sandbox_does_not_hold").with("why", e));
        seatbelt::wrap(&self.resolve(), self.network, tty, argv).map_err(why)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(crate) fn refuse(&self) -> io::Error {
        io::Error::other(support().err().unwrap_or(Said::new("e.sandbox_not_on_this_system")))
    }
}
