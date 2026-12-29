//! What a command that makes or removes files means on Windows.
//!
//! These are functions of words alone, so that they can be tried everywhere.
//! They say what a command does and with which paths, or nothing if that is not
//! certain; then it asks. Whether the place is right is for others to decide.
//! ADR 78 has the forms and the reasons.
use super::words::Word;
use super::{base_name, goes_back, options};
use healix_platform::paths::is_plain_on_windows;
use healix_platform::shell::ShellKind;

/// Who takes the words apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Caller {
    /// Nobody. A program of Git for Windows gets them as they are.
    Program,
    Shell(ShellKind),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Does {
    /// With those on the way there.
    MakesDirectories,
    /// Or leaves what is there as it is.
    MakesEmptyFiles,
    RemovesFiles,
}

#[derive(Debug, PartialEq)]
pub struct Act {
    pub does: Does,
    pub paths: Vec<String>,
}

/// `cmd` cuts longer lines.
const MAX_CMD: usize = 8000;

/// What a command does, if every program and version that may read these words
/// does the same with them.
pub fn act(caller: Caller, words: &[Word]) -> Option<Act> {
    let (program, args) = words.split_first()?;
    let (does, paths) = match caller {
        Caller::Program | Caller::Shell(ShellKind::Posix) => of_git(&program.text, args)?,
        Caller::Shell(ShellKind::Cmd) => of_cmd(&program.text, args)?,
        Caller::Shell(ShellKind::PowerShell) if program.fed || program.quoted => return None,
        Caller::Shell(ShellKind::PowerShell) => of_powershell(&program.text.to_lowercase(), args)?,
    };
    (!paths.is_empty() && paths.iter().all(|p| is_plain(caller, p))).then_some(Act { does, paths })
}

/// Whether it is certain where a line is after this command: it stays, or goes to
/// a directory with a plain name.
pub fn leads_somewhere_known(caller: Caller, words: &[Word]) -> bool {
    let Some((program, args)) = words.split_first() else { return true };
    let name = program.text.to_lowercase();
    if !matches!(name.as_str(), "cd" | "chdir" | "set-location" | "sl" | "push-location" | "pushd" | "popd") {
        return true;
    }
    let args = match (caller, args) {
        (Caller::Shell(ShellKind::Cmd), [d, rest @ ..]) if d.text == "/d" => rest,
        (Caller::Shell(ShellKind::PowerShell), [p, rest @ ..])
            if !p.quoted && matches!(p.text.to_lowercase().as_str(), "-path" | "-literalpath") =>
        {
            rest
        }
        (_, args) => args,
    };
    // `+` is the directory that comes next in the history.
    let number = |w: &Word| caller == Caller::Shell(ShellKind::PowerShell) && !w.quoted && like_number(&w.text);
    matches!(args, [to] if to.written() != "+" && !number(to) && to.certain() && !program.fed && is_plain(caller, to.written()))
}

fn is_plain(caller: Caller, path: &str) -> bool {
    match caller {
        // There `/` begins an option, and blanks part words.
        Caller::Shell(ShellKind::Cmd) => is_plain_on_windows(path, false, false),
        Caller::Shell(ShellKind::PowerShell) => is_plain_on_windows(path, true, true),
        // MSYS takes apart what another program has joined, and `bash` can be
        // that of Linux, where a drive is the name of a file.
        Caller::Program => is_plain_on_windows(path, true, false),
        Caller::Shell(ShellKind::Posix) => is_plain_on_windows(path, true, false) && !path.contains(':'),
    }
}

/// `mkdir.exe`, `touch.exe` and `rm.exe` are those of GNU.
fn of_git(program: &str, args: &[Word]) -> Option<(Does, Vec<String>)> {
    let name = base_name(program);
    let does = match name.as_str() {
        "mkdir" => Does::MakesDirectories,
        "touch" => Does::MakesEmptyFiles,
        "rm" => Does::RemovesFiles,
        _ => return None,
    };
    let given = options(&name)?.read(args, false).ok().filter(|_| args.iter().all(Word::certain))?;
    let paths: Vec<String> = given.operands.iter().map(|i| args[*i].text.clone()).collect();
    (!program.contains(['/', '\\']) && !paths.iter().any(|p| goes_back(p))).then_some((does, paths))
}

