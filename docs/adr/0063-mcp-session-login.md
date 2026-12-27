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
revocation remains a separate action.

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
