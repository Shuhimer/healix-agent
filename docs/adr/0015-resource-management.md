# 0015. Limits for the whole daemon

Status: accepted

## Situation

One busy session must not stop the others or the monitoring.

## Decision

Slots for running tasks, some reserved for urgent ones; a limit on model
requests over all sessions and per provider; bounded queues, outputs, artifacts
and processes. Above a memory threshold no new investigations start, above a
second one the daemon ends in order and is restarted.

## Consequences

Predictable use of the machine. The defaults suit a workstation and need raising
on a large server.
