# 0078. Making and removing files on Windows

Status: accepted. Amends [ADR 59](0059-how-commands-are-classed.md), [ADR 71](0071-work-that-nobody-watches.md) and
[ADR 73](0073-files-that-a-session-made.md).

## Situation

In `autonomous` on Linux and macOS, making a directory or an empty file in the workspace does not ask, nor does removing a small
file that the session made. On Windows it asked: in PowerShell and `cmd` always, since no reader for them said which
paths a command means, and for removing also in a direct call, because nothing told who had made a file. `mkdir` and `touch` in a direct
call and in `bash` did not ask there, but were judged by words as on Unix, although `C:x`, `a:b` or `con` are no
ordinary names on Windows.

## Decision

**What is on a list runs, and everything else asks as before.** A command is R2 on Windows only if its program, each option and each
path are in a form that is known to mean one thing. The place is then judged by the policy as everywhere: `.git`, settings of
agents and places outside the workspace ask, and rules that deny or ask come first.

| Caller | Makes directories | Makes empty files | Removes files of the session |
| --- | --- | --- | --- |
| `exec` with a program of Git for Windows | `mkdir`, `-p`, `-v` | `touch`, `-c` | `rm`, `-f`, `-v` |
| PowerShell 5.1 and 7 | `mkdir`, `md`, `New-Item`, `ni` with `-ItemType Directory` | `New-Item`, `ni` with `-ItemType File`, without `-Force` | `Remove-Item`, `ri`, `rm`, `del`, `erase`, `-Force` |
| `cmd` | `mkdir`, `md` | none | `del`, `erase`, `/q`, `/f` |
| `bash` on Windows | `mkdir`, `-p`, `-v` | `touch`, `-c` | none |

In PowerShell `-Path`, `-Name`, `-LiteralPath` (for `Remove-Item`), `-Type`, `-Force` and `-ErrorAction` count when they are written out, with a value
as its own word, and lists such as `a, b`. What makes something may be followed by a pipe, as in `| Out-Null`.

### What still asks, and why

| Form | Reason |
| --- | --- |
| `New-Item -ItemType File -Force`; `type nul > a` | they empty a file that is there |
| `New-Item` without a type, with `-Value` or `-Target`, or of a link | content, and ways to other places |
| shortened or joined parameters (`-Fo`, `-Path:a`), `-WhatIf`, `-Confirm`, `-Credential` and all others | what they mean differs between versions, or was not looked at |
| `Remove-Item -Recurse`, `-Include`, `-Filter`, `-Stream`; `del /s`, `/a`, `/p`; `rd`, `rmdir` | more than the files that are named |
| a command that gets something from a pipe; removing in a line with a pipe | the names come from elsewhere |
| variables, `$( )`, `%X%`, `!X!`, `^`, a backtick, patterns, `~` | the words are not the final ones |
| bare words like `1.0` or `0x10` in PowerShell | it may read a number and write it in another way; in quotes they are names |
| names with blanks, but in PowerShell with quotes | `cmd` and MSYS take words apart by their own rules |
| `a/b` in `cmd` | `/` begins an option |
| `mkdir`, `touch`, `rm` by `exec` that are not those of Git | another program can do anything |
| `terminal` and `process_start` | the first finds programs in another way, the second does not wait for the end (only removing asks) |
| `cp`, `Copy-Item`, `copy`, `move`, `ren` | not looked at |

### Paths

