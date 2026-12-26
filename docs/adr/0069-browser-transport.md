# 0069. An optional authenticated transport for the session protocol

Status: proposed

## Decision

Keep [local IPC](0009-local-ipc.md) as the default. An explicit local web
command or the operator's web.enabled setting may start a TCP listener.
Use 127.0.0.1 port 4371 by default. Port zero requests an available port.
The web command connects to the local daemon when available. Otherwise the
existing standalone server runs for the lifetime of the command. A failed
web listener does not stop a daemon.

The [OpenCode web](https://opencode.ai/docs/web/) and
[server](https://opencode.ai/docs/server/) documentation informed the local
launch workflow. HEALIX keeps its existing hello, subscriptions and session
control. Every authenticated WebSocket gets a fresh session protocol stream.
The gateway removes supplied client identities. In read-only mode it requests
the observer role. Only the owning session server grants rights.

## Authentication

The local operator generates a random 256-bit login code. A private file
contains its digest, a generation and a two-minute expiry. Keeping only a
verifier lets a separate local command issue a code without an administrative
network API or a permanent password. Only the newest code works. Codes never
travel in URLs. An in-memory table holds at most 32 hashes of random session
tokens for one hour. Eight failed attempts in one minute temporarily block
login. A new generation invalidates the outstanding code and all cookies.
Open sockets observe expiry and revocation through cancellation tokens. A
restart destroys the sessions. Cookies are HttpOnly, SameSite=Strict and
Secure with the __Host- prefix on HTTPS. Keep the browser on a trusted
machine. Cookies are scoped to a host, not a port.

The listener checks the HTTP authority and browser Origin. A reverse proxy
must overwrite forwarded host and protocol, use an explicitly trusted peer
address and forward an explicitly allowed HTTPS authority. Any external
bind requires TLS even behind a proxy. There is no cross-origin access. The
browser sends the code as the body of POST /login. POST /logout ends the
session. GET /ws upgrades an authenticated connection. Session requests use
one UTF-8 JSON-RPC object per text message.

The listener caps concurrent connections at 32, including TLS negotiation,
limits HTTP headers to 16 KiB and login bodies to 256 bytes, and bounds
upgrade time and blocked writes at ten seconds. Each direction forwards
one message at a time with the protocol's 16 MiB limit. The web transport
does not retry requests.

## Libraries

Use the existing locked dependencies. Hyper 1.13.1 and hyper-util implement
HTTP/1 and upgrades. Tokio Tungstenite 0.30.0 handles WebSockets. Both
projects use MIT licenses. Rustls 0.23.49 (Apache-2.0, ISC or MIT) and
tokio-rustls 0.26.6 (MIT or Apache-2.0) use the workspace's ring provider.
The projects maintain their respective [HTTP](https://github.com/hyperium/hyper),
[WebSocket](https://github.com/snapview/tokio-tungstenite) and
[TLS](https://github.com/rustls/rustls) releases. Check advisories in CI
and update through the same lockfile. A second framework would add another
router and more dependencies. The server enables Hyper's server feature.

On Linux x86_64 with the same debug profile and debug symbols disabled,
the executable grew from 136,235,792 to 138,409,072 bytes (+2,173,280 bytes,
1.6%). This is a development build measurement, not a release package size.
