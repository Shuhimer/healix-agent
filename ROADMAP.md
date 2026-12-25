# Roadmap

All parts of version 0.1 are written: agent, sessions and daemon, operations, remote hosts,
dashboard, packages. What was shown to work, and where, is in [PROGRESS.md](PROGRESS.md).

The order says nothing about what comes first, and nobody has taken anything yet. To take something, open an issue
([how](CONTRIBUTING.md#from-an-idea-to-main)).

## For people who use it

1. OpenAI and Claude themselves (task A-01), which need a paid key, and longer work than in the
   [first runs with real models](.harness/evidence/2026-12-25-real-models.md).
2. More of the sandbox ([ADR 57](docs/adr/0057-a-sandbox-of-the-operating-system.md)): something
   honest for Windows, a network for some addresses only.
3. Costs, with prices that the person enters.
4. Sign-in (OAuth) for MCP servers on the network.
5. Colors for light terminals; editing keys of vim.
6. Causes that a sentence quotes, such as why an MCP server failed, and problems of settings are
   still in English with a Korean interface.

## Inside

1. Replace `chrono`, which is no longer maintained (task P-03).
2. Tests of the terminal for approval in advance on Windows; they are for Unix only.
3. SSH between Linux and Windows hosts in the automatic tests.
4. System certificate store for mail and WebSocket monitors.
5. A list of operators on Windows.
6. Signed Windows executables. Needs a certificate.
7. Weeks of operation on a real host.
