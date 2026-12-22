# Installation

| System | Files | Needs |
| --- | --- | --- |
| Linux x86_64, aarch64 | `.tar.gz`, `.deb`, `.rpm` | nothing; the program is static |
| Windows 10 1809 or later, Server 2019 or later, x86_64 | `.zip`, `.msi` | nothing |

`git` is needed for worktrees, `ssh` for SSH remotes, `kubectl` for Kubernetes.
`healix doctor` lists what it finds.

## Check the download

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

`*.cdx.json` is the list of contained libraries (CycloneDX). Executables are
not signed with a certificate; Windows may therefore show a SmartScreen warning.

## Linux

```sh
tar -xzf healix-v0.1.0-linux-x86_64.tar.gz && cd healix-v0.1.0-linux-x86_64
sh install.sh                    # for you, in ~/.local
sudo sh install.sh --system      # for everybody, in /usr/local
sudo dpkg -i healix_0.1.0_amd64.deb
sudo rpm -i healix-0.1.0-1.x86_64.rpm
```

## Windows

```powershell
Expand-Archive healix-v0.1.0-windows-x86_64.zip healix; cd healix
powershell -ExecutionPolicy Bypass -File install.ps1            # for you
powershell -ExecutionPolicy Bypass -File install.ps1 -System    # elevated
msiexec /i healix-v0.1.0-windows-x86_64.msi                     # machine-wide
```

Use Windows Terminal or another terminal with VT support. PowerShell 7 is
preferred over Windows PowerShell if both are present; CMD works too.

## First configuration

`healix init` asks. For scripts:

```sh
healix init --yes --provider openai --model NAME --api-key env:OPENAI_API_KEY --language ko
```

Keys are given as references: `env:NAME`, `file:/path` or `command:program args`
(for example a password manager). They are never written to the configuration.

## Where things are

| | Linux | Windows |
| --- | --- | --- |
| Configuration | `~/.config/healix` | `%APPDATA%\healix` |
| Data | `~/.local/share/healix` | `%LOCALAPPDATA%\healix\data` |
| Logs | `~/.local/state/healix/logs` | `%LOCALAPPDATA%\healix\logs` |

`HEALIX_HOME` or `--home` puts all of it into one directory.

## As a service

The daemon can run without one (`healix daemon start`). A service also starts
it with the machine and restarts it after a crash.

```sh
healix service install                      # systemd, your account
sudo healix service install --system --account healix
healix service status
```

A user service stops at logout unless `loginctl enable-linger` is set.
With `--home DIR`, `DIR/config/environment` may hold `NAME=value` lines for
keys; protect it with mode 600.

```powershell
healix service install                      # elevated; LocalSystem
healix service install --account "NT AUTHORITY\LocalService"
```

On Windows the service sees machine-wide environment variables only, so prefer
`file:` references to keys. Prefer an account with few rights: the agent can do
what its account can do.

## Upgrade, rollback, removal

Run the installer of the new version. A running daemon is stopped in an orderly
way and started again; its work continues. The old program is kept:

```sh
sh install.sh --rollback         # install.ps1 -Rollback
sh uninstall.sh                  # keeps configuration and data
sh uninstall.sh --purge          # deletes them
```

The database is upgraded when a new version first opens it. An older program
refuses a newer database, so make a backup before upgrades that you may want to
undo: `healix data backup`.

## Container and Kubernetes

[examples/container](../../examples/container/Dockerfile) and
[examples/kubernetes](../../examples/kubernetes/statefulset.yaml) run as an
ordinary user without privileges and open no port. See
[remote hosts](../operations/remote.md) for connecting to them.
