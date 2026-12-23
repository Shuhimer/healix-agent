# 0041. Settings of other agents

Status: accepted

## Situation

Many people already use a coding agent. Writing providers, MCP servers and rules
a second time is work, and mistakes in it are easy. [0034](0034-settings-of-claude-code.md)
copied only the settings file of Claude Code, and only on demand.

## Decision

`healix init` and `healix config import` read the files of Claude Code,
OpenCode, Pi and Codex, turn each into the same description, show it and merge
it once. HEALIX does not follow later changes: a change made for one program
would silently change another.

- Only files of the person are read. Those of a project come from others.
- No value of a secret is shown or copied. `file:PATH#/a/b` is a new kind of
  reference to a value inside a JSON file. A text that only looks like a
  reference is referred to as well, so that it cannot become a command.
- Logins of subscriptions are not used, because they were given to another
  program.
- What restricts is taken over with the rest; what takes away questions needs
  its own yes. "Allow everything" is never taken over.
- Nothing is started or contacted, not even a program that would print a key.
- Everything left out is named with its reason, and one broken file does not
  stop the others.

## Consequences

The formats belong to others and will change; unknown parts are left out rather
than guessed. If the other program moves its keys, the reference breaks and
`healix doctor` says so. OpenCode 2 keeps keys in a database, which is not read.
