# 0036. Text that arrives during work

Status: accepted

## Situation

People correct and add while the agent works. Waiting for the end wastes the
work, interrupting loses it.

## Decision

Text joins the running task by default. It is stored as a queued task and taken
over by the running one between two steps: after the results of tools and before
the next request, or instead of ending. A step is never cut, because the state
of an interrupted change would be unknown.

This needs no second queue. A daemon that dies before the text was taken over
finds an ordinary queued task; one that dies afterwards finds the text in the
conversation. The operator's `UserPromptSubmit` hooks see it like any prompt.
Only who controls the session can add to it.

Other wishes are commands: `/queue`, `/now`, `/branch`, `/side`. A copy made
during work leaves the open step out and tells the model that the original goes
on, so that two agents do not finish the same work.

## Consequences

Text waits for a long-running program. `/now` is there for what cannot wait.
