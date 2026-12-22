# User guide

[Configuration](configuration.md) · [Dashboard](dashboard.md) · [한국어](ko.md) ·
[Skills](skills.md)

## Sessions

`healix` starts a session in the current directory. Type a request; Enter
sends, Alt+Enter or a trailing `\` starts a new line, `/` lists commands,
`@` completes paths. Ctrl+C interrupts the turn, twice leaves.

```sh
healix --continue                # the latest session of this directory
healix --profile investigation   # instructions and limits for a kind of work
healix --worktree fix-login      # an isolated git worktree on this branch
healix -m local/qwen -C ~/src/api
```

Before the agent changes something it shows the exact operation and asks:
`y` once, `a` for the same kind of operation in this session, `n` no. What asks
and what does not is described in [SECURITY.md](../../SECURITY.md).

One request without a conversation, for scripts:

```sh
git diff | healix run "review this change"
healix --json run "list the failing tests" | jq -r .result
```

Exit status: 0 done, 1 failed, 2 wrong use, 3 declined or needs approval,
4 cannot reach the daemon or host, 130 interrupted.

## With a daemon

```sh
healix daemon start
```

From now on sessions belong to the daemon. Closing the terminal, or Ctrl+B d,
only detaches. `healix attach NAME` shows what happened meanwhile and goes on
live. `[execution] default_mode` and `auto_start_daemon` change when the daemon
is used; a session is never joined unless you name it or use `--continue`.

```sh
healix session create api --cwd ~/src/api
healix run --session api --background "add tests for the parser"
healix task list
healix task submit -s api "update the changelog" --after TASK
healix attach api --readonly     # only watch
healix session fork api          # try something else with the same history
healix session handoff api       # a fresh context with a structured record
```

One client controls a session at a time. Others watch; `/control` asks for
control and `/release` gives it up.

A task that was interrupted while it may have been changing something is marked
`interrupted` and is not repeated. Look at `healix task show ID`, then resume or
cancel it.

## Several sessions in one directory

```sh
healix workspace add api ~/src/api --policy coordinated
```

`coordinated` lets sessions work together and warns about files that another
one has changed; `exclusive` lets one write at a time; `read_only` none.
`--worktree BRANCH` avoids the question.

## Operations

```sh
healix monitor add site --http https://example.com/health --interval 30s --severity P1
healix monitor add errors --log /var/log/app.log --filter 'ERROR' --on-event investigate
healix monitor add host --resources --disk 85
healix schedule add nightly --cron "0 2 * * *" --timezone Asia/Seoul --prompt "check the backups"
healix incident list
healix report weekly --format html
```

`--on-event` is `record`, `notify`, `incident` or `investigate`; the last one
starts an agent session on the incident. More in [operations](../operations/README.md).

## Skills, MCP, memory

[Skills](skills.md) are instructions in Markdown that the agent loads when they
fit. MCP servers are added in the configuration; their tools count as R3 until
you classify them:

```toml
[mcp.tickets]
command = ["tickets-mcp", "--stdio"]
tool_risk = { search = "R0", create = "R2" }
```

The agent keeps short notes that outlive sessions. `healix memory search` shows
them, `healix memory delete` removes them.

## Shell completion

The installers set it up. Otherwise:
`healix completions bash > ~/.local/share/bash-completion/completions/healix`
