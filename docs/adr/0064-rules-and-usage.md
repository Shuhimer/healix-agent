# 0064. Scoped instructions and estimates from measured usage

Status: accepted. Updated by [ADR 80](0080-what-a-service-says-a-request-cost.md) for services that name the cost.

## Situation

A repository shared with Claude Code may put its instructions under
`.claude/rules/`. Loading every rule would apply instructions to unrelated work.
Inserting a matching rule at the front of an ongoing conversation would invalidate
the prefix cache. The status line has a cost field, but daily usage combines cache
writes with ordinary input. A service may also return an answer without counters.

## Decision

Follow the [Claude Code memory reference](https://code.claude.com/docs/en/memory)
for Markdown rule discovery, relative paths and file operations. Use the same
reader, project boundaries, size limits, policy checks and notice history as
[ADR 54](0054-instructions-and-subagents-of-a-project.md). No rule can grant
permission. The reader skips linked directories. The operator's rules come from
the personal Claude configuration, with the workspace as the base for patterns.
Project patterns start at the directory containing `.claude`.

Use the existing front matter subset for lists and comma-separated paths and
[globset](https://docs.rs/globset/0.4.22/globset/) with literal separators.
An unanchored basename matches at any depth. A successful file tool call
activates a matching rule. The frame stores its scope, path and a digest of the
patterns. Changing the patterns invalidates the old match. A new notice goes
at the end. Compaction keeps a surviving notice or carries its instructions
into the new beginning. Rewinding uses the same message positions as for
directory instructions. A shell command does not imply a file tool call.

Keep rates in the user's settings, keyed by the model that answered, including
its provider. Never fetch prices. Estimate costs when reading usage so a price
change also reprices history. Storing a monetary amount at response time would
lose history when no price was set and imply precision that the counters do
not have. Use separate currency subtotals. Only a complete USD subtotal can
populate the [status line](0049-status-line.md) USD field.

Migration 015 adds measured request counts and four disjoint token counts to
the existing daily rows. Without these counters a cache write could be charged
as fresh input, and missing usage could appear free. The old aggregates survive
unchanged. Pre-upgrade rows count as unknown. Recording the new counters in
the existing transaction avoids another write and a growing set of key-value
records. The session query follows only subagent children, once per session.
Daily rows already include those sessions. A summary or title counts when the
model returns it, like any other session request.

[Anthropic](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)
reports fresh input separately. [OpenAI](https://developers.openai.com/api/docs/guides/prompt-caching/)
includes cached reads and writes in input. Internally input includes both.
Subtract them once to compute fresh input. Absent optional cache detail means
no separately reported cache tokens. Missing totals or inconsistent counts
exclude the request from estimates.

## Consequences

These are estimates for recorded session answers. Billing tiers, different
cache lifetimes and requests without an answer cannot be reconstructed.
The database requires a new daemon after upgrade. Older clients can ignore
the additional fields. New clients tolerate a daemon without them.
