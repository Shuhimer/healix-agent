# 0003. The program decides what may run

Status: accepted

## Situation

Models make mistakes and read hostile text.

## Decision

Every tool states what a call would do; the policy engine derives a class from
R0 to R5 and decides with the session's profile. Commands are matched against an
allowlist, unknown ones need approval. Approvals are bound to a hash of the
exact operation.

## Consequences

More questions than a blocklist would cause. Operators can classify their own
commands. It is no sandbox; the account's rights are the boundary, or since 0.1.5
[a sandbox of the operating system](0058-a-sandbox-of-the-operating-system.md).
