# 0086. A receipt for a slow task submission

Status: proposed

## Problem

A writer can hold SQLite while ordinary reads still succeed. Before submitting
a prompt, `run` used to attach to the session and immediately detach for an
event cursor. Each action writes an event. A slow connection can look the
same as a busy writer. Repeating a prompt as another command may perform a
change twice.

## Decision

For a fresh task, replay from zero with its exact task filter. The existing
`session_events_task` index covers that read, and the task has no earlier
turns. This removes the two writes without changing the database, the
writer timeout, permissions or the server's acknowledgement rules.

The CLI distinguishes preparing a session from waiting for a task receipt.
After a second in either phase it reports that phase on standard error.
It does not infer the cause from elapsed time. No prompt is copied to a
diagnostic or a draft file. Before sending, the CLI knows the task ID from
the existing request ID convention. The protocol module owns the derivation
for both ends. This applies to fresh submissions without join.

For `run` and `task submit`, send the prompt on the current connection once.
Require the expected ID even for a direct answer before following the task.
If the reply is lost, look up the exact task ID on the same link, with up
to five lookups within three seconds, including transport retries. A suffix match cannot count. If there
is no exact answer, exit with code 4 and show the ID. A late commit is
still possible. The CLI cannot safely infer that repeating the prompt
would be harmless. The normal link retry rules for other commands remain.

An interrupt during submission waits for confirmation before requesting a
cancel. A second interrupt leaves the outcome uncertain. A cancellation
acknowledgement does not prove a running tool has stopped. The task may
already have finished by the time the answer arrives. These exits use 130.
