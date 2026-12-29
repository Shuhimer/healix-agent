# 0081. Recovering pending monitor events and scheduled runs

Status: accepted. Extends [ADR 61](0061-working-unattended.md) and
[ADR 77](0077-monitor-notifications.md).

## Situation

The monitor engine examined the first 1,000 pending events once. A failed
write after that could leave a warning pending until a restart. Enough
persistent failures could keep newer events out of every recovery pass.

The scheduler read all unfinished runs at startup. An unreadable definition
stopped the entire engine, including unrelated schedules. A failed attempt
write could also leave a running task with a different key from the one
the next daemon would reconstruct.

## Decision

Scan pending events in insertion order when monitoring starts and again
three seconds after finishing each pass. Fix the upper row ID for a pass
and advance even on failure. New arrivals cannot extend a pass indefinitely.
Read up to 64 rows at a time, stop the page after 100 ms between events,
and pause 250 ms between pages. A single slow database call can take longer.
Reconcile workers between pages. Safe mode does not run this engine.

Only an exact monitor ID identifies the owner. Legacy events without an
ID use the exact name. Retain unreadable definitions for later retry. If
the monitor disappeared, keep a record. Do not start investigations or
repairs for an event when the monitor is disabled or its recorded change
time is later than the event. Use the existing maker and policy checks.
A pending event is claimed by a conditional write in the same transaction
as the incident or notification. A committed claim prevents another
occurrence or batch even if a worker and recovery see the same event.

Mark the affected run interrupted when its schedule cannot be decoded.
Keep its definition for inspection and resume the other runs. Before
dispatch, persist the attempt that determines the task key. Retry storage
with a delay doubling from one second to one minute. The storage retry
does not spend a schedule retry. Abandon dispatch when the run is gone
or shutdown begins. Continue to leave interrupted repairs to their own
recovery mechanism.

## Consequences

No migration or protocol change is needed. SQLite's partial index on pending
events already includes the row ID. A restart begins a fresh scan. The
cursor is local to a pass and never serves as a durable identity. Failed
rows remain visible. An offline channel may still receive a duplicate
if a crash follows delivery and precedes acknowledgment. No attempt is
made to replay a hook after a committed transaction.
