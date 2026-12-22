# Architecture

One program, one process per role, one SQLite file.

```text
 terminal   dashboard   healix run   remote client
     \          |           |        ssh / kubectl exec
      \         |           |          | healix bridge --stdio
       +--------+-----------+----------+
                | JSON-RPC, one protocol (crates/client)
       +--------v---------------------------------+
       | session server (crates/server)           |
       | sessions, tasks, events, approvals,      |
       | authorization                            |
       +----+-------------------+-----------------+
            |                   | prompts
   +--------v--------+  +-------v----------------+
   | agent           |  | ops                    |
   | loop, tools,    |  | monitors, schedules,   |
   | policy, context |  | incidents, reports ... |
   +---+-------+-----+  +-------+----------------+
       |       |                |
  providers  platform        storage (SQLite)
```

The server runs in the daemon, or inside the command itself when there is no
daemon. Interfaces do not know the difference: they are always clients of the
same protocol ([protocol](docs/architecture/protocol.md)).

## Crates

| Crate | Owns | Must not |
| --- | --- | --- |
| `core` | configuration, paths, languages, redaction, secret references | do network or database access |
| `storage` | database, migrations, audit, approvals, locks, backup | know domain rules |
| `platform` | processes, shells, terminals, IPC, services, host figures | be bypassed: no `cfg(windows)` for these things elsewhere |
| `providers` | model APIs, streaming, retry, fallback, mock | see tools or policy |
| `agent` | loop, tools, policy, context, skills, MCP, memory, subagents | talk to a terminal |
| `client` | protocol, transports, reconnection | contain server logic |
| `server` | sessions, tasks, events, control, workspaces, authorization | draw |
| `ops` | monitors, schedules, incidents, remediation, notifications, reports, learning | need a model to work |
| `tui` | dashboard state and drawing | decide anything a daemon must decide |
| `app` | command line, chat interface, daemon and service entry points | |

Dependencies point downwards only: `app` → `tui`, `server` → `ops`, `agent` →
`providers`, `platform`, `storage` → `core`.

## A prompt's way

1. A client sends `task.submit` with a request id. The server stores the task
   and answers. Repeating the request returns the same answer.
2. The dispatcher starts the task when its session is idle, its dependencies
   are done and a slot is free. One session runs one task at a time.
3. The agent loop asks the model, assesses each tool call, lets the policy
   decide, runs it, and stores a checkpoint after every step.
4. Everything that happens becomes a numbered event in the database.
   Subscribers read from there at their own pace; after a loss they continue
   from the last number they have seen.

## After a crash

A task that was running is found by its missing owner. If the step under way
only read, it is repeated. If it may have changed something, the task stops as
`interrupted` and says what is uncertain; a person or the agent looks first.
After three recoveries, or four crashes of the daemon within ten minutes,
nothing starts by itself any more (safe mode).

## Data

`healix.db` (WAL). Exactly one daemon per file, ensured by a lock file; a
standalone command may work next to it, but two processes never run the same
session. Large outputs are files in `artifacts/`. Times are UTC. Schema changes
are numbered SQL files in `crates/storage/src/migrations` and only go forward.
