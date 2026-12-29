# 0083. Temporary approval in one attended session

Status: proposed

## Problem

A developer can approve the same edits and tests many times in a turn.
Allowing all R3 calls also covers pushes and publishing. Permanent project
rules would survive a change of task or controller. Imported permission
profiles already have meanings that scripts depend on.

## Decision

Keep profiles, ordinary grants, sandbox settings and the default unchanged.
An attached operator reviews a short-lived server preview and confirms a
subset. Store the scope only in memory. The server binds it to new foreground
work from that connection. A matching task ID and an attended turn are both
required. Input joined to a running turn ends consent. Queued tasks do not
inherit it. No schema migration or extra capability for model tools is needed.

Policy examines ordinary requests that still need an answer. It checks a
small set of source file operations and exact structured exec arguments.
A shell string, an extra option or an unknown field cannot select a command
bundle. Recheck the current policy and the live authorization at dispatch.
Keep explicit denials and mandatory review. The refusal option can decline
an unanswered request and mark the result incomplete. Never manufacture
a user approval. Audit selections and use without copying the preview token
or command arguments into new records.

## Consequences

Tests and builds execute repository code, including nested commands. A
manifest check cannot make that code safe. Require a supported restrictive
sandbox without command networking for bundles. File tools are separate.
Use only trusted checkouts, preferably disposable ones. Concurrent filesystem
changes can race checks. Revoking authorization stops new dispatches and
cannot undo side effects of running work. Existing independent grants remain
in effect.

An operator with protocol access is trusted to act for its user. The preview
prevents accidental replay across connections. It cannot prove a person is
at the keyboard of a custom operator client. Do not give operator access to
untrusted programs. No automatic opt-in on reconnect or replay of a pending
request. Older peers can keep using the existing permission profiles.

The command environment retains only selected path, home and locale variables
that survive the user's scrub policy, plus sandbox temporaries and platform
markers. Existing sandbox restrictions still apply. Common credential files
are hidden but arbitrary secrets in a checkout can still be read. On Linux,
protecting a sibling such as .git can prevent creation at the workspace root.
Prepare target directories and lockfiles before enabling a bundle. A change
to a checked manifest or lockfile can require a fresh preview.
