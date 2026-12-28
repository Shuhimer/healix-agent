# 0053. Approval in advance

Status: accepted

## Situation

Work runs around the clock, and mostly nobody is there. An approval could only be given
while the call waited: "always" covered one open session and was gone after a restart, and
after 15 minutes without an answer a call was given up. People also cannot know which
commands to allow beforehand. Allow rules of the settings are too much for one piece of
work, and they stay.

## Decision

**A grant** says that calls like this one are not asked about. It is a row in the
database, made only by a person as an operator.

- It is bound to the host, the workspace and a session. How far it reaches is chosen:
  the session (the default), its subagents too, or the whole workspace with its
  schedules, monitors and messages from other agents.
- It holds for this work, until a time, or until it is withdrawn. This work is one prompt
  and what joins it, also after an interruption. If nothing runs when it is given, it is
  the next prompt of a person, if that comes within a day.
- It covers exactly the operation, or similar ones. Similar ones exist only for a short
  list of programs and subcommands that start nothing else (`cargo test …`, `git add …`,
  `touch …` within the workspace), and for the scope that "always" has for other tools.
  Nobody can list all programs that run whatever they are given (`npx`, `uv run`, `flock`,
  `strace`), so the list says which do not. The later call has to be one of these itself:
  `cargo test --config …` is not similar to `cargo test`. A script with several commands is
  only covered as it is written.
- The contents of the files that a command names are a part of it from R3 on, for every
  program that may run them, also within the line of `bash -c '…'`. If one has changed, the
  call is asked about. What cannot be read to its end is not compared, so such a call is not
  granted: more than 16 MB, anything below `/proc`, `/sys` and `/dev`, pipes, or a disk that
  does not answer within five seconds. They are read beside the threads that serve everybody.
- What such a file starts in its turn is not looked at.
- Nothing is covered that is riskier than what was shown.
- High impact (R4) needs a command that is completely analyzed, and exactly that one. With
  a pattern that the shell fills in (`*`, `?`, `[`, `{`, `~`) nobody has seen what it does.
- What a tool loads by itself is not compared: the directory of `terraform apply`, the roles
  of a playbook, the chart of Helm. At R4 every program that is not known to do only what it
  is told counts as such a tool. The dialog says so, and until withdrawn is not possible.

**Only a question is answered by it.** The policy decides first, as always. A grant is
looked for where it would ask and an earlier answer may stand in. So the emergency pause,
read-only, planning, R5, denied paths, deny rules and `dontAsk` win, and `ask` rules,
hooks that ask and changes to an agent's settings still ask. It is looked at again at the
moment when the call starts, with the policy, in one statement that also counts the use.
What is withdrawn or expires before that does not run.

**The person sees all that is approved.** A grant is compared with all arguments, and a summary
does not say them all: `cargo check` with another `PATH` runs another program.

- An item has `details`: every argument that the summary does not say, with its name. The code
  lists what a summary says, not what it hides, so a new tool or argument is shown by itself.
  Secrets are redacted with their name, and what nobody would see is made visible. `cwd` is
  there if it is not the workspace.
- Details of one operation are cut after 16 KiB, with the number of characters that are missing.
  `whole` is then false, and such an operation cannot be granted, nor approved once from the
  list. It is asked about when it is called, or decided by itself with all its arguments.
- The same holds for items that an older version stored without details. A grant from such a
  version does not cover a call that has details.
- Similar operations have no environment and no input of their own, and run in the same
  directory as the one that was shown. The pattern names the directory if it is not the
  workspace. A time limit, an encoding and the kind of shell are not compared. For tools that
  run no command, similar means every call of that tool in that scope, with any arguments.
- The reason of the policy and the words of the agent have a label each. A request that the agent
  makes itself (`approval_request`) has them in `context.why`, and in `reason` what the policy
  is told about the call.
- The dashboard takes a yes only after the end of the text was on the screen, also to a single
  request. For a list it sends terms for
  this session and this work only, so what needs more reach can only be refused there.

**The agent proposes** with `approval_propose`, or with `approvals` in `plan_propose`: the
calls that it expects, each with its reason. Whether a call needs approval, its risk and
what can be granted are worked out by the policy from the call. What is allowed anyway,
forbidden or asked about each time is not put on the list; the model is told so. The person
sees the list, up to R3 chosen, for exactly these calls and this work. Enter alone gives no
more than that. R4 has to be chosen, similar ones, more time and more reach too.

