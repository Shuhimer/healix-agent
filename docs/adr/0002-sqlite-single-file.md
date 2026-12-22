# 0002. SQLite in one file

Status: accepted

## Situation

Sessions, events, incidents and the audit log must survive crashes and be easy
to back up.

## Decision

Bundled SQLite in WAL mode, numbered forward-only migrations, one connection
behind a mutex. An older program refuses a newer schema. JSON is stored only in
named columns, so that text which looks like JSON stays text.

## Consequences

Simple backups and transactions over everything. Throughput is that of one
writer, which measurement shows to be far above what sessions need. The file
must not be on a network file system.
