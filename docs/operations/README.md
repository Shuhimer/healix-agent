# Operations

[Remote hosts](remote.md) · [Performance](performance.md) ·
[Releasing](../../RELEASE.md) ·
[Troubleshooting](../troubleshooting/README.md)

## Browser connectivity

Open **System status** from the host name to inspect storage warnings.
The last sync time refers to the browser's session directory. Pending results
are still waiting for a durable write. Check disk space and permissions
before restarting a daemon. If the connection drops, leave the page open.
Use **Reconnect now** when the network returns. A refused login requires
a new code. A server identity change requires a fresh page. Read
[ADR 107](../adr/0107-browser-reconnection.md) for the retry policy.

## From a check to a report

1. A **monitor** looks at an interval. After `--failures` failures in a row it
   is firing. The same event within `--cooldown` is only counted.
2. An **incident** (P0 to P4) is opened or continued. It keeps every step in an
   unchangeable timeline and closes when the monitor is well again. If the
   monitor is removed, its incident stays open for a person and says why.
3. A **remediation action** runs if the monitor names one. You write actions in
   the configuration: command, resource, how to verify, limits. Two actions on
   one resource never overlap; one that does not verify is not tried forever,
   and the incident is escalated.
4. An **investigation** by the agent starts with `--on-event investigate`. It
   can look around by itself; changes wait for approval. While the problem
   lasts it is looked into again if it gets worse, or after 1, 4, 16 and
   24 hours, at most five times. `healix incident investigate` works
   at any time.
5. **Notifications** go to the channels of `healix.notifications`. They are stored
   first and retried: P0 to P2 for a day with pauses of at most 15 minutes,
   others `max_retries` times. Each channel works by itself, the most severe
   message first. One that fails is tried with a single message, at least once a
   minute, until it takes one. If a channel stays silent, the other channels
   for that severity are told once. P0 and P1 are repeated to
   `escalation_channels` until somebody acknowledges, with pauses that grow
   from `escalate_after_secs` to eight times that.
6. **Reports** are calculated from the stored data.

Steps 1 to 3, 5 and 6 work without a model.

For `--on-event notify` without remediation, the daemon saves the messages
for all matching channels and marks the event `notified` in one transaction.
A write failure leaves the event `pending`. The monitor engine scans pending
events in groups of up to 64 at startup and again three seconds after each
pass. A failed event waits for the next pass while later events proceed.
A removed monitor leaves only a record. A disabled monitor or a change
dated after the event cannot start an investigation or repair on replay.
If the monitor itself cannot run its check
and saving its warning fails, the next failed check tries again.

Schedules run a prompt, a report or a remediation action. After downtime they
skip what was missed, or catch up once with `--misfire once`.
If a schedule definition cannot be read at startup, check its interrupted
run and repair the definition before trying again. Other schedules resume
independently. A failed attempt write delays dispatch. The daemon retries
the write after one second and doubles the delay up to a minute.

Before starting work, the daemon saves the next time and the run record
together. A skipped run also gets a record. If saving fails, the time stays
due for the next check. Disabling or rescheduling before this save prevents
the old run from starting. Changes after the save do not cancel that run.

## Keeping the daemon well

`healix daemon status` answers 0 when healthy, 1 when not (the reason is in the
output), 4 when it is not running; `--alive` only asks whether it answers and is
what a liveness probe should use. Being healthy includes the whole database. Until
that has been read once after a start, the daemon is not called healthy: the output
says that it is not known yet (`"healthy": null` with `--json`). The answer is 0 all the same,
so that a script which has just started the daemon goes on; one that needs to be
sure waits for `"healthy": true`. The
daemon reads it for that at most every six hours, beside its other work, and says
in `database_checked_at` of `daemon.health` when. `healix data check` looks now.

Inspect `healix --json daemon status` under `storage`. The current queue
occupancy (`pending`) and buffered task outcomes (`pending_outcomes`)
are gauges. Busy errors and peak writer mutex wait in microseconds are
process-lifetime observations. A high peak alone does not mean an ongoing
outage. A rising count of unsaved outcomes warrants checking disk space,
permissions, and concurrent maintenance. Restore writes before restarting
whenever possible. Never delete .uncommitted-* files to force a retry.
See [ADR 105](../adr/0105-pending-outcomes.md).

Compare `waiting_writes` and `oldest_write_wait_ms` with `active_write_ms`.
An increasing active age may include waiting on an external writer. Doctor
warns at ten seconds of active or queued time. Compare consecutive samples
before diagnosing a stall. `write_failure_ms` can remain set while idle.
A later saved change clears it. Compare `checkpointed_frames` with
`wal_frames` and check `wal_sample_ms` before drawing conclusions. WAL
space may be reused after checkpointing. Never remove WAL, SHM or lock
files to clear contention. See [ADR 110](../adr/0110-writer-priority.md).

The daemon watches its own loop, memory and database. Above
`daemon.memory_soft_mb` it starts no investigations; above `memory_hard_mb` it
ends in order and the service manager starts it again. A stall is noticed by
systemd's watchdog.

After `daemon.safe_mode_after` crashes within ten minutes it starts in **safe
mode**: it answers and shows everything, but starts no work: no monitor, schedule
or task. What people have to know still goes out. They get a P1 message at once,
and again every six hours, that nothing is watched, and open incidents are
repeated. Look at `healix logs`, then `healix daemon restart`. It does not leave
safe mode by itself, because whatever ended it four times would do so again.
`healix daemon run --safe-mode` does the same on purpose.