A path is plain if its parts have only letters and digits of any script and `.`, `_`, `-`, `+`. So these ask in every caller: `C:x`,
`\x`, `/x`, `\\host\share`, `\\?\`, `\\.\`, `a:b`, `HKCU:\x`, `..`, a dot or a blank at the end of a part, `PROGRA~1`,
devices also with an extension (`nul.txt`, `COM1`, `COM¹`), and more than 240 characters. `X:\` in front is allowed, and has
to lead into the workspace.

Then the disk is looked at. No part below the workspace may be a reparse point: a junction, a symbolic link, a mounted volume or a
place of a cloud service. That holds also for one that leads to nothing or back into the workspace. Capitals make no difference for `.git` and
protected names, and names that exist are resolved to what the disk calls them. The directory where the command runs, by `cwd`
or `cd`, has to be plain too.

A file is always looked for under the name that was written. `cmd` does not care about capitals and rules for it are compared in small
letters, but a name in small letters can be another file: the sign for ohm (U+2126) becomes the letter omega, that for kelvin a `k`, and a
directory can be set to tell `Docs` from `docs`. For the same reason a path that spells the workspace in another way counts as inside only if
the disk says that it is the same directory.

What only looks like the workspace is outside for every tool, also for `write`, for answers that count for the session and for rules that allow
commands. An added directory in `write_paths` that does not exist yet has to be spelled as in the settings. Where something is
refused or asked about, more counts as the same: letters of every language are compared without their case.

After a `cd` a file is removed only if it is found in the directory where the line is then and is the session's, and only if each directory that the line may be in exists. Where
nothing was found under the name, the line could be somewhere else than was thought. Without a `cd`, removing what is not there stays harmless.

For programs of Git a name also asks if `name.exe` or `name.lnk` stands there, because MSYS takes these for `name`.

### Names of streams

On NTFS `.claude::$INDEX_ALLOCATION` is another name for the directory `.claude`, and `f::$DATA` for the file `f`. So on Windows a file tool that
writes to a path with a colon behind the drive asks each time, also if edits are accepted or were allowed for the session. Denied paths, rules that
deny or ask, and the checks for protected files, `.git` and settings of agents look at the path without what stands behind the colon
as well. Reading is not asked about for that reason, since `git show HEAD:src/x` is no stream.

### Who made a file

[ADR 73](0073-files-that-a-session-made.md) needs a number of the file, the time it came into being, and a time that changes with every change. Rust
does not give them on Windows, which is why nothing counted there. `GetFileInformationByHandleEx` does: `FILE_ID_INFO` has
the volume and 128 bits for the file, `FILE_BASIC_INFO` the time of creation, the last write and `ChangeTime`, which a program
does not set by accident. All of it is in `crates/platform/src/file.rs`. A file counts only if

- it is on NTFS on a disk of this computer. FAT and exFAT have times of two seconds and numbers that change; ReFS and network drives were not tried,
- it is a regular file with one name (no hard link), and is not about to be deleted,
- nobody has it open for writing when it is judged and before it goes, since its times are certain only after that one has closed it,
- it has no other stream and is neither encrypted nor a file of the system, because only its content is kept.

Windows gives a file that takes a name again shortly after another one had it the time of creation of that other one. Such a file
seems older than the command that made it, and asks.

## Consequences

- `mkdir "a b"` and `mkdir C:x` in a direct call or in `bash`, and `mkdir` that is not that of Git, ask now. They ran before.
- A test that deletes a file and writes it again at once has a file that asks. That is the price of the point above.
- What ADR 73 cannot tell cannot be told here either: a person who makes a file while a command runs.
- What was looked at can change before the command runs. A file that goes is compared once more; a directory that
  becomes a junction in that moment is not seen, as with links on Unix.
- `/undo` writes the content into a new file. That has the permissions of its directory and the time of now: what was set for the file
  itself is not kept, such as hidden, read-only, an own access list or another owner. `del /f` and `Remove-Item -Force` remove such files too.
- A line with more than one `cd` in a row usually asks before it removes something, since any of them can fail.
- A file that another program holds open stays, and the command says so. Its content was kept, and nothing is recorded as gone.

## What this rests on

Read in the documentation of Microsoft (its sources on GitHub): `New-Item`, `Remove-Item`, `Set-Location`, `about_Parsing`,
`mkdir`, `del`, [naming files](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file), `FILE_ID_INFO`, `FILE_BASIC_INFO` and, for a name that is used again,
[`CreateFile`](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew). In the source of the MSYS runtime: how it reads arguments.
Not found there, and left to the tests on Windows: that `mkdir -p x` in PowerShell means `-Path x`, that `cmd` takes several directories,
and how MSYS treats `.exe` and `.lnk`.

Not chosen: to run a parser of PowerShell, because it says what the words are and not what they do; and to change the command into a call
of our own, because then something else runs than what was shown.
