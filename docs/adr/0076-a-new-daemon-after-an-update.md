# 0076. A new daemon after an update

Status: accepted. Updates [ADR 8](0008-client-and-daemon-lifecycle.md), [ADR 35](0035-updates-through-npm.md)
and [ADR 37](0037-asking-before-an-update.md).

## Situation

After an update the daemon kept its old version until somebody typed `healix daemon restart`. Many never did, so a mended
fault stayed. A restart at a bad moment interrupts work, and a check from outside cannot prevent that: something may begin
between the question and the stop.

## Decision

**A daemon of an older version is replaced by the installed program when nothing is in progress in it.** Otherwise nothing
changes, the known hint is shown, and the next occasion tries again.

**The daemon decides, in one step with taking no more work.** The new request `daemon.retire` says who asks: version,
program file, whether a service runs the daemon. Everything that starts work holds a pass of one gate
(`crates/agent/src/gate.rs`): requests that change something, tasks, subagents, monitors, schedules, incidents, remediation,
notifications, housekeeping. The request closes the gate only if no other pass is out, and looks while the gate is held.
Who comes during the look waits for the decision. After a yes, new connections and requests are refused.

**What keeps it**, and in doubt it stays:

| | |
| --- | --- |
| work | tasks that run, wait or are paused, subagents, commands and processes of the agent, hooks, an undo that is not finished |
| people | open questions and approvals, any other connection, a session whose client vanished within the last half minute, a browser or MCP login |
| operations | a monitor that follows a stream, a check under way, a schedule that runs or is due within 15 seconds, a remediation that is not finished |
| others | another HEALIX process that works with the same data |
| the daemon | safe mode |

**Which daemon.** Local, of the same account, older (compared as updates are), and started from the same program file. The last
one keeps a build in a work directory or `npx` from taking over an installed daemon, and ends a circle in which a service
starts another file again and again. It must have been started in the background by the program or be run by a service that this
account may start again. One in a terminal, in a container or under an unknown supervisor stays. So does one that has a key in
its environment which the settings name and the asking program does not have; only names are sent, never values.

**Who may ask.** Operators, as for `daemon.stop`, so an observer cannot stop anything with it, and only from the account of the
daemon: root would start one of its own. The program does not ask when the agent runs it.

**Occasions**: the end of `healix update`, where the launcher starts the new program with `daemon replace`, and the start of a
conversation (`healix`, `resume`, `attach`) or of `healix run` in a terminal. Scripts, CI and commands that only look have no such effect.

**One at a time.** The program that replaces holds a lock file. Others wait until it is over and use the result. If the new daemon does not
start, this is an error that says so, and the version is remembered in `update.json`, so that it is not tried again by itself. A
start by hand is always possible. If the program is killed in between there is no daemon, as after `daemon stop`.

**Switches.** `updates.replace_daemon`, on by default. Also off with `updates.mode` `off`, `DISABLE_AUTOUPDATER` and
`DISABLE_UPDATES`: whoever wants no change by itself means this one too. `notify` does not turn it off, because the person has
installed the version by then.

## Not chosen

Several existing requests from outside instead of a new one: work could slip in between. Daemons up to 0.1.6 do not know the
request, so the update from them still needs `healix daemon restart` once.

A daemon that watches its own program file and restarts: it would act without anybody at the terminal who could read an error.

`healix update` without `--restart` on Windows while a daemon runs. There the daemon has to end before the new version exists, so a
failed installation would leave a machine without monitoring, and the old program would have to ask on behalf of a version it
does not have. It is refused as before.

## Consequences

"Allow for this session" is forgotten, as with every restart. Sessions, tasks and schedules are in the database and stay. It is an
orderly end and does not count towards safe mode.

A server with a stream monitor, or with a dashboard that is always connected, is never replaced by itself.

A new kind of work that does not take a pass, or is not in `retire.rs`, could be cut off. Both belong to every such change.
