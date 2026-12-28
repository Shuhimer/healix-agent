# 0072. Subagents that only read

Status: accepted

## Situation

In a trial with a real model a subagent was told to only read and edited a file. A
sentence in a task is a wish: the model that gets it may forget it, and text that it reads may argue
against it. A definition can lower the permission (`permissionMode: plan`,
[ADR 54](0054-instructions-and-subagents-of-a-project.md)), but the agent that starts a subagent
without a definition had no way to do so.

A lower profile alone does not last. The profile of a session is something that people change while
it works, and a subagent that began below its parent could be raised to it later.

## Decision

`agent_spawn` takes `read_only`. The subagent gets the profile `read_only`, which
`policy.rs` decides on as for every other session. No prompt is part of the enforcement.

**It stays so.** That it was started to only read stands as `permission` in the settings of its session, which
nobody changes later, unlike the profile. An open session keeps it beside the profile, and it counts before
everything else that sets the level:

| What happens | What holds |
| --- | --- |
| its task, `agent_message` or a file tells it to write | denied, and nobody is asked |
| it starts subagents, also with `read_only: false` | they only read, too |
| its session begins or ends planning, a plan is agreed to with edits, or its level rises | it only reads |
| `session.update` with a higher `permission` or `accept_edits` for it | an error, and nothing of the request is done |
| `session.restart`, `session.fork`, a restart of the daemon | it only reads |

**It only takes away.** `read_only: false` is the same as leaving it out: the subagent has at most what its parent
has at the moment. With a definition the lower of both counts.

`agent.list` and `agent.get` say `read_only: true` of it.

## Not chosen

A column in the database: the settings of a session are stored already, and an older version reads them.

Making every subagent with a low profile permanent. One that began while its session planned, or whose
definition says `plan`, can be raised by a person as before, up to what its session has.

The stricter rules of planning, which also deny what leaves something behind. A subagent that only reads may do what
a `read_only` session may: note a memory, send a notification, record an incident, make a monitor whose check only reads or
a schedule that only reports, and stop a process that it started itself. Such a monitor or schedule has no more rights than it.

## Consequences

A subagent that finds something to repair reports it, and its parent does it or starts another one.

What a session was created with (`permission` of its profile, such as `analysis`) is no longer copied to
the settings of its subagents. Those that were stored before this version with such a copy count as started to
only read. That is less than they could have, never more.

The model has to ask for it. A subagent that was started without `read_only` can change what its parent can.
