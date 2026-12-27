# 0067. Starting near active sessions

Status: proposed

## Situation

A second terminal in the same directory often belongs to a person checking
on work. Starting an empty session every time makes active work hard to find.
Automatically attaching to the most recent session can also send a prompt
to the wrong task.

## Decision

Keep [the usual choice of runtime](0005-standalone-and-daemon.md).
After opening the local daemon connection, a plain terminal reads
`session.list`. Only running sessions and those waiting for input or approval
count. Subagents are excluded. Use the same directory comparison as the
history chooser. With no match, create a new session as before.

Use the following precedence.

1. A command or explicit startup option wins. Redirected input and output
   keep their noninteractive behavior.
2. The configured startup dashboard opens under its existing conditions.
3. `healix.execution.on_start = "new"` starts fresh even if automatic
   continuation was previously configured.
4. With the default `"ask"`, honor `auto_resume_session` if enabled.
5. Otherwise offer a choice only for the local daemon and interactive text
   output. A standalone runtime or an explicit remote skips this list.

The first item starts a new session. Only Enter confirms a choice. Esc exits
without creating or attaching. The list shows a snapshot, with session names,
state, last activity, controlling client and current work. Take at most one
page of task summaries if the daemon advertises `snapshot.task_pages`.
Otherwise use the current tool, activity or title. This bounds the extra
request without reading prompts or results. A daemon without the sessions
capability skips the picker.

## Consequences

The list never requests a lease. A selected session with a controller or
an unknown controller field opens read-only. The existing attach request
allows a read-only fallback if another client took control in the meantime.
It never requests takeover. The person can use the existing control commands.
No new protocol method, permission rule or persistent state is needed.
After joining, the same chat handles replay, approval and `while_busy`.
A list may go stale while open. If a selected session disappeared, report the
ordinary attach error instead of creating a replacement.

Version 0.1.5 validates its own configuration strictly at startup. The new
client needs no new key on disk to use the picker with that daemon. Omit
the optional setting for a shared file used by both versions.
