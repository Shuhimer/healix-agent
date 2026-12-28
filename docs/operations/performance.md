# Performance

Measured on 2026-12-22 with `cargo xtask measure` (release build, Linux x86_64
virtual machine, 4 processors, scripted model). Repeat it on your machine;
the figures say little about yours.

## With real daemons

10 daemons on one machine with 100 sessions, 500 finished tasks and 1000
monitors checking every 10 seconds; nine of them reached through a bridge process.

| | Median | Slowest |
| --- | --- | --- |
| Start of the program | 6 ms | 6 ms |
| `healix run` without a daemon, without the model's time | 81 ms | 89 ms |
| Start of the daemon until it accepts clients | 60 ms | 60 ms |
| One request to the daemon, including the program's start | 8 ms | 9 ms |
| Attach until the session is shown | 22 ms | 22 ms |
| Dashboard until the first screen | 22 ms | 22 ms |
| Dashboard until all hosts and sessions are there | 167 ms | 169 ms |
| Key until the other view is shown, at rest | 20 ms | 21 ms |
| Key until the other view is shown, 412 events per second | 20 ms | 21 ms |
| New session on a host until the dashboard shows it | 122 ms | 142 ms |

| | Processor (of one) | Memory |
| --- | --- | --- |
| Dashboard at rest | 1 % | 38 MiB |
| Dashboard, 412 events per second | 6 % | 40 MiB |
| One daemon with 100 monitors under that load | 3 % | 37 MiB |

The test looks at the screen every 20 ms, so times near 20 ms mean "at most".

## Simulated: more than one machine can hold

`cargo xtask test-dashboard-scale` feeds the dashboard's state directly,
without network or terminal.

| | 10 hosts, 100 sessions, 500 tasks, 1000 monitors | 50 hosts, 500 sessions, 5000 tasks, 10000 monitors |
| --- | --- | --- |
| Taking in all snapshots | 12 ms | 116 ms |
| Slowest picture of any view | 3 ms | 14 ms |
| Taking in 10000 events | 25 ms | 15 ms |

A thousand events per second therefore need a small part of one processor for
the state; drawing is limited to a fixed rate.

## Over time

`cargo xtask soak`: background tasks, 21 monitors, a schedule, clients that
vanish, and `kill -9` of the daemon every few seconds. With `--no-kills` one
daemon lives through all of it, which shows whether its memory grows.

| Duration | Tasks | Kills | Lost or repeated | Memory, first quarter → later |
| --- | --- | --- | --- | --- |
| 120 s (GitHub, Ubuntu) | 1310 | 17 | 0 | 37 → 38 MiB |
| 15 min (development container) | 7530 | 100 | 0 | 37 → 38 MiB |
| 15 min, one daemon (development container) | 8315 | none | 0 | 38 → 39 MiB |

A quarter of an hour says little about weeks. **Long unattended operation has not been
verified.**

## SQLite sessions

These measurements use temporary database files and the production storage
and session methods. Run the two ignored tests from the repository root.

```sh
cargo test --locked -p healix-storage -p healix-agent --lib session_baseline -- --ignored --nocapture --test-threads=1
```

Measured on 2026-12-25 at base commit `cd7d3fc` in a shared Linux x86_64
container with a quota of four CPUs, Rust 1.97.0 and bundled SQLite 3.55.0.
The run used Cargo's unoptimized test profile with debug information off
(`CARGO_PROFILE_TEST_DEBUG=0`) and `TMPDIR` on the workspace filesystem.
The OS file cache stayed warm. Compare runs on the same filesystem and
profile. The timings exclude daemon startup, terminal rendering and model calls.

| Operation | Samples | Median | Slowest |
| --- | ---: | ---: | ---: |
| Open schema 7, back up and upgrade to 12 | 11 | 47.50 ms | 119.77 ms |
| Reopen schema 12 | 11 | 0.780 ms | 1.33 ms |
| Append and commit one message | 3,000 | 58.86 µs | 13.34 ms |
| Reopen and resume the active conversation | 11 | 1.67 ms | 2.16 ms |
| Read the complete history on the open connection | 11 | 22.07 ms | 46.01 ms |

Each upgrade starts from a fresh copy of the same schema 7 database.
Two sessions hold 3,010 messages, 301 file changes and 1,001 tool executions.
The test checks the backup, schema version and row counts. Copying the fixture
and closing the database fall outside the timing.

The second test appends 3,000 messages to one session in separate transactions.
Both fixtures use 1,020 bytes of Korean text per message before JSON encoding.
After compaction, each resume opens a new connection, reads session metadata
and decodes the last 100 messages. Reading all 3,000 messages is timed separately.
The test verifies the summary and compares the active messages with the end of
the full history. Timings are observations and have no pass threshold.

## Not measured

Real networks with latency, real models, 50 real daemons, Windows figures.

## Storage contention

On disk, three read-only WAL connections serve committed queries. A transaction
uses its own writer throughout. In-memory databases keep a single connection.
The storage worker admits at most 64 asynchronous writes including the one
running. A completed RPC waits for a slot to record its result. Other jobs may be refused. Admission failure must not trigger replay of a side effect. SQLite
waits up to ten seconds for a writer per busy episode. This does not bound a
whole RPC. Synchronous transactions still share the writer with queued work.

The server information response includes `storage`. Read `pending` and
`rejected` for the asynchronous queue, and `busy` for observed SQLite busy
or locked errors. The `max_*_us` fields measure the longest connection wait,
queue delay and transaction duration in microseconds since opening the database.
A transaction includes the time to acquire SQLite's write lock. Counters contain
no prompts or paths. Run `cargo test -p healix-storage --test contention` to
exercise read visibility, refusal under load and recovery after contention.

## Contention while recording a model answer

Run `python3 scripts/continuous-operation.py target/release/healix` with a
release build. The script uses a temporary home and a mock model. A separate
writer takes the lock just before the model answers. For locks up to 30 seconds,
the check requires one attempt, no recovery, one usage increment and one
assistant event. Longer locks may trigger task recovery. Compare `attempt`
and `recoveries` even when the final state is `completed`. The script also
checks a follow-up turn and a 500 ms p95 for both probes including CLI startup.

Only a busy SQLite BEGIN IMMEDIATE before the usage update can be retried.
The agent keeps the response in memory and starts retries for up to 40 seconds.
An in-flight SQLite call can finish later. The retry never sends another model
request, executes a tool or repeats a commit. Cancellation, deadlines and
session ownership checks still apply. A process crash can lose the in-memory
response. This check does not cover lock acquisition at other write sites.