/// `mkdir` and `md`, `del` and `erase`. `rd` removes directories, and there is
/// no command for an empty file.
fn of_cmd(program: &str, args: &[Word]) -> Option<(Does, Vec<String>)> {
    let (does, options): (_, &[&str]) = match program {
        "mkdir" | "md" => (Does::MakesDirectories, &[]),
        // Not `/s`, which looks for the name in all directories below, nor `/a`.
        "del" | "erase" => (Does::RemovesFiles, &["/q", "/f"]),
        _ => return None,
    };
    let given = args.iter().filter(|a| !options.contains(&a.text.as_str()));
    let paths: Vec<String> = given.map(|a| a.written().to_string()).collect();
    (args.iter().map(|a| a.text.len() + 1).sum::<usize>() < MAX_CMD).then_some((does, paths))
}

/// `New-Item` and `Remove-Item` with the names that they have in every version
/// from 5.1 on. A profile that could change these is not loaded, and what
/// changes them in the same script asks by itself.
fn of_powershell(name: &str, args: &[Word]) -> Option<(Does, Vec<String>)> {
    let makes = matches!(name, "new-item" | "ni");
    let directory = matches!(name, "mkdir" | "md");
    // `rd` and `rmdir` are the same cmdlet, but are meant for directories.
    if !makes && !directory && !matches!(name, "remove-item" | "ri" | "rm" | "del" | "erase") {
        return None;
    }
    let (mut paths, mut child, mut kind, mut force) = (None, None, None, false);
    let mut it = args.iter().peekable();
    while let Some(w) = it.next() {
        let parameter = w.text.strip_prefix('-').filter(|_| !w.quoted).map(str::to_lowercase);
        let twice = match parameter.as_deref() {
            None => paths.replace(list(w, &mut it)?).is_some(),
            Some("path") => paths.replace(list(it.next()?, &mut it)?).is_some(),
            // Whatever a version makes of it, it is this or an error.
            Some("p") if directory => paths.replace(list(it.next()?, &mut it)?).is_some(),
            Some("literalpath") if !makes && !directory => paths.replace(list(it.next()?, &mut it)?).is_some(),
            Some("name") if makes || directory => child.replace(one(it.next()?)?).is_some(),
            Some("itemtype" | "type") if makes => kind.replace(one(it.next()?)?.to_lowercase()).is_some(),
            Some("force") => std::mem::replace(&mut force, true),
            Some("erroraction" | "ea") => {
                let how = one(it.next()?)?.to_lowercase();
                !matches!(how.as_str(), "silentlycontinue" | "ignore" | "stop" | "continue")
            }
            _ => return None,
        };
        if twice {
            return None;
        }
    }
    let does = match kind.as_deref() {
        _ if !makes && !directory => Does::RemovesFiles,
        None if directory => Does::MakesDirectories,
        Some("directory") => Does::MakesDirectories,
        // With `-Force` it empties the file that is there.
        Some("file") if !force => Does::MakesEmptyFiles,
        _ => return None,
    };
    let paths = match (paths, child) {
        (Some(p), None) => p,
        (None, Some(c)) => vec![c],
        (Some(p), Some(c)) => {
            // Each by itself has to be plain, and the second one no other place.
            let plain = |p: &str| is_plain_on_windows(p, true, true) && !p.contains(':');
            if !plain(&c) || !p.iter().all(|p| p == "." || is_plain_on_windows(p, true, true)) {
                return None;
            }
            p.iter().map(|p| if p == "." { c.clone() } else { format!("{p}\\{c}") }).collect()
        }
        (None, None) => return None,
    };
    Some((does, paths))
}

/// A value that is no list.
fn one(w: &Word) -> Option<String> {
    let bare = !w.quoted && (w.text.starts_with('-') || w.text.contains(',') || like_number(&w.text));
    (!bare).then(|| w.text.clone())
}

/// `a`, `a,b` or `a, b`. Quotes are only read around a whole word.
fn list<'a>(first: &'a Word, more: &mut std::iter::Peekable<std::slice::Iter<'a, Word>>) -> Option<Vec<String>> {
    let mut out = vec![];
    let mut w = first;
    loop {
        if w.quoted {
            out.push(w.text.clone());
        } else {
            let goes_on = w.text.ends_with(',');
            for part in w.text.strip_suffix(',').unwrap_or(&w.text).split(',') {
                out.push(one(&Word::plain(part)).filter(|p| !p.is_empty())?);
            }
            if goes_on {
                w = more.next()?;
                continue;
            }
        }
        // Or the comma stands before the next one.
        return more.peek().is_none_or(|n| n.quoted || !n.text.starts_with(',')).then_some(out);
    }
}

