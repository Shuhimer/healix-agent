# 0028. Bounded buffers at the edge

Status: accepted

## Situation

A dashboard may run for weeks.

## Decision

The dashboard keeps the newest 2000 events per host and draws at a limited rate,
however many arrive. Older ones are fetched from the daemon when asked for.

## Consequences

Memory depends on the number of objects, not on time.
