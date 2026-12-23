# 0046. Going back in a conversation

Status: accepted

## Situation

A prompt that led the wrong way stays in the conversation and keeps misleading
the model. Other agents go back to an earlier prompt with Esc twice. `/undo`
([ADR 40](0040-undoing-changes-of-files.md)) only takes back files, one prompt at
a time, and a branch leaves files as they are.

## Decision

- Esc twice in an empty input while nothing runs, or `/rewind`, lists the earlier
  prompts. Going back leads to just before one, for the conversation, the files or
  both. The prompt comes back into the input.
- The daemon does it (`session.points`, `session.rewind`), for the client that
  controls the session, and only while no task is open in it and no subagent below
  it works. The session is reserved for the whole time, so that no task starts.
- A client sends the newest message that its list knew. If the conversation went on
  while a person was choosing, it is refused.
- Nothing is deleted. Messages, steps of the plan and records of calls get the
  time at which a person went back over them (`rewound`). They are then no part of
  the context, searches, exports, titles and later summaries. This is not
  `active = 0`, which means that a summary stands for a message.
- A point is a prompt, so calls and results stay together. Everything before it is
  sent byte for byte as before ([ADR 45](0045-requests-that-a-cache-can-reuse.md)).
- The instructions stored with the session remember after which message each change
  was told. What was told after the point is forgotten, and told again if it still
  applies.
- Compacting keeps the summary and instructions that it replaces. A summary knows
  everything up to the moment it was written, so going back to a point before that
  brings back the earlier one with its messages. Where that is not known, because
  an earlier version compacted or in a branch, it is refused.
- Files go back with the machinery of `/undo`, prompt by prompt from the latest
  one, after all of them were checked. If one of them was changed outside the file
  tools at any time since the point, by a command or a person, nothing goes back,
  neither files nor conversation. That holds between two changes of one prompt too,
  also for `/undo`: each change keeps the hash of what it found. `/redo` does it
  again, one prompt at a time.
- A formatter that the agent runs is such a change, and refusing for ever would
  leave a person stuck there. So the refusal names the files, and the person may
  say that these changes go too: the answer is no unless they choose yes. The
  request then names the files that the person saw (`discard`), so another file is
  asked about again. What was there is kept, and `/redo` brings back exactly that.
  No tool of the agent can say so: its programs may only look at the daemon, and
  the command is forbidden to it. What was too large to keep cannot be discarded.
- A file has one name, with links resolved in the part of its path that exists.
  Rows of earlier versions are read the same way.
- Files and conversation go back together. What each file holds before and after is
  stored before the first one is replaced (`undoing`, `undoing_files`), and the
  record of the files, the conversation and the end of the intention are one
  transaction. After an error the files that were done are put back. If that fails
  as well, the person and the model are told which files are different.
- After a crash the files are always put back to what they were, never taken back
  later: the person may have been told that nothing happened, and it is quickly
  asked for again. A file that is neither of the two was changed since and stays.
- If the workspace is missing, empty, or read-only by policy, or the directory of
  a file that must exist is missing, nothing is touched and it is tried again.
  Until then no task starts in the session and nothing goes back. The person is
  told once, and can end it with the files as they are (`session.leave_files`);
  the model is told then which files it cannot rely on.
- The daemon answers before it looks at these files. Each file has the deadline
  that the file tools have, so that a dead disk holds up only its session.
- Files are not offered for a point if changes since are not kept any more.
- The model is told that it was taken back, which files are still changed and which
  operations ran, also those of subagents, because it does not see them any more. It
  has to read a file again before it changes it.
- A task that was interrupted after the point can no longer be resumed.

## Not chosen

- Starting a branch at the point: it would leave a list of sessions that nobody
  asked for, and undoing files belongs to the session that changed them.
- Writing each file through all its states: a crash would leave one that never was
  the state before a prompt. Each file is replaced once.
- Refusing every point before the last compaction: long conversations compact by
  themselves during a prompt, and that prompt is the one people go back to.
- Finishing after a crash what had begun: it needs the whole order again, also the
  conversation and what the person agreed to, and may happen long after the person
  was told of an error.

## Consequences

What commands did stays, also to files; the interface says so before the choice. A
crash of a program that no daemon follows is dealt with when the session is opened
again. The end of the program is covered, a power loss is not: files are not
forced to the disk, so one that was replaced may be empty or old afterwards while
the database says otherwise. An empty workspace cannot be told from one whose disk
is not mounted, so recovery waits there until any file is in it. A file that
recovery creates again has the usual permissions. Steps of the plan that existed before the point keep the state they were
given later. Tools that were loaded stay loaded. The terminal still shows what was
printed; a line says where the conversation went back. The full record is in the
database, but no command shows it.
