# 0009. JSON lines over a socket or named pipe

Status: accepted

## Situation

Clients on the same machine need a fast channel that other users cannot open.

## Decision

JSON-RPC 2.0, one message per line, over a Unix socket (mode 0600, peer account
checked by the kernel) or a named pipe with the default access list and no
remote clients. No TCP by default. The optional [web transport](0069-browser-transport.md) requires explicit activation. The protocol has a version and named capabilities.

## Consequences

Readable with standard tools and identical over SSH. Slightly more bytes than a
binary format.
