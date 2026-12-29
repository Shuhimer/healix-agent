# Installation

| System | Files | Needs |
| --- | --- | --- |
| All below | npm package `@shuhimer/healix-agent` | Node.js 18 or later |
| Linux x86_64, aarch64 | `.tar.gz`, `.deb`, `.rpm` | nothing; the program is static |
| macOS, Apple silicon and Intel | `.tar.gz` | nothing |
| Windows 10 1809 or later, Server 2019 or later, x86_64, aarch64 | `.zip`, `.msi` | nothing |

`git` is needed for worktrees, `ssh` for SSH remotes, `kubectl` for Kubernetes.
`healix doctor` lists what it finds.

## npm

```sh
npm install -g @shuhimer/healix-agent
npx @shuhimer/healix-agent version       # or without installing
```

npm fetches the program for your system as a package of its own. No install
script runs, so `--ignore-scripts` is fine; `--omit=optional` is not. The
command starts through Node.js, the program itself does not use it.

## Updates

While you work in the terminal, an installation with npm asks npm at most every
four hours for the newest finished version. If there is one, it says so and asks
at the next start:

1. **Update now**: installs it and goes on with what you started.
2. **Later** (Enter): asks again after a day, and only mentions it until then.
3. **Skip this version**: says nothing before the next one.

In a conversation `/update` installs it and comes back to the conversation.
Nothing is replaced while it runs.

```sh
healix update --check            # only look
healix update                    # install now
healix update --restart          # also restart the daemon, or the service that runs it
npm uninstall -g @shuhimer/healix-agent    # keeps configuration and data
```

With `--restart`, tasks that run continue with the new daemon as after any
restart. If nothing could be installed, the old version of the daemon is started again.

| To | Set |
| --- | --- |
| have it installed without a question, when you leave | `healix config set updates.mode auto` |
| only be told | `healix config set updates.mode notify` |
| not look at all | `updates.mode` `off`, or the variable `DISABLE_AUTOUPDATER=1` |
| forbid `healix update` as well | the variable `DISABLE_UPDATES=1` |
| never get an older version | `minimumVersion` |
| keep an old daemon until you restart it | `healix config set updates.replace_daemon false` |

It does not look in scripts, in CI, or when the agent itself runs `healix`.
Where this account may not write to npm's directory, for example after
`sudo npm install -g`, it only tells you. `npx`, project installations and the
packages below are not updated; upgrade those the way you installed them.
`healix doctor` shows which case applies.

### The daemon after an update

A running daemon has the old version until it is replaced. That happens by itself
at the end of `healix update`, or when you start a conversation or `healix run`
in a terminal, but only if nothing is in progress: no task, question, approval,
process, schedule that is due, result that a session has not heard yet or other connected client. One line tells you. If
something is in progress nothing changes, the hint says why, and it is tried again the next time.
`healix daemon restart` does it at once.

It stays with the old version until you restart it if

- it has version 0.1.6 or earlier, which cannot be asked,
- it runs in a terminal, in a container or under a supervisor other than the
  service of `healix service install`, or this account may not start that service,
- it was started from another program file, by another account or for another data directory,
- it was started in the background, and in your terminal a variable is missing or
  different that the settings, hooks or MCP servers refer to, a project refers to
  one that your settings do not name, a `HEALIX_*` or proxy
  variable or `HOME` is different, or a directory of its `PATH` is missing,
- it was started in the background on Windows,
- a monitor of type `stream` runs, or a dashboard is always connected.

`SSH_AUTH_SOCK`, the language and other variables, the umask and the working
directory are not compared: the new daemon has those of the terminal in which it was
replaced, as after `healix daemon restart`. For a service its unit decides.

If the new daemon does not start, you are told, no daemon runs, and it is not
tried again by itself with that version. See `healix logs`.

On Windows a running daemon is in the way of the update: nothing is installed by
itself while it runs, and `healix update` asks for `--restart`.

A service registered from an npm installation points into the directory of that
Node.js version. If a version manager such as nvm switches it, run
`healix service install` again.

## Check the download

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

`*.cdx.json` is the list of contained libraries (CycloneDX). Executables are
not signed with a certificate; Windows may therefore show a SmartScreen warning.

## Linux and macOS

```sh
tar -xzf healix-v0.1.2-linux-x86_64.tar.gz && cd healix-v0.1.2-linux-x86_64
sh install.sh                    # for you, in ~/.local
sudo sh install.sh --system      # for everybody, in /usr/local
sudo dpkg -i healix_0.1.2_amd64.deb                          # Linux only
sudo rpm -i healix-0.1.2-1.x86_64.rpm
```

## Windows

```powershell
Expand-Archive healix-v0.1.2-windows-x86_64.zip healix; cd healix
powershell -ExecutionPolicy Bypass -File install.ps1            # for you
powershell -ExecutionPolicy Bypass -File install.ps1 -System    # elevated
msiexec /i healix-v0.1.2-windows-x86_64.msi                     # machine-wide
```

