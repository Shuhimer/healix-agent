# 0057. Indexed JSON Lines for conversation bodies

Status: proposed

## Situation

A daemon and standalone commands can share the same database. Task admission
and prompt insertion have to commit together. Opening an older database should
not require copying every conversation to a new format before the daemon starts.

## Decision

New messages on disk go to private JSON Lines files under `data/sessions`.
The file name hashes a random storage generation and session identifier.
SQLite keeps the ordered list of committed byte ranges in `messages.body`,
with a hash of each body. It also keeps task state, summaries, shortened
context, pictures, rewind markers and compaction boundaries. Some task,
tool and event fields also contain conversation data. Secure both locations.

An immediate SQLite transaction serializes writers across processes. First
append a complete line and sync the file. Then commit its reference and
the file's high water mark with the task. A failed commit can leave unused
lines. Only referenced records are read. A partial trailing line past the
committed end can be discarded on the next write. Missing committed bytes
or a bad checksum fail the read. A branch writes its own files so deleting
its parent cannot invalidate it.

Schema 13 enables file writes without rewriting earlier messages. With the
daemon stopped, conversion can move compacted messages, all bodies, or
restore inline storage. Conversion holds one write transaction and verifies
new records before committing. The inline option keeps schema 13. In-memory
databases always use inline storage.

## Consequences

The SQL index is essential for ordering, edits and rewind. Files alone cannot
restore a session. File order can differ from conversation order after conversion.
Backups materialize referenced bodies in the private temporary copy and rotate
the generation on restore. A previous database kept by restore still needs
its original files. Unreferenced lines, including older versions of messages,
can remain until that session is removed. A queue allows a later prune to
retry failed file deletions.

Full history scans and backups cost more file operations. Each message requires
a file sync while holding the SQLite writer lock. Measure these separately from
schema upgrades. There is no claim that the Windows migration time will improve.
