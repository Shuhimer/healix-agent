# 112. Keep the execution directory and count denied actions per scheduled run

## Situation

Only the client knows the directory where a person added a schedule. The
daemon may be in another directory or on another machine. A prompt can
complete after policy denies its only tool call. A completed response
alone cannot tell the operator whether every action ran.

## Decision

For new local prompts, resolve the directory at creation on the client.
Keep explicit sessions authoritative and leave remote defaults on their
host. Send an investigation directory separately from a monitor's check
only when the daemon advertises support. A monitor created by an agent
continues to use the maker's constraints. Existing definitions stay intact.

Migration 017 adds a nullable count to each scheduled run. Start new
counts at zero. Record each denied tool execution and its increment
atomically, matching the active run ID and attempt in the task key.
A retry caused by a separate failure belongs to the same run. Counting
denials does not change the result state, retry policy or permissions.

## Alternatives

Approval rows miss direct policy refusals. Execution records alone have
no task ID, and a session can also receive unrelated prompts. Matching
timestamps is ambiguous. Model text is untrusted and may be truncated.
Neither session history nor tool history needs to outlive the run record.

## Consequences

Older runs have unknown counts. Keep that distinction in JSON. The
existing backup and daemon lock rules apply before upgrading. Restart
an older daemon before using the new schema. An older executable cannot
open an upgraded database.
