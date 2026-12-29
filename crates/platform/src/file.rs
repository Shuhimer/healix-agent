//! Replacing the content of a file, so that it stays the same file to others.
use anyhow::{Context, Result};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

/// Which file stands under a name, and its state. Whoever writes to it, changes
/// its attributes or puts another in its place changes this too.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Mark {
    pub file: String,
    pub state: String,
}

/// `None` where the system does not tell enough, as on Windows.
#[cfg(unix)]
pub fn mark(m: &Metadata) -> Option<Mark> {
    use std::os::unix::fs::MetadataExt;
    // The number of a file that is gone is given to another one.
    let born = m.created().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let state = format!("{} {}.{} {}.{}", m.size(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    Some(Mark { file: format!("{} {} {born}", m.dev(), m.ino()), state })
}
#[cfg(not(unix))]
pub fn mark(_: &Metadata) -> Option<Mark> {
    None
}
/// Whether [`mark`] tells anything here.
pub const MARKS: bool = cfg!(unix);

/// Write a whole file, through a temporary one so that nobody sees half of it.
///
/// Its owner and permissions stay. Where that is not possible in this way, or
/// the file has several names, it is written where it is: another file under one
/// of the names would leave the others with what was there before. If something
/// else stands where it is prepared, that is an error.
pub fn replace(p: &Path, content: &[u8]) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).with_context(|| d.display().to_string())?;
    }
    // Follow a symlink so that the link itself is not replaced.
    let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let old = p.metadata().ok();
    let r = match &old {
        Some(m) if names(m) > 1 => in_place(&p, content),
        Some(_) => beside(&p, content, old.as_ref()).or_else(|e| {
            use std::io::ErrorKind::{AlreadyExists, FileTooLarge, QuotaExceeded, StorageFull, WriteZero};
            // Without space, writing over the file could leave half of each.
            if matches!(e.kind(), AlreadyExists | FileTooLarge | QuotaExceeded | StorageFull | WriteZero) {
                return Err(e);
            }
            tracing::debug!("{} is written in place: {e}", p.display());
            in_place(&p, content)
        }),
        None => beside(&p, content, None),
    };
    r.with_context(|| p.display().to_string())
}

fn beside(p: &Path, content: &[u8], old: Option<&Metadata>) -> std::io::Result<()> {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let tmp = p.with_file_name(format!(".{name}.tmp{}", std::process::id()));
    let write = || {
        let mut o = OpenOptions::new();
        o.write(true).create_new(true);
        if old.is_some() {
            private(&mut o);
        }
        let mut f = match o.open(&tmp) {
            // What a process that was killed has left. A link goes, not its target.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && std::fs::remove_file(&tmp).is_ok() => {
                o.open(&tmp)?
            }
            // Windows says only that access is denied where a directory stands.
            Err(_) if tmp.symlink_metadata().is_ok() => return Err(std::io::ErrorKind::AlreadyExists.into()),
            r => r?,
        };
        f.write_all(content)?;
        if let Some(m) = old {
            // First the owner, because that takes away some permissions.
            same_owner(&f, m)?;
            f.set_permissions(m.permissions())?;
        }
        drop(f);
        std::fs::rename(&tmp, p)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&tmp)))
}

fn in_place(p: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut before = vec![];
    File::open(p)?.read_to_end(&mut before)?;
    let write = |content: &[u8]| {
        // Not emptied first: a full disk shows before anything is lost.
        let mut f = OpenOptions::new().write(true).open(p)?;
        f.write_all(content)?;
        f.set_len(content.len() as u64)
    };
    write(content).inspect_err(|_| drop(write(&before)))
}

/// Nobody else may read the content before the file has its permissions.
#[cfg(unix)]
fn private(o: &mut OpenOptions) {
    std::os::unix::fs::OpenOptionsExt::mode(o, 0o600);
}
#[cfg(not(unix))]
fn private(_: &mut OpenOptions) {}

#[cfg(unix)]
fn same_owner(f: &File, old: &Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let new = f.metadata()?;
    let differs = |a: u32, b: u32| (a != b).then_some(b);
    let (uid, gid) = (differs(new.uid(), old.uid()), differs(new.gid(), old.gid()));
    if uid.is_some() || gid.is_some() { std::os::unix::fs::fchown(f, uid, gid) } else { Ok(()) }
}
#[cfg(not(unix))]
fn same_owner(_: &File, _: &Metadata) -> std::io::Result<()> {
    Ok(())
}

/// How many names a file has, where the system says so.
#[cfg(unix)]
fn names(m: &Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::nlink(m)
}
#[cfg(not(unix))]
fn names(_: &Metadata) -> u64 {
    1
}

/// A file with more than one name may also be writable outside the workspace.
pub fn single_name(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let Ok(f) = File::open(path) else { return false };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file remains open and info points at writable storage.
        unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) != 0 && info.nNumberOfLinks == 1 }
    }
    #[cfg(not(windows))]
    {
        path.metadata().is_ok_and(|m| names(&m) == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_files_and_changed_ones() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/새 파일");
        for s in ["long content", "x", ""] {
            replace(&p, s.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&p).unwrap(), s);
            in_place(&p, s.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&p).unwrap(), s);
        }
        assert!(replace(d.path(), b"x").is_err(), "a directory");
        let tmp = p.with_file_name(format!(".새 파일.tmp{}", std::process::id()));
        std::fs::write(&tmp, "left by one that was killed").unwrap();
        replace(&p, b"y").unwrap();
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1, "nothing is left over");
        std::fs::create_dir(&tmp).unwrap();
        assert!(replace(&p, b"z").is_err(), "somebody else uses the place");
        assert_eq!(std::fs::read(&p).unwrap(), b"y");
    }
}
