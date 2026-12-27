# 0066. Decide one proposal at a time

Status: accepted

## Situation

Dashboard users could answer pending calls but had to switch clients to review
advance approvals. Approving a recurring command at every turn is distracting.
A model may deliberately repeat a call to try to broaden its permissions.

## Decision

Keep the existing server decision and the exact list fingerprint. An optional
single-item mode leaves even unanswered proposals on the list and recomputes
the fingerprint in the same transaction. Clients must check the capability
before using that mode. A screen may show an old list but cannot authorize
an old revision. A connection change closes the dialog.

Only the local interactive client can offer a user setting after three direct
approvals of the identical supported argv in one session. The daemon counts
distinct decided requests and records that it offered the rule. Ignoring it
has the same effect as declining it. The user must type an explicit command
in that chat. The daemon has no method to write a suggested permission.
Policy only suggests literal, argument-free Cargo subcommands with no
environment, path, interpolation or other options. They still execute project
code. The setting is global and takes effect when settings are reloaded.

## Not chosen

A blanket allow, a shell prefix and approval of all proposals give a model
control over future operations. A local cache of grants can diverge from
the session owner. The UI only submits individual decisions to that owner.

## Consequences

Old daemons still support listing and withdrawal when they support grants.
They cannot decide one proposal without potentially dropping others.
The six new read cases in the [audit](../development/command-audit.md)
follow ADR 59. No schema change is needed.
