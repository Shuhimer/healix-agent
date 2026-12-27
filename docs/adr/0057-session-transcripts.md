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

A client that needs to initialize or migrate an on-disk database takes a
shared lock on the daemon lock file before the backup and holds it through
commit. A running daemon from before schema 13 would otherwise try to parse
file references as JSON. The daemon and offline commands open the database
through their own exclusive lock. Same-schema access needs no extra lock.

A fork reads the parent and appends to the destination with one file handle
each. All new references stay in the same immediate transaction until one
successful destination file sync. Only then can the new high water mark and
the copied messages commit. After interruption, the previous committed
prefix still bounds recovery. Complete orphan lines remain unreferenced.

## Consequences

The SQL index is essential for ordering, edits and rewind. Files alone cannot
restore a session. File order can differ from conversation order after conversion.
Backups materialize referenced bodies in the private temporary copy and rotate
the generation on restore. Previously one unreadable record prevented saving
every other conversation and could block the backup required for an upgrade.
Only in that copy, replace each unreadable body with an assistant message
marking the gap. Clear its shortened context so the gap also appears during
replay. Report counts per affected session on stderr after publication. This
also applies to pre-migration backups. A placeholder cannot recover a tool
exchange or the original content. Ordinary reads and explicit conversion
still fail on corruption. Database and publication errors remain fatal.
Neither backup path repairs or removes the source files.

A previous database kept by restore still needs
its original files. Unreferenced lines, including older versions of messages,
can remain until that session is removed. A queue allows a later prune to
retry failed file deletions. Log a failed removal and advance to the next
stream so one busy file cannot block unrelated cleanup or turn a committed
deletion into an error. Reject a substituted directory for the whole pass.

Full history scans and backups cost more file operations. Individual appends sync
once per message and forks once per nonempty destination batch, both while
holding the SQLite writer lock. Measure these separately from
schema upgrades. There is no claim that the Windows migration time will improve.

## Releasing the writer during sync

For normal conversation appends, including task admission, the first immediate
transaction serializes tail repair and the append with older writers. It
publishes no reference. The file sync runs outside the transaction. A second
immediate transaction checks the generation, session creation time and exact
record before publishing the reference and any associated task changes.
Another append can commit first. Sequence numbers follow commit order, and
the high water mark can only advance. A failed sync or rejected admission can
leave unreferenced bytes. Neither readers nor recovery replay those bytes.

Fork, conversion and replacement retain their existing transaction protocols.
History RPCs select a bounded page before decoding. A broken record still
fails a request for its page and a full read, but cannot hide newer pages.
