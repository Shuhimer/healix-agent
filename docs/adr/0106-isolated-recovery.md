# 106. Keep unreadable conversations out of automatic recovery

A missing JSONL file during recovery of a pending approval used to end daemon
startup. The same repair also runs periodically. Under the session lease,
confirm a local read failure by checking referenced messages, including
shortened and rewound ones. Propagate database errors. In one transaction put
a session hold in the existing key/value table, interrupt pending work for
verification and expire outstanding approvals. A normal session state alone
can be reset by other commands. Guard submission, resume and launch against
the separate hold. A new schema would add an upgrade to the recovery path.

An operator can release the hold only after restoring a readable conversation.
This never starts work. A check covers referenced data, not orphan bytes or
the truth of a message. Do not modify a broken file as part of recovery.

## The first write

Amend decision 105. Create and sync its empty per-attempt marker **before**
the first terminal update. A crash during that update must leave the same
conservative signal as a later failure. Its hashed key identifies an attempt
and file creation records the presence of a pending outcome. Keep the status,
time, usage and result in memory until SQLite commits them. A richer journal
would duplicate private data and could be forged to change task state.
An empty, malformed or legacy marker can only inhibit automatic execution.
Use the existing attempt and owner comparisons when committing. Discard the
marker after a successful transition. An old attempt cannot complete a new one.

This costs a file sync for a terminal transition. Power loss, a disk refusing
the marker, loss of the whole volume and a crash before the marker still
require independent recovery procedures. Stop admitting new prompts and
dispatching queued work under critical pressure from the daemon's existing
sampler. Limit further dispatch when the outstanding outcome count reaches
the concurrency limit. Already running tasks may still finish.
