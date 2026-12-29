# 0084. Read a complete task result in pages

Status: proposed

## Problem

One answer can be longer than a task preview. A program consuming JSON cannot
tell whether text about omitted bytes came from HEALIX or from the model.
Raising the preview limit would add the same data to every event replay and
task list. A single answer could still exceed the protocol frame limit.

## Decision

Keep the preview and mark it with `result_truncated`. Advertise a read-only
`task.result` method for the stored, redacted answer. Read it by full task ID,
attempt and byte offset. Each page ends at a UTF-8 boundary and holds at most
1 MiB before JSON encoding. Even the worst JSON escape expansion fits in a
16 MiB frame. The client checks progress and the total size before it returns
the assembled text. No cursor state, new table or extra event is needed.

The CLI and SDK fetch pages only for a shortened result requested in full.
An older peer keeps its existing preview format. In that format a cut retains
at most 4,000 bytes plus the omission marker. The marker more than covers the
few bytes removed at character boundaries, so an answer over 4,000 bytes is
incomplete. Fail explicitly on that older peer. Never send a prompt again
to recover missing output.

## Consequences

Long results need extra reads and the complete answer takes memory on the
client. Reading can fail if the task is removed or resumed in the meantime.
Task lists, event subscribers and older clients keep their bounded previews.