A task goes on after a restart in order as often as you like. After three crashes
it waits for a person, and `healix task resume` allows three more.

If the daemon ends while it does what a client asked, and that cannot be repeated
safely, such as a `!command`, the client says that the outcome is not known. It
is not run again. Look first.

## Data

```sh
healix data backup                 # while the daemon runs
healix data check                  # database and audit chain
healix data restore FILE           # with the daemon stopped
healix data export everything.json
healix data forget-places          # where commands in the sandbox could write
```

Old events, sessions and audit entries are removed after the days in
`healix.storage`. Artifacts have a size limit, logs a number of files. A session
that is still used, for example that of a schedule, loses its finished work after
`session_retention_days` except for the last 20 tasks, and messages that somebody
went back over. The conversation that you see stays whole.

Both automatic cleanup and `healix data prune` check the session and its
tasks. A long gap before a scheduled prompt is safe. Unfinished work, a
resumable limit stop, an active schedule or pending recovery can keep a
session past the cutoff. Check the [retention rules](../adr/0076-retention-of-active-work.md)
before treating that as a cleanup failure.

New message bodies go to private JSON Lines files in `data/sessions`.
The index in SQLite determines which records are committed. Protect both
locations. The database can still contain prompts, results and summaries.
Use `healix data backup` for a portable database with the referenced message
bodies included. Keep any separate artifacts too. Keep the original session
files if you need the previous database saved during restore.

If a body is missing or damaged, the backup keeps readable messages and
marks each gap with an assistant message. Check stderr for the affected
session IDs and counts, including in the daemon log for an automatic
pre-upgrade backup. Keep a known good backup and the original files.
Restoring a partial backup cannot recover missing content. Normal reads and
conversion still report corruption. Use `healix data check` to investigate.

After updating, run `healix daemon restart` if a direct command, doctor or
`--standalone` reports that the database needs an upgrade. The running
daemon has to release its lock before another process can upgrade the schema.

Old inline messages are read in place. To convert them, take a backup, stop
the daemon and avoid other writers. Allow space for both copies.

```sh
healix data transcripts compacted   # optional first pass over inactive bodies
healix data transcripts files       # all remaining bodies and future messages
healix data check                   # verify referenced records and the database
```

For rollback, use `healix data transcripts inline` with the daemon stopped.
This keeps the new schema and returns future writes to SQLite. A conversion
can take a long time and holds the database write lock. If file removal fails
after conversion or deletion, a warning identifies the file. Other files are
still processed and the next prune retries it. A linked sessions directory
stops cleanup. Restore the real directory before retrying. Prune also applies
the configured retention policy.

## Stopping things

`healix policy pause` stops every action of every agent; `resume` goes on.
`healix policy remediation off` stops automatic repairs only.

### Data volume pressure

Check daemon logs for `data volume pressure`. At 20% free the daemon warns.
At 256 MiB free, or at most 10% free with at most 4 GiB left, it skips
resource samples and learning and checks retention hourly. At 64 MiB free,
or at most 5% with at most 1 GiB left, it also defers scheduled launches,
optional model checks and automatic investigations. Missed schedules follow
their configured misfire policy. Free space on the data volume, then check for
`data volume recovered`. A failed measurement preserves the previous level.
Retention commits small batches, so a later failure leaves earlier batches
in place. No extra conversations are selected for deletion under pressure.

데이터 볼륨 여유 공간이 20% 이하이면 데몬이 경고를 기록합니다.
256 MiB 이하이거나 10% 이하이면서 4 GiB 이하면 자원 표본 수집과 학습을
중단하고 매시간 보존 기간을 확인합니다. 64 MiB 이하이거나 5% 이하이면서
1 GiB 이하면 예약 실행, 선택적 모델 점검과 자동 조사도 미룹니다.
놓친 예약에는 설정된 누락 처리 정책이 적용됩니다. 공간을 확보한 뒤
`data volume recovered` 로그를 확인하세요. 측정 실패 시 직전 상태를 유지합니다.
정리는 작은 단위로 커밋하며 공간 부족을 이유로 삭제 대상을 늘리지 않습니다.

### Recovery after a missing transcript

Check `healix daemon status` and `healix doctor`. The writer reports pending
outcomes, age of the oldest outcome, disk pressure and the number of held
sessions. Avoid restarting while writes are outstanding. Free space on the
data volume if critical, then wait for the next sample. Do not delete recovery
markers. See [the recovery limits](../adr/0106-isolated-recovery.md).

For each affected session, keep a copy of the original file. Restore the
matching private transcript from a trusted copy while the daemon is stopped.
Run `healix session check NAME`, then `healix session recover NAME` as the
operator. Check for external changes before explicitly resuming any task.

For a developer endurance run, use Node 24+, Playwright and Chromium.
Run `node scripts/recovery-soak.cjs target/debug/healix 7200` from the repository.
It uses a fresh temporary home, mock model, synthetic replay events and real
daemon restarts. Pass 0 for a quick smoke test.

### Writer contention at startup

During a transient write lock, `daemon status --json` can report
`starting: true` and `ready: false`. Startup waits up to 30 seconds
for writer admission before recovery. Check for another writer, its
transaction lifetime, disk space and directory permissions. Never remove
a live lock file, WAL or shared memory. Check request receipts on the
same daemon before repeating a change.

Backups allow up to one second for an active transcript deletion to
release its lock before taking a snapshot. If a backup still reports
busy, let cleanup finish and retry the backup. Leave the lock file intact.
