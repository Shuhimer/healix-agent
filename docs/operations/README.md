# Operations

[Remote hosts](remote.md) · [Performance](performance.md) ·
[Releasing](../../RELEASE.md) ·
[Troubleshooting](../troubleshooting/README.md)

## From a check to a report

1. A **monitor** looks at an interval. After `--failures` failures in a row it
   is firing. The same event within `--cooldown` is only counted.
2. An **incident** (P0 to P4) is opened or continued. It keeps every step in an
   unchangeable timeline and closes when the monitor is well again.
3. A **remediation action** runs if the monitor names one. You write actions in
   the configuration: command, resource, how to verify, limits. Two actions on
   one resource never overlap; one that does not verify is not tried forever,
   and the incident is escalated.
4. An **investigation** by the agent starts with `--on-event investigate`. It
   can look around by itself; changes wait for approval.
5. **Notifications** go to the channels of `healix.notifications`. They are stored
   first and retried. P0 and P1 are repeated to `escalation_channels` until
   somebody acknowledges.
6. **Reports** are calculated from the stored data.

Steps 1 to 3, 5 and 6 work without a model.

Schedules run a prompt, a report or a remediation action. After downtime they
skip what was missed, or catch up once with `--misfire once`.

Before starting work, the daemon saves the next time and the run record
together. A skipped run also gets a record. If saving fails, the time stays
due for the next check. Disabling or rescheduling before this save prevents
the old run from starting. Changes after the save do not cancel that run.

## Keeping the daemon well

`healix daemon status` answers 0 when healthy, 1 when not (the reason is in the
output), 4 when it is not running; `--alive` only asks whether it answers.

The daemon watches its own loop, memory and database. Above
`daemon.memory_soft_mb` it starts no investigations; above `memory_hard_mb` it
ends in order and the service manager starts it again. A stall is noticed by
systemd's watchdog.

After `daemon.safe_mode_after` crashes within ten minutes it starts in **safe
mode**: it answers and shows everything, but starts no work. Look at
`healix logs`, then `healix daemon restart`. `healix daemon run --safe-mode`
does the same on purpose.

## Data

```sh
healix data backup                 # while the daemon runs
healix data check                  # database and audit chain
healix data restore FILE           # with the daemon stopped
healix data export everything.json
healix data forget-places          # where commands in the sandbox could write
```

Old events, sessions and audit entries are removed after the days in
`healix.storage`. Artifacts have a size limit, logs a number of files.

## Stopping things

`healix policy pause` stops every action of every agent; `resume` goes on.
`healix policy remediation off` stops automatic repairs only.
