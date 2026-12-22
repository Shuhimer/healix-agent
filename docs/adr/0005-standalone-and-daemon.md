# 0005. Standalone and daemon are one runtime

Status: accepted

## Situation

The agent must work without any service, and also keep working when the terminal
closes.

## Decision

The session server is a library. The daemon runs it; without a daemon the
command runs it in its own process. Interfaces always speak the protocol. `auto`
uses a daemon that is running and never starts one unless configured. Monitors
and schedules run only in the daemon.

## Consequences

One code path to test. A standalone session can later be continued by the
daemon, because both use the same database.