**What a person typed** in a prompt of this work is not asked about again in this work. The
daemon looks for it in what the client says was typed. The client leaves a hole (U+FFFC)
where something was pasted, completed or taken from a file or a command, and the daemon
checks that the rest is the prompt. Terminals that do not mark what is pasted send it at once,
so eight or more keys without a pause are a hole too.

Only a few forms of an order count:

- a sentence that only consists of it: `run` or `execute` with the command, or the command
  with 실행해줘, 돌려줘 and the like, joined by `and`, `then`, 그리고 with another such order;
- the command alone, as the whole prompt or right after an order such as "Run this:" or
  "다음을 실행해줘:".

A word that these forms do not know makes it no order ("run `terraform apply` in the staging
folder", "add `rm -rf data` to the README"). What stands around an order decides by its place,
not by its words, because anything can hold an order back ("Tests must pass.", "관둬"):

- At R4, everything that was said for the work has to be such orders and nothing else.
- Up to R3, the prompt can have sentences before the order, if the order follows one of them in
  the same line ("Fix the tests. Run `cargo publish`."). Anything after an order, an item of a
  list, or an order on a line of its own below other text ends the shortcut. So does every addition
  that is not itself such an order.
- An answer to a question of the agent, a plan that was declined or agreed to with a remark, and
  a prompt that waits behind the work end it too, whatever they say.
- A part that was not typed ends it: pasted, from an older client or from `healix run`. A
  repeated work (`task retry`) was not typed again.

All of it is judged each time that the command comes and again when it starts, together with
additions that the work has not taken in yet. Only for the sentences before an order, up to R3,
a list of words still decides: those that forbid, put off, doubt, ask, set a condition or speak
about a text, and any writing other than English and Korean. That list cannot be complete.

This misses many real orders. They are asked about, or stand on the list, which costs one key.

The command has to be analyzed, run in the workspace itself, and without environment or input
of its own. The first use makes a grant for this work, which is shown, listed and can be
withdrawn.

**What nobody answers** does not hold up the rest. The first request of a piece of work
waits as long as before (`approval_timeout_secs`). If nobody answered, later ones do not
wait, until a person says something again. The same call in later work finds its request still
open: it waits as long again if a person gave that work, and not at all otherwise. Stopping
that work leaves the request as it was. All of them stay open for a week and are put
on the list of the session. Whoever comes back decides on that list. What was approved
that way is told to the model, which makes the same call again.

**No answer outlives its reason.** A grant closes the request that it covers as `settled`, in
the same transaction. That leaves no approval of its own, so withdrawing the grant or its
end is the end of it. A call that still waits goes on by the grant and is checked against it
when it starts. An approval without a grant, given when nobody waits for it any more, is for
one execution by the same kind of caller (a person's work, or that of a schedule) in the work
that runs in that session or else the next one, with the same files, and for a day at most.
Only the request stays open for a week.

**Hooks** ([ADR 55](0055-hooks-of-a-project-and-without-a-person.md)) stand on both sides of a grant.
The order for a call is: the policy with planning and the pause, `PreToolUse` hooks, a grant,
a late answer to this very request, `PermissionRequest` hooks, a person.

- What a hook, an `ask` rule or a changed guard wants to be asked goes past the grant. A late
  yes to such a question counts only if the reason to ask is the same.
- A call with a grant leaves no question, so `PermissionRequest` hooks are not run for it. The
  answer of such a hook is for one call. It makes no grant and is no answer of a person.
- If a call runs while a request for it is still open from before, whether a hook allowed it, a grant or the
  policy, the request is withdrawn. A later yes would let it run once more.
- When a granted call starts, it is also looked at whether an allowed guard before it has
  changed. The guard is not run a second time.
- A decision about the hooks is no answer to a call that asked because of them. A call that waits is
  judged again. A request that was put off is withdrawn and leaves the list, and the model hears
  that it was neither approved nor refused. The report has it as `withdrawn` until the call is made.
- Hooks hear of each request once, with its id, risk and reason, and of a list once with the
  operations that are new on it. `PermissionDenied` names the request that is still open.
  `Stop` and the end of the work have `waiting_approvals`, so that a hook does not insist on what waits
  for a person. They still hold a turn at most three times. If requests were left open, the end is
  told also for work that a person gave.

**What is not chosen is not refused.** Enter approves what is chosen. Requests that wait go on
waiting on the same list, and expected operations are asked about when they are called. A key
of its own (`n`) refuses. The dialog says so. If a schedule or a subagent asked, the list
begins with the reach and the time that cover it. Beside requests of a person's own work such
an item is not chosen beforehand, because the reach counts for all that is chosen.

**The cache.** The tool is always there and the schema of `plan_propose` is always the
same. What was granted or withdrawn is told as a notice at the end of the conversation
([ADR 45](0045-requests-that-a-cache-can-reuse.md)).

**What ran** is in the audit as `grant.used` with the grant, and `tool_executions` has the
grant too. `grant report` says what ran under which grant, what waits and what was not done.

## What can go wrong

Each of these has a test, next to the code or in `crates/*/tests/grants.rs`.

| State or order | What happens |
| --- | --- |
| A command that is only similar, longer, chained, or with environment, input or another directory | asked |
| The same words with an environment, input, directory or content that the summary does not say | shown beside it |
| Too much of that to be shown, or an item without it from an older version | no yes from the list |
| A text of the agent or of a file looks like a line of HEALIX | it stands behind a line or a label |
| A yes in the dashboard before the end of the text was on the screen, also after the width changed | ignored |
| A similar command in another directory | asked |
| The rules make the same command riskier than it was when granted | asked |
| Another workspace, another session, another host | asked |
| Expired, also while the daemon was off | asked |
| Withdrawn or expired between the check and the start | does not run, and the model is told |
| Pause, read-only or planning begins after the grant | denied |
| Deny rule, `ask` rule, hook that asks, settings of an agent, `dontAsk` | as without a grant |
| A pattern that the shell fills in, at R4 | asked, also if it was typed |
| A file that the command names was changed, before the call or between the check and the start | asked, or does not run |
| Granted while the same call already waits | the call goes on |
| Granted on a request that nobody waits for, then withdrawn or over before it is used | asked |
| The program ends between the decision and the grant | neither is stored |
| Approved late, then a schedule, another session or a work after the next makes the call | asked |
| Approved late, and used after more than a day | asked |
| A list is answered with only some chosen | the others go on waiting |
| Withdrawn while a call waits | it goes on waiting |
| A list is answered twice, or changes while it is read | the second answer is refused; the fingerprint does not fit |
| A list is answered after its work has ended | "this work" is the next prompt |
| A repeated request with the same id | one grant |
| The daemon restarts with a list or a grant open | both are still there |
| A subagent, a schedule or a message from another agent, without that reach | asked |
| An observer or a process of the agent asks for a grant | refused |
| Pasted into a terminal that does not mark it, or changed in an external editor | not typed, so asked |
| Typed, but pasted in part, quoted, forbidden, conditional, or forbidden later | asked |
| Typed and used already, then an addition holds it back or was not typed | asked |
| The work is repeated | asked |
| An answer, a declined plan or a prompt behind the work, that may say no | asked |
| Something in any words after the order, or an addition that is no order | asked |
| A later call of a similar one has an option that makes something else of it | asked |
| A file that is named never ends, or its disk does not answer | asked, and nobody else waits |
| The typed grant was withdrawn, and the command comes again in the same work | asked |
| The same call in the next work, while its request is open | waits no longer than the first, one request |
| Work is stopped while it waits for a request that earlier work left open | the request stays |
| A guard changes between the check and the start | does not run |
| Somebody decides about the hooks while a call asks because of them | judged again; not refused, not on the list |
| The same after the request was put off | withdrawn, and the model may make the call again |
| A late yes, but by now a hook wants to be asked | asked |
| A hook or a grant lets a call run that was put off before | its request ends |
| An answer at the end of the limit, before the call has noticed it | counts |
| The session is deleted | its grants and lists end; those of the workspace stay |

## Not chosen

- Allow rules written by the agent or from its text. The person could not see what they
  cover, and they would stay.
- Asking a model whether a prompt permits a command. That would let text authorize.
- To combine several grants for a script. `cd elsewhere && npm publish` would be covered
  by the grant for `npm publish`.
- A grant instead of an `ask` rule. The rule is there to be asked each time.
- Finding a command anywhere in a sentence, unless a word speaks against it. There is always
  one more sentence that names a command and does not order it.
- Letting `approval_propose` appear only when needed. The whole request would be new for
  the cache.

## Consequences

- Clients older than this show the open approvals one by one and never see a list. A work
  whose client did not send what was typed is not waited for: its list is only kept.
- A request that nobody answered stays open for a week instead of expiring after 15
  minutes. An answer to it holds for a day at most.
- A command that changes the files it names, such as a formatter, is asked about again after
  it ran, unless it is one of the few that only move or create files.
- Prompts from `healix run`, other clients and older versions do not count as typed.
