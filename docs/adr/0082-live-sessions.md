# 0082. Find live sessions independently of recent history

Status: proposed

## Problem

A session can remain open while thousands of newer sessions accumulate.
Both the dashboard snapshot and the browser's ordinary list stop at the
most recent 5,000 records. Increasing this limit makes every refresh more
expensive and still cannot establish which server owns a running task.

## Decision

The server advertises `live_sessions`. Clients supplement history with
pages of `session.list` using `live: true`. The server copies session IDs
from its running work, attached clients, leases, shells, background
processes and roots of running subagents. It releases those locks before
reading the selected records. A pending schedule alone does not count.
Nested agents belong to the conversation the operator can join.

Pages use the last session ID as an exclusive cursor. Unlike a position
or a timestamp it stays valid when a session changes or leaves. Readers
refresh from the beginning to see a new ID inserted before the cursor.
This is a changing view, not a transactional snapshot. No cursor state,
migration, transcript reads or per-session subscriptions are needed.
The browser polls while visible. The dashboard retains its snapshot and
event recovery model. Older servers still offer recent history.

Listing acquires no control. Viewing attaches read-only, and joining
uses the server's normal control checks. An embedded server and another
standalone process may share history but do not share live connections.
There is no process discovery or new network listener.
