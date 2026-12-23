# 0033. npm packages carry the program

Status: accepted

## Situation

People want one command that installs on every system. npm runs everywhere, but
the program is native.

## Decision

`@shuhimer/healix-agent` is a small launcher. Its optional dependencies are one package
per system and processor with the finished executable, and npm installs the one
that fits. There is no install script and no download from elsewhere: scripts
are often forbidden, and npm's checksums then cover all of it. The name
`healix` belongs to somebody else.

macOS and Windows on ARM are built as well. The Linux program is static, so one
package serves glibc and musl. Names on macOS are compared without case, like
on Windows, and `/private/etc` is treated as `/etc`; otherwise another spelling
would pass the path rules.

The packages come from the release, after a person has published it. npm trusts
the workflow, not a stored token.

The names are in the scope `@shuhimer`. The first release used names without
one: npm's spam detection refused `healix-agent-win32-x64`, and anybody could
have taken a name that was still missing. In a scope only its owner publishes.

## Consequences

The command starts through Node.js, which costs some hundredths of a second.
The other packages do not need Node.js. A running daemon has to be stopped
before an upgrade on Windows.

Updates are described in [0035](0035-updates-through-npm.md).
