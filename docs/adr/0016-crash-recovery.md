# 0016. Repeat reads, ask about changes

Status: accepted

## Situation

After a crash it can be unknown whether a command took effect.

## Decision

A step is recorded before it runs. After a crash, steps that only read are
repeated. Steps that may have changed something end the task as `interrupted`,
with a note for the person and the model. Remediation runs are verified instead
of repeated unless marked idempotent. Repeated crashes lead to safe mode.

## Consequences

Some tasks need a person although nothing happened. The opposite mistake would
be worse.
