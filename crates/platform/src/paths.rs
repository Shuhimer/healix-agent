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
