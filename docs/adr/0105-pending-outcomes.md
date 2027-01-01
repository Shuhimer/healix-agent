# 105. Stop automatic replay after a failed final write

The daemon already retries a final write for up to five minutes and retains
the outcome in memory for later reconciliation. Losing that process loses
the only distinction between an unfinished task and a finished task whose
final write failed. Replaying the latter can repeat work outside HEALIX.

For a terminal outcome which failed to commit, create and sync an empty
marker beside the database. Its name is derived from the task ID and
attempt. The process still uses the in-memory result and the existing
lease and attempt predicates while it can. If only the marker remains,
interrupt that attempt for verification. A marker can only stop automatic
work. It cannot grant permission, supply content, or declare success. Once
the outcome or the interruption is committed the marker can be removed.

A second SQLite table would share the failed writer. A result journal
would duplicate sensitive output and require trusting a file to report
success. The marker deliberately gives up automatic recovery of the result
after process loss. It needs no schema or protocol change. Do not infer
success from an absent marker either. Existing checks for unfinished tools
remain mandatory. This is a fallback after observing a failed write, not
a guarantee against power loss, a crash during the first write, a read-only
or full filesystem, or restoring a backup from before the failure.
