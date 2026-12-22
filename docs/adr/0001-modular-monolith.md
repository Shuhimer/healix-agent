# 0001. One executable, several crates

Status: accepted

## Situation

A coding agent, a daemon and a dashboard could be separate programs or services.

## Decision

One Cargo workspace builds one executable. Crates have one responsibility each
and depend downwards only. No Docker, database server or script runtime is
needed.

## Consequences

Installation is copying a file, and all parts always have the same version. The
executable is about 38 MB.
