# 0060. When a turn ends, and what a file keeps

Status: accepted

## Situation

A review of the agent loop found that long work ended for the wrong reasons and that edits could
damage files: a test run a fourth time after a mending counted as a loop, the same context counted
with every step as new tokens, a fallback model waited behind ten retries, and a file in CP949 or
with a hidden value came back changed.

## Decision

**A loop is a repeat without a change.** Calls are counted per name and arguments since the last
change. A change is a successful call that may change something and was not made before in this
turn, a remark of a person, a result of a subagent, or another result of a call that only looks
(digits aside, because times differ always). A repeated changing call is no change, so two edits that
undo each other end as a loop. At `max_identical_calls` the call is refused, at twice as many the turn
ends. Tools that wait for something have twenty times the patience, not an endless one.

**Only new tokens count for a turn:** input that was not in the cache, and output. A service that does
not report its cache counts in full, because nobody can know. The step limit is 200; time and tokens
still limit work without a person. With a person, a notice says how to go on, and the model is told
that nothing has failed. The token budget of a session stays as it was.

**Another model comes soon.** Ten repeats stay where no other model follows. Where one does, there are
two short ones, and none for a model that failed just before. If no other model can be used at all, as
with a wrong key, the first one gets its ten repeats after all. `Retry-After` counts for every temporary
failure. A longer wait than the cap is not shortened and tried anyway: the next model is asked, or the
message says how long.

**A stream that delivers has no time limit.** Silence has one, and so has a stream that only sends signs
of life or events without a part of an answer.

**What was said stays.** Text before an interruption is stored as an answer with a notice behind it. A
call that the output limit cut is named. All of it is appended, as [ADR 45](0045-requests-that-a-cache-can-reuse.md) asks.

**A parent is told.** Results of subagents are appended once at the next step, or with the next prompt,
as untrusted data. `max_subagents` counts for a conversation with everything below it,
`max_subagents_total` for the process.

**A file keeps what it was:** encoding, byte order mark, line ends, owner, permissions, other names. What
cannot be read or written without loss is refused. A new file is UTF-8.

**The mark for hidden values is never written** in a line that did not have it. The pattern
`name=value` leaves types, calls and references alone and hides literal values; in doubt it hides. A
word such as `mysecret` is code only with a sign of it: a call around it, `let`, `self.`, `;` or a type.
The work for one text is limited, because output comes from anybody; what is left then is hidden.

## What can go wrong

Each has a test in `crates/agent/tests/{turns,files,external}.rs`, `crates/providers/tests/limits.rs`
or beside the code.

| State or order | What happens |
| --- | --- |
| The same test after each edit | runs |
| Two edits that undo each other; a check that is repeated without an edit | ends as a loop |
| Waiting for something that never ends | ends as a loop, later |
| Esc before, while and after text comes, and after a failed attempt | only text that is valid stays |
| Esc while an MCP server starts, answers, or another session waits for it | ends; the server is told and not blamed |
| A subagent ends before, while or after its parent looks, or after the turn | told once |
| A parent cancels a subagent | not told |
| Two sessions start subagents at once | counted and begun under one lock |
| The answer is cut again and again | gives up only without work in between |
| A file changes between reading and writing | refused |

## Not chosen

- Showing the model secrets that it needs to edit around. It can edit another part of the file.
- Waking a parent whose turn has ended. It would spend tokens without anybody asking.
- Storing results that were not told yet. If the process ends before, they are lost to the parent; the
  session of the subagent has them.
- Connecting MCP servers in the background. The first prompt still waits for them, and Esc ends that.
