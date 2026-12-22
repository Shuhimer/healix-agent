# 0030. The daemon decides, the dashboard asks

Status: accepted

## Situation

A dashboard with rights of its own would be a way around the hosts' policies.

## Decision

The dashboard connects like any other client. Read-only mode requests the
observer role, and the daemon enforces it. Approvals show the exact operation,
and the daemon checks that it is still the same. There is no way to approve
everything.

## Consequences

Hiding a button is only politeness.
