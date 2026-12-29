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

/// A regular file under a name, no link, with its state. `None` where the
/// system does not tell enough.
#[cfg(unix)]
pub fn look(p: &Path) -> Option<(Mark, Metadata)> {
    use std::os::unix::fs::MetadataExt;
    let m = p.symlink_metadata().ok().filter(Metadata::is_file)?;
    // The number of a file that is gone is given to another one.
    let born = m.created().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let state = format!("{} {}.{} {}.{}", m.size(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    Some((Mark { file: format!("{} {} {born}", m.dev(), m.ino()), state }, m))
}
/// On Windows only for files on a disk of this computer with NTFS. Other file
/// systems there have coarse times or numbers that change (ADR 78).
#[cfg(windows)]
pub fn look(p: &Path) -> Option<(Mark, Metadata)> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // Who asks only for this hinders nobody and is hindered by nobody.
    let share = FILE_SHARE_READ | FILE_SHARE_DELETE | FILE_SHARE_WRITE;
    ntfs::of(&ntfs::open(p, FILE_READ_ATTRIBUTES, share)?)
}
#[cfg(not(any(unix, windows)))]
pub fn look(_: &Path) -> Option<(Mark, Metadata)> {
    None
}

/// The state of a file that is about to go, if what is kept of it is all that
/// there is, and nobody is writing to it.
#[cfg(windows)]
pub fn before_it_goes(p: &Path) -> Option<Mark> {
    use windows_sys::Win32::Foundation::GENERIC_READ;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
    // This fails if another program has it open for writing. The times of a
    // file are only certain when that one has closed it.
    let f = ntfs::open(p, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE)?;
    let (mark, _) = ntfs::of(&f)?;
    ntfs::only_its_content(&f).then_some(mark)
}
#[cfg(not(windows))]
pub fn before_it_goes(p: &Path) -> Option<Mark> {
    look(p).map(|l| l.0)
}

/// The state of any file, to see whether it changed. Less certain where
/// [`look`] knows nothing.
pub fn state(p: &Path) -> Option<Mark> {
    let rough = || {
        let m = p.symlink_metadata().ok().filter(|m| cfg!(windows) && m.is_file())?;
        Some(Mark { file: String::new(), state: format!("{} {:?} {:?}", m.len(), m.modified(), m.created()) })
    };
    look(p).map(|l| l.0).or_else(rough)
}

/// Whether [`look`] tells anything here.
pub const MARKS: bool = cfg!(any(unix, windows));

#[cfg(windows)]
mod ntfs {
    use super::*;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::*;

    pub fn open(p: &Path, access: u32, share: u32) -> Option<File> {
        // Of a link the link itself, and nothing is fetched from elsewhere.
        let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
        OpenOptions::new().access_mode(access).share_mode(share).custom_flags(flags).open(p).ok()
    }

    fn info<T: Default>(f: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> Option<T> {
        let mut out = T::default();
        let size = std::mem::size_of::<T>() as u32;
        // SAFETY: the file owns the handle, and `out` is writable for its size.
        let ok = unsafe { GetFileInformationByHandleEx(f.as_raw_handle(), class, (&raw mut out).cast(), size) };
        (ok != 0).then_some(out)
    }

    /// Whether a file is on a disk of this computer that has NTFS. A network
    /// drive can say that of itself too, but its files have other paths.
    fn is_here(f: &File) -> bool {
        let mut path = [0u16; 1024];
        // SAFETY: the buffer is as long as it is said to be.
        let n = unsafe {
            GetFinalPathNameByHandleW(f.as_raw_handle(), path.as_mut_ptr(), path.len() as u32, VOLUME_NAME_DOS)
        };
        let path = String::from_utf16_lossy(path.get(..n as usize).unwrap_or_default());
        let drive = path.strip_prefix(r"\\?\").and_then(|p| p.split_once(r":\"));
        let mut kind = [0u16; 32];
        // SAFETY: as above, and what is not asked for may be null.
        let known = unsafe {
            GetVolumeInformationByHandleW(
                f.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                kind.as_mut_ptr(),
                kind.len() as u32,
            )
        };
        let kind = String::from_utf16_lossy(kind.split(|c| *c == 0).next().unwrap_or_default());
        drive.is_some_and(|d| d.0.len() == 1) && known != 0 && kind == "NTFS"
    }

    pub fn of(f: &File) -> Option<(Mark, Metadata)> {
        let m = f.metadata().ok()?;
        // Links, and files of which only the name is here.
        if !m.is_file() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !is_here(f) {
            return None;
        }
        let id: FILE_ID_INFO = info(f, FileIdInfo)?;
        let times: FILE_BASIC_INFO = info(f, FileBasicInfo)?;
        let more: FILE_STANDARD_INFO = info(f, FileStandardInfo)?;
        // Without one of these times nobody could see a change.
        if more.NumberOfLinks != 1
            || more.DeletePending
            || [times.CreationTime, times.LastWriteTime, times.ChangeTime].iter().any(|t| *t <= 0)
        {
            return None;
        }
        let number = u128::from_le_bytes(id.FileId.Identifier);
        // A number is given again, and so is the time of creation, but not both.
        let file = format!("{:x} {number:x} {}", id.VolumeSerialNumber, times.CreationTime);
        let state = format!("{} {} {}", more.EndOfFile, times.LastWriteTime, times.ChangeTime);
        Some((Mark { file, state }, m))
    }

    /// Whether a file has nothing beside its content that would be lost: other
    /// streams, or that only its owner can read it.
    pub fn only_its_content(f: &File) -> bool {
        const PRIVATE: u32 = FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_SYSTEM;
        // Aligned as the structure has to be. More does not fit and is an error.
        let mut streams = [0u64; 128];
        let size = std::mem::size_of_val(&streams) as u32;
        // SAFETY: as above, and the buffer is long enough for one structure.
        let one = unsafe {
            GetFileInformationByHandleEx(f.as_raw_handle(), FileStreamInfo, streams.as_mut_ptr().cast(), size) != 0
                && (*streams.as_ptr().cast::<FILE_STREAM_INFO>()).NextEntryOffset == 0
        };
        one && f.metadata().is_ok_and(|m| m.file_attributes() & PRIVATE == 0)
    }
}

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

    /// On Windows the disk of these tests has to be NTFS.
    #[test]
    fn a_file_is_known_again_until_somebody_changes_it() {
        let d = tempfile::tempdir().unwrap();
        let (p, q) = (d.path().join("a"), d.path().join("b"));
        let mark = |p: &Path| look(p).map(|l| l.0);
        std::fs::write(&p, "x").unwrap();
        let was = mark(&p).unwrap();
        std::fs::read(&p).unwrap();
        assert_eq!(
            (mark(&p), before_it_goes(&p), state(&p)),
            (Some(was.clone()), Some(was.clone()), Some(was.clone()))
        );
        // Of the same length.
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(&p, "y").unwrap();
        let now = mark(&p).unwrap();
        assert!(now.file == was.file && now.state != was.state, "{was:?} {now:?}");
        std::fs::write(&q, "y").unwrap();
        assert_ne!(mark(&q).unwrap().file, now.file, "another file");
        assert!(look(d.path()).is_none() && look(&d.path().join("none")).is_none());
        // It has the name, but it is not that file.
        std::fs::rename(&q, &p).unwrap();
        assert_ne!(mark(&p).unwrap().file, now.file);
        #[cfg(windows)]
        {
            let open = OpenOptions::new().append(true).open(&p).unwrap();
            assert!(mark(&p).is_some() && before_it_goes(&p).is_none(), "somebody may be writing");
            drop(open);
            assert!(before_it_goes(&p).is_some());
            // `join("a:more")` would be a file on the drive A.
            let mut stream = p.clone().into_os_string();
            stream.push(":more");
            std::fs::write(stream, "z").unwrap();
            assert!(mark(&p).is_some() && before_it_goes(&p).is_none(), "more than its content");
            std::fs::write(&q, "y").unwrap();
            std::fs::hard_link(&q, d.path().join("c")).unwrap();
            assert!(mark(&q).is_none(), "a second name");
        }
    }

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
