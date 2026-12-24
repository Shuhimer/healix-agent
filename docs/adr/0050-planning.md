# 0050. Planning before changes

Status: accepted

## Situation

People want to see what an agent intends before it changes anything, as with the
plan mode of Claude Code. There was only the profile `read_only`. It denies changes,
but nothing leads out of it: the person has to notice that a plan is ready, change the
profile and say so. `permissions.defaultMode: "plan"` meant that profile.

## Decision

- Planning is a state of a session beside its profile, kept by the daemon and stored.
  While it is on, every call is judged as with `read_only`. The profile stays what it
  was, so there is nothing to restore after a yes.
- It is looked at again right before a call runs. An approval from before planning, a
  hook or an allow rule does not help.
- What changes or leaves something is denied also where `read_only` permits it: stopping
  a process, a memory, a schedule, a monitor, an incident, a message to somebody. The steps
  that the model notes for itself (`task_create`) stay possible.
- A subagent never exceeds what applies to the session above it at that moment, however
  deep it is and however that level changed. A session reaches only its own subagents.
  This also holds for a prompt that a person or a schedule gives to the session of a
  subagent, for a copy of it, and after a restart of the daemon. If the session above is
  deleted, nothing runs there any more.
- An open session has one state in the process. A restart clears what was allowed in it
  and does not replace it, because a running task and subagents look at it. Loaded tools
  stay: they permit nothing, and the next request has to begin like the last one.
- With `auto_accept_edits`, `interactive` ranks above `supervised`, which still asks.
- Subagents share the state of their parent. One that starts meanwhile is read-only for
  good, because nobody has agreed to what it was told to do. One from before may
  do again what it could when planning ends.
- The model proposes with `plan_propose`. The tool is always in the list and is refused
  when the session does not plan, because a list that changes would make the whole request
  new for the cache ([ADR 45](0045-requests-that-a-cache-can-reuse.md)). That planning
  has begun or ended is told at the end of the conversation, as a change of the section
  about the permission. The instructions and the tools that were sent before stay as they
  were, byte for byte.
- The tool changes nothing. Only the daemon ends planning, for `plan.answer` or for
  a changed mode, both from an operator. `plan.answer` names the plan by id and
  fingerprint. An answer and a changed mode come one after the other; what comes second
  finds the plan closed. The new state is stored before the model hears of it.
- A plan with a character that would not be seen, or that rearranges the text around it,
  is not shown; the model is told which one and where. Joiners are fine inside emoji and
  between letters of scripts that need them. The terminal shows what stands behind the
  marks of a block of code, links as they are, and stars that may belong to a path. If
  it does not have the text, or not such a text, it offers no yes. The same goes for more
  than five empty lines in a row or a hundred spaces, which would push the beginning off
  the screen. How many lines the plan has stands above the list.
- Yes goes back to the profile from before. Accepting edits is a separate yes, offered
  only where it is more than what was permitted. The list starts at the yes that asks
  before changes. It starts at no if a yes permits edits without asking, or if somebody was
  typing when the plan came.
- A yes that asks forgets that edits were allowed for the session.
- Calls in the same answer of the model after a plan do not run. They were made without
  knowing the answer.
- Work that nobody follows (`run`, background, schedules) gets no answer. Its plan is its
  result, and the session plans on.
- `defaultMode: "plan"` begins new conversations with planning. The profile after it
  is that of `healix.policy.profile` if `healix.policy.plan` is `true`. Otherwise it is
  `read_only`, whatever the profile says, because up to 0.1.3 the mode was stronger than the
  profile, and an update must not loosen what somebody has set. That key is new, so no older
  file has it. A new version number of the file would not tell more, because editing one
  key does not say what was meant by the others.
  A yes then changes nothing, and the person is told which setting to add. `init` and
  `config import` write the key when the person chooses planning now.
- Whoever changes the mode to more than applies needs control of the session, as for
  an answer. Any operator may lower it, because stopping something must not have to wait.
- A task that waits for a person takes no place from others. After the answer it waits
  for a place, before those that are queued. Sessions that the daemon starts by itself keep
  their profile.
- An older client is told `read_only`, which is what applies, and sees the plan as a
  question. Its answer never agrees; it says what should be different. A newer client
  finds out with the capability `plan` and otherwise offers `read_only` as before.

## Not chosen

- A profile `plan`. It would replace the one from before, which would have to be stored
  elsewhere, and older versions could not read it.
- Asking with the approvals. They can be remembered, allowed by rules and given from
  a list without the text of the plan.
- Text as an answer. "Yes, but ..." is not a yes, and nobody but the person can say
  what was meant.
- `!` commands while planning. They run with the policy of the session, as with
  `read_only`; Shift+Tab is close.

## Consequences

Settings that `init --policy read-only` wrote before 0.1.4 have only
`defaultMode: "plan"`. Conversations now begin with planning there, and still change
nothing. For `read-only` `init` writes `healix.policy.profile` now.

0.1.3 refuses a file with `healix.policy.plan` and names the key. That is better than reading it:
it would take the mode for one that never changes anything.

A program that already ran when planning began runs on.

Hooks and the program of the status line get `plan` only while planning, and `dontAsk`
for `read_only`.

What a session accepted is in memory, as before, also while it plans. Agreeing with accepted edits and
restarting the daemon leads to a session that asks.
