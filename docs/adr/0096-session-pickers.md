# 96. Change one session setting from a browser pane

A label on a tab did not let a browser user choose the next model or
approval mode. A choice made while watching one session must not silently
affect another session after a tab switch, reconnect or control change.

Use a native dialog and select in each pane, outside the prompt form.
Load configured models with `model.list` offline. Show the target host,
session and current value. An explicit Apply submits one change under the
existing session protocol. Keep the response attached to the same pane
and connection. Forget a pending choice on disconnect or loss of control.
Never resend it. Keep automatic approval separate. Only the existing
preview and confirmation can enable its temporary scope.

A general update can lower privileges even without control so an operator
can still restrict work. A picker should instead reject stale edits in
either direction. Negotiate `session.guarded_update` and send the previous
values with `session.update`. The daemon checks the live interactive lease,
idle chat, exact fields and expected values under its mode lock. It keeps
the existing permission ceiling. Validate that ceiling before revoking
an active approval scope so a rejected choice leaves it unchanged. Checking only the browser would miss a
handover in flight. Older peers retain their existing behavior. A new
browser disables editing on an older server. No second API, durable browser
preferences or change to stored session data is needed.
