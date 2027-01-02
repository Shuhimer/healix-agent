# 111. Identify foreground commands after their owner dies

A foreground process can outlive a killed daemon or standalone runner.
A new server does not own the old pipes, cancellation token or exit status.
Require verification when a command is running or its state is unknown.
Preserve ordinary read continuation after a confirmed process exit.
Never infer an outcome, repeat the command or send a signal during recovery.

Extend the existing command.started event with the task attempt, PID and
a digest of the platform process identity. Keep the server-generated
command ID separate from model call IDs, which can repeat. Match finish
and handoff events by command ID. This needs no schema change. The event
stores only a masked command summary. Bind the digest to the launch,
masked summary and an installation identifier in data/.command-origin.
All commands share this one file outside the backup. A portable database restored elsewhere must not
give its new host a signal target.

A shell may replace itself with a new executable after the launch event.
The PID and creation record survive exec, but the name changes. Using the
name and whole seconds made live commands appear unknown. Bind the PID to
an OS-specific creation record instead. Linux uses the kernel boot UUID
and start ticks from field 22 of /proc/PID/stat. macOS uses the seconds
and microseconds from PROC_PIDTBSDINFO. Windows uses the full creation
FILETIME from GetProcessTimes and checks liveness on the same handle.
Missing or malformed evidence cannot authorize a stop.

Do not upgrade a legacy identity by looking up its PID. Older foreground
digests cannot prove the new identity and remain unverifiable while the
PID is present. Background recovery accepts an exact match on both legacy
fields for display only. A legacy name mismatch remains lost. Never use
that compatibility check to signal a process. No schema change is needed.

At recovery and on task inspection, report a running command only with a
matching local record and process identity. Missing information, changed
identity and unverifiable exits are unknown. A successful stop request
does not prove that a command ended. Windows normally closes the owner's
Job Object and terminates its members on process exit.

Only an explicit operator request for that interrupted task and command
can ask the original group to stop. Require the daemon's own account,
session control checks and a fresh identity check at signal time. Unix
requires a process group led by the recorded process and sends SIGTERM
once, with no delayed escalation. Group membership, detached descendants
and a change between the last check and the Unix signal cannot be fully
observed. Windows holds a process handle across the check.

As with other activity events, a crash between spawning and recording
can leave no description. Old releases and expired events also lack the
necessary evidence. Check the host directly before resuming uncertain work.
