# 110. Reserve writer capacity for leases and outcomes

SQLite serializes writers across processes. A mutex on the daemon connection
also serializes work that has yet to reach SQLite. A FIFO background queue
alone leaves synchronous work competing outside that queue, and a queue full
of resource samples can delay an ownership check or a final result.

Share a scheduler between clones of one database handle. Count the active
turn in the limit of 64, with eight additional places reserved for lease
renewal, final task records and saving RPC outcomes. Use FIFO within each
class. Under continuous demand, allocate four turns per seven to critical
work, two to ordinary requests and one to maintenance. Skip empty classes.
After one second, give the oldest waiter the next noncritical turn. A
waiting synchronous call gives up after ten seconds. Presence and RPC
admission use shorter waits. A result already produced can wait for space.
Callbacks execute once, outside the scheduling mutex. An admitted worker
can issue sequential writes on its turn. A SQL callback must use its
connection directly. Recursive writer acquisition fails immediately.

The scheduler never preempts a running callback. Other processes and other
database handles still contend through SQLite. Losing an external lock
race may still prevent renewal. Keep lease deadlines, uncertain outcome
markers, and verification on recovery. Never retry a tool or model call
as part of a storage retry.

Bind each live approval to the task attempt. After acquiring the writer,
check the request ID, fingerprint, context, expiry and current unexpired
lease inside the transaction. Recheck the connection, controller and live
task guards through commit. The watchdog may stop a task before recovery
can update its stored state. Invalidate the prompt and exclude stale
requests from pending lists. Deferred and explicit advance requests have
different lifetimes and keep their existing rules. Policy remains the
authority for operations.

Use the reader pool for standalone undo and rewind queries. Give online
backup its own pre-opened read connection and hold a snapshot across the
100-page steps of rusqlite's backup API. A shared file lock protects the
JSONL files until the temporary copy has materialized its references.
Cleanup attempts the exclusive lock per file and leaves deferred entries
in the durable queue. Old programs do not honor this pin. Avoid concurrent
pruning with older binaries. A long snapshot can retain WAL frames. The
existing offline conversion command still requires exclusive maintenance.

Read pressure counters from memory. Sample WAL bytes and the bundled
SQLite's `wal_checkpoint(NOOP)` frame counts during upkeep without
requesting checkpoint work. Report the sample age because a reader or the
volume may be unavailable. These diagnostics carry no names or SQL text.

A busy in-memory guard does not establish loss of ownership. Try to take
all necessary guards before the first decision statement. If a guard is
unavailable, release all partial guards and the empty transaction before
a short, bounded retry. Each attempt checks the original request and
live ownership again. A changed request, disconnect or lost lease fails
closed. Never retry a decision statement, audit insert or commit.

Only acquire the exclusive transcript lock after finding a cleanup
candidate in the writer transaction. An empty cleanup queue must not
compete with a backup. A backup gives an ongoing deletion up to one
second to finish before taking its snapshot, with no database connection
held while waiting. Other filesystem errors propagate immediately.
Failure to acquire the lock still prevents an unprotected backup.
