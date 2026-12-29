# 87. Read history in pages

A daemon used for months can have over 5,000 sessions. Ordinary listing cut off history before filtering out subagents. Raising the cutoff would eventually exceed the transport frame limit and still hide older work.

A client that sees `session_pages` can request up to 100 summaries at a time. The daemon filters first and sorts by descending update time and ID, using the last returned pair as an exclusive cursor. This keeps a stable order across equal timestamps and does not require a retained transaction, an offset scan or a migration. Deleting the last row of a page does not invalidate its cursor. Summaries count tasks, approvals and steps only for requested sessions.

History is a succession of reads. A session updated ahead of the cursor can appear only on refresh. Clients deduplicate IDs and reject repeated cursors or an instance change. Startup uses the live directory from [ADR 82](0082-live-sessions.md) when available, preserving its separate definition of membership and excluding idle rows in the chooser. Continuing through a linked directory still uses the client's directory comparison.

The CLI and SDK preserve the array result and collect matching rows in memory. Use the CLI limit and filters to reduce the cost. Older peers retain their single bounded array. A client cannot recover records that an older server leaves out.
