# 0008. Clients come and go, the daemon stays

Status: accepted. Updated by [ADR 79](0079-a-new-daemon-after-an-update.md) for the time after an update.

## Situation

Closing a terminal must not stop work, and a client must not keep the daemon
alive.

## Decision

The daemon starts and stops only on request or through the service manager. A
client that disappears is only a closed connection: control of the session is
released and the work goes on.

## Consequences

Ctrl+C in an attached terminal interrupts the turn, Ctrl+B d leaves. These are
different on purpose.
