# 92. Show up to four sessions on one browser page

Keep a single ordered tab list, one subscription and editor per attached
session, and a separate list of visible slots. A grid uses two columns and
two rows. Three sessions leave the lower session full width. A split needs
at least 420 by 320 CSS pixels per pane plus 12 pixels per divider. When a
layout no longer fits, show only the focused session and keep the other
slots attached. Returning to a larger size restores the arrangement. Reuse
the existing visibility check for rendering and decisions in each pane.

A pin hides the tab's close action until unpinned. Prefer pinned sessions
when filling free grid slots. A pin does not grant control, prevent another
client from taking over or keep a task alive. Store layout, pins and drafts
only in the page. Persisting session identifiers across reloads would link
different logins and could reattach sessions the next person did not select.

Keep two distinct comparisons in Changes. The session file tools supply
redacted before/now diffs through `session.changes`. Mark files changed
since the last recorded edit. Render multiple patches on demand to avoid
creating thousands of spans for every file up front. Only request
`workspace.status` when the person asks and the server advertises
`workspaces`. Git describes the working tree across sessions. Its first 200
status entries do not identify who made an edit. Treat a failed or missing
Git response as unavailable. A full Git patch against HEAD is outside this
protocol. Do not send shell prompts or add a command execution route to
obtain one. The server enforces the same access rules as the terminal.
