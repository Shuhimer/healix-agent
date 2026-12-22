# User guide

[Configuration](configuration.md) · [Dashboard](dashboard.md) · [한국어](ko.md) ·
[Skills](skills.md)

## Sessions

`healix` starts a session in the current directory. Type a request; Enter
sends, Alt+Enter or a trailing `\` starts a new line, `/` lists commands,
`@` completes paths. Ctrl+C interrupts the turn, twice leaves.

```sh
healix --continue                # the latest session of this directory
healix resume                    # choose one of the earlier sessions
healix --profile investigation   # instructions and limits for a kind of work
healix --worktree fix-login      # an isolated git worktree on this branch
healix -m local/qwen -C ~/src/api
```

Before the agent changes something it shows the exact operation and asks:
`y` once, `a` for the same kind of operation in this session, `n` no. What asks
and what does not is described in [SECURITY.md](../../SECURITY.md).

### While the agent works

| You type | What happens |
| --- | --- |
| text and Enter | the agent reads it at its next step, or right after the answer it is writing, and goes on with both |
| `/queue TEXT` | runs after the current task |
| `/now TEXT` | stops the current task and runs this |
| `/branch TEXT` | runs in a copy of this conversation; you stay here |
| `/side TEXT` | runs in a new, empty session for the same directory; you stay here |
| Ctrl+C or `/cancel` | stops the current task |

A program that is running is not interrupted by text; the agent reads it when
the program ends. `healix config set execution.while_busy queue` makes Enter
wait for the end of the task instead. `/branch` leaves out a step that is still
unfinished. Both sessions work on the same files.

### Earlier sessions

`healix resume` or `/history` lists them, those of this directory first. Type to
filter.

| Key | |
| --- | --- |
| Enter | opens the session; one that was archived or stopped is brought back |
| Ctrl+R | changes the title |
| Ctrl+B | copies it into a new session |
| Ctrl+X | archives it, or brings it back; Ctrl+A shows archived ones |
| Ctrl+D | deletes the conversation after a `y`. Files stay. |

The same without the list: `healix resume NAME`, `healix session rename`,
`fork`, `archive`, `restore`, `delete`. A single word after `rename` is the name
for commands, several words are the title.

The model writes the title after the first answer and again after every five
prompts, from the latest five prompts and answers. A title that you chose
stays; an empty one is automatic again. `agent.auto_title` `false` keeps the
first prompt as the title, `model.tasks.title` names a smaller model.

### Long conversations

The model has limited room. When it fills up, older parts are replaced by a
summary. You can do that yourself:

| | |
| --- | --- |
| `/compact` | summarizes now |
| `/compact the database changes` | the same, with most room for what you name |
| `/compact show` | what the model remembers of the older parts |
| `/compact edit` | opens that in `$VISUAL` or `$EDITOR`. What you save is what it remembers. |

`healix session compact`, `session summary --edit` and `--set FILE` do the same
from outside. The full conversation stays stored: `healix session export`.

### When the model does not answer

After a lost connection, an overload or a rate limit the request is repeated up
to ten times, with pauses that double from half a second to a minute, or as long
as the service asks for. Each one is shown. Then the next model in
`fallbackModel` is tried. `max_retries` of the provider changes the number;
lower it if you have a fallback and want it sooner. Wrong keys and invalid
requests are not repeated.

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
live. `default_mode` and `auto_start_daemon` in `healix.execution` change when the daemon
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

```json
{
  "healix": {
    "mcp": {
      "tickets": {
        "command": ["tickets-mcp", "--stdio"],
        "tool_risk": { "search": "R0", "create": "R2" }
      }
    }
  }
}
```

The agent keeps short notes that outlive sessions. They are yours to change:
`healix memory search`, `show`, `add TEXT`, `edit ID` (in `$EDITOR`) and
`delete ID`; in a conversation the same after `/memory`.

## Shell completion

The installers set it up. Otherwise:
`healix completions bash > ~/.local/share/bash-completion/completions/healix`
