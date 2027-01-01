# 108. Bound browser replay and restore a layout without control

Each session already has an independent subscription and monotone cursor.
Delivering 40,000 records in four panes also creates 40,000 socket messages,
even when all records are ready in the same database reads. Discarding
events or advancing to the last visible one would lose history.

Advertise `event.batch` in hello. On explicit, single-session opt-in group
only contiguous stored chat and tool-output records from one read, with
at most 32 members and 16 KiB per group. Keep one JSON-RPC notification
per line, including through the web bridge. Never delay a live reply to
fill a group, join across a control or approval event, or change the
payload or sequence cursor. Older peers and existing SDK clients keep
individual notifications. The browser still checks each subscription and
event in order. It coalesces repaints of a busy rolling window, prioritizes
the selected pane and preserves the page the reader scrolled back to.

The browser starts with no layout persistence. Users can explicitly keep
a layout in the current tab's session storage. This discloses opaque IDs
to anyone with access to that storage. Restrict it to a server ID, generated
session IDs, favorite and pin IDs, tab order and split geometry. Omit
names, files, messages, commands, drafts, images, permissions and control.
Never use a stored ID as an arbitrary lookup or a credential. Intersect
the list with a fresh directory from the authenticated server, then
attach read-only. Old sessions beyond the loaded directory can be opened
manually. A lost connection uses live tab state rather than this snapshot.
Sign-out, identity mismatch or turning off the option clears the record.

Long patches in the file browser can be paged. The approval card continues
to require a complete patch to authorize a change. An expanded view offers
no approval controls and returning from it rearms the reading delay.
