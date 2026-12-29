# 90. Review temporary approval without replaying consent

[ADR 83](0083-session-auto-approval.md) keeps permission in memory. Its
counter resets on revocation and cannot explain a refusal after a task.
Keep that behavior. Add a binding flag to the live scope and read a short
history only when someone requests it, including after authorization ends.

Use the existing audit chain. A session query examines the latest 4,096
sequence numbers across the host and returns at most 20 matching decisions.
This bounds work even in a session with no matches and avoids a new index,
migration or extra write per call. A busy host or retention can hide older
decisions. An empty list says nothing about earlier activity. The live
snapshot and history may advance independently.

An observer can inspect decisions without acquiring control. Return a UTC
timestamp and a fixed reason code per decision. Omit arguments, paths,
identifiers, external tool names, preview values and raw records. Older uses
without a known family receive a generic label. A use records authorization
at dispatch. It does not establish that the operation succeeded. A refusal
records the scope's refusal mode or a failed check at dispatch. Separate
rules, manual decisions and direct policy denials are outside this list.

No reader may treat a history entry or a scope summary as permission. The
agent still checks policy and live consent immediately before dispatch.
Reviewing 26 further structured commands through the normal policy path
confirmed that none consumes the temporary scope. In particular an ordinary
read such as `git status` may proceed independently, while flags on Cargo,
package installation, other build tools, pushes and resets get no additional
authorization.
