# 0022. daemon identity + object id

Status: accepted

## Situation

Names repeat between hosts, and an address may lead to another daemon.

## Decision

An object is identified by the permanent identity of its daemon and its id.
Names are for people. Actions keep the identity that was selected when they were
started, and are dropped if another daemon answers. Two ways to one daemon are
counted once.

## Consequences

No action can hit an object of the same name elsewhere.
