# 0071. Work that nobody watches

Status: accepted

## Situation

A long task with a real model ran in `autonomous` without a person. It stopped or went astray where a person would
have helped it on:

- `mkdir -p ledger tests` in the workspace waited for approval, while `write` into the same directory ran.
- A whole line in `program` of `exec` was approved first, and could not start then.
- `healix run` without a terminal refuses what needs approval. The model read "DENIED by the operator" and tried
  sixteen other ways to the same.
- It said that everything was done, with three steps and five requests open.
- After a restart of the daemon it could not change files that it had read.
- A program of 8 KiB in `python3 -c` asked in spite of a rule that allows `python3`, and the reason shown was another.

## Decision

**Making a directory is judged by its place, like writing a file.** `mkdir` is R2 if every word is certain and the
only options are `-p` and `-v`. A path that goes up again behind a directory (`a/../b`) stays R3, because `-p` makes `a`
too. Its directories count as files that are written, so the policy asks about what is
outside the workspace, also by a link, about `.git` and about protected files. Behind another program (`nice mkdir`),
in PowerShell and in `cmd` it stays R3 (amended: [ADR 78](0078-making-and-removing-files-on-windows.md) lists the forms there that are R2, and
which paths are certain on Windows). The principle of [ADR 59](0059-how-commands-are-classed.md) stays. A class
that an operator gave to `mkdir` counts instead of all this.

**So is making an empty file** (added later). `touch` follows the same rules, with `-c` as its only option. With a time of
its own (`-t`, `-d`, `-r`) it stays R3, because `make` and others go by the time of a file, and so does `touch -`.

**The same command is not asked about again and again** (added later). A model put `rm -f` of one file into eleven different lines,
and each was another request. When a command with the highest risk of a call was already in three requests of
the same work that nobody has decided on, no further one is made. The model hears which command it is, and to leave it out.
Nothing is allowed by this, and an answer of a person ends it. Commands with a variable (`$`) are not compared.
The instructions also say to keep temporary files in the workspace.

**What cannot start is refused before anybody is asked.** This is only for a `program` with a blank in it that is not
there, neither as a path nor in `PATH`, and only if the policy does not deny the call anyway, so that a denial does not
tell which files exist. If the call sets its own `PATH`, nothing is checked.

**A client that has nobody says so.** It adds `nobody` to its refusal. The model then hears that no person decided, that
other ways to the same are refused as well, and to go on with other work or to report at the end. The refusal itself stays,
and `nobody` cannot approve.

**The end of work says what is open.** `unfinished_steps` and `open_approvals` are counted by the program when somebody asks
for a task that has ended. They change no state and start nothing. So a step that is finished later is not
counted any more.

**What a session has read is part of its checkpoint.** It holds the hash of the content, or of the parts, for the 500 files that
were read last, not the content. Before a file is changed the hash is compared as before. Going back in the conversation removes it.

**A long word asks only if it can be a path.** Above 4,096 bytes it cannot be one if a part between two `/` has more than
1,024 bytes and no part is `..`. Then a rule that allows the command counts. A pattern, and everything on Windows, still asks.
Where a command asks for two reasons, both are shown.

## Consequences

- `auto_accept_edits` covers such a `mkdir`, but no other command of its class.
- `undo` does not remove directories that a command made.
- `cd` to a relative directory asks if `CDPATH` is set, because the shell may find it elsewhere.
- What was read since the last checkpoint is lost in a crash. The model has to read it again.
- The model can still ignore what it is told. The policy refuses the next attempt too.

Not chosen: a wider list of commands for `autonomous` (`cp`, `mv` need the same care one by one, as `touch` did), and a new state
for tasks with open steps (clients and schedules rely on the states that there are).
