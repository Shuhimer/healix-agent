# Progress

Updated on 2027-01-02. See [ROADMAP.md](ROADMAP.md).
For details see `cargo xtask status`, `.harness/tasks`.

All parts of version 0.1 are written. 0.1.9 is released on
GitHub and npm ([evidence](.harness/evidence/2027-01-02-npm-0.1.9.md)). See the [changelog](CHANGELOG.md).

## Verified, and where

CI run 53220555816 tested the 0.1.9 release commit 351bfa7. See the
[evidence](.harness/evidence/2027-01-02-npm-0.1.9.md).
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

## Not verified

- **Real language models.** CI uses scripted answers or local servers.
  [Three models were tried with 0.1.4](.harness/evidence/2026-12-25-real-models.md)
  through the OpenAI-compatible provider. A read-only file task passed on 0.1.8 and 0.1.9
  with DeepSeek via OpenRouter.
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
