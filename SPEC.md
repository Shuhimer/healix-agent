# Specification

What HEALIX has to be. How it is built is in [ARCHITECTURE.md](ARCHITECTURE.md);
what works is in [PROGRESS.md](PROGRESS.md).

## Product

One native executable for Linux, macOS and Windows, `healix`, that is first a
general coding agent for the terminal and, if wanted, an operations agent. It
is local: no server, container, database or script runtime is required.

## Requirements

**Agent.** Plans, uses tools, checks results, recovers from errors. Tools for
files, search, programs, shells, terminals, HTTP, subagents, tasks, memory,
skills and MCP servers. Tools beyond a basic set are loaded when needed. Long
conversations are compacted without losing the objective, changes, failures
and open incidents.

**Models.** OpenAI, Claude, and any server with an OpenAI-compatible API. None is preferred.
Streaming, tool calls, structured output, retry, fallback, a model per kind of
work, limits, and a scripted provider for tests.

**Sessions.** Many isolated sessions. Work goes on without a client. Attach,
detach, several watchers, one controller, replay without gaps. Durable tasks
with priorities, dependencies, times and deadlines. Fork, handoff, workspaces,
git worktrees.

**Conversation.** Text typed during work joins it, or runs afterwards, instead,
in a copy or in a new session, as the person chooses. Earlier sessions are
listed under titles written by the model and can be continued, renamed, copied,
archived and deleted. Summaries follow a focus, and people can edit them.

**Settings.** `settings.json` in the format of Claude Code, with its permission
rules and hooks; what is special to HEALIX is under one key.

**Modes.** Standalone, daemon, attached and scripted, over one runtime. No
session is joined and no daemon started unless asked for or configured.

**Remote.** Daemons over SSH and `kubectl exec`, with identity checks, limited
reconnection and no repeated actions. No open TCP port by default. An operator may explicitly enable the authenticated [web transport](docs/adr/0069-browser-transport.md).

**Dashboard.** All hosts, sessions, tasks, agents, monitors, incidents,
approvals, events and resources in one terminal; attach and return; actions
bound to identities; honest about what is old or unknown.

**Operations.** Monitors (programs, streams, processes, files, logs, HTTP, TCP,
WebSocket, host resources, agent), schedules, incidents with an unchangeable
history, limited and verified remediation, notifications with retry and
escalation, reports from stored data. All of it without a model.

**Safety.** Risk classes R0 to R5 and four permission profiles, decided by the
program. Approvals bound to the exact operation. Audit log, emergency pause,
redaction. Text from outside is never an instruction. Learning proposes, people
activate. See [SECURITY.md](SECURITY.md).

**Reliability.** Supervision, watchdog, memory limits, circuit breakers,
recovery after a crash, safe mode after repeated ones, backup and restore.

**Languages.** English by default, Korean completely: interface, input, paths,
wide characters, notifications, reports, legacy encodings.

**Delivery.** npm packages for Linux, macOS and Windows that update themselves,
archives and system packages, installers with upgrade and
rollback, services, checksums, bill of materials, automated tests on both
systems.

## Not wanted

A web interface, a central server for several users, an isolation of its own invention (it uses
that of the operating system, [ADR 58](docs/adr/0058-a-sandbox-of-the-operating-system.md)), changes
of its own policy or executable.
