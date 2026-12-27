# 0068. A Node client on the session protocol

Status: proposed

## Decision

Use a process with standard streams, one framed JSON-RPC connection and the
existing server for both modes. An explicit embedded mode prevents an older
executable from accidentally connecting to the daemon. The server owns the
policy and control. A marked agent child cannot open an operator bridge.
The SDK starts no daemon, shell, web listener or browser. Close the child by
EOF, await its exit, then force termination only if it misses the deadline.

For use in services, keep one async iterator per task, and expose a separate
iterator for stored events. A daemon reconnect preserves the client ID, pins
the server identity and resumes from the last positive sequence. A server
can expire history or drop temporary deltas after emitting the full message.
A zero sequence is transient. Subscriptions are bounded in count and bytes.
Report a lost reply to a mutation. Never resend a prompt or an approval.
A person may inspect task state and decide what to do.

Generate the wire declarations and constants from the Rust records, including
client-side views of JSON task and session objects. Reject unknown syntax in
the supported subset. Dynamic payloads remain unknown. TypeScript emits ESM
and declarations for Node 22 and later. Release packages have no production
dependencies. The native executable remains a separate install. CI builds
the SDK and exercises the actual packed archive. Rust builds need no Node.

## Alternatives and scope

The [Pi SDK](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/sdk.md)
and [OpenCode SDK](https://opencode.ai/docs/sdk/) informed the explicit
session lifetime. A second HTTP API would introduce another transport to
secure and evolve. Native bindings would couple the package to each ABI.

Use existing MCP servers for external tools. A future in-process callback
requires a negotiated capability, a schema and stable tool identity, an
owner-bound registration and expiry, explicit risk assessment by the daemon,
policy and approval before dispatch, a bounded result, cancellation and
a durable outcome record. A lost connection must leave a mutation uncertain
until inspected. A callback cannot authorize itself or change a session's
permissions. No callback protocol is enabled here.
