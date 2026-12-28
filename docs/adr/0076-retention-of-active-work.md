# 0076. Retention of active work

Status: proposed. Extends [ADR 61](0061-working-unattended.md).

## Situation

The session timestamp records conversation activity. Submitting work for next
year can leave it unchanged. Removing a session cascades to its tasks, messages
and transcript index. An old session can therefore take a new task with it.
Updating the timestamp at submission alone would still lose a task scheduled
beyond the retention period.

## Decision

Recheck eligibility inside each deletion, one session at a time. Use the
existing task and ownership records so a restart and an upgrade both see the
same evidence. There is no schema change.

- Recent task activity, unfinished work and interrupted tasks protect their
  sessions. Treat unfamiliar states conservatively. Keep a person's limit
  stop until a later turn starts or the absolute deadline passes.
- Both session deletion and trimming of finished tasks preserve dependencies
  of unfinished work, including old short IDs. A running schedule needs the
  result under its attempt ID even after that task ends. Without that row,
  recovery could run the same prompt again.
- Enabled schedules and runs in progress retain their bound and explicit
  prompt sessions. An unexpired session lease, an unfinished background
  process, an open approval list or an unexpired pending request also count.
- Keep pending file recovery and unresolved mutations. A completed or failed
  tool can still lack its answer in the conversation. While work that started
  remains unfinished, preserve the session's tool records so recovery can
  require verification.

## Consequences

A session can stay past the configured age. A later pass removes it once the
last reason to keep it ends and its activity is old enough. Direct deletion
continues to use the existing session controls. Pruning grants no rights and
resumes no work.

A broken dependency list cannot name reliable dependencies. Keep its open
task, use all readable lists and leave the damaged value untouched. A broken
schedule specification still retains its stored binding. A short ID may
protect multiple matches. No record already deleted can be restored this way.
