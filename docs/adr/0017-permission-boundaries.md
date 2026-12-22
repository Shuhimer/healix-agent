# 0017. Rights only ever shrink

Status: accepted

## Situation

Sessions create sessions, clients connect from elsewhere, profiles ask for
permissions.

## Decision

The effective permission is the lowest of the policy, the session, the creating
session and the client's role. The check is in the daemon that owns the session,
at one place for all methods.

## Consequences

A profile or dashboard cannot grant anything. Raising a limit means editing the
daemon's configuration on its host.
