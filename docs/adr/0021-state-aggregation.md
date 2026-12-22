# 0021. The dashboard combines, daemons own

Status: accepted

## Situation

A view over many hosts needs data from all of them.

## Decision

Each host has its own store fed by its own connection. Views compute rows from
all stores when they are drawn. There is no central server and no copy that
others rely on.

## Consequences

A broken host affects only its own rows. Totals are correct for the hosts that
are connected, and the others are marked.
