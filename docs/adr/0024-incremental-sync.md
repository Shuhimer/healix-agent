# 0024. A snapshot, then events

Status: accepted

## Situation

Asking every host for everything every second does not scale.

## Decision

After connecting, a snapshot with an event number; from then on only events.
Short consistency checks in the background correct what an event cannot express.
After a loss, a new snapshot if the daemon was restarted, otherwise only the
missing events.

## Consequences

Quiet hosts cost nothing. Every state a view shows must be part of an event.
