# 0065. Continuing after a turn limit

Status: proposed

## Alternatives

A terminal `limited` state is a natural name. However, old clients and operators
that enumerate terminal states would treat it as work in progress. This includes
the dashboard model, foreground run and wait, notification consumers, and
scripts. The server scheduler and dependency checks, the operations scheduler
and storage retention also distinguish finished work by state.

Keep the terminal state `failed` and the event `task.failed`. Put the stable
reason in the existing recovery field, then expose `limit_kind` and
`can_resume` only on limit stops. No schema change or parsing of error prose
is necessary. A provider error cannot become resumable by including a matching
sentence. Old clients see a terminal failure. Old daemons do not advertise a
limit, so clients keep their old controls.

## Decision

A turn that exhausts its steps, fresh tokens or elapsed time, or repeats calls
without progress, stops. There is no automatic continuation, even if retries
are configured. `run` and `task wait` return failure and include the reason in
JSON. A background notification identifies a limit. A schedule records a
failed run without spending another attempt. The next regular occurrence is
independent. A dependency that already failed stays failed. A subagent reports
the stop to its caller and gets no fresh permissions or automatic turn.

A person can continue the original task with `task.resume`. Keep the ID,
identity, session, prompt admission flag and prior results. An existing
tool outcome stays in history. The model sees a notice at the end of its
context. No earlier prompt is rewritten. New tool requests still need the
usual policy checks. Review of a loop is bound to the attempt number, so
confirmation of one loop cannot authorize another. A task timeout also
requires review because a tool may have been in flight. Before starting
a resume, the daemon journals the request. A crash before the answer leaves
it uncertain and blocks blind replay of that request. Session budgets remain
in force. An absolute deadline is never extended. Crash recovery and
verification of uncertain changes are separate from these turn boundaries.
