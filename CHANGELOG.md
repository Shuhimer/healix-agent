# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
versions follow [Semantic Versioning](https://semver.org/).

## [0.1.2] - 2026-12-23

The program is the same as in 0.1.1.

### Changed

- npm packages are published without a stored token: npm trusts the release
  workflow, which checks this for all packages before it publishes one.

## [0.1.1] - 2026-12-23

The first version that npm can install.

### Changed

- The npm package is `@shuhimer/healix-agent`. npm refused one of the names
  without a scope.

### Fixed

- `healix version` names the commit it was built from.

## [0.1.0] - 2026-12-23

Not installable with npm: one of its packages was refused.

### Added

- Coding agent with file, search, shell, process, terminal and web tools,
  subagents, skills, MCP servers and memory.
- Providers: OpenAI (Responses API), Claude (Messages API) and any server with
  the Chat Completions API, none of them preferred, with
  retries, fallback and per-task models.
- Risk classes, permission profiles, approvals bound to the reviewed
  operation, audit log and emergency pause.
- Daemon with isolated sessions, durable background tasks, attach and detach,
  crash recovery and safe mode.
- Remote daemons over SSH and `kubectl exec`.
- Dashboard over all hosts.
- Monitors, schedules, incidents, pre-approved remediation, notifications,
  reports and learning from incidents.
- English and Korean interface.
- `settings.json` in the format of Claude Code with its permission modes and
  rules, hooks and variables; `healix config import` takes over an existing one
  or an old `config.toml`, which is not read any more.
- An npm installation updates itself after the program ends; `healix update`
  does it at once.
- Text typed during work joins the running task; `/queue`, `/now`, `/branch`
  and `/side` send it elsewhere.
- `healix resume` and `/history`: continue, rename, copy, archive and delete
  earlier sessions. The model writes their titles.
- `/compact` takes what matters most; `/compact edit` and `/memory edit` open
  what the model remembers in an editor.
- Requests to models are repeated up to ten times with growing pauses.
- npm package `healix-agent` for Linux, macOS and Windows, x64 and arm64.
- Archives for macOS, and for Windows on ARM.
- Archives for Linux (x86_64, aarch64) and Windows (x86_64), deb, rpm, MSI,
  container and Kubernetes examples.
