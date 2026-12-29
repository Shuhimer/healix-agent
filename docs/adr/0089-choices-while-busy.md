# 0089. Choose how to send a prompt during work

Status: proposed

## Decision

A browser learns the server's `execution.while_busy` setting at attach. Using
the web process's own settings could send a prompt to the wrong task when
that process forwards to an existing daemon. An older server has no field.
Keep joining there if it supports `tasks.join`, otherwise queue.

The choice belongs to one pane and one submission. Only joining and queuing
can be defaults. Interrupting takes a separate confirmation. A fork copies
the history through the last complete step and shares the working directory.
For either action, require a current lease and the ID of the running task.
Older servers can ignore an unknown argument, so never send these targeted
actions without the `tasks.busy_actions` capability.

Interrupt or fork first, then submit once on the same connection. A loss
between them can leave a cancelled task or an empty branch. Keep the draft,
do not claim the two operations are atomic and never retry a mutation after
a disconnect. A request to interrupt affects only the named task and does
not cancel independent shells or reorder queued work.
