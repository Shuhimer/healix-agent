# 0012. Use the system's ssh

Status: accepted

## Situation

Remote hosts are reached over SSH, with jump hosts, agents, hardware keys and
policies people already have.

## Decision

Start `ssh` with fixed options and run `healix bridge --stdio` on the other
side. Host keys are checked by ssh and never ignored. Nothing prompts in the
background; unusable credentials give an error that says what to do.

## Consequences

All of `~/.ssh/config` works. OpenSSH must be installed. One ssh process per
host carries any number of sessions.
