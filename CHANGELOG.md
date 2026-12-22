# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
versions follow [Semantic Versioning](https://semver.org/).

## [0.1.0] - unreleased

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
- npm package `healix-agent` for Linux, macOS and Windows, x64 and arm64.
- Archives for macOS, and for Windows on ARM.
- Archives for Linux (x86_64, aarch64) and Windows (x86_64), deb, rpm, MSI,
  container and Kubernetes examples.
