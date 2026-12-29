//! Discovery of programs and shells.
use crate::exec::ExecSpec;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// For programs that are started: with this Windows does not look for a
/// program in the directory where a command runs, before all others. Anybody
/// may have put one there, such as `git.exe`.
pub fn only_from_path() -> Option<(&'static str, &'static str)> {
    cfg!(windows).then_some(("NoDefaultCurrentDirectoryInExePath", "1"))
}

/// Find a program on `PATH`. A name containing a separator is checked as is.
pub fn which(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return candidates(direct).into_iter().find(|p| is_executable(p));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|d| !d.as_os_str().is_empty())
        .flat_map(|d| candidates(&d.join(name)))
        .find(|p| is_executable(p))
}

/// Where the program of a name comes from, if that is Git for Windows, whose
/// programs are those of GNU with the paths of MSYS. Beside them is the library
/// that all of them use. Only for a name that is started without `PATH` being
/// changed for it.
pub fn of_git(name: &str) -> Option<PathBuf> {
    let p = which(name).filter(|_| cfg!(windows))?;
    let exe = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    // Windows looks beside the program that starts another one first, and then
    // in its own directories.
    let root = PathBuf::from(std::env::var_os("SystemRoot")?);
    let first = [std::env::current_exe().ok()?.parent()?.to_path_buf(), root.join("System32"), root];
    let other = first.iter().any(|d| p.file_name().is_none_or(|n| d.join(n).exists()));
    (exe && p.is_absolute() && p.with_file_name("msys-2.0.dll").is_file() && !other).then_some(p)
}

fn candidates(base: &Path) -> Vec<PathBuf> {
    if !cfg!(windows) || base.extension().is_some() {
        return vec![base.to_path_buf()];
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    exts.split(';')
        .filter(|e| !e.is_empty())
        .map(|e| PathBuf::from(format!("{}{}", base.display(), e.to_ascii_lowercase())))
        .collect()
}

fn is_executable(p: &Path) -> bool {
    let Ok(m) = p.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    m.is_file()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    Posix,
    PowerShell,
    Cmd,
}

#[derive(Debug, Clone, Serialize)]
pub struct Shell {
    pub name: &'static str,
    pub kind: ShellKind,
    pub path: PathBuf,
}

const KNOWN: &[(&str, ShellKind)] = if cfg!(windows) {
    &[
        ("pwsh", ShellKind::PowerShell),
        ("powershell", ShellKind::PowerShell),
        ("cmd", ShellKind::Cmd),
        ("bash", ShellKind::Posix),
    ]
} else {
    &[("bash", ShellKind::Posix), ("sh", ShellKind::Posix), ("zsh", ShellKind::Posix), ("pwsh", ShellKind::PowerShell)]
};

impl Shell {
    /// Installed shells in order of preference.
    pub fn discover() -> Vec<Shell> {
        KNOWN.iter().filter_map(|&(name, kind)| Some(Shell { name, kind, path: which(name)? })).collect()
    }

    /// The configured shell, or the best available one for `auto`.
    pub fn select(preference: &str) -> anyhow::Result<Shell> {
        let mut all = Self::discover();
        let i = if preference == "auto" {
            (!all.is_empty()).then_some(0)
        } else {
            all.iter().position(|s| s.name == preference)
        };
        match i {
            Some(i) => Ok(all.swap_remove(i)),
            None => anyhow::bail!(
                healix_core::i18n::Said::new("err.shell_missing")
                    .with("name", format!("{preference:?}"))
                    .with("found", all.iter().map(|s| s.name).collect::<Vec<_>>().join(", "))
            ),
        }
    }

    pub fn command(&self, script: &str) -> ExecSpec {
        let program = self.path.to_string_lossy().into_owned();
        match self.kind {
            ShellKind::Posix => ExecSpec::new(program, ["-c", script]),
            ShellKind::Cmd => {
                // cmd parses its own command line, so it must be passed verbatim.
                let mut s = ExecSpec::new(program, ["/D", "/S", "/C"]);
                s.raw_tail = Some(format!("\"{script}\""));
                s
            }
            ShellKind::PowerShell => {
                // -EncodedCommand avoids every quoting problem. Windows
                // PowerShell writes the console code page unless told otherwise.
                let full = format!(
                    "$ProgressPreference='SilentlyContinue'\ntry {{ [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); $OutputEncoding=[Console]::OutputEncoding }} catch {{}}\n$global:LASTEXITCODE=0\n{script}\nif ($?) {{ exit 0 }} elseif ($LASTEXITCODE) {{ exit $LASTEXITCODE }} else {{ exit 1 }}"
                );
                let bytes: Vec<u8> = full.encode_utf16().flat_map(u16::to_le_bytes).collect();
                ExecSpec::new(
                    program,
                    [
                        "-NoLogo",
                        "-NoProfile",
                        "-NonInteractive",
                        "-OutputFormat",
                        "Text",
                        "-EncodedCommand",
                        &base64(&bytes),
                    ],
                )
            }
        }
    }
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// The bytes that [`base64`] made this text from. Nothing if it is no such text.
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let s = s.as_bytes();
    let end = s.iter().rposition(|b| *b != b'=').map_or(0, |i| i + 1);
    if !s.len().is_multiple_of(4) || s.len() - end > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut n, mut bits) = (0u32, 0);
    for b in &s[..end] {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        n = n << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_not_taken_from_where_a_command_runs() {
        assert_eq!(only_from_path().is_some(), cfg!(windows));
    }

    /// `cmd` runs what is on the path, though the directory has another one.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_program_of_the_directory_is_not_started() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("whoami.cmd"), "@echo planted").unwrap();
        std::fs::write(d.path().join("only-here.cmd"), "@echo planted").unwrap();
        for line in ["whoami", "only-here"] {
            let mut spec = ExecSpec::new("cmd", ["/d", "/c", line]);
            spec.cwd = Some(d.path().into());
            let out = spec.run(&tokio_util::sync::CancellationToken::new()).await.unwrap();
            assert!(!out.stdout.contains("planted"), "{line}: {}", out.stdout);
        }
    }

    #[test]
    fn base64_matches_known_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
            assert_eq!(unbase64(o).unwrap(), i.as_bytes());
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(unbase64(&base64(&all)).unwrap(), all);
        for bad in ["Zg", "Zg=", "Z===", "Zm9v\n", "Zm=v", "한"] {
            assert_eq!(unbase64(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn finds_a_shell_and_rejects_unknown_names() {
        assert!(!Shell::discover().is_empty());
        assert!(Shell::select("auto").is_ok());
        assert!(Shell::select("no-such-shell").is_err());
        assert!(which("definitely-not-a-program-xyz").is_none());
    }
}
