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
tokens for one hour. A login beyond that ends the oldest. The code is compared
before attempts are counted. A right one always works, because otherwise
anybody who reaches the port could keep the person out with wrong ones. After
eight wrong ones in a minute further wrong ones get 429. What protects a code
is its 256 bits. A new generation invalidates the outstanding code and all cookies.
Open sockets observe expiry and revocation through cancellation tokens. A
restart destroys the sessions. Cookies are HttpOnly, SameSite=Strict and
Secure with the __Host- prefix on HTTPS. Keep the browser on a trusted
machine.

A cookie is scoped to a host, not a port. The browser also sends it to every
other program that listens on 127.0.0.1, such as a development server that the
agent started, and SameSite does not change that. Origin does not help
either: a program that is no browser writes what it likes there. So a login has two
halves. The answer to POST /login carries, beside the cookie, a key of 32 random
bytes in its body. The server keeps only its digest, with that session. The
page keeps the key in sessionStorage, which belongs to an origin with its port
and to one tab. Every use of a login needs the cookie and the key of the same
session, or it is refused with 401 before an upgrade:

- GET /ws offers exactly the two protocols `healix` and `healix.key.<key>`,
  since a page cannot set another header for a WebSocket. The answer names
  only `healix`, never the key.
- POST /logout and POST /session carry it in `X-Healix-Key`. The latter says
  whether a login still works, because a page is not told why its socket
  was refused.

Both halves are registered for redaction in the process that made them. A
proxy that records request headers sees them, as it sees every cookie. The key
does not protect against a program that can read the memory or the profile of the
browser, or that runs as the operator without a sandbox. Such a
program can also issue a code itself.

The listener checks the HTTP authority and browser Origin. A reverse proxy
must overwrite forwarded host and protocol, use an explicitly trusted peer
address and forward an explicitly allowed HTTPS authority. Any external
bind requires TLS even behind a proxy. There is no cross-origin access. The
browser sends the code as the body of POST /login. POST /logout ends the
session. GET /ws upgrades an authenticated connection. Messages use
one UTF-8 JSON-RPC object per text message.

The listener counts two kinds of connections apart. Open sockets of
people who signed in are at most 32; one more gets 503. All others, including
TLS negotiation, are at most 32, and 16 from one address. The peer address of a
trusted proxy has no limit of its own, since everybody behind it shares it. A
new connection takes the place of the oldest when none is left, first of its
own address. Refusing the new one would let silent connections keep the person
out, and on loopback all programs share one address. A flood of connections
can still delay a page. A socket gives its first place back once it is
upgraded. The listener limits HTTP headers to 16 KiB and login bodies to 256 bytes, and bounds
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
