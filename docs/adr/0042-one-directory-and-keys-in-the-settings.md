# 0042. One directory, and keys in the settings

Status: accepted. Changes what 0034 and SPEC.md said about keys.

## Situation

Files were in four places by the conventions of each system, and a key could only
be referred to. Both are sound, and both were in the way: people know
`~/.claude`, `~/.codex` and `~/.pi`, and look for `~/.healix`. Somebody who wants
to try the program has a key in the clipboard, not in a variable.

## Decision

- `~/.healix` holds everything, the settings at its top. `HEALIX_HOME` has the same
  layout; a directory with `config/` from before keeps it.
- Files from before are moved with renames that are taken back if one fails. They
  stay where they are while a daemon runs or worktrees exist there.
- `api_key` of a provider is a key or a reference. A text such as `$NAME` is
  refused, because it is a reference of another program and never a key.
- With the key in it, the settings file is written with mode 600, `doctor` warns if
  others can read it, the file tools of the agent refuse it, and the key is known
  to redaction from the moment the file is read.
- Tokens of MCP servers, agents and notifications stay references.

## Consequences

Whoever can read the home directory can read the key, as with other agents. A
command of the agent that names the file is refused too, but that is no
guarantee: a program can open any file its user may open. The key is redacted in
its output, not in what it might send elsewhere. References remain for those who
want more.
