# 0014. Warn in shared directories, isolate with worktrees

Status: accepted

## Situation

Two sessions may change the same files.

## Decision

A registered workspace says how sessions share it: together with warnings, one
writer at a time, or an isolated git worktree per session. File edits check that
the file is as it was read. Worktrees with changes are never deleted.

## Consequences

Safe by default for files changed through tools. Programs started by the agent
can still interfere in a shared directory.
