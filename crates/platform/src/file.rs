//! Replacing the content of a file, so that it stays the same file to others.
use anyhow::{Context, Result};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

/// Write a whole file, through a temporary one so that nobody sees half of it.
///
/// Its owner and permissions stay. Where that is not possible in this way, or
/// the file has several names, it is written where it is: another file under one
/// of the names would leave the others with what was there before.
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
            tracing::debug!("{} is written in place: {e}", p.display());
            in_place(&p, content)
        }),
        None => beside(&p, content, None),
    };
    r.with_context(|| p.display().to_string())
}

fn beside(p: &Path, content: &[u8], old: Option<&Metadata>) -> std::io::Result<()> {
    let tmp = p.with_file_name(format!(".{}.tmp", healix_core::new_id("w")));
    let write = || {
        let mut o = OpenOptions::new();
        o.write(true).create_new(true);
        if old.is_some() {
            private(&mut o);
        }
        let mut f = o.open(&tmp)?;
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
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1, "nothing is left over");
    }
}
