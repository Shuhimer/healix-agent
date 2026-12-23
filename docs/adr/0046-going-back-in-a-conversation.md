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
  controls the session, and only while no task is open in it.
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
  one, after all of them were checked. If somebody changed one of them, at any time
  since the point, nothing goes back, neither files nor conversation. `/redo` does
  it again, one prompt at a time.
- Files are not offered for a point if changes since are not kept any more.
- The model is told that it was taken back, which files are still changed and which
  operations ran, because it does not see them any more. It has to read a file
  again before it changes it.
- A task that was interrupted after the point can no longer be resumed.

## Not chosen

- Starting a branch at the point: it would leave a list of sessions that nobody
  asked for, and undoing files belongs to the session that changed them.
- Refusing every point before the last compaction: long conversations compact by
  themselves during a prompt, and that prompt is the one people go back to.

## Consequences

What commands did stays, also to files; the interface says so before the choice.
Steps of the plan that existed before the point keep the state they were given
later. Tools that were loaded stay loaded. The terminal still shows what was
printed; a line says where the conversation went back. The full record is in the
database, but no command shows it.
