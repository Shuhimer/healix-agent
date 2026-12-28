# 0074. A check before the end of work that nobody follows

Status: accepted

## Situation

A free model with a context of 32k was told to build a specification of twelve numbers with
`healix run --background`. It noted two steps, finished them and answered "Complete", with the remark that the
remaining items follow. Nothing followed. The task ended as `completed` with no unfinished step, because the
program can only count the steps that the model has noted ([ADR 71](0071-work-that-nobody-watches.md)). The
conversation had been compacted five times by then. A person in a conversation would have written "go on".

## Decision

**Before a turn ends with an answer, the model is told once to compare it with the request.** The notice quotes the
request and asks it to look again at the files that the request names, to do what is left and needs no approval, not to try
again what was refused, and otherwise to give the whole final report again with what is not done. That applies if

- it is the session itself, not a subagent, and it is not planning,
- steps were noted or taken up since the request, so that it is work of several parts,
- nobody can type into the session.

**Nobody is there if no client is attached to the session with control.** `healix run` never is, with or without
`--background`, with a daemon or `--standalone`. The conversation in the terminal and in the browser is; so is
a program that uses the Node client, unless it attaches read-only. A client whose connection was lost counts for the 30 seconds in
which it keeps control. That a person gave the work says nothing about it, so `Turn.attended` is not used. An interface
that does not say counts as somebody, and nothing changes for it.

**It is no order of its own.** The quoted request approves nothing and is said to come from a person only if it did. It is found
in the stored conversation, also after compacting and a restart, with what was added while the work ran. It is cut at 8,000
bytes, and data in it stays marked as data.

**It ends.** There is another check only if something was successfully changed since the last one, by the session or its
subagents, and never more than five in a turn. The same change again counts as none. No check begins when a limit of the turn is reached,
after a refused or incomplete answer, or when the work is being cancelled or paused. Limits and the detection of loops go on during it. After a
restart in the middle the count begins anew; how often work is recovered is limited already.

**It cannot make a finished work fail.** If the check itself is refused, cut off, empty or fails at the service, the answer before it stands.
What fails after the model has gone on with the work fails as always.

**It decides nothing.** The state of the task and of the steps, `unfinished_steps` and `open_approvals` stay as they were. The answer
after the check is the result. Hooks for `Stop` run after it and see that answer.

## Consequences

- Such work costs at least one further request with the whole context, most of which a cache can reuse, and often some for
  reading the specification again.
- `healix run` prints the answer before the check to standard error, like other remarks on the way, and only the last one to
  standard output. Clients that read events see both, with a notice in between.
- A model that did not note any step is not asked. A model may still say that all is done when it is not.
- A deadline or a timeout of the task counts for the check too.

## Not chosen

A state for tasks that may be incomplete: clients, schedules and dependencies rely on the states that there are, and the program does not
know whether it is so.

Another model as a judge. It would need the same files and the same context, costs more, and its judgement would be no more certain.

Asking in every conversation. A person who reads the answer would get a second one that they did not ask for.

Counting the numbers of a specification. What a request means is for the model to read.
