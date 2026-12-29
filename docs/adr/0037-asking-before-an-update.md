# 0037. Asking before an update

Status: accepted. Amended by [0079](0079-a-new-daemon-after-an-update.md) for the daemon.

## Situation

[0035](0035-updates-through-npm.md) installed new versions silently when the
program ended. People did not notice, and could not decide.

## Decision

The default is to ask at the start, because then nothing is lost by answering:
now, later (a day) or skip this version. Enter means later, so that a key
pressed by habit changes nothing.

"Now" ends the program with a request for the launcher, which installs the
version and starts the same command again. A version found during a conversation
is announced there without a question; `/update` returns to that conversation.

The daemon keeps running with its version until a person restarts it, and the
conversation says so.

## Consequences

Scripts, CI and the agent never see a question. `updates.mode` `auto` is the
earlier behaviour.
