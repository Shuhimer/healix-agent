# 0023. One connection per host

Status: accepted

## Situation

A dashboard shows many sessions per host.

## Decision

All requests and subscriptions of a host share one connection, and so one ssh or
kubectl process. A limited number of hosts connects at the same time.

## Consequences

Little load on the hosts. A very large answer can delay others on the same host
for a moment.
