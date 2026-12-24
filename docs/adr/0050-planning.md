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
- Subagents share the state of their parent. One that starts meanwhile is read-only for
  good, because nobody has agreed to what it was told to do. One from before may
  do again what it could when planning ends.
- The model proposes with `plan_propose`. The tool is always in the list and is refused
  when the session does not plan, because a list that changes would make the whole request
  new for the cache ([ADR 45](0045-requests-that-a-cache-can-reuse.md)). That planning
  has begun or ended is told as a change of the section about the permission.
- The tool changes nothing. Only the daemon ends planning, for `plan.answer` or for
  a changed mode, both from an operator. `plan.answer` names the plan by id and
  fingerprint. An answer and a changed mode come one after the other; what comes second
  finds the plan closed. The new state is stored before the model hears of it.
- Yes goes back to the profile from before. Accepting edits is a separate yes, offered
  only where it is more than what was permitted. The list starts at the yes that asks
  before changes, and at no if the profile is `autonomous`.
- Calls in the same answer of the model after a plan do not run. They were made without
  knowing the answer.
- Work that nobody follows (`run`, background, schedules) gets no answer. Its plan is its
  result, and the session plans on.
- `defaultMode: "plan"` begins new conversations with planning. The profile after it
  is that of `healix.policy.profile`. Sessions that the daemon starts by itself keep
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

Settings with `defaultMode: "plan"`, also those that `init --policy read-only` wrote
before 0.1.4, now lead to planning, and a person can agree to changes. For what must
never change something, set `healix.policy.profile` to `read_only`; `init` writes that now.

A program that already ran when planning began runs on.

Hooks and the program of the status line get `plan` only while planning, and `dontAsk`
for `read_only`.

What a session accepted is in memory, as before. Agreeing with accepted edits and
restarting the daemon leads to a session that asks.
