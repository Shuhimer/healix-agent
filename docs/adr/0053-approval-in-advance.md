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
- It covers exactly the operation, or similar ones. What similar means is worked out from
  the operation: a program with its subcommand (`cargo test …`), or the scope that
  "always" has for other tools. Programs that run whatever they are given (shells,
  interpreters, `sudo`, `xargs`) have no similar ones. A script with several commands is
  only covered as it is written.
- Nothing is covered that is riskier than what was shown.
- High impact (R4) needs a command that is completely analyzed, and exactly that one.

**Only a question is answered by it.** The policy decides first, as always. A grant is
looked for where it would ask and an earlier answer may stand in. So the emergency pause,
read-only, planning, R5, denied paths, deny rules and `dontAsk` win, and `ask` rules,
hooks that ask and changes to an agent's settings still ask. It is looked at again at the
moment when the call starts, with the policy, in one statement that also counts the use.
What is withdrawn or expires before that does not run.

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
so eight or more keys without a pause are a hole too. It counts only if the command stands by itself: a line,
a piece of code between backticks, or in a sentence of at least two words of command with
known words around it. It does not count in or beside a sentence that forbids, doubts,
asks or sets a condition, in a quotation, or if a later addition to the work forbids
something. It has to be analyzed, run in the workspace itself, and without environment or
input of its own. In doubt it is asked. The first use makes a grant for this work, which is
shown, listed and can be withdrawn.

**What nobody answers** does not hold up the rest. The first request of a piece of work
waits as long as before (`approval_timeout_secs`). If nobody answered, later ones do not
wait, until a person says something again. All of them stay open for a week and are put
on the list of the session. Whoever comes back decides on that list. What was approved
that way is told to the model, which makes the same call again.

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
| The rules make the same command riskier than it was when granted | asked |
| Another workspace, another session, another host | asked |
| Expired, also while the daemon was off | asked |
| Withdrawn or expired between the check and the start | does not run, and the model is told |
| Pause, read-only or planning begins after the grant | denied |
| Deny rule, `ask` rule, hook that asks, settings of an agent, `dontAsk` | as without a grant |
| Granted while the same call already waits | the call goes on |
| Withdrawn while a call waits | it goes on waiting |
| A list is answered twice, or changes while it is read | the second answer is refused; the fingerprint does not fit |
| A list is answered after its work has ended | "this work" is the next prompt |
| A repeated request with the same id | one grant |
| The daemon restarts with a list or a grant open | both are still there |
| A subagent, a schedule or a message from another agent, without that reach | asked |
| An observer or a process of the agent asks for a grant | refused |
| Pasted into a terminal that does not mark it, or changed in an external editor | not typed, so asked |
| Typed, but pasted in part, quoted, forbidden, conditional, or forbidden later | asked |
| The typed grant was withdrawn, and the command comes again in the same work | asked |
| The session is deleted | its grants and lists end; those of the workspace stay |

## Not chosen

- Allow rules written by the agent or from its text. The person could not see what they
  cover, and they would stay.
- Asking a model whether a prompt permits a command. That would let text authorize.
- To combine several grants for a script. `cd elsewhere && npm publish` would be covered
  by the grant for `npm publish`.
- A grant instead of an `ask` rule. The rule is there to be asked each time.
- Letting `approval_propose` appear only when needed. The whole request would be new for
  the cache.

## Consequences

- Clients older than this show the open approvals one by one and never see a list. A work
  whose client did not send what was typed is not waited for: its list is only kept.
- A request that nobody answered stays open for a week instead of expiring after 15
  minutes. It is still valid for one execution of exactly this call.
- Prompts from `healix run`, other clients and older versions do not count as typed.
