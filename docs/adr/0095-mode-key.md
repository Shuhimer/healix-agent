# 95. Select one-task auto-approval with the mode key

In idle chat Shift+Tab cycles through asking, accepting edits, temporary
auto-approval and planning. The next press returns to asking. Opening a
review at every transition interrupted the cycle. The key itself now
selects the fixed one-task file scope. Keep the draft and show the active
badge and scope. No startup setting, model output or pasted prompt can
request this transition.

The terminal still exchanges the challenge from [ADR 83](0083-session-auto-approval.md)
with the daemon. Only the live controller can activate it. Never replay
a failed activation. Command bundles, timed approval and automatic refusal
remain off. The options dialog for explicit commands and the web still
requires review with cancel selected first.

Revoke before entering planning. During work the key can revoke an
active scope without starting planning. A busy session or an older
daemon without support skips activation. Accepting edits remains an
independent permission if the scope expires before the next key press.
