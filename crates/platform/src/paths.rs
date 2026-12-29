//! What a path is before anything is opened there.
use std::fs::FileType;
use std::path::Path;

/// Whether a file is a device and holds no data itself.
#[cfg(unix)]
pub fn is_device(kind: &FileType) -> bool {
    use std::os::unix::fs::FileTypeExt;
    kind.is_block_device() || kind.is_char_device()
}
#[cfg(not(unix))]
pub fn is_device(_: &FileType) -> bool {
    false
}

/// Whether a name stands for a device in every directory, such as `COM1`.
pub fn is_device_name(p: &Path) -> bool {
    cfg!(windows) && p.file_name().is_some_and(|n| reserved(&n.to_string_lossy()))
}

fn reserved(name: &str) -> bool {
    let stem = name.split(['.', ':']).next().unwrap_or("").trim_end().to_lowercase();
    matches!(stem.as_str(), "con" | "aux" | "prn" | "conin$" | "conout$")
        || ["com", "lpt"].iter().any(|d| stem.strip_prefix(d).is_some_and(|n| n.chars().count() == 1))
}

/// Whether a word of a command or a path leads to another computer, or around
/// the names of files. Windows sends the name of the user there as soon as
/// anything looks for the file.
pub fn is_remote(word: &str) -> bool {
    cfg!(windows) && has_share(word)
}

fn has_share(word: &str) -> bool {
    let sign = |c: char| c == '/' || c == '\\';
    let c: Vec<char> = word.chars().collect();
    (1..c.len()).any(|i| {
        let before = i.checked_sub(2).map(|b| c[b]);
        sign(c[i - 1])
            && sign(c[i])
            // `http://`, but not `-Path:\\host`.
            && !(before == Some(':') && c[i - 1] == '/' && !word.starts_with('-'))
            // In the middle of a path it means nothing.
            && (word.starts_with('-') || before.is_none_or(|b| !b.is_alphanumeric() && b != '.'))
    })
}

/// Whether a word names a file on Windows so that every program there means the
/// same one, and nothing else than its text says where it is. A list of what is
/// known to be plain: `C:x`, `\\?\`, `a:b`, `PROGRA~1`, `NUL.txt`, `a.` and
/// patterns are not. `slash`: `/` parts directories, and `blank`: a name may
/// have blanks. Nothing is looked up.
pub fn is_plain_on_windows(word: &str, slash: bool, blank: bool) -> bool {
    let sign = |c: char| c == '\\' || slash && c == '/';
    let mut c = word.chars();
    let drive = (c.next(), c.next(), c.next());
    let rest = match drive {
        (Some(d), Some(':'), Some(s)) if d.is_ascii_alphabetic() && sign(s) => &word[3..],
        _ => word,
    };
    let known = |c: char| c.is_alphanumeric() || "._-+".contains(c) || blank && c == ' ';
    let plain = |(i, part): (usize, &str)| {
        // In front it is only the directory where the command runs.
        i == 0 && part == "." && rest.len() == word.len() && rest.len() > 2
            || !part.is_empty()
                && part.chars().all(known)
                && !part.starts_with(' ')
                && !part.ends_with(['.', ' '])
                && !reserved(part)
                && !part.split('.').next().is_some_and(|s| s.trim_end().eq_ignore_ascii_case("nul"))
    };
    // Longer ones are cut, refused or allowed, depending on the settings.
    word.encode_utf16().count() <= MAX_PLAIN && !word.starts_with('-') && rest.split(sign).enumerate().all(plain)
}

/// So that no program comes near the 260 characters of `MAX_PATH`.
const MAX_PLAIN: usize = 240;

