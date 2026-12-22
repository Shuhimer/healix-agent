# 0025. Attaching is a visit

Status: accepted

## Situation

The dashboard must keep running while someone works in a session.

## Decision

Attaching opens the conversation on its own subscription. Leaving releases
control and returns to the same view, filter and selection. Control is taken
from another client only after an explicit question.

## Consequences

The daemon does not know dashboards; it knows clients.
