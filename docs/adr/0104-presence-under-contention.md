# 104. Keep session attachment responsive under write contention

Tabs share one authenticated connection. The server already admits a
bounded number of simultaneous requests and correlates replies by ID.
Opening more connections or introducing a second executor would leave
each attach waiting on the same SQLite writer.

A snapshot uses committed WAL reads for pending approvals, advance lists
and the unfinished-undo check. Pending means still pending and unexpired
by the same HEALIX clock used to decide the request. A snapshot never
decides an approval or grants a permission. Undo recovery still claims
the session and checks again before working on files.

The owner holds client presence and control in memory. For the history
of a control change, attachment or detachment, wait up to 20 ms for the
process writer, then try an immediate transaction without waiting on
another process. On contention, notify current subscribers with the
existing transient sequence zero. Do not replay a late presence event
after a newer one. Rejoining reads the current owner. A busy picture
count cache update is optional too, since the next snapshot can scan
the same messages again.

This trades replay of some presence notices for independent navigation.
Task admission, audit, controller checks, consent, standalone leases and
file recovery retain their existing durability and ownership rules.
There is no new protocol or schema. Older versions can read the same
data and resume their previous waiting behavior.
