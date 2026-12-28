# 0073. Files that a session made

Status: accepted. For Windows amended by [ADR 78](0078-making-and-removing-files-on-windows.md).

## Situation

In a second trial with a real model a long task worked alone in `autonomous`. Of 17 requests that stayed open 12 were
about `rm -f` of a small file in the workspace that its own program or a file tool had made a moment before. `cp` to a new
name asked as well. `write` may replace the content of files there without a question, and keeps what was there.

## Decision

**A session may remove what it made.** `rm` is R2 instead of R4 if each file

- was not there before a command of this session, and came into being while that command ran; or was created with `write`,
- has not been changed or replaced since by anything but commands and file tools of this session,
- is a regular file of up to 2 MiB inside the workspace,

or if nothing is there under the name. Every word has to be certain, and the only options are `-f` and `-v`. Whole directories,
patterns and links ask as before.

**`cp` of one file is R2** if nothing is under the new name or what is there is the session's, also with a directory as the
target. The only option is `-v`. One line may name up to 20 such files.

**Order counts.** Before such a command the line may only read, make directories or do the same with other files. After anything else
another file may stand under the name. In a pipe, where commands run at the same time, it asks.

**What goes is kept.** The content is stored before the command starts, as for `write`, so `/undo` brings it back. If the
file changed between the decision and the start, the command does not run. A program that is started in the background
(`process_start`) asks as before, because nobody waits to see what it left.

**A line runs in `autonomous` if each of its parts would.** Up to now a rule that allows `python3` did not help
`mkdir x && python3 y`, because the rule had to cover `mkdir` too. Parts up to R2 now count as allowed there, as long as they stand
before the first part that needs a rule. Places outside the workspace, `.git`, settings of agents and rules that ask or
deny count as for each part alone.

## How it is known who made a file

Nothing reports what a program does with files. So the names in the workspace are listed before and after a command
that may change something, with the time a file came into being, its number in the file system, its size and the times of its last
change. A file that was moved there keeps an earlier time and does not count: on the same disk that of the file, from another
disk that of its content. If the state of a git repository in or around the workspace changed (index, `HEAD`, stash), nothing
new counts, also after a mere `git status` that refreshes the index, because `git stash pop` and `git checkout` put files of a person back. The list of up to 200 files is part of the checkpoint.

It asks in doubt: with more than 10,000 names in the workspace, in `.git`, `node_modules`, `target` and `.venv`, on file systems
that do not say when a file came into being, for files of background processes, after going back in the conversation, and
on Windows always until [ADR 78](0078-making-and-removing-files-on-windows.md), and since then for all but the forms and disks that it lists.

## Consequences

- A file that a person or another session creates in the same workspace *while* a command runs looks like one of the
  command, and so does a change they make to such a file in that time. The model could then remove it. This is why the content
  is kept.
- A program that reads a file, deletes it and writes it under another name makes a new file as far as anybody can see.
- `/undo` puts such a file back with default permissions. If a program wrote to it again later, `/undo` first asks, as
  for every file that was changed outside the file tools.
- If a directory or a pipe stands where such a file was, `/undo` of that prompt is refused with its name until it is moved away.
- Two listings are added to each command that may change something.
- Levels other than `autonomous` still ask, also with `acceptEdits`.

Not chosen: to allow `rm` for all files in the workspace, or for those that the model has read, because they can be the work of a person;
and to let the model say what it made, because that is no evidence.
