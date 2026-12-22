# 0011. Prompts are durable tasks

Status: accepted

## Situation

Work in the background must survive the client and the daemon.

## Decision

Every prompt is stored as a task before it is accepted, with a request id that
makes repeating it harmless. The dispatcher honours priority, dependencies,
schedules, deadlines and limits. A checkpoint is written after each step.

## Consequences

`healix run` and a chat message are the same thing. A task is resumed at a step,
never in the middle of one.
