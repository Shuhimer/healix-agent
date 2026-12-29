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
| what is only in memory | the result of a subagent, or a note such as a file changed by another session, that a session has not heard yet |
| people | open questions and approvals, any other connection, a session whose client vanished within the last half minute, a browser or MCP login |
| operations | a monitor that follows a stream, a check under way, a schedule that runs or is due within 15 seconds, a remediation that is not finished |
| others | another HEALIX process that works with the same data |
| the daemon | safe mode |

**Which daemon.** Local, of the same account, with the same data directory, older (compared as updates are), and started from
the same program file. The directory is compared because `HEALIX_SOCKET` can lead to a daemon that works with another one. The program file
keeps a build in a work directory or `npx` from taking over an installed daemon, and ends a circle in which a service
starts another file again and again. It must have been started in the background by the program or be run by a service that this
account may start again. One in a terminal, in a container or under an unknown supervisor stays.

**The surroundings.** A daemon that was started in the background has the variables of the program that started it, and the next
one would have those of the program that asks. It stays if that would change what it does:

- `HEALIX_*` (without those that mark a child, belong to the launcher or to tests), `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`,
  `NO_PROXY` in both cases, and the variables that say where things are (`HOME`, `XDG_*_HOME`, `CLAUDE_CONFIG_DIR` and those of
  Windows) are different, or set in only one of them.
- A variable to which the settings, hooks, MCP servers or allowed definitions of a project refer is set in the daemon and
  is missing or different here. Every name that stands there as a word counts, whatever the way to refer to it.
- The `PATH` here lacks a directory that is in that of the daemon.

Values are compared without telling them. The daemon answers the first request with the names and a random key that it uses for one
answer. The program sends a hash of key, name and value (SHA-256, twice) for each name, and the daemon compares it with its own. It is
sent only over the local connection, and only if the socket belongs to this account. Who listens there with the key could try guesses
for a short value, but that is this account, which can read the variables anyway; on Windows the system does not tell whose
pipe it is. Records and logs have names at most.

Not compared: `SSH_AUTH_SOCK`, `LANG` and the other variables of the locale, the umask and the working directory, and every variable that only
a program of the agent reads without a mention in the settings. The new daemon has those of the terminal in which it was replaced, as with
`healix daemon restart`. For a daemon of a service the unit decides, so nothing is compared.

**Who may ask.** Operators, as for `daemon.stop`, so an observer cannot stop anything with it, and only from the account of the
daemon: root would start one of its own. The program does not ask when the agent runs it.

**Occasions**: the end of `healix update`, where the launcher starts the new program with `daemon replace`, and the start of a
conversation (`healix`, `resume`, `attach`) or of `healix run` in a terminal. Scripts, CI and commands that only look have no such effect.

**One at a time.** The program that replaces holds a lock file. Others wait until it is over and use the result, and are told so if it
takes more than a few seconds. What goes wrong before the daemon has agreed changes nothing and fails nothing. If its answer is lost, the lock of the
daemon tells whether it ends. A new daemon that is slow, for example because it changes the database, is not called broken. If it does not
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

A terminal with a tool that gives every shell its own directory in `PATH`, as some version managers do, never replaces a daemon that
was started in another one. `healix daemon restart` does.

A note for a session that nobody continues keeps the daemon until it is restarted.

A new kind of work that does not take a pass, or is not in `retire.rs`, could be cut off. Both belong to every such change.
