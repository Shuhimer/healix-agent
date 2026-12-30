# 95. Reach temporary approval with the mode key

Adding a permanent profile to the permission cycle would outlive the
operator who reviewed the task. Keep [ADR 83](0083-session-auto-approval.md)
and its connection-bound confirmation. A shortcut can only request a
preview. Activation still needs the displayed scope, an explicit selection
and the live controller on the server. Enter alone cancels.

In an idle chat insert the preview between accepting edits and planning.
Keep the draft in the editor. Shift+Tab in that preview skips to planning.
The former direct path into planning remains available during work, with
older daemons and if the server cannot offer the initial preview. Esc
leaves the existing mode in place.

A visible temporary scope takes priority over cycling. Shift+Tab revokes
it, even during work. Independently accepted edits remain in force and
the review says so. To avoid changing the underlying mode at all,
`/permissions` offers a command suggestion after the status and
[recent decisions](0090-auto-approval-history.md). Observers can inspect
the same status without receiving an action. The shortcut and suggestion
need no new protocol method, policy rule or saved preference.
