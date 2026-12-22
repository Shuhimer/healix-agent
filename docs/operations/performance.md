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

## Not measured

Real networks with latency, real models, 50 real daemons, Windows figures.
