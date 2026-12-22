# 0010. Events are rows, subscribers have cursors

Status: accepted

## Situation

Clients must miss nothing after a loss, and a slow one must not delay others or
use up memory.

## Decision

Events are stored with a number that grows over the whole daemon before anybody
sees them. Each subscription reads from the database at its own pace from the
last number the client saw. Text pieces are deleted when the message is
complete.

## Consequences

No queue can overflow. Every event costs a small write; related writes are
grouped.