/// PowerShell may take it for a number, and the name is then what it writes for
/// that: `1.0` or `0x10`.
fn like_number(s: &str) -> bool {
    let s = s.strip_prefix(['.', '+']).unwrap_or(s);
    s.starts_with(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::read;
    use Does::*;
    use ShellKind::*;

    /// What each command of a line does.
    fn line(kind: ShellKind, s: &str) -> Vec<Option<(Does, String)>> {
        let r = read(kind, s);
        if r.floor.is_some() {
            return vec![None];
        }
        r.commands.iter().map(|c| act(Caller::Shell(kind), c).map(|a| (a.does, a.paths.join("|")))).collect()
    }
    fn is(kind: ShellKind, s: &str, does: Does, paths: &str) {
        assert_eq!(line(kind, s)[0], Some((does, paths.into())), "{s}");
    }
    fn asks(kind: ShellKind, s: &str) {
        assert!(line(kind, s).contains(&None), "{s}: {:?}", line(kind, s));
    }

    #[test]
    fn powershell_makes_directories_and_empty_files() {
        for (s, does, paths) in [
            ("mkdir a", MakesDirectories, "a"),
            ("MkDir a", MakesDirectories, "a"),
            ("md src\\x", MakesDirectories, "src\\x"),
            ("mkdir -p src/x", MakesDirectories, "src/x"),
            ("mkdir -Force -Path a", MakesDirectories, "a"),
            ("mkdir a,b", MakesDirectories, "a|b"),
            ("mkdir a, 'b c'", MakesDirectories, "a|b c"),
            ("mkdir 'a b'", MakesDirectories, "a b"),
            ("mkdir \"a b\" -ErrorAction SilentlyContinue", MakesDirectories, "a b"),
            ("New-Item -ItemType Directory -Force -Path src, tests | Out-Null", MakesDirectories, "src|tests"),
            ("New-Item -ItemType Directory src", MakesDirectories, "src"),
            ("ni src -Type directory", MakesDirectories, "src"),
            ("New-Item -Path src -Name x -ItemType Directory", MakesDirectories, "src\\x"),
            ("New-Item -Path . -Name x -ItemType \"Directory\"", MakesDirectories, "x"),
            ("New-Item -ItemType File a.txt", MakesEmptyFiles, "a.txt"),
            ("ni -ItemType File -Path a.txt,b.txt", MakesEmptyFiles, "a.txt|b.txt"),
            ("New-Item -ItemType Directory C:\\ws\\a", MakesDirectories, "C:\\ws\\a"),
            ("mkdir '1.0'", MakesDirectories, "1.0"),
            ("mkdir 작업", MakesDirectories, "작업"),
        ] {
            is(PowerShell, s, does, paths);
        }
        for s in [
            // It empties what is there.
            "New-Item -ItemType File -Force a.txt",
            "New-Item -Force a.txt -ItemType File",
            // With content, or a link.
            "New-Item -ItemType File a.txt -Value x",
            "New-Item -ItemType SymbolicLink a -Target b",
            "New-Item -ItemType Junction -Path a -Value b",
            "New-Item -ItemType HardLink a -Target b",
            // The beginning of a word is enough for it, and none means a file.
            "New-Item -ItemType Dir a",
            "New-Item a",
            "New-Item -ItemType Container a",
            // Shortened, joined or unknown parameters.
            "New-Item -It Directory a",
            "New-Item -ItemType:Directory a",
            "New-Item -ItemType Directory -Path:a",
            "New-Item -p a -ItemType Directory",
            "mkdir -Fo a",
            "mkdir -WhatIf a",
            "mkdir -Confirm a",
            "mkdir -Confirm:$false a",
            "mkdir -Credential x a",
            "mkdir -Value x a",
            "mkdir -LiteralPath a",
            "mkdir a -ErrorAction Inquire",
            "mkdir a -ErrorVariable x",
            // More than one place, or none.
            "mkdir a b",
            "mkdir -p a b",
            "mkdir -Path a -Path b",
            "mkdir",
            "mkdir -Path",
            "mkdir -Force",
            "New-Item -ItemType Directory",
            "New-Item -ItemType Directory -ItemType File a",
            "mkdir a,",
            "mkdir ,a",
            "mkdir a,,b",
            "mkdir a ,b",
            "mkdir a, -Force",
            // A quoted word is no parameter.
            "New-Item '-ItemType' Directory a",
            "New-Item '-ItemType' Directory",
            "'mkdir' a",
            // `-Name` with another place.
            "New-Item -Path a -Name ..\\b -ItemType Directory",
            "New-Item -Path a -Name C:\\b -ItemType Directory",
            "New-Item -Path a -Name \\b -ItemType Directory",
            "New-Item -Path .. -Name b -ItemType Directory",
            // Numbers.
            "mkdir 1.0",
            "mkdir 0x10",
            "mkdir a,1.0",
            // What comes from a pipe says where and what.
            "Get-ChildItem x | New-Item -ItemType File a",
            "'text' | New-Item -ItemType File a",
            "Get-ChildItem x |\n mkdir a",
            "Get-ChildItem x\n| mkdir a",
            "Get-ChildItem x | \n\n | mkdir a",
            // Places.
            "mkdir ..\\a",
            "mkdir ~\\a",
            "mkdir C:a",
            "mkdir \\a",
            "mkdir \\\\host\\s\\a",
            "mkdir a:b",
            "mkdir Env:a",
            "mkdir HKCU:\\a",
            "mkdir FileSystem::a",
            "mkdir 'a*'",
            "mkdir 'a[b]'",
            "mkdir 'a`b'",
            "mkdir $x",
            "mkdir \"$x\"",
            "mkdir @x",
            "mkdir (x)",
            "mkdir a`b",
            "& mkdir a",
            "mkdir a > b",
            ".\\mkdir a",
            "mkdir.exe a",
            // Defined in the same line.
            "function mkdir { x }; mkdir a",
            "Set-Alias mkdir x; mkdir a",
        ] {
            asks(PowerShell, s);
        }
    }

    #[test]
    fn powershell_removes_named_files() {
        for (s, paths) in [
            ("Remove-Item a.txt", "a.txt"),
            ("Remove-Item -Path a.txt -Force", "a.txt"),
            ("Remove-Item -LiteralPath 'a b.txt' -Force -ErrorAction Ignore", "a b.txt"),
            ("rm a", "a"),
            ("DEL a,b", "a|b"),
            ("ri .\\src\\a", ".\\src\\a"),
            ("erase a", "a"),
        ] {
            is(PowerShell, s, RemovesFiles, paths);
        }
        for s in [
            "Remove-Item a -Recurse",
            "rm -r a",
            "rm -rf a",
            "rm -f a",
            "rm -Fo a",
            "rm a b",
            "rm a*",
            "rm *",
            "rm 'a?'",
            "rm '[ab]'",
            "rm a -Include b",
            "rm a -Exclude b",
            "rm a -Filter b",
            "rm a -Stream b",
            "rm a:b",
            "rm a -Path b",
            "rm a -Name b",
            "Get-ChildItem | Remove-Item",
            "Get-ChildItem x | Remove-Item -Force",
            "Get-ChildItem x | Remove-Item a",
            "'a' | rm b",
            "rm Env:X",
            "rm Alias:x",
            "rd a",
            "rmdir a",
            "Remove-ItemProperty a",
            "Clear-Item a",
            "rm.exe a",
            "rm NUL",
            "rm a.",
            "rm 'a '",
            "rm LONGNA~1.TXT",
        ] {
            asks(PowerShell, s);
        }
    }

    #[test]
    fn cmd_makes_directories_and_deletes_files() {
        for (s, does, paths) in [
            ("mkdir a", MakesDirectories, "a"),
            ("MD Src\\New Tests", MakesDirectories, "Src\\New|Tests"),
            ("mkdir a 2>nul", MakesDirectories, "a"),
            ("mkdir C:\\ws\\a >NUL 2>&1", MakesDirectories, "C:\\ws\\a"),
            ("del README.md", RemovesFiles, "README.md"),
            ("del /Q /F a b", RemovesFiles, "a|b"),
            ("erase a /q", RemovesFiles, "a"),
        ] {
            is(Cmd, s, does, paths);
        }
        for s in [
            "mkdir",
            "mkdir /?",
            "mkdir a/b",
            "mkdir -p a",
            "mkdir \"a b\"",
            "mkdir a,b",
            "mkdir a;b",
            "mkdir a=b",
            "mkdir %X%",
            "mkdir !X!",
            "mkdir ^a",
            "mkdir ..\\a",
            "mkdir \\a",
            "mkdir C:a",
            "mkdir \\\\?\\C:\\a",
            "mkdir a\\",
            "mkdir PROGRA~1\\a",
            "mkdir con",
            "mkdir a > b",
            "@mkdir a",
            "(mkdir a)",
            "if not exist a mkdir a",
            "mkdir\\a b",
            "mkdir.exe a",
            "del",
            "del /q",
            "del /s a",
            "del /s /q a",
            "del /q/f a",
            "del /a:h a",
            "del /p a",
            "del a/s",
            "del *",
            "del *.*",
            "del a?",
            "del .",
            "del a\\*",
            "del a:b",
            "rd a",
            "rmdir /s /q a",
            "type nul > a",
            "copy nul a",
            "ren a b",
        ] {
            asks(Cmd, s);
        }
        let long = format!("mkdir {}", "a ".repeat(5000));
        asks(Cmd, &long);
    }

    #[test]
    fn programs_of_git_get_plain_names() {
        let go = |s: &str| {
            let words: Vec<Word> = s.split('|').map(Word::plain).collect();
            act(Caller::Program, &words).map(|a| (a.does, a.paths.join("|")))
        };
        for (s, does, paths) in [
            ("mkdir|-p|a/b|c", MakesDirectories, "a/b|c"),
            ("mkdir.exe|C:/ws/a", MakesDirectories, "C:/ws/a"),
            ("touch|a", MakesEmptyFiles, "a"),
            ("rm|-f|a\\b", RemovesFiles, "a\\b"),
        ] {
            assert_eq!(go(s), Some((does, paths.into())), "{s}");
        }
        for s in [
            // MSYS looks for files itself, and reads lists of words from one.
            "rm|a*",
            "rm|{a,b}",
            "rm|@a",
            "rm|'a'",
            "rm|a b",
            "rm|~",
            "rm|-r|a",
            "rm|-rf|a",
            "rm|-i|a",
            "rm",
            "rm|-f",
            "mkdir|/c/x",
            "mkdir|/tmp/x",
            "mkdir|../a",
            "mkdir|a/../b",
            "mkdir|-m|777|a",
            "touch|-",
            "touch|-t|1|a",
            "touch|a:b",
            "touch|nul",
            "C:/x/rm.exe|a",
            "./rm|a",
            "cp|a|b",
            "mkdir|//host/a",
        ] {
            assert_eq!(go(s), None, "{s}");
        }
    }

    #[test]
    fn other_directories_are_plain_too() {
        let go = |kind, s: &str| leads_somewhere_known(Caller::Shell(kind), &read(kind, s).commands[0]);
        for (kind, s) in [
            (PowerShell, "cd Sub"),
            (PowerShell, "Set-Location -LiteralPath Sub"),
            (PowerShell, "sl 'Sub'"),
            (PowerShell, "cd '0x10'"),
            (Cmd, "cd 0x10"),
            (Cmd, "cd /D Sub"),
            (Cmd, "CHDIR Sub"),
            (Posix, "cd Sub"),
        ] {
            assert!(go(kind, s), "{s}");
        }
        for (kind, s) in [
            (PowerShell, "cd"),
            (PowerShell, "cd -"),
            (PowerShell, "cd +"),
            (PowerShell, "cd '[ab]'"),
            (PowerShell, "cd HKLM:"),
            (PowerShell, "cd .."),
            (PowerShell, "cd a -PassThru"),
            // A number, which PowerShell writes as `16`, `1` or `1024`.
            (PowerShell, "cd 0x10"),
            (PowerShell, "Set-Location -Path 1.0"),
            (PowerShell, "cd 1kb"),
            (PowerShell, "Push-Location a -StackName b"),
            (Cmd, "cd a*"),
            (Cmd, "cd C:a"),
            (Cmd, "cd a b"),
            (Cmd, "popd"),
            (Posix, "cd $X"),
        ] {
            assert!(!go(kind, s), "{s}");
        }
        assert!(go(PowerShell, "Get-ChildItem .."));
    }
}