/// Whether two paths are one directory. Another spelling counts only if the disk
/// says so: `K` can also be the sign for kelvin, and `Work` can stand beside
/// `work`.
fn is_same(a: &Path, b: &Path) -> bool {
    let fold = |p: &Path| p.to_string_lossy().to_lowercase();
    a == b || fold(a) == fold(b) && leads_to_same(a, b)
}
#[cfg(unix)]
fn leads_to_same(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| p.metadata().ok().map(|m| (m.dev(), m.ino()));
    id(a).is_some_and(|a| id(b) == Some(a))
}
#[cfg(not(unix))]
fn leads_to_same(a: &Path, b: &Path) -> bool {
    a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// Whether a path is certainly in a directory, for permitting something there.
/// Both without links. What only looks alike in small letters is not inside.
pub fn is_inside(p: &Path, dir: &Path) -> bool {
    p.starts_with(dir) || p.ancestors().any(|a| is_same(a, dir))
}

/// An absolute path of Windows as if no part named a stream: `x\\.git::$DATA` is
/// `x\\.git`. `None` if none does. Only the text is looked at.
pub fn without_streams(p: &str) -> Option<String> {
    let start = if p.starts_with(r"\\?\") || p.starts_with(r"\\.\") { 4 } else { 0 };
    let b = p.as_bytes();
    let drive = b.get(start).is_some_and(u8::is_ascii_alphabetic) && b.get(start + 1) == Some(&b':');
    let (front, rest) = p.split_at(start + if drive { 2 } else { 0 });
    let sign = ['/', '\\'];
    let part = |c: &str| {
        let name = c.trim_end_matches(sign);
        // Windows takes away what is at the end.
        let own = name.split_once(':').map_or(name, |n| n.0.trim_end_matches(['.', ' ']));
        format!("{own}{}", &c[name.len()..])
    };
    rest.contains(':').then(|| format!("{front}{}", rest.split_inclusive(sign).map(part).collect::<String>()))
}

/// Whether the way from one of these directories to a file goes only through
/// directories themselves: no link, junction, mounted volume or place of a cloud
/// service, also not at its end. `suffixes`: also as programs of Cygwin and
/// MSYS see it, such as those of Git, which take `x.exe` and `x.lnk` for `x`
/// and some small files for links.
pub fn is_direct(p: &Path, from: &[&Path], suffixes: bool) -> bool {
    let on_drive = |p: &Path| {
        let p = p.to_string_lossy();
        !cfg!(windows) || p.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && p.get(1..3) == Some(r":\")
    };
    if !on_drive(p) || p.as_os_str().to_string_lossy().encode_utf16().count() > MAX_PLAIN {
        return false;
    }
    for at in p.ancestors() {
        if from.iter().any(|f| is_same(at, f)) {
            return true;
        }
        let fine = match at.symlink_metadata() {
            Ok(m) => !leads_away(&m, suffixes) && (at == p || m.is_dir()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let other = |s: &str| {
                    let mut name = at.file_name().unwrap_or_default().to_owned();
                    name.push(s);
                    at.with_file_name(name).symlink_metadata().is_ok()
                };
                !(suffixes && [".exe", ".lnk", ".exe.lnk"].iter().any(|s| other(s)))
            }
            Err(_) => false,
        };
        if !fine {
            return false;
        }
    }
    false
}

#[cfg(windows)]
fn leads_away(m: &std::fs::Metadata, small_files: bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM};
    let has = |a| m.file_attributes() & a != 0;
    has(FILE_ATTRIBUTE_REPARSE_POINT) || small_files && m.is_file() && has(FILE_ATTRIBUTE_SYSTEM)
}
#[cfg(not(windows))]
fn leads_away(m: &std::fs::Metadata, _: bool) -> bool {
    m.is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_found_wherever_a_value_begins() {
        for w in [
            r"\\host\share",
            "//host/share",
            r"\/host\x",
            r"\\?\C:\x",
            r"\\.\PhysicalDrive0",
            r"-Path:\\host\x",
            "-f//host/x",
            "--file=//host/x",
            r"a,\\host\x",
            r"@\\host\x",
            r"'\\host\x",
        ] {
            assert!(has_share(w), "{w}");
        }
        for w in ["http://host/x", r"C:\x\y", "a//b", "/s", "x", "", r"src\\x"] {
            assert!(!has_share(w), "{w}");
        }
        assert_eq!(is_remote("//host/share"), cfg!(windows));
    }

    #[test]
    fn only_plain_names_are_plain_on_windows() {
        let go = |w: &str| is_plain_on_windows(w, true, true);
        for w in [
            "a",
            r"a\b.txt",
            "a/b.txt",
            r".\a",
            "./a/b",
            ".gitignore",
            r"C:\x\y",
            "d:/x",
            "작업/새 파일.md",
            "a-b_c+d",
            "console",
            "com",
            "com10",
            "null",
            "x.con",
            ".git",
            "a..b",
        ] {
            assert!(go(w), "{w}");
        }
        for w in [
            "",
            ".",
            "..",
            r".\",
            r"..\a",
            r"a\..\b",
            r"a\.\b",
            r"a\",
            "a//b",
            r"\a",
            "/a",
            "C:",
            "C:a",
            r"C:.\a",
            r"C:\",
            r"C:\.\a",
            r"\\host\s",
            r"\\?\C:\a",
            r"\\.\C:",
            r"\??\C:\a",
            "a:b",
            "a::$DATA",
            ".git::$INDEX_ALLOCATION",
            "a.",
            "a ",
            "a. ",
            " a",
            r"a \b",
            r".git.\x",
            ".git ",
            "PROGRA~1",
            "GIT~1/x",
            "~",
            "~/x",
            "a*",
            "a?",
            "a[b]",
            "$x",
            "%x%",
            "!x!",
            "^x",
            "`x",
            "a,b",
            "a;b",
            "a=b",
            "@x",
            "#x",
            "'a'",
            "\"a\"",
            "(a)",
            "{a}",
            "a&b",
            "a|b",
            "a>b",
            "a<b",
            "NUL",
            "nul.txt",
            "x/nul",
            "Con",
            "con .txt",
            "COM1",
            "com\u{b9}",
            "lpt9.log",
            "aux.h",
            "conin$",
            "-a",
            "a\tb",
            "a\u{0}b",
            "a\u{a0}b",
            "a\u{ff0f}b",
            "a\u{2215}b",
            "a\u{202e}b",
            "HKLM:\\x",
            "Env:x",
            "FileSystem::x",
            "é:x",
        ] {
            assert!(!go(w), "{w:?}");
        }
        assert!(is_plain_on_windows(r"a\b", false, false));
        assert!(!is_plain_on_windows("a/b", false, true) && !is_plain_on_windows("a b", true, false));
        assert!(go(&"a".repeat(240)) && !go(&"a".repeat(241)) && !go(&"\u{10400}".repeat(121)));
    }

    #[test]
    fn streams_are_taken_from_each_part() {
        for (p, plain) in [
            (r"C:\ws\.claude::$INDEX_ALLOCATION\settings.json", r"C:\ws\.claude\settings.json"),
            (r"C:\ws\.claude:$I30:$INDEX_ALLOCATION\x", r"C:\ws\.claude\x"),
            (r"C:\u\.aws\credentials::$DATA", r"C:\u\.aws\credentials"),
            (r"C:/ws/.git::$INDEX_ALLOCATION/config:a", "C:/ws/.git/config"),
            (r"\\?\C:\ws\.git. ::$X\a", r"\\?\C:\ws\.git\a"),
            (r"\\host\share\f:s", r"\\host\share\f"),
            (r"C:\ws\é:x", r"C:\ws\é"),
        ] {
            assert_eq!(without_streams(p).as_deref(), Some(plain), "{p}");
        }
        for p in [r"C:\ws\a", "C:", r"\\?\C:\a", r"\\host\share\f", "", "é", r"C:\ws\a. \b"] {
            assert_eq!(without_streams(p), None, "{p}");
        }
    }

    #[test]
    fn inside_is_what_the_disk_says() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path().canonicalize().unwrap();
        let own = top.join("work");
        std::fs::create_dir(&own).unwrap();
        assert!(is_inside(&own, &own) && is_inside(&own.join("new/x"), &own));
        assert!(!is_inside(&top, &own) && !is_inside(&top.join("workshop/x"), &own));
        // Whether these are other directories differs between disks.
        std::fs::write(own.join("mark"), "").unwrap();
        let kelvin = top.join("wor\u{212a}/x");
        let one = kelvin.with_file_name("mark").exists();
        assert!(!one || cfg!(target_os = "macos"), "only the disks of macOS take the sign for a K");
        assert_eq!(is_inside(&kelvin, &own), one, "it is not there");
        let _ = std::fs::create_dir(kelvin.parent().unwrap());
        assert_eq!(is_inside(&kelvin, &own), one);
        assert_eq!(is_inside(&own.join("x"), kelvin.parent().unwrap()), one);
        let _ = std::fs::create_dir(top.join("Work"));
        assert_eq!(is_inside(&top.join("Work/new/x"), &own), top.join("Work/mark").exists());
    }

    #[test]
    fn a_direct_way_has_no_links_and_no_other_names() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path().canonicalize().unwrap();
        // As HEALIX writes such a path.
        let ws = ws.to_str().map(|s| s.strip_prefix(r"\\?\").unwrap_or(s)).map(std::path::PathBuf::from).unwrap();
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        for f in ["file", "tool.exe", "short.lnk"] {
            std::fs::write(ws.join(f), "").unwrap();
        }
        let go = |p: &str, cygwin| is_direct(&ws.join(p), &[&ws], cygwin);
        for p in ["new", "sub", "sub/new", "new/more/x", "file"] {
            assert!(go(p, false) && go(p, true), "{p}");
        }
        for p in ["tool", "short", "short/x"] {
            assert!(go(p, false) && !go(p, true), "{p}");
        }
        assert!(!go("file/x", false), "a file is no way");
        assert!(!is_direct(ws.parent().unwrap(), &[&ws], false), "not from there");
        // Letters that only look the same to a program.
        let own = ws.join("work");
        std::fs::create_dir(&own).unwrap();
        assert!(is_direct(&own.join("a"), &[&own], false));
        // The disks of macOS take the sign for kelvin for a K.
        std::fs::write(own.join("mark"), "").unwrap();
        let kelvin = ws.join("wor\u{212a}");
        let one = kelvin.join("mark").exists();
        assert!(!one || cfg!(target_os = "macos"));
        assert_eq!(is_direct(&kelvin.join("a"), &[&own], false), one, "the sign for kelvin");
        let _ = std::fs::create_dir(&kelvin);
        assert_eq!(is_direct(&kelvin.join("a"), &[&own], false), one);
        let _ = std::fs::create_dir(ws.join("Work"));
        let one = ws.join("Work").canonicalize().unwrap() == own.canonicalize().unwrap();
        assert_eq!(is_direct(&ws.join("Work/a"), &[&own], false), one, "as the disk says");
        #[cfg(unix)]
        std::os::unix::fs::symlink(ws.join("sub"), ws.join("link")).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .args([ws.join("link"), ws.join("sub")])
                .status()
                .unwrap()
                .success()
        );
        assert!(!go("link", false) && !go("link/x", false) && !go("link/new/x", false));
        std::fs::remove_dir(ws.join("sub")).unwrap();
        assert!(!go("link", false) && !go("link/x", false), "also if it leads to nothing");
    }

    #[test]
    fn names_of_devices_are_known() {
        for n in ["CON", "com1", "LPT9.txt", "aux.", "CON:"] {
            assert!(reserved(n), "{n}");
        }
        for n in ["nul", "console", "com", "com10", "x.con"] {
            assert!(!reserved(n), "{n}");
        }
        assert_eq!(is_device_name(Path::new("COM1")), cfg!(windows));
        #[cfg(unix)]
        assert!(is_device(&std::fs::metadata("/dev/null").unwrap().file_type()));
    }
}
