# 0026. Drafts and targets belong to a session

Status: accepted

## Situation

Switching quickly between hosts invites sending text to the wrong one.

## Decision

Unsent text stays with its session. The prompt always shows host and session,
production hosts with a mark. Nothing typed is carried over.

## Consequences

Slightly more to read, no surprises.
