# 0004. rustls with ring

Status: accepted

## Situation

Several libraries bring TLS, and static musl and Windows builds must work
without OpenSSL.

## Decision

rustls with the `ring` provider, chosen explicitly once per process
(`healix_providers::ensure_tls`). HTTP uses the certificate store of the system,
mail and WebSockets the bundled Mozilla roots.

## Consequences

No C TLS library. A private authority must be installed in the system for HTTP;
it does not yet apply to mail and `wss` monitors.
