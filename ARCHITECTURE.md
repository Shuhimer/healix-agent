# Architecture

[한국어](docs/development/ko/architecture.md)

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

Dependencies point downwards only: `app` → `tui`, `server` → `client`, `ops` → `agent` →
`providers`, `platform`, `storage` → `core`; `storage` also uses `platform`. `client` knows only `platform` and `core`, and
`tui` only these three: an interface cannot reach the agent but through the protocol.

## Where to look

| About | Start in |
| --- | --- |
| Command line, and what a command does | `crates/app/src/cli.rs`; `ops.rs` (sessions), `local.rs` (this installation) |
| Conversation in the terminal | `crates/app/src/chat/mod.rs`, `events.rs` (live events, replay and missed task endings) |
| Browser timeline | `web/feed.js` (rows per pane), `web/app.js` (rendering and connection) |
| First setup, settings of other agents | `crates/app/src/init.rs`, `import.rs`; `crates/core/src/foreign.rs` |
| Dashboard | `crates/tui/src/app.rs` (state), `draw.rs`, `sync.rs` (data of a host) |
| Methods of the protocol, and who may call them | `crates/server/src/rpc.rs`, `rpc/control.rs` (control and approvals), `rpc/subscribe.rs` (attach and replay) |
| Tasks: queue, start, recovery | `crates/server/src/tasks.rs`, `tasks/events.rs` (turn events and questions) |
| The loop with the model | `crates/agent/src/runtime.rs`, `runtime/calls.rs` (tool batches and operator shell) |
| Whether something may run | `crates/agent/src/policy.rs`, `command.rs` (what a command is), `grants.rs`, `hooks.rs` |
| Tools | `crates/agent/src/tools`, `crates/ops/src/tools.rs` |
| What the model is sent | `crates/agent/src/prompt.rs`, `context.rs` |
| Services of models | `crates/providers/src/router.rs`, one file for each protocol |
| Monitors, incidents, schedules, reports | `crates/ops/src` |
| Settings | `crates/core/src/settings.rs` (format of Claude Code), `config.rs` (the part `healix`) |
| Texts | `crates/core/locales` |
| Tables | `crates/storage/src/migrations` |
| Builds, checks, packages | `xtask/src` |

## A prompt's way

1. A client sends `task.submit` with a request id. The server stores the task
   and answers. Repeating the request returns the same answer.
2. The dispatcher starts the task when its session is idle, its dependencies
   are done and a slot is free. One session runs one task at a time.
3. The agent loop asks the model and assesses each tool call. The policy decides: run,
   refuse, or ask a person. An approval given in advance or a hook may answer the question, within
   what the policy allows. The call runs, and a checkpoint is stored after every step.
4. Everything that happens becomes a numbered event in the database.
   Subscribers read from there at their own pace; after a loss they continue
   from the last number they have seen.

## After a crash

A task that was running is found by its missing owner. If the step under way
only read, it is repeated. If it may have changed something, the task stops as
`interrupted` and says what is uncertain; a person or the agent looks first.
After three crashes a task waits for a person; restarts in order and pauses do not count.
After four crashes of the daemon within ten minutes nothing starts by itself any more (safe
mode), and people are told that nothing is watched. A request that was under way and cannot
be repeated safely is not repeated ([ADR 61](docs/adr/0061-working-unattended.md)).

## Data

`healix.db` (WAL). Exactly one daemon per file, ensured by a lock file; a
standalone command may work next to it, but two processes never run the same
session. Large outputs are files in `artifacts/`. Times are UTC. Schema changes
are numbered SQL files in `crates/storage/src/migrations` and only go forward.

New conversation bodies go to private JSON Lines files under `data/sessions`.
SQLite stores their committed positions, order and visibility. Older inline
messages remain readable. See [ADR 57](docs/adr/0057-session-transcripts.md)
and the [conversion commands](docs/operations/README.md#data).
