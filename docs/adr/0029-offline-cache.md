# 0029. Remember where, not what

Status: accepted

## Situation

After a start, hosts that cannot be reached should still be listed.

## Decision

The cache has names, states and counts with the time they were seen. It has no
conversations, output, prompts or secrets. Old data is shown as old, monitors as
unknown.

## Consequences

An offline dashboard is a list of what was, never a claim about now.
