# Progress

As of 2026-12-22. Details: `cargo xtask status`, `.harness/tasks`.

All parts of version 0.1 are written. Nothing has been released.

## Verified, and where

From [CI run 51120436360](.harness/evidence/2026-12-22-ci-51120436360.md).
"Yes" means that it ran there and passed.

| | Linux x86_64 | Linux aarch64 | Windows Server 2025 x86_64 |
| --- | --- | --- | --- |
| Test suites | yes | yes | yes |
| Interactive terminal and dashboard | yes | yes | yes (ConPTY) |
| Service, restart after a kill | yes (systemd) | yes (systemd) | yes (service manager) |
| Archive: install, upgrade, rollback, removal | yes | yes | yes |
| System package | deb, rpm | deb, rpm | MSI |
| Remote over SSH, loopback | yes | not run | yes, to Windows |
| Remote in Kubernetes (kind) | yes | not run | not run |
| Soak test | yes | not run | not run |

## Not verified

- **Real language models.** All tests use scripted answers or a local server
  that speaks the protocol. OpenAI, Claude and compatible servers were never
  contacted, so the provider task A-01 stays "implemented".
- Windows 10 and 11, and other Linux distributions than Ubuntu (the rpm was
  installed in a Fedora container).
- SSH between a Linux and a Windows machine, and over a real network.
- Clusters other than a single-node kind cluster.
- Operation over days or weeks. See [performance](docs/operations/performance.md).
- Real mail, chat and webhook receivers of notifications.

Packages are not signed, because there is no certificate.
