# Progress

As of 2026-12-24. Details: `cargo xtask status`, `.harness/tasks`.

All parts of version 0.1 are written. 0.1.3 is released on
GitHub and npm ([evidence](.harness/evidence/2026-12-23-npm-0.1.3.md)); what is new in it
is in the [changelog](CHANGELOG.md).

## Verified, and where

From [CI run 51629812849](.harness/evidence/2026-12-24-ci-51629812849.md), the code of 0.1.4.
"Yes" means that it ran there and passed.

| | Linux x86_64 | Linux aarch64 | macOS 15 aarch64 | Windows Server 2025 x86_64 | Windows 11 aarch64 |
| --- | --- | --- | --- | --- | --- |
| Test suites | yes | yes | yes | yes | yes |
| Interactive terminal and dashboard | yes | yes | yes | yes (ConPTY) | yes (ConPTY) |
| Service, restart after a kill | yes (systemd) | yes (systemd) | yes (launchd) | yes | yes |
| Archive: install, upgrade, rollback, removal | yes | yes | yes | yes | yes |
| npm: install, update, removal (local registry) | yes | yes | yes | yes | yes |
| System package | deb, rpm | deb, rpm | none | MSI | MSI |
| Remote over SSH, loopback | yes | not run | not run | yes, to Windows | yes, to Windows |
| Remote in Kubernetes (kind) | yes | not run | not run | not run | not run |
| Soak test | yes | not run | not run | not run | not run |

The archive and npm package for macOS x86_64 were also installed and used in CI;
the test suites did not run there.

## 0.1.4, ready but not released

The person fixed its scope on 2026-12-24: planning (A-13), clipboard (A-14), steps (A-15),
the rest of the Korean interface (A-16), `/context` (A-17), approval in advance (A-18),
context and cache over long work (A-19), instructions and subagents of a project (A-20),
hooks for work without a person (A-21).

## Proposed next

From a comparison with Claude Code, Codex, Gemini CLI and Copilot CLI on
2026-12-23, without what is in 0.1.4. Nothing here is decided.

1. Colors for light terminals; editing keys of vim.
2. Web search; now only a known address can be read.
3. Sign-in (OAuth) for MCP servers on the network.
4. Costs, with prices that the person enters.
5. A sandbox of the operating system for commands.
6. What is still English with a Korean interface: many lines of `healix events`, causes from
   git and MCP servers, lists of problems in hooks and subagents.

## Not verified

- **Real language models.** All tests use scripted answers or a local server
  that speaks the protocol. OpenAI, Claude and compatible servers were never
  contacted, so the provider task A-01 stays "implemented".
- The setup with a real service: its lists were tried with a small local server.
- Settings of other agents as real installations have them. The tests use files
  written from the documentation and source of those programs.
- MCP servers and A2A agents of others. The tests use small servers of their own.
- Installing and updating from the npm registry on other systems than Linux
  x86_64. There both were tested with a registry on the same machine.
- Windows 10, Windows 11 on x86_64, and other Linux distributions than Ubuntu
  (the rpm was installed in a Fedora container, the npm package on Alpine).
- The service on macOS with `--account`, after a restart of the Mac, and set up over
  SSH without a desktop.
- SSH between a Linux and a Windows machine, and over a real network.
- Clusters other than a single-node kind cluster.
- Operation over days or weeks. See [performance](docs/operations/performance.md).
- Real mail, chat and webhook receivers of notifications.

Packages are not signed, because there is no certificate.
