# Roadmap

All parts of version 0.1 are written: agent, sessions and daemon, operations, remote hosts,
dashboard, packages. What was shown to work, and where, is in [PROGRESS.md](PROGRESS.md).

The order says nothing about what comes first, and nobody has taken anything yet. To take something, open an issue
([how](CONTRIBUTING.md#from-an-idea-to-main)).

## For people who use it

1. Try it with real models: whether they propose plans, steps and approvals in advance,
   and how much really comes from the cache (task A-01). Needs a key.
2. Web search; now only a known address can be read.
3. More of the sandbox ([ADR 57](docs/adr/0057-a-sandbox-of-the-operating-system.md)): something
   honest for Windows, a network for some addresses only.
4. Costs, with prices that the person enters.
5. Sign-in (OAuth) for MCP servers on the network.
6. Colors for light terminals; editing keys of vim.
7. The first line of a conversation shows the version of the daemon. After an update that is
   the old one until the daemon is restarted, which confuses.
8. What is still English with a Korean interface: many lines of `healix events`, causes from
   git and MCP servers, lists of problems in hooks and subagents.

## Inside

1. Replace `chrono`, which is no longer maintained (task P-03).
2. Tests of the terminal for approval in advance on Windows; they are for Unix only.
3. SSH between Linux and Windows hosts in the automatic tests.
4. System certificate store for mail and WebSocket monitors.
5. A list of operators on Windows.
6. Signed Windows executables. Needs a certificate.
7. Weeks of operation on a real host.
