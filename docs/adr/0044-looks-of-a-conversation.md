# 0044. Looks of a conversation

Status: accepted

## Situation

The conversation printed events as they came: a call, later a result without a
word about which call it belonged to, states by their internal names, approvals
as seventeen fields and escaped JSON. Other agents show the change itself and
keep a fixed place for input and state.

## Decision

- The terminal's own scrollback stays the transcript, so that scrolling, searching
  and copying work as usual. There is no full-screen mode.
- What is unfinished is in the live area: calls that run, unfinished text, an open
  request. A call is printed once, with its result, when it has ended.
- Results are shortened. Ctrl+O prints them whole, as far as the event has them.
- The daemon computes the diff of a proposed edit from the file as the session last
  read it, and only if the file still is that. Otherwise the arguments are shown.
  An edit of a file that changed since is refused as before.
- An approval shows operation, arguments, risk, reason, account, host and
  directory. What does not fit is counted, with the key that shows it. Options
  are never cut. Numbers of the approval, daemon and session are in the details.
- `/clear` means what it means elsewhere. Nothing is deleted.

## Consequences

`tool.completed` events have `brief`, `lines` and `diff`, and longer previews. An
interface of an older version ignores them, and this one works without them.
A terminal that does not rewrap lines when it becomes narrower can lose the last
printed lines from view. They stay in the session and in `/export`.
