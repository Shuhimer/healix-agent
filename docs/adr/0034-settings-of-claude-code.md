# 0034. Settings in the format of Claude Code

Status: accepted

## Situation

People who use Claude Code have a `settings.json` with permission rules, hooks
and variables. A second format for the same things helps nobody.

## Decision

`settings.json` has Claude Code's keys with Claude Code's meaning. What only
HEALIX has is under the one key `healix`, so that both programs could read the
same file. Unknown keys at the top are accepted and reported, because Claude
Code gains new ones; unknown keys under `healix` are errors.

Where meaning and safety differ, safety wins, and the documentation says so:

- `allow` and hooks can take away a question up to R3, not R4 or a prohibition.
- `bypassPermissions` is `auto`.
- Files in a project only restrict. The agent works there and could write them.
- What would protect in Claude Code but does nothing here is an error, not a
  remark: `PreToolUse` hooks of other types, and protective parts of `sandbox` that are
  missing here ([ADR 58](0058-a-sandbox-of-the-operating-system.md)). Until 0.1.4 that was all of it.
- A `PreToolUse` hook without an answer refuses.
- Values in `env` that look like credentials are ignored.

HEALIX does not read `~/.claude/settings.json` by itself: a change made for one
program would silently change what the other may do. `healix config import`
copies it once.

`config.toml` is not read any more. If only that exists the program stops and
names the command that converts it; starting with defaults would drop a policy.

## Consequences

JSON has no comments, so explanations are in the documentation only. Rules are
evaluated in `crates/agent/src/rules.rs`, applied only by `policy.rs`.
