# 0007. States of sessions and tasks are separate

Status: accepted

## Situation

A session outlives its tasks, and both can be paused, fail or wait.

## Decision

A session is idle, running, waiting, paused, stopped, failed or archived; a task
has its own states from queued to completed, failed, cancelled or interrupted.
Changes go through one function each, which stores and publishes them together.

## Consequences

The dashboard never has to guess. `interrupted` says honestly that the result of
a step is unknown.
