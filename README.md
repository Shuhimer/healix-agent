# HEALIX

HEALIX is a coding agent for the terminal that can keep working when you leave.
It is one executable for Linux, macOS and Windows. It reads and changes code, runs
programs, and, if you want, watches your systems: monitors, schedules,
incidents, pre-approved repairs and reports.

- **Alone or with a daemon.** `healix` works by itself. With `healix daemon
  start`, sessions and tasks go on after the terminal closes, and several
  people or terminals can look at the same session.
- **Many hosts.** Attach to daemons on other machines over SSH or in
  Kubernetes, and see all of them in one dashboard.
- **Your rules.** Every action has a risk class that the program determines,
  not the model. Risky ones wait for a person. Everything is in the audit log.
- **Local.** Data stays in one SQLite file. Nothing listens on the network.
  Monitoring and reports work without a language model.
- **Models.** OpenAI, Claude, and any server with an OpenAI-compatible API.
- **English and Korean**, including Korean paths and legacy encodings.

What has been tested, and what has not, is in [PROGRESS.md](PROGRESS.md).

## Install

With npm, on Linux, macOS and Windows, x64 and arm64:

```sh
npm install -g @shuhimer/healix-agent
```

It tells you about new versions and asks whether to install them.

Release archives contain an installer that needs neither npm nor a network:

```sh
tar -xzf healix-v0.1.5-linux-x86_64.tar.gz
sh healix-v0.1.5-linux-x86_64/install.sh
```

```powershell
Expand-Archive healix-v0.1.5-windows-x86_64.zip healix
powershell -ExecutionPolicy Bypass -File healix\install.ps1
```

From source, with Rust and a C compiler:

```sh
cargo install --path crates/app
```

Upgrades, rollback, services, containers: [installation guide](docs/installation/README.md).

## Start

```sh
healix                           # sets up at the first start, then a session here
healix doctor --online           # checks everything, including the model
healix resume                    # or go on with an earlier one
healix run "why does the build fail?"
```

Without questions, one of:

```sh
healix init --yes --provider openai-compatible --model NAME --base-url http://localhost:8000/v1
healix init --yes --provider openai --model NAME      # key in OPENAI_API_KEY
healix init --yes --provider claude --model NAME      # key in ANTHROPIC_API_KEY
```

Settings are in `settings.json`, in the format of Claude Code; `healix config
import` takes yours over. See [configuration](docs/user-guide/configuration.md).

Work that continues in the background:

```sh
healix daemon start
healix session create api --cwd ~/src/api
healix run --session api --background "add tests for the parser"
healix attach api                # Ctrl+B d leaves it running
healix dashboard                 # everything on all hosts
```

Another machine, where `healix` is installed:

```sh
healix remote add build --ssh dev@build.example.com
healix attach -r build api
```

Operations:

```sh
healix monitor add site --http https://example.com/health --interval 30s
healix schedule add morning --cron "0 9 * * 1-5" --prompt "Summarize yesterday's incidents"
healix incident list
healix report daily
```

## Documents

| For | Read |
| --- | --- |
| Using it | [User guide](docs/user-guide/README.md), [configuration](docs/user-guide/configuration.md), [dashboard](docs/user-guide/dashboard.md), [한국어 안내](docs/user-guide/ko.md) |
| Running it | [Operations](docs/operations/README.md), [remote hosts](docs/operations/remote.md), [performance](docs/operations/performance.md), [troubleshooting](docs/troubleshooting/README.md) |
| Trusting it | [Security](SECURITY.md), [what was tested where](PROGRESS.md) |
| Changing it | [Contributing](CONTRIBUTING.md), [development guide](docs/development/README.md), [architecture](ARCHITECTURE.md), [decisions](DECISIONS.md), [tests](TESTING.md), [roadmap](ROADMAP.md) |
| 한국어로 개발 참여 | [참여 방법](docs/development/ko/contributing.md), [구조](docs/development/ko/architecture.md), [개발 안내](docs/development/ko/development.md) |

Apache-2.0
