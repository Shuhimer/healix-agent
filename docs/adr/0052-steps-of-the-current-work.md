# 0052. Steps of the current work

Status: accepted

## Situation

The model notes steps for longer work with `task_create` and `task_update`. Only
the model saw them. A person wants to see what is done and what comes next, as in
Claude Code, on every terminal that shows the session.

## Decision

- They are called steps. A task is a prompt that the daemon runs
  ([ADR 11](0011-background-tasks.md)); the names of the tools stay as they are.
- The daemon decides which steps are current, so that all clients show the same.
  Those are the steps that are open, and those that ended since the current piece of
  work began. That is the task that runs; without one, the latest whose prompt is
  still part of the conversation. A prompt that joined running work, and a
  resumption after a crash, belong to the same piece.
- If nothing is open and no work runs, there is no list. A failed step counts as
  over: otherwise one failure would keep the list for good. Open steps stay after an
  interruption and after opening the session again.
- Every change sends the whole list (`steps.changed`), not a difference. A lost,
  repeated or summed up event does no harm, and a client needs no rules of its own.
  At most 50 steps are sent, around the current one.
- It is an additional event and an additional field of the snapshot. An older client
  ignores them; with an older daemon there is no list.
- The terminal asks for the events of the snapshot without changes of steps and the
  calls that made them (`without_steps`). Work with many steps would push the
  conversation out of the view otherwise. Plain output and `--json` have all of them.
- Going back makes the steps what they were. The table holds only the latest state,
  but the calls of `task_update` that are left in the conversation tell the one
  before. A second table with a history would say the same twice.
- A copy of a conversation gets copies of the steps. The model knows them by the
  identifiers in its messages, so a copy is `ORIGINAL~SESSION` and both names lead to
  it. A copy made while work runs gets none, because that work goes on in the original.
- Steps of a subagent belong to its own conversation and are not shown.
- Calls that note steps run one after another. Several read-only calls of one
  answer run at the same time, which would shuffle the list.
- In the terminal the list gets only the room that input, question and permission
  mode leave, and at most seven rows or a third of the height.
- Calls that note a step are not printed as well, unless they fail.

## Not chosen

- Reading the list out of the text of the model: it would be a guess.
- Forcing exactly one step in progress: the tools would have to correct the model.
  The instructions ask for it, and the list also copes with none or several.

## Consequences

When work is interrupted and goes on with a new prompt, the count begins again with
the steps that were left. The changed instructions and tool descriptions make a
service read the beginning of each conversation once more after the update
([ADR 45](0045-requests-that-a-cache-can-reuse.md)); after that they are as stable
as before. A model that forgets to end a step leaves it visible until it is told.