Use Windows Terminal or another terminal with VT support. PowerShell 7 is
preferred over Windows PowerShell if both are present; CMD works too.

## First configuration

`healix init` asks. For scripts:

```sh
healix init --yes --provider openai --model NAME --api-key env:OPENAI_API_KEY --language ko
```

The first start asks for the service, the key and the model; only the key has to
be pasted. It is saved in `settings.json`, readable only by you. A reference
(`env:NAME`, `file:/path`, `command:program args`) works as well.

If you use Claude Code, `healix config import` takes over its settings:
permissions, hooks and more. See [configuration](../user-guide/configuration.md).

## Where things are

Everything is in `.healix` in your home directory (`%USERPROFILE%\.healix` on
Windows):

| | |
| --- | --- |
| `settings.json` | [settings](../user-guide/configuration.md) |
| `AGENTS.md`, `skills/`, `commands/` | your instructions, skills and commands for all projects |
| `data/` | sessions and everything else that is remembered |
| `logs/`, `cache/`, `run/` | can be deleted while nothing runs |

`HEALIX_HOME` or `--home` names another directory. Versions until 0.1.2 used
`~/.config/healix`, `~/.local/share/healix` and `~/.local/state/healix`, or
`%APPDATA%` and `%LOCALAPPDATA%`. The first start without a running daemon moves
them. With isolated worktrees in the old place it stays in use, because Git knows
them by their path; remove those sessions to let it move.

## As a service

The daemon can run without one (`healix daemon start`). A service also starts
it with the machine and restarts it after a crash.

```sh
healix service install                      # systemd or launchd, your account
healix service status
```

For the machine instead of your account, install the program for everybody first.
A service of the machine runs only a program that nobody but root can replace,
so not one from npm, `~/.local` or a build directory:

```sh
sudo sh install.sh --system                 # from the unpacked archive
sudo /usr/local/bin/healix service install --system --account healix
```

The packages for Linux (`/usr/bin/healix`) are fine as well. Where others may
write to `/usr/local`, as with Homebrew on Intel Macs, add
`--prefix /opt/healix` to `install.sh` and use `/opt/healix/bin/healix`.

Stop a daemon that you started by hand first (`healix daemon stop`): one
directory has one daemon. Installing again keeps `--home` and `--account` of the
last time, and says so, unless you give others; for the defaults, uninstall
first.

On Linux a user service stops at logout unless `loginctl enable-linger` is set.
With `--home DIR`, `DIR/environment` may hold `NAME=value` lines for
keys; protect it with mode 600.

On macOS:

- Your service is a LaunchAgent (`~/Library/LaunchAgents`). It starts when you
  log in at the desktop and ends when you log out. Installed over SSH, without
  anybody at the desktop, it runs in the background session of your account;
  after a restart of the Mac, `healix service start` may be needed. For a
  server use `--system`, a LaunchDaemon that starts with the machine. Its
  settings are in `.healix` in the home directory of its account.
- After `healix service stop` it stays off until `healix service start`, the
  next login or the next start of the machine. If the daemon does not stay up
  when it is started, launchd does not go on trying either.
- launchd passes on few variables, and `PATH` has no Homebrew. Lines in
  `~/.healix/environment` (or `DIR/environment`) are read there too, for example
  `PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin`.
- What goes wrong before the daemon writes its own log is in
  `~/Library/Logs/healix-service.log`, with `--system` in `/Library/Logs`.
- `--account` needs `--system`.

```powershell
healix service install                      # elevated; LocalSystem
healix service install --account "NT AUTHORITY\LocalService"
```

On Windows the service sees machine-wide environment variables only, so prefer
`file:` references to keys. Prefer an account with few rights: the agent can do
what its account can do.

## Upgrade, rollback, removal

Run the installer of the new version. A running daemon is stopped in an orderly
way and started again, by its service if one ran it; its work continues. With
`--system` that is only the service of the machine, not a daemon that somebody
started. A service of yours that has another `--home` is restarted as well, since
it has the same program. The old program is kept:

```sh
sh install.sh --rollback         # install.ps1 -Rollback
sh uninstall.sh                  # keeps configuration and data
sh uninstall.sh --purge          # deletes them
```

If a step fails, what ran before is started again. `--purge` deletes `~/.healix`,
the directories of versions until 0.1.2, or the one that `HEALIX_HOME` names; if
it is a link, also what it leads to. With `--system` it deletes only the
directory of the machine (`/var/lib/healix`, `%ProgramData%\healix`): what a
service has in the home directory of its account stays.

The database is upgraded when a new version first opens it. An older program
refuses a newer database, so make a backup before upgrades that you may want to
undo: `healix data backup`.

## Container and Kubernetes

[examples/container](../../examples/container/Dockerfile) and
[examples/kubernetes](../../examples/kubernetes/statefulset.yaml) run as an
ordinary user without privileges and open no port. See
[remote hosts](../operations/remote.md) for connecting to them.
