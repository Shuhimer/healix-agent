# 0006. Sessions are isolated by ownership, not by process

Status: accepted

## Situation

Several agents run in one daemon.

## Decision

Each session has its own conversation, settings, tools, processes, approvals and
working directory. Everything stored carries the session's id, and reading
another session's data needs an explicit operation. A lease in the database
keeps two processes from running one session.

## Consequences

Cheap sessions. A crash of the daemon stops all of them, and recovery restores
them. Sessions share the operating system account.
