# Roadmap

All parts of version 0.1 are written: agent, sessions and daemon, operations, remote hosts,
dashboard, packages. What was shown to work, and where, is in [PROGRESS.md](PROGRESS.md).

The order says nothing about what comes first, and nobody has taken anything yet. To take something, open an issue
([how](CONTRIBUTING.md#from-an-idea-to-main)).

## For people who use it

1. What the [first runs with real models](.harness/evidence/2026-12-25-real-models.md) showed:
   the list for approval in advance is not always proposed, `exec` is called with a command line, and
   some reading git commands are asked about. Then OpenAI and Claude themselves (task A-01), which
   need a paid key.
2. Web search; now only a known address can be read.
3. A sandbox of the operating system for commands. [SPEC.md](SPEC.md) rules out one of its own
   so far, so this needs a decision first.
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
