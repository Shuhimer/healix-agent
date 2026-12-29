# 0035. Updates through npm

Status: accepted; since 0.1.3 it asks first, see [0037](0037-asking-before-an-update.md).
Amended by [0079](0079-a-new-daemon-after-an-update.md): a daemon in which nothing is in progress is replaced by itself.

## Situation

People expect a command line tool from npm to keep itself up to date. The
program may not be changed by the agent, a running daemon must not change under
its work, and Windows does not replace a file that runs.

## Decision

The program only looks for a version and leaves a request. The launcher, which
is a script and outlives the program, installs it with npm afterwards. npm
brings registry, proxy, checksums and rollback, and the request only holds a
version number that both sides check.

It is on by default for global installations that the account can write to, and
only when a person uses the terminal. Other installations are never touched.
The switches have the names of Claude Code: `DISABLE_AUTOUPDATER`,
`DISABLE_UPDATES`, `minimumVersion`.

The daemon is not restarted by itself. `healix update --restart` does that, on
the word of a person.

## Consequences

A server that is only used through its service is not updated by itself. On
Windows a running daemon delays updates until it is stopped.
