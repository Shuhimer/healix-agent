# 0063. Discover MCP tools in the background and sign in for one session

Status: proposed

## Situation

Connecting every server before the first model request makes a silent server
part of the response time of every turn. An OAuth server needs an interactive
step, which makes waiting at startup especially unsuitable.

## Decision

A turn starts discovery asynchronously after checking the settings and project
approval (ADR 38). The registry publishes a result only while its configuration
is current. A call by name or a search naming a server can wait up to that
server's timeout. A pending connection does not block the status command.
Discovery leaves the initial frame alone. The model loads a tool explicitly
with tool search under the existing prompt cache rules (ADR 45).

Only the operator initiates login, from the CLI of a running local daemon.
A project cannot propose OAuth credentials. The CLI prints the authorization
URL and reads the loopback result without echo, including on headless systems.
No daemon, model, browser hook or background job opens a browser automatically.
There is no loopback listener. A callback expires after five minutes and can
only be used once.

We checked the [MCP authorization specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
and [rmcp 3.17 auth](https://docs.rs/rmcp/3.17.0/rmcp/transport/auth/index.html).
Use protected resource metadata and issuer discovery, PKCE S256 and the SDK
state store, with a custom HTTP client to check network policy at each step.
Reject redirects and plaintext except on loopback, require an exact resource
and validate the response issuer against the discovered issuer. Require the
response issuer parameter if advertised. Public clients can use an existing
client ID or dynamic registration. There is no client secret in settings.

A grant belongs to one enabled user entry, exact endpoint and session. Another
session, including a subagent or fork, cannot use the authenticated transport.
On expiry the SDK can refresh it before a call. If that fails a person must
log in again. Logout cancels the connection and discards the grant. Provider
revocation remains a separate action. Stopping, archiving or deleting the
session ends its grant as well.

A login is asked for only where one is possible: a server of the person's own
settings without a token or headers that answers 401. The typed error of the
SDK decides, or for a 401 without a challenge the status that it writes, never
other text. Elsewhere a 401 is a failure like others, with waiting between the
attempts. `mcp test` always tries again, except while a session is logged in.

What a server names for a login (issuer, registration, token and authorization
endpoints) may not be nearer to this machine than the server itself. A public
server cannot name private or loopback addresses, a private one cannot name
loopback, whatever `allow_private_hosts` says. A server on loopback may name
all that the policy allows, because it is on this machine already. The addresses
that the name of the server leads to are looked at with each request, and the
farthest one counts from then on.

The tools that a login shows are in the registry of the daemon. While the
login lives, other sessions see their names and descriptions and cannot call
them. That tells which services a person uses to other sessions of the same
person, and a registry for each session was not worth it. The tools go when the
grant goes: after logout, a new login, a refusal, a failed refresh, the end of
the session, or when a token without renewal is over and any session begins a turn.

Login, its completion and logout are in the audit with the user, the server,
the session and the outcome. The address, the callback and what a provider
said are not.

### Reading resources

`mcp_list_resources` and `mcp_read_resource` use the same connection as the
tools of the server, and the model chooses what is read. They have the `risk`
of the server, R3 unless the operator set another, and at least R1 like a web
page. A web page is fetched without credentials, so R1 for every server would
be too low. A `deny` or `ask` rule and `deny_tools` for `mcp__SERVER` or
`mcp__SERVER__*` restrict them too. An `allow` rule for the tools of a server
does not allow them; `mcp_read_resource(SERVER)` does.

What a server says in an error is marked as untrusted, like a result. So are
its descriptions in the result of tool search.

The address of a server can hold a key. An error shows it as the list of
servers does, without its query, user and long parts of the path, whether it
goes to the model, the status or a person. The SDK also logs the address of a
failed request by itself, so its own log lines are off; what it returns is
reported by HEALIX.

## Storage alternatives

- A file in a private directory still needs read barriers for tools, backup
  exclusions, link defenses and a secure fallback when sandboxing is absent.
- An OS keychain can persist a login, but would need access controls against
  other processes of the same account and a headless alternative.
- Store credentials only in daemon memory. This costs another login after a
  restart. No credential file, environment variable, database column, backup,
  session export or credential RPC is needed. The two interactive requests
  bypass the request journal and are never automatically replayed. Secret
  redaction also covers values echoed by the provider. As with other secrets
  this assumes that the daemon process and its memory are trusted.
