# User guide

[Configuration](configuration.md) · [Dashboard](dashboard.md) · [한국어](ko.md) ·
[Skills](skills.md)

## Control sessions from Node

The [SDK guide](../../sdk/README.md) covers listing models, changing session
settings, task effort, branching, compaction and reviewing individual edits.

## Read Markdown in the browser

Prompts and replies support headings, emphasis, strikethrough, lists, task
markers, quotes, tables, inline code and fenced code while streaming and
when reopened. Scroll wide tables and code inside the pane. HTTP and HTTPS
links show their host. HTML and images stay literal. Approvals, plans,
command output and diffs always show the source. Very large or complex
messages fall back to plain text. This is a subset of Markdown.

## Find a command and review work

Open `/help` for common commands, `/help files` for a category, `/help all`
for the catalog or `/help keys` for bindings. Search with `/help model`.
Use `/status` for the session, `/status daemon` for the host, and Ctrl+O for
activity. The footer distinguishes temporary approval from the underlying
mode. A requested effort is not proof of provider behavior.

In user settings, for example, set
`{"healix":{"ui":{"shortcuts":{"F6":"status","F7":"activity"}}}}`.
Use F1 through F12 for help, status, context, steps, activity or history.
Existing keys still work. The terminal may reserve a function key.

Use `/diff src/lib.rs` to inspect a file and `/undo src/lib.rs` to restore
only that file after confirmation. In scripts, review
`healix session changes NAME --latest` before
`healix session undo NAME --file src/lib.rs --yes`. This is limited to
recorded edits in the latest change group. A later external edit blocks
restoration. Shell writes may be absent.

In the browser use `/help` to search the shared catalog. Terminal-only
actions are labeled. Try `/resume`, `/diff`, `/usage`, `/cost`, `/models`,
`/plan`, `/fork`, `/compact`, `/review`, `/cancel` and `/undo`.
Review sends a prompt. Compact may use billable tokens. Undo opens the
file review and requires a separate confirmation before restoring a file.
The web client requires a current daemon for file restoration.

## Instructions and usage

Use [file rules](configuration.md#rules-for-files) to scope instructions to
matching files. `healix usage`, `/context` and dashboard host details show what
OpenRouter says a request cost. For other services see
[cost estimates](configuration.md#cost-estimates) to set your own rates.

## Check readiness

Run `healix doctor --for coding` before scripting a new prompt. It checks
the local coding profile and loads its model adapter without sending a request.
Use `--online` only to contact configured services. `--for daemon` and
`--for monitoring` require a reachable local daemon. Monitoring does not
require a model or an existing monitor. `--for web` checks the daemon's own
listener, excluding a separate `healix web` process. These checks also report
general installation errors. Add `--json` for the requested `for`, `checks`
and `ok`. A failed check exits with status 1.

When `run` needs a new session, a current server checks its own route first,
including model overrides. A missing model leaves no empty session. This
cannot predict provider refusals or connectivity. Older servers may still
record a failed session. Explicit session creation works without a model.

## Sessions

During work, chat shows active tools and how many distinct files the agent
reported editing this attempt (up to 1,000). Parallel calls stay visible
until the last one ends. Use `/session` for the session cost including
subagents and `/changes` to inspect edits. Shell changes may escape the
count. The count resets on a new attempt or server restart.

If the provider schedules a retry, chat shows the attempt and delay.
If a result is waiting for database storage, keep the server running,
check disk space and use `healix task show ID` before repeating work.
A successful command may already have changed files.

Use `healix continue`, `healix -c` or `healix --continue` in a terminal to
resume work in this directory. Active work takes priority. The current
daemon skips automatically named, untitled blank chats. Older daemons
may still return one. Nothing is deleted. Use `healix resume` to choose
an earlier chat explicitly. In scripts, `healix -p "explain this project"`
uses the same path as `healix run`. In chat, try `/cost` for `/usage` and
`/models` for `/model`. Existing custom commands with those names keep priority.

File suggestions after `@` share an in-memory index per workspace for five
seconds. Recently changed names can take that long to appear. The index
does not grant file access.

Run `healix` in the directory where you want to work. The opening message
says whether you are connected to the local daemon or running standalone.
If the daemon has work running or waiting for an answer in this directory,
use the arrow keys and Enter to join a session. Enter alone starts a new one.
Tab shows active sessions in other directories. Esc leaves without joining
or starting anything. When another client has control you can watch. Use
`/control` to ask for control. Once you have it, Enter obeys `execution.while_busy`.

Set `healix.execution.on_start` to `"new"` to always start fresh. The default
`"ask"` honors `auto_resume_session` before offering the list. A configured
startup dashboard takes precedence over both. Explicit startup options,
a remote host and piped input skip the list.

Type a request. Enter
sends, Alt+Enter or a trailing `\` starts a new line. `/` lists commands and `@`
files while you type: arrows choose, Tab or Enter takes one, Esc closes.
Esc also interrupts the work and keeps what you have typed; Ctrl+C does too, and
twice leaves.

```sh
healix --continue                # the latest session of this directory
healix resume                    # choose one of the earlier sessions
healix --profile investigation   # instructions and limits for a kind of work
healix --worktree fix-login      # an isolated git worktree on this branch
healix -m local/qwen -C ~/src/api
```

Before the agent changes something it shows the exact operation and a list: yes,
yes also for similar operations in this session, no, or yes for longer. Arrows and Enter choose, Esc
means no. "In this session" holds in the workspace and in `write_paths`; a command
that runs elsewhere and a change of a file elsewhere ask each time. Keys that arrive while you are still typing something else are kept as
your text and never taken for the answer. For dangerous operations the list
starts at no.

On an approval, press a single shortcut or number and Enter to confirm.
When offered, R opens the denial reason immediately. Enter sends the
reason and Esc returns to the list. Other text or a bracketed paste is
kept as a draft. Enter after that text leaves the decision open. Choose
again with an arrow or shortcut, or press Esc to decline.

Shift+Tab switches what happens without a question, at once and for this session
only. The line above the input shows it:

| | |
| --- | --- |
| asks before changes | the default |
| accepts edits | edits of files inside the workspace need no approval, everything else asks |
| [AUTO] | immediately approve ordinary source edits for the next foreground task |
| planning | nothing is changed until you agree to a plan |

From **accepts edits**, Shift+Tab immediately enables temporary approval
in an idle chat you control. Press again to revoke and enter planning,
then once more to ask before changes. During work the key only revokes
an active scope. Unsupported daemons skip activation. If the scope
expires, accepting edits still applies. Use `/permissions interactive`
to ask before edits again. Command bundles require separate review.

`/plan`, or `/plan` with what you want, starts planning too. The agent looks around,
shows the whole plan and a list: yes, and edits are accepted; yes, and it asks before
changes; no. Type what should be different to have the plan changed. Only this answer
of yours ends planning, or Shift+Tab. After a yes the session is as permissive as
before, not more, unless you accepted edits. The plan waits if you leave, also for the
next day. In `healix run` and in the background nobody can agree, so the plan is
the result.

To begin every conversation with planning, set `permissions.defaultMode` to `plan` and
`healix.policy.plan` to `true`. With the first alone a yes changes nothing, as in
earlier versions; see [permission modes](configuration.md#permission-modes).

`/permissions read_only` changes nothing and proposes nothing; good for questions.
While planning or read only, `!` commands that change something are refused too.

#### Approval in advance

Work can go on while nobody is there. You need not know which commands it will take: the
agent looks at your prompt, or at the plan you agreed to, and proposes a list. HEALIX works
out the risk of each operation itself and shows only those that would be asked about.

| Key | |
| --- | --- |
| ↑ ↓, Space | move, choose |
| `s` | similar ones too, such as every `cargo test …`; only for a few programs that start nothing else |
| `n` | refuse this one |
| `t` | how long: this work, 1, 8 or 24 hours, until withdrawn |
| `w` | where: this session, its subagents too, or all work in this directory with schedules and monitors |
| Enter | approve what is chosen; the rest goes on waiting, or is asked about when it is called |
| Esc | later; the work goes on, and `/grants` shows the list again |

Below a command stands everything that belongs to it and that its line does not say, such as
environment variables, input, another directory, or the text of a file. `cargo check` with
another `PATH` is not the same `cargo check`. Secrets are shown as `[REDACTED]` with their name.
What is too long for a list cannot be approved there; you are asked when it is called. Similar
ones run in the same directory, without variables or input of their own. "policy" is the
judgement of HEALIX, "the agent says" is only what the agent wrote.

Operations of high impact (R4) are never chosen beforehand and only hold for exactly that
command, without patterns such as `*`. If a file that a command names has changed, you are
asked again. Commands such as `terraform apply` read more files by themselves; a line warns
you, and they cannot be approved until withdrawn. "Yes, for longer …" under a request offers
the same keys.

A command that you type in your prompt is not asked about again for this work, and a line
says so. It has to be a plain order: ``Fix the tests. Run `cargo publish`.``, or "Run this:"
with the command in the next line. Say it last and in the same line. Whatever you say after it
for this work, an answer to a question included, and you are asked. For high impact (R4) the prompt has
to be the order alone. Pasted text and lists do not count.

If nobody answers a request for 15 minutes, the agent goes on with what needs no approval.
Everything else is collected without waiting again and is the next list. You find it when you
open the session, or in `healix grant list`. The requests stay open for a week. If you approve
one late, the agent may do it once, in its current or next work, within a day.

```sh
healix grant list                                  # what holds, and lists that wait
healix grant add --session api --for 8h cargo publish
healix grant add --workspace . --for 24h --similar cargo test
healix grant choose LIST 1 3 --refuse 2 --for 8h   # from a proposed list
healix grant withdraw ID                           # at once; --all for all
healix grant report                                # what ran by it, what waits, what was not done
```

In a conversation the same is `/grants`, `/grants add …`, `/grants withdraw ID`. Approvals
in advance survive a restart of the daemon. The emergency pause, reading only, planning and
`deny` rules win over them, and `ask` rules still ask.

A [sandbox](configuration.md#sandbox) limits what a command can do after you said yes. It is off until
you set `sandbox.enabled`.

Run `healix doctor --for sandbox --json` in the workspace on the host that
will run commands. The `sandbox support` check probes this system even when
the setting is off. Look for `available` and, if true, `means`, `signals`
and `devices`. The separate `sandbox` check reports the effective `state`.
Only `on` meets this requirement. `off`, `refused` and `without` (explicit
permission to run unprotected when unavailable) exit with code 1. Missing
signal or device controls are warnings. Ordinary doctor still allows `off`.

On Linux check Landlock and seccomp. On macOS check Seatbelt. Native Windows
has no supported backend. If isolation is required, run HEALIX inside a
supported Linux VM and check again there. The check does not inspect a
running daemon or prove that a VM isolates shared files or networking.

Everything else about approvals is in [SECURITY.md](../../SECURITY.md).

`@src/main.rs` in a prompt gives the model that file along with it, up to a size
that fits; `@"my notes.txt"` is for names with spaces, `@src/` for a list of what
is there. A line under the prompt says what was attached. Files that the agent
may not read are not attached either.

`@shot.png` shows the model an image (PNG, JPEG, GIF or WebP). Dropping an image
on the terminal writes its `@path`, if the terminal pastes the path; a path on
another host (`\\host\share`) stays as it is. The agent can also look at images by
itself. One image may have 3.75 MB and 8000 pixels on a side, a conversation 20
images and 15 MB; `/compact` makes room. Of an animation Claude sees the first
picture and OpenAI takes none. Passwords in a screenshot are not recognised: they
go to the service.

Ctrl+V attaches the picture that is in the clipboard, such as a screenshot. Many
terminals on Windows keep Ctrl+V for pasting text; Alt+V does the same there. In the
input it is one word, `[Image #1]`: delete the word and the picture does not go
along. Text in the clipboard is inserted as text. The clipboard is read only when
you press the key. This also works in a session on another host that runs this
version. A prompt that you bring back with the arrows has its pictures as long as
this conversation is open; if a picture is missing, HEALIX says so before it sends the
prompt. It does not work if you started HEALIX in an SSH session, because then the
clipboard is on the other side; copy the file there and write its `@path`. Linux
needs `wl-clipboard` or `xclip`. The pictures of one prompt may have 11 MB together.

Not every model takes images. For a provider of the kind `openai_compatible` set
`supports_images` to `true` if yours does ([configuration](configuration.md)). If
a service refuses an image, a line says so, and the conversation goes on without it.

The daemon reads what `@` names. In a session on another host that is a file on
that host, not on your computer; copy an image there first, or attach it from the
clipboard.

### Copying

`/copy` puts the latest answer into the clipboard as the agent wrote it, in Markdown
and without the line breaks of the terminal. `/copy 2` takes the one before. If the
answer has blocks of code, a list asks whether you want all of it or one block.

On a desktop the system takes the text (on Linux with `wl-copy`, `xclip` or `xsel`).
Over SSH, or without these programs, HEALIX asks your terminal, which has to
support this (OSC 52). No terminal says whether it did, so the message is "sent to
the terminal" and not "copied". Up to about 75 KB can go this way. In tmux 3.2 or
newer it works unless `set-clipboard` is `off`; for older versions set it to `on`.
`/export` writes a file instead.

`/login` adds a model service or replaces its key without leaving the
conversation, `/model` switches between models.

### While the agent works

| You type | What happens |
| --- | --- |
| text and Enter | the agent reads it at its next step, or right after the answer it is writing, and goes on with both |
| `/queue TEXT` | runs after the current task |
| `/now TEXT` | stops the current task and runs this |
| `/branch TEXT` | runs in a copy of this conversation; you stay here |
| `/side TEXT` | runs in a new, empty session for the same directory; you stay here |
| Esc, Ctrl+C or `/cancel` | stops the current task |

### Keys

`?` in an empty input lists them.

| Key | What it does |
| --- | --- |
| Esc | interrupts the work; twice clears the input, as Ctrl+C does (↑ brings it back), or in an empty input goes back to an earlier prompt |
| Shift+Tab | what happens without a question |
| Ctrl+O | open or close activity details, or show the full pending approval |
| Ctrl+T | shows or hides the steps of the work |
| Ctrl+R | search earlier prompts ([privacy and retention](configuration.md#local-input-history)) |
| Ctrl+G | write the prompt in `$VISUAL` or `$EDITOR` |
| Ctrl+V, Alt+V | attach the picture that is in the clipboard |
| Alt+Enter, Ctrl+J, `\` and Enter | a new line |
| ↑ ↓ | the row above or below; from the first or last one, earlier prompts. A text that you leave for one of them is kept among them |
| Ctrl+D | leave |
| Ctrl+B, then S N P C O | another session, next, previous, new, dashboard |

A long text that you paste stands in the input as one word and is sent whole.
`/clear` starts an empty conversation in the same place; the one before stays in
`/resume`.

When the width of the terminal changes, the conversation is drawn again for the new
width. This clears the scrollback of the terminal, also what your shell showed before
`healix` was started. Of a very long conversation the last 5,000 rows are drawn. Ctrl+L
does the same when the screen was disturbed. To keep the scrollback, run
`healix config set ui.on_resize keep`. Older output then stays as the terminal breaks
it, and in some terminals rows of the old input remain.

Lists to choose from, such as those of `/resume`, `/model` and `healix init`, take the
whole screen until you choose or leave with Esc. Then the conversation is back as it was.
If an explanation above a list has no room, PgUp and PgDn page through it.

Shift+Enter is a new line only if the terminal tells it from Enter. Most do not
unless they are set up: let the key send Escape and Enter, in kitty for example
with `map shift+enter send_text all \x1b\r`. The keys in the table work everywhere.

A program that is running is not interrupted by text; the agent reads it when
the program ends. `healix config set execution.while_busy queue` makes Enter
wait for the end of the task instead. `/branch` leaves out a step that is still
unfinished. Both sessions work on the same files.

### Steps

For longer work the agent notes its steps. They stand above the input and change
while it works:

```text
  ✓ read the module
  ▸ change the parser
  · add tests
  … 3 more · 1/6 done
```

`✓` is done, `▸` is what the agent does now, `·` comes later, `✗` has failed, `‖`
waits for something and `–` was dropped. A long list is shortened around the
current step, more so in a low terminal. Ctrl+T hides and shows it.

When the work ends and nothing is open, the list goes and one line about it stays.
Steps that are still open stay, also when you open the session again or from
another computer; tell the agent to go on or to drop them. `/rewind` brings back the steps
as they were then. `/steps` shows all of them with their results.

These are notes of the agent about one piece of work. `/tasks` lists something else:
the prompts that the daemon runs or keeps waiting.

### Status line

Under the input stand the permission mode, the model, the git branch, how full the
context of the model is, and what waits or runs.

| Command | |
| --- | --- |
| `/statusline` | choose the items and, with ← and →, their order |
| `/statusline command PROGRAM` | add lines that a program writes, also one made for Claude Code |
| `/statusline off` | without the program |
| `/statusline default` | as it was at first |

More in [configuration](configuration.md#status-line).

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

Run `healix session list --search review --cwd . --limit 20` for the newest
20 matches in this directory. Search matches literal text in the name, ID
or title and ignores ASCII case. The directory must match the recorded
path. Use an absolute path on a remote host. Add `--running` to see work
in progress or waiting for input or approval. Use `--all` to include archived
sessions and subagents. Without a limit, all matching sessions are returned
as before in a single table or JSON array. Older daemons can only supply
their most recent 5,000 entries.

Automatic cleanup and `healix data prune` keep old sessions while work is
pending, interrupted or waiting for approval. They also keep sessions needed
by active schedules, dependencies and recovery. Once these reasons end, the
next cleanup can remove the session if its conversation and task activity are
older than `healix.storage.session_retention_days` (180 days by default).
You can still delete a session explicitly.

The model writes the title after the first answer and again after every five
prompts, from the latest five prompts and answers. A title that you chose
stays; an empty one is automatic again. `agent.auto_title` `false` keeps the
first prompt as the title, `model.tasks.title` names a smaller model.

### Models

Several providers and models can be registered (`models` of a provider).
`/model` shows them and you choose one for this conversation; Tab asks the
services for everything they offer. `/model openai/NAME` changes it directly,
`healix model select` the default for new sessions.

Use `healix model list` to check provider and model names. To send a small
request to one service, run `healix provider test NAME`. This may incur a
charge. Check the error below the table if a request fails. In Korean mode,
HEALIX explains the failure category in Korean and preserves the service
message after redaction. System and parser details can also be in their
original language. A rejected `config set` leaves the file unchanged.
Use `--json` for the existing English diagnostics in scripts.

HEALIX requests `medium` reasoning effort on recognized models. Set
`"effortLevel": "high"` in settings.json to change the default. The usual
levels are `low`, `medium`, `high` and `xhigh`. If the provider explicitly
rejects a level, HEALIX tries the next lower one for that request and shows
a notice. At `low` it stops. An unknown model gets no automatic effort
setting. For a compatible provider, set `supports_effort` to `true` in
that provider's configuration. Set it to `false` to omit effort entirely.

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

Your own messages are kept word for word as far as there is room, with the tasks
and changes. The agent can look up the original text of everything else, so you
can refer to it.

`/context` shows what takes the room of the model: the system prompt, instruction
files, skills, tools, the tools of each MCP server, the conversation, results of
tools and pictures, and from when the conversation is shortened by itself. The parts
are estimates; the last request is as the service counted it, if it does. Tools of
MCP servers take only their names until the model loads them.

Model services reuse what they have read before if a request begins the same
way. HEALIX keeps the beginning unchanged; `/context` and `healix usage` show how
much came from that cache. Shortening, another model and loading tools start it
anew. A server of your own has to report the number: vLLM does with
`--enable-prompt-tokens-details`. With several servers behind a router, let it choose
by session: `"headers": {"x-session-id": "{session}"}` of the provider sends the id.
A server with one place for a conversation (llama.cpp with `-np 1`, Ollama) loses it
to every other request; `agent.auto_title: false` avoids those for titles.

### When the model does not answer

HEALIX stops reading a stream when the service sends its final event. If the
server leaves the HTTP connection open after that, HEALIX keeps the answer
without waiting or retrying. For Chat Completions, usage can arrive between
`finish_reason` and `[DONE]`, so HEALIX reads through `[DONE]` or the end of
the HTTP body.

For Chat Completions, HEALIX discards tool calls if the response ends early,
is filtered or reaches the output limit.

After a lost connection, an overload or a rate limit the request is repeated up
to ten times, with pauses that double from half a second to a minute, or as long
as the service asks for. Each one is shown. `max_retries` of the provider changes
the number. If another model follows in `fallbackModel`, it is tried after two
short repeats. If the service asks for more than a minute, HEALIX does not wait:
the next model is tried, or the message says how long to wait. Wrong keys and
invalid requests are not repeated.

If the output limit cuts an answer short, HEALIX asks the model to continue
up to three times. If the answer still ends early or the model declines,
the task fails. Partial text stays in the conversation. Tasks depending on
that answer do not run. If the limit cut a tool call, the model is told which
one was not executed.

What the model wrote before you pressed Esc stays in the conversation, marked as
interrupted.

### When one prompt takes very long

A prompt ends after 200 steps, two million new tokens or an hour
(`agent.max_steps`, `max_turn_tokens`, `max_turn_secs`). Input from the cache of the
service does not count. Nothing is lost: write "continue" to go on. It also ends if
the model makes the same calls again and again and nothing changes.

When a reader such as `head` closes the pipe early, `healix daemon status`
and `healix run --stream` keep their own exit status. Closing the reader
does not cancel the task.

One request without a conversation, for scripts:

```sh
git diff | healix run "review this change"
healix --json run "list the failing tests" | jq -r .result
slow-report | healix run "sum this up" -
```

What is piped in goes after the prompt, marked as data that orders nothing.
If nothing at all has come after 3 seconds, the prompt goes without it and
standard error says so; a `-` at the end waits as long as it takes. Without a
prompt, the input is the prompt. More than 4 MiB is refused.

In a loop such as `while read -r f; do healix run "explain $f"; done < list` the list
stays with the loop. If a pipe feeds the loop, write `healix run "explain $f" < /dev/null`,
or the first `run` takes the rest of it.

`echo "go on" | healix --continue`, or `--resume NAME`, gives the prompt to that session.

`exec` is another name for `run`. Options of a new session, such as `-m`, `-C` and
`--permission`, can stand before or after `run`. An option that a command has no use
for is an error, and so is changing the permission or the directory of an
existing session with `run --session`. With `--json`, wrong use is JSON too:
`{"error": …, "code": 2}`.

Exit status: 0 done, 1 failed, 2 wrong use, 3 declined or needs approval,
4 cannot reach the daemon or host, 130 interrupted.

Without a terminal nobody can approve, so what needs approval is refused, and the model
is told that no person decided it. Allow what the work needs before: with a rule in
`permissions.allow`, with `"defaultMode": "auto"` there, or by [approval in advance](#approval-in-advance).

For the complete answer use `run`, `task show ID` or `task wait ID`. With `--json`
read `result`. In lists and raw task events, `result_truncated: true` marks a
preview. If an older daemon shortened the answer, update and restart the
daemon and run `healix task show ID` again. You do not need to repeat the work.

A model may say that everything is done when it is not. `healix run`, `task show`,
`task wait` and the notification at the end therefore name steps that are not finished and
requests that still wait for you. With `--json` these are `unfinished_steps` and
`open_approvals`. The state of the task stays `completed`.

If the model noted steps and no conversation is open with the session, it is told
before the end to compare the request with what is done, and to go on if something is
left ([ADR 74](../adr/0074-a-check-before-the-end.md)). It is told again only after
further changes, at most five times. This takes at least one more request to the model.
`run` prints the last answer to standard output and the earlier ones to standard error.

## With a daemon

Check `healix daemon status` for writer pressure and results waiting to
be saved. If an interrupted task needs verification, check its changes
before explicitly resuming. Do not submit the same prompt again while
its receipt is uncertain.

The browser's **System status** and `healix doctor` also show current
writer delays, the time since the last saved change and sampled WAL
checkpoint progress. An unavailable value may mean no write has happened
yet. A growing queue and an aging active write warrant checking other
programs using the database. Let a running backup finish before pruning.

If a task loses its session lease while waiting for approval, the prompt
is withdrawn. A stale answer cannot authorize the next attempt. Check
the task and its changes before resuming. Only answer a fresh request.

```sh
healix daemon start
healix service install           # instead: starts by itself and after a crash
```

The [service](../installation/README.md#as-a-service) uses systemd, launchd or
the Windows service manager.

From now on sessions belong to the daemon. Closing the terminal, or Ctrl+B d,
only detaches. `healix attach NAME` shows what happened meanwhile and goes on
live. `default_mode` and `auto_start_daemon` in `healix.execution` change when the daemon
is used. The startup list opens only for work on the local daemon.

```sh
healix session create api --cwd ~/src/api
healix run --session api --background "add tests for the parser"
healix task list
healix task submit -s api "update the changelog" --after TASK
healix attach api --readonly     # only watch, also what you switch to, until /control
healix session fork api          # try something else with the same history
healix session handoff api       # a fresh context with a structured record
```

When a prompt is refused, the terminal restores the draft and its attached
pictures. If you started typing something else, or the result is uncertain,
use ↑ in the prompt editor to recall it. Check the session and task ID
before repeating uncertain work. Pictures stay in the session's bounded
memory cache. The browser keeps a draft in its tab and checks the receipt
after reconnecting. Neither client automatically resends a lost prompt.
Close the program or reload the page and the in-memory draft is gone.

If `healix run` or `healix task submit` waits a second for the server to
save the task, it prints a lookup command on standard error. While a new
session is being prepared, the prompt has not yet been sent. After a lost
reply the CLI checks for the task without resending the prompt. If the
outcome is still unknown (exit 4), use `healix task show ID` on the same
host before trying again. A pending write may appear later. Ctrl+C during
submission requests cancellation once the task is confirmed. Ctrl+C again
leaves without that guarantee (exit 130).

For scripts, `healix run --json "hello"` writes one result object.
`--stream` alone writes one session event per line. With both flags, the last
line after those events is a single summary with `"kind":"run.result"` and
the fields of the JSON result. It has no event sequence number. Read diagnostics
from stderr and check the exit code even if you receive a completed event.
A disconnected or interrupted command may end without a summary.

If the model ends without text or tool calls, `run` exits 1 so a script
can detect the missing answer. HEALIX does not retry an empty answer.
If the model called tools and then ended without a final answer, the
task keeps its completed state and reports the missing answer separately.
Check the tool results before repeating any work. Both cases include
`"empty_answer": true` in the JSON result. A short reply such as “OK”
counts as an answer.

Use `healix task pause ID` to hold a queued task until `healix task resume ID`.
If it is already running, it pauses between steps. Use `healix task cancel ID`
to cancel it. Once a queued task is cancelled, an earlier queue scan cannot
start it.

When a turn reaches its step, token or time limit, check `healix task show ID`.
Use `healix task resume ID` or `/task resume ID` in chat to continue in the same
conversation. In the dashboard, select the task and choose **Pause or resume**.
Check the reason and confirm. After a task timeout or a tool repeated without progress, read
the warning first, then add `--reviewed-attempt N` with the displayed attempt
number if you still want to proceed. A new turn uses a fresh turn allowance.
It does not raise a session budget (`token_budget`). Failed attempts that the
service charged for use up that budget too. Review any change with an unknown result.
Only a task from a person can continue. If the session has moved on or the
deadline has passed, start a new request with the remaining work instead.
In standalone mode the command waits for the result. With a daemon, use
`healix task wait ID` after the daemon accepts the request.

`run` and `task wait` return a nonzero exit code at a limit. In JSON look for
`limit_kind` on a failed task. Scheduled runs stop without retry at a limit.
A failed dependent task must be started separately.

One client controls a session at a time. Others watch; `/control` asks for
control and `/release` gives it up.

If another writer delays usage recording, HEALIX holds the answer in memory
and briefly retries opening the transaction. Wait for the task status before
sending the prompt again. A long stall can still interrupt the task if the
daemon cannot confirm control of the session.

If the daemon stops during a change or before its result reaches the conversation,
the task stays `interrupted` with `requires_verification`. A tool can already have
changed files or a service even if it reported an error. Check `healix task show ID`
and inspect the affected system. Run `healix task resume ID` only if it is safe to
continue. A schedule will not retry an interrupted or cancelled task. Its next
scheduled time is unchanged.

A forced exit can leave a foreground command running. After the daemon
recovers the task, use `healix task show ID` on the same host. Check the
PID and masked command. To request a stop, use the command ID shown there
with `healix task stop-command ID COMMAND_ID`. This rechecks the process.
HEALIX never sends this request automatically. A request does not prove
termination. If the state is unknown or no command was recorded, inspect
the host directly. Windows normally closes the Job Object on exit.

New recordings identify the process even when a shell replaces itself
with another executable. Older records may show `unknown` after an
upgrade. HEALIX refuses to stop a process whose identity it cannot verify.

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

When adding a local prompt schedule, the default directory is where you run
`healix schedule add`. A relative `-C` resolves there. With `--session NAME`
the session's folder takes precedence over `-C`. A new local monitor with
`--on-event investigate` also starts new investigation sessions in the
directory where you added the monitor. Use `-C` to select a different
investigation directory. This does not relocate its checks.
With `--remote` the default is the remote account's home. Supply an absolute
remote path to select another directory for a prompt. Existing definitions
keep their directories.

Check the directory with `healix schedule list` or `healix schedule show NAME`.
A prompt may complete with denied actions. Check DENIED in the list or in
`healix schedule history NAME`. A denial alone never triggers a retry.
JSON includes `cwd` and `last_denied_count` for a schedule and `denied_count`
for each run. Older runs have no count. Stop an older daemon before upgrading
to schema 17 and start it again with the new executable.

Each scheduled prompt has its own session. Changing the working directory
starts a fresh session on the next run and leaves the earlier conversation
intact. Use `--session NAME` to continue a specific session instead.

A schedule or monitor that the agent makes in a conversation has no more rights than that
conversation: the same permission and tools at most, in the same workspace. If you change it yourself,
these limits end.

`--on-event` is `record`, `notify`, `incident` or `investigate`; the last one
starts an agent session on the incident. A problem that lasts is investigated again
only when it gets worse or after growing pauses, at most five times. P0 and P1 are
repeated until you run `healix incident ack ID`. More in [operations](../operations/README.md).

For `--on-event notify` without remediation, `notified` means the daemon
has processed the event and saved any messages for matching channels.
Delivery happens separately. If saving fails, the event stays `pending`.
The daemon checks pending events in batches at startup and again while
running. Each failed event gets another turn after the other events.
If a schedule cannot be read at startup, its run is interrupted. Check its
definition before starting it again. Other schedules continue. A scheduled
attempt waits until the daemon can save its number.

### Hooks

Programs of yours, or addresses, can hear when an approval waits, when work in the
background ends or a monitor finds something, and one can answer approvals for you.
`/hooks` lists them. If the project you work in brings hooks along, they do not run
before you have seen them with `/hooks` and said `/hooks allow`; after a change you
are asked again, and what has not changed goes on. Without your yes work goes on without them, but calls that an allowed
hook looked at ask you once it has changed. A hook before calls (`PreToolUse`) that ends
with anything but 0 forbids the call; in Claude Code only 2 does. See
[hooks](configuration.md#hooks).

## Looking at changes and taking them back

| | |
| --- | --- |
| `/diff` | what the agent changed in files, compared with before |
| `/undo` | takes back the file changes of the latest prompt that made any; again for the one before |
| `/redo` | does again what was undone |
| `/rewind` | goes back to an earlier prompt; the same as Esc twice in an empty input |
| `!git status` | runs a command yourself. The agent sees its output. |
| `/export talk.md` | writes the conversation to a new file |

`/undo` knows what the agent did with its file tools, and what it did with `rm` or `cp`
without asking. What other programs did to files
that it started is not covered; use git for that. If one of the files was also
changed in another way, by a command such as a formatter or by a person, nothing
is undone at first: you see which files, and can say that these changes go too.
`/redo` brings them back. From outside: `healix session changes`, `undo` (with
`--force` to agree beforehand) and `redo`. A command after `!` is not asked about, because you typed it,
but what the policy forbids stays forbidden.

### Going back to an earlier prompt

Press Esc twice in an empty input while nothing runs, or type `/rewind`. Choose a
prompt, then what goes back to just before it: the conversation, the files, or
both. The text of the prompt stands in the input again, to change and send.

The model no longer sees what came after. It is told which files are still changed
and which commands ran. Files go back as with `/undo`: only what the agent did
with its file tools, after a question if one of them was changed in another way
since, and nothing at all while a subagent still works. **What commands did is not taken back.** `/redo`
brings the files back, one prompt at a time; the conversation cannot go forward
again. Files are only offered if some have changed and all changes since are kept.

If the program ends in the middle, the files are put back to what they were. Where
that is not possible, for example because a disk is not connected, the session
starts no work until it is. `/undo`, or `healix session undo NAME --leave-files`,
then lets you leave the files as they are.

## Your own commands

A Markdown file is a command: `commands/fix.md` next to the settings is `/fix`
everywhere, in `.healix/commands/` or `.claude/commands/` it belongs to a
project. `git/tidy.md` is `/git:tidy`.

```markdown
---
description: Fix an issue
argument-hint: NUMBER
---
Read issue $1 and correct what it describes. Also: $ARGUMENTS
```

`$ARGUMENTS` is all that follows the name, `$1` to `$9` are single words. Such a
command is a prompt and gives no permissions. `/commands` lists them with where
they come from. Skills are commands as well. `/init` lets the agent write
`AGENTS.md`, `/review` looks for mistakes in changes. `@` attaches
a file to a prompt.

## Instructions for a project

`AGENTS.md` and `CLAUDE.md` tell the agent how to work in a project. They are read from
the root of the repository down to the directory you work in. Those of
directories further down are added when the agent first reads or changes a file
there. `CLAUDE.local.md` beside them is for notes of your own; keep it out of the
repository. `AGENTS.md` beside your settings holds for all projects.

A file takes in others with `@docs/style.md`, relative to itself, or `@~/notes.md`. That
works up to four files deep, and not in code. A project cannot bring in files from outside
this way: you are told in the conversation, and `/memory allow FILE` or
`/memory deny FILE` decides for this project. What your
[policy](configuration.md#policy) does not permit to read is never taken in, nor are files in the project that belong to
an account other than yours, root or the owner of the directory you work in.

`/memory` lists what was read, and what was not and why; so do `/context` and
`healix memory files`.

## Your own subagents

A Markdown file in `.claude/agents` or `.healix/agents` of a project, or in `agents`
beside your settings, describes a subagent, in the format of Claude Code:

```markdown
---
name: reviewer
description: Reviews changes for mistakes. Use it after larger changes.
tools: Read, Grep, Glob
---
You review changes. Name each mistake with its file and line.
```

The agent starts it when the description fits, or when you ask for it by name.
`/agents definitions` or `healix agent definitions` lists them with everything that does not work
here as it is written. [All fields](configuration.md#subagents)

The agent hears the result of a subagent when it has finished, or with your next
prompt. It is treated as data, not as instructions.

For work that must not change anything, such as a review, the agent can start a subagent
that only reads. It and those that it starts then cannot change files or systems, whatever the task
says, also after a restart. Nobody can raise its permission later. As with any `read_only` session it
can still leave notes: a memory, a message to you, an incident, or a monitor that only looks.

`healix agent list` shows the subagents. `healix agent show ID` and `healix agent cancel ID` take the
whole ID or the end of it, at least four characters. If several end so, none is chosen.

## How files are changed

A file keeps its encoding (UTF-8, UTF-16, CP949 …), byte order mark, line ends and
permissions. New files are UTF-8. If a file cannot be read without loss, or the new text does not fit
into its encoding, HEALIX refuses and says why. Where a file has two kinds of line ends, `edit` leaves
the other lines alone, and a file that is written as a whole gets the kind that most lines had.

Secrets in files are shown to the model as `[REDACTED]`. A change that would write this
mark in place of the secret is refused. A long file is read in parts, and one that was seen only
in part cannot be replaced as a whole.

HEALIX masks values assigned to names such as `API_TOKEN`, `botToken`,
`CREDENTIALS`, `SERVICE_KEY`, `PASSPHRASE`, `DB_PASS`, `TOKEN_GITHUB`,
`STRIPE_KEY` and `ENCRYPTION_KEY`. For other uppercase names ending in
`_KEY`, it also looks for long values containing both letters and digits or
a mix of uppercase and lowercase letters. This can miss short keys.
Names such as `PRIMARY_KEY`, `FOREIGN_KEY`, `SORT_KEY` and `PUBLIC_KEY`
do not trigger masking by themselves.
Keep secrets outside the workspace. Rotate any credentials exposed in earlier
sessions. Updating does not rewrite conversations, backups or exports.

## Skills, MCP, other agents, memory

[Skills](skills.md) are instructions in Markdown that the agent loads when they
fit.

MCP servers give the agent more tools:

```sh
healix mcp add files -- npx -y some-server --root .
healix mcp add tickets https://tickets.example/mcp --token env:TICKETS_TOKEN
healix mcp test tickets          # its tools
healix mcp list
healix mcp remove files
```

They are used from the next prompt. `--scope project` writes to `.mcp.json` of
the directory instead, the format of Claude Code. In it `${NAME}` stands for a
variable. A server that a project brings along is not started before you have
said yes to it: you are told in the conversation, `/mcp show NAME` shows the
entry and `/mcp approve NAME` or `healix mcp approve NAME` allows it. When the
entry changes, you are asked again. Approving means that its program runs with
your rights, so look at what it starts. `/mcp deny NAME` also stops one that runs.

Discovery runs in the background. Check `/mcp` or `healix mcp list` for
connecting, connected, failed or login required. To use OAuth, register a
user HTTP endpoint without a token or custom headers. Start the local daemon,
choose an existing session and run:

```sh
healix mcp add issues https://issues.example/mcp
healix mcp login issues --session mywork
healix mcp logout issues
```

Omit `--session` to be asked. Use `--client-id ID` for a registered public
client with redirect URI `http://127.0.0.1:8493/callback`. Otherwise the server
must allow dynamic registration. Open the displayed address in a trusted
browser. Paste the complete resulting address into the terminal within five
minutes, even if the browser reports that the local page is unavailable.
The daemon keeps one login per server, for that session only, until replaced,
logged out or restarted, or until the session is stopped, archived or deleted.
Other sessions see the names of the tools meanwhile but cannot use them.
Revoke it separately at the provider. Use HTTPS
except on loopback. Proxies and redirects are disabled for OAuth traffic. A
server on the internet cannot send the login to private addresses or to this
machine.

If a server with a token or headers refuses them, `healix mcp list` says so.
It is tried again later, and at once with `healix mcp test NAME`.

Agents elsewhere that speak the Agent2Agent protocol can be given work:

```sh
healix a2a add translator https://agents.example --token env:TRANSLATOR_TOKEN
healix a2a show translator       # what it says it can do
healix a2a send translator "Translate: good morning"
```

The agent then does so itself when it fits. It asks before each message, as long
as the agent's `risk` is R3. A message leaves this machine: it goes to whoever
runs that agent. HEALIX is not an A2A agent for others, and streaming and gRPC
are not supported.

Tools of MCP servers count as R3 until you classify them, and reading their
[resources](configuration.md#mcpname) too:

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

## Searching the web

The agent can read a page whose address it knows. To search, it needs a service that you
choose: a [SearXNG](https://docs.searxng.org) server of your own, which needs no key, or an
account with [Brave Search](https://brave.com/search/api/) or [Tavily](https://tavily.com).

```sh
healix config set search '{"kind": "searxng", "base_url": "http://localhost:8888"}'
healix config set search '{"kind": "tavily", "api_key": "env:TAVILY_API_KEY"}'
healix daemon restart            # if one is running
healix doctor --online           # tries it with one search
```

Now ask for something that has to be looked up. The agent gets title, address and an excerpt
of the results and then reads the pages that it needs. It searches without asking, also
read-only and while planning, and **the query goes to that service**. To be asked each time,
add `"WebSearch"` to `ask` under `permissions`, or to `deny` to forbid it. All keys are in the
[configuration](configuration.md#search).

## Shell completion

The installers set it up. Otherwise:
`healix completions bash > ~/.local/share/bash-completion/completions/healix`

### Individual advance approvals

Select a row and press Ctrl+G to see proposals and current grants on that
host. Select one item, review its command and scope, then confirm approval,
refusal or withdrawal. The default does nothing. Reopen after a connection
or list change. A yes counts only after you have paged to the end of the text (PgDn). What
a subagent or a schedule asked for can only be refused here; approve it in the
conversation with `/grants`. Older daemons may require chat for decisions.

After you approve the exact same supported Cargo command three times in
local chat, you may see a suggested rule. Ignore it to decline. Only typing
the displayed command saves it to the user settings.json. This authorizes
project code across workspaces after restart. Review permissions.allow to
remove the rule. The [audit](../development/command-audit.md) lists prompts.

### Browser sessions

To share sessions, start the daemon before opening terminals and the
browser in the same HEALIX home. The session filter covers live work in
every directory on that server, including older sessions outside recent
history. Search by name, folder or ID. **View** opens a session without
claiming control. Running subagents appear with the parent conversation.
A standalone server only knows its own live work. Old daemons can only
show recent sessions.

The browser searches the history on the daemon as you type. **Show more**
loads the next page. A plus after the count means more history is available.
Live sessions remain searchable independently of the history limit.
Older daemons may only match the folder name for live sessions.

When the connection drops, leave the page open. It retries with a delay
of up to 30 seconds. Choose **Reconnect now** to try sooner. A sleeping
browser may pause timers. Returning to the page or regaining a network
connection can wake a retry. Unsent text and images stay in this page's
memory. If the daemon restarts, keep this page open and sign in again
with a fresh code. On the same server with the same role, tabs, layout
and unsent text return in viewing mode. Images and pending decisions
are not carried across sign-in. Explicit sign-out, a different server
or reloading the login page discards this in-memory recovery.

Choose **Manage session** beside a session to rename, archive or delete it.
Review the name and ID before confirming deletion. Resolve drafts and
unpin first. The daemon checks whether each operation is allowed. A blank
name at creation uses the generated name. Correct errors in the same dialog.

Middle-click an unpinned tab to close it. Focus moves right, then left if
there is no next tab. In an empty editor, Up recalls the last acknowledged
prompt from that pane. Language and theme survive a refresh of this page.
Plain HTTPS links use the same checks as formatted links. Short JavaScript,
TypeScript, Rust and JSON blocks have lightweight syntax highlighting.

In a file approval, scroll the proposed changes above the fixed actions.
Expand the arguments to check the raw request. A message explains any
remaining wait, host confirmation or need to use the terminal.

Choose the host at the bottom of the sidebar for **System status**. Review
disk space, pending results and their age. Use **View sessions needing
recovery** to narrow the list. **Show more** checks another page of
history. Older servers may leave some counters unavailable.

If a tab fails to connect, select the session again or use **Reconnect this
tab**. A reconnect keeps the draft and your place in the conversation while
the page stays open. Choose **Show earlier messages** to read an older page.
Beyond the recent window these are saved messages and final tool results,
subject to retention. **Latest messages** returns to the live conversation.
If a submission takes a while, wait for the server response. If storage is
busy, check the session before sending again. A reconnect never replays
an unanswered prompt or approval.

Run `healix web` and enter the code printed in your terminal. On a headless
machine use `--no-open` and open the address through a secure connection.
The browser shows sessions of this server. Choose **New session** or select
a session. **Take control** needs confirmation when a terminal controls the
session. Use Enter to send or Shift+Enter for a new line.

In an idle chat you control, select the model or approval mode below the
prompt. Choose a value and press **Apply**. A change affects this session
only and ends temporary auto-approval. The model picker lists configured
models without contacting providers. You can also use `/model` or choose
**Approval mode** from `/permissions`, alongside recent decisions.
**Auto-approve** opens a separate scope review. The server still enforces
its policy. If control or settings change, reopen the picker. Older daemons
without the guarded update feature display the values but cannot change
them from the browser.

During work, the selector follows the server's `healix.execution.while_busy`.
Join the current task at its next step or queue a separate task. You can also
confirm an interruption before queuing, or run in a copy in a new tab. The
copy shares files and omits unfinished steps. If disconnected between actions,
check whether the first action took effect before sending again. Older servers
default to joining when supported and otherwise queue. They cannot target an
interruption or copy from this selector.

Review the full command before approving once.
**Approve once** and **Accept plan** can be clicked half a second after the
request appeared. Characters that cannot be seen are shown as `\u{…}`.
A request with a very long diff can only be approved in the terminal.
For higher risks type the host name. Use **Changes** to inspect file diffs.
If disconnected, check the latest result after reconnecting before submitting
anything again. The browser keeps the draft until the server acknowledges
it. Switching tabs keeps the draft. Closing the tab or reloading loses it.
Drafts are never resent automatically. Sign out on shared machines.
A login belongs to one tab and survives a reload. A new tab asks for a new
code. Signing in there replaces the login of the first tab, which asks for a code
when it is reloaded or reconnects.

#### Tabs, commands and files

Select sessions in the sidebar to open up to eight tabs on this page. Each
keeps its own input, scroll position and decisions. A background tab can
still hold control. Use **Release control** to let another client take over.
Closing a tab detaches it. Work continues and the session stays on the server.

Choose the right or bottom split in the tab bar. With one session, pick
another from the sidebar. With several, choose the pane to replace, then
select a tab. Click a visible session to focus it. Drag the divider or use
its arrow keys. Double-click or press Enter on it to reset. Collapse keeps
all tabs. A small screen shows one pane until the layout fits again.

Drag a tab label along the strip to reorder it. Hold first on a touch
screen. Drop on a pane edge to split there, or in its center to replace
or swap sessions. Escape cancels. Right-click a tab or press Shift+F10
to choose a target and a direction, or move the tab earlier or later.
Each divider, including the sidebar and the wide activity panel, moves
independently. Use Home and End for its limits.

With three or more tabs and enough room, choose the grid for up to four
sessions. With three, the bottom pane spans both columns. Pin the focused
tab to hide its close button until you unpin it. The grid prefers pinned
tabs when filling free slots. Your layout survives a reconnect. By default
it disappears on reload or sign-out.

Star a session to find it in **Favorites**. Filter the loaded list by
project, recent visits, unread activity or task outcome. Page or search
for older sessions. Older daemons may omit outcomes. **Tab options** →
**Close finished tabs** closes completed sessions in the browser only.
It leaves pins, drafts, pending requests and running work alone.

With **Restore tabs on reload**, the current browser tab remembers IDs,
favorites, pins and split positions in session storage. Restored sessions
must still be listed by the same server. They open read-only. Take control
explicitly to send input. Clearing the option or signing out removes this
layout. Drafts and images do not survive a reload.

Open **Full screen** on a code block, patch, approval command or job output.
Expand long code blocks before copying. Long file patches offer **Show more
changes**. If an approval diff is incomplete, decide in the terminal.
Closing the viewer restarts the short approval delay. Activity shows timers,
exit codes and the age of the last observed command output when available.

Use **Session activity** (Alt+J) to find pending requests and running work.
Choose a session to inspect it. Approvals still require control and a decision
in that session. Alt+K opens the session picker. Ctrl+O opens activity for
the current chat beside the conversation on wide panes or below it on phones.
**Enable alerts** requests browser notifications for open sessions while
the page is hidden. Only the event type appears. Enable them again after
reloading or signing out. The tab title omits names and message text.

Alt+G searches loaded messages in the current pane. Enter and Shift+Enter
move between matches. Alt+Enter focuses a result and Escape closes search.

If the server supports images, attach, paste or drop one PNG, JPEG or WebP
(up to 3.75 MB) in an idle chat. Tap the preview to enlarge it, replace it or remove it.
Send with a text prompt. The original file may include location metadata.
There is no automatic send or retry.

Open **Changes** in a pane to compare files with their contents before the
session edited them. Expand a filename to see its patch. Check warnings
about later edits. **Git status** requests the working tree's status on
demand, including other sessions' changes, up to 200 entries. The patches
show session edits, not a comparison against HEAD. Older servers may omit
the Git button. A non-repository or blocked Git command shows no status.

Type `/` at the beginning of a prompt. Use arrows and Tab or Enter to fill,
then Enter to run. Escape closes suggestions. The **/** button also offers
views in read-only mode. Try `/help`, `/status`, `/context`, `/changes`,
`/mcp` or `/sessions`. Use `/new` to open the creation form. Check the task
before confirming `/stop`. Review the source and expanded prompt of a custom
command before sending. An unknown command stays in the editor until you
change it or choose **Send as text**. Terminal shell commands stay in the terminal.

Type `@src/` to find names in the server workspace. Choose a directory to
keep searching. A path with spaces becomes `@"sample guide.md"`. Selecting
a suggestion inserts a name. On submission the agent considers up to ten
references and checks its read policy. Older servers may lack suggestions.

Use `healix web --no-open --port 0 --json` to start a temporary listener.
Keep its output private. Without a daemon, closing this process stops its
work. Use `--read-only` to request observer access. The default address is
127.0.0.1:4371. Supply absolute paths with `--tls-cert` and `--tls-key` for TLS.
With a daemon that already runs, name the key in its settings (`web.tls_key`): only then does its sandbox close the file.

Set `{"healix":{"web":{"enabled":true,"host":"127.0.0.1","port":4371}}}`
in personal settings to start with the daemon. Check `healix web status`,
`healix daemon status` or `healix doctor`. Get a two-minute code with
`healix web login` and end all web sessions with `healix web revoke`.
Use `allowed_hosts` for exact external authorities including nonstandard
ports, and `trusted_proxies` for peer IP addresses. Require the proxy to
overwrite X-Forwarded-Host and X-Forwarded-Proto and serve HTTPS. A bind
outside loopback requires TLS. Remove the web setting before downgrading.

## TypeScript SDK

Use Node 22 or later and the native HEALIX executable. Once your release
includes the SDK, install it with `npm install @shuhimer/healix-sdk`.
On Windows set `executable` to the actual `healix.exe` path. A path with
spaces is one argument. No shell is involved.

```js
import { createHealix } from "@shuhimer/healix-sdk";
const client = await createHealix({mode:"daemon"});
try {
  const session = await client.sessions.create({cwd:process.cwd(),permission:"read_only"});
  for await (const event of session.run("Review this project.")) {
    if (event.type === "text") process.stdout.write(event.text);
    if (event.type === "approval") await event.deny();
    if (event.type === "question") await event.answer("");
    if (event.type === "plan") await event.answer("no");
  }
} finally { await client.close(); }
```

Daemon mode needs a running daemon. Omitting `mode` starts a standalone
child server which stops when you close the client. Call
`client.sessions.list()` to see existing sessions and
`client.sessions.resume(id)` to join one. Check `session.readOnly` before
sending input. Another controller keeps control. `session.interrupt()`
requests a stop. Read retained events after a saved number with
`session.events(seq)`. A live subscription retries the same daemon up to three
times between delivered events. It never repeats prompts or decisions. A lost reply can mean that the task already started.
Check `session.tasks()` before sending anything else.

For images, model selection, single approvals and an MCP tool, see the
[SDK guide and examples](../../sdk/README.md).

## Approve a development task once

For a trusted project, start `healix --auto-approve` in a terminal, enter
`/permissions auto-approve` in an idle chat you control or choose Auto-approve
in the web pane. In a chat, `/permissions` also offers the review under
the input. Press Enter on the suggestion to open it. This route lets
you keep asking before edits outside the scope. Check the host, session and path. Cancel is selected first.
The default covers ordinary source edits for the next foreground task. In the
terminal use **t** for 30 or 60 minutes, **c** for Cargo, **n** for npm and
**r** to refuse remaining requests. Select the confirmation and press Enter.
A refusal can leave the task incomplete. Without that option you can still
review other requests as usual.

Command choices require the corresponding manifest, executable and a
compatible restrictive sandbox with networking off. They cover only structured
`cargo check`, `cargo build`, `cargo test`, `cargo clippy`, `npm test` and
`npm run build` calls without extra options. These can run arbitrary project
code. Use a disposable checkout. If isolation is unavailable, file edits can
still be selected. This feature gives no extra approval to pushes, publishing,
shell strings, settings, hidden paths, MCP or hooks. Normal rules still apply.

Use `/permissions` in chat or the web to check whether the scope is waiting
for foreground work or applies now. Dashboard session details show the
selected commands, time and refusal setting. Refresh the view to check again.
Even after revocation, the command shows up to 20 recent uses and refusals
for this session from the host’s last 4,096 audit entries, newest first in UTC.
An allowed operation can still fail. Other permission rules and manual
decisions have separate records. No command arguments or paths appear
in this history. Older servers may show only the current scope in chat.

Check the badge and `/permissions`. Use `/permissions normal` or the web
off button to revoke. Disconnect, loss of control, planning, emergency pause
and restart also end the scope. Interrupt running work separately. Never
assume that changing a permission reverses a write. Background tasks and
subagents get no new permission.

## Choose reasoning effort

Start with `healix --effort high`, choose a level with `/effort` in chat,
or type `/effort xhigh`. The browser offers the same session setting
beside the model. Use `/effort default` to clear it. Changes apply to the
next turn and survive a daemon restart. Changing a setting can revoke
temporary approval, so review its scope again if needed.

For one task only, use `healix run --session work --effort low "Summarize the tests"`.
Available preferences are low, medium, high and xhigh. A supported model
defaults to medium unless configured otherwise. Higher effort can take
longer and cost more. Unsupported models ignore the preference. An explicit
value rejection can lower effort on that request without changing this session.

### Streaming, history and interrupted requests

The first answer fragment is sent immediately. A slow local prompt history
write no longer holds up submission. If recall fails, check the task before
sending anything again. Leaving chat waits for pending history writes.
For long commands the final preview includes the ends of both output streams.
Interrupting an approval closes the cancelled question and preserves a draft.

Signed and encrypted reasoning blocks stay in live memory. After restart
the conversation can resume without those blocks, subject to the provider's
requirements. Cache reuse may differ. Older transcripts and backups are not
rewritten. Keep them private.

### Inspect work while it runs

Press Ctrl+O or enter `/activity [TASK]`. Tab switches categories, Up and
Down select, Enter folds, Page Up and Page Down scroll and End follows
the tail. Use / to filter the retained items. Escape or Ctrl+O restores
your draft. During approval Ctrl+O shows the full request instead.
Use `/jobs` for commands, `/logs TASK` for logged events, `/agents` for
child activity and `/agents definitions` for available roles.
In a browser use the activity panel. Live previews can have gaps.
Only explicitly supported public summaries can appear. A waiting model
may provide no thinking signal or duration.

![Filtering activity to a public summary in the browser](../images/web/activity.png)

For a controllable running item press x and confirm with y. This does
not interrupt the whole session. Existing background processes are
inspectable. When **b** is offered, move a running command to the background without restarting it.
On supported approvals you can decline once, stop after declining,
or explain the refusal and continue. An explanation grants no permission.

The chat shows elapsed time for live children even when the parent has
finished. A clipped preview without a reliable line count says that output
was omitted. Styled replies show italics and display link destinations
beside their labels. Fenced code and monochrome output keep the source.

Use `/theme light`, `/theme dark`, `/theme mono` or `/theme auto`.
The title includes the last workspace folder name. Use `/title off` to keep your terminal title. Restore it with `/title on`.
The interface now follows the system locale. Set `healix.language.interface`
to `en` or `ko` to keep a particular language. This does not change the
language requested from the model.

### Prepare the next approval shortcut

In an idle terminal you control, switch to **accepts edits** and enter
`/permissions shortcut`. Press **d** to select available isolated checks or
**f** to also refuse requests outside that scope. Adjust with **c**, **n** or
**r**. Check the exact list and select Prepare. Nothing is enabled until
Shift+Tab. Use it once within two minutes of the preview and before any other
task. An old daemon cannot prepare this shortcut. Use `/permissions normal`
to cancel. Accept edits stays on until you change it.

The web review and `/permissions auto-approve` offer the same presets for
immediate confirmation. Presets reset duration to one task. Files alone
remain the default. If checks are unavailable, refusing other prompts may
leave tests undone. Check the task outcome before relying on it.

### Follow child work and move a command

Open Ctrl+O or the browser activity panel. Expand a child to follow recent
output. The live preview can omit older text and disappears on completion.
Use the final result to check success. Older servers may show status only.

For a running command that offers it, press **b** or choose **Move to
background**. Use `/jobs` to check the same execution and **x**, then **y**,
to stop a supported job. Moving does not restart it or extend its deadline.
A running job can still change files. Check completion before starting work
that depends on it. Jobs end with the server. A child command, pending
decision, temporary approval or command with explicit input can prevent a move.

To display typed public summaries returned by OpenRouter Chat, set
`openrouter_summaries` to true in its provider configuration. It defaults to
false and applies only to `https://openrouter.ai/api/v1`. The provider may
omit summaries. The setting does not request private reasoning.

### Terminal job control, code and request overhead

In an interactive Unix shell, Ctrl+Z suspends the foreground client of a
local daemon, including the npm launcher. Use `jobs` to check and `fg` to return.
A session leader such as a login shell cannot suspend itself. Work on the server can continue. Finish
pending decisions first. Temporary approval ends on suspension. The draft
and the activity view stay in memory. Standalone mode and Windows do not
offer this operation.

In color themes, completed fenced lines in Rust, JavaScript, TypeScript,
Python, shell and JSON have lexical hints. These are not full parsers.
Lines above 4 KiB stay plain. Use `/theme mono` to turn colors off.

The optional provider key `openrouter_session_affinity` defaults to false.
For an OpenAI-compatible provider at `https://openrouter.ai/api/v1`, enabling
it can route repeated requests with a temporary random alias. Explicit
session headers and cache keys take precedence. This shares a link between
requests with the provider. It does not guarantee lower cost or latency.
See [local comparisons](../development/interactive-workload.md).

### A conversation needs recovery

If the daemon cannot read a conversation during recovery, it holds that
session and interrupts its work. Other sessions stay available. Run
`healix session check NAME`. Preserve the original, restore the matching
transcript as described in [Operations](../operations/README.md), then use
`healix session recover NAME` to recheck and release it. Check external
effects before using `healix task resume ID`. A release never resends a prompt.

### Checking a delayed change

If storage is busy and a change did not start, wait for the writer to
finish. For an uncertain reply, use `healix task receipt REQUEST_ID`
on the same host. Only a recorded successful request exits zero.
Use `healix task show TASK_ID` for the task itself. In the SDK, keep
`HealixError.requestId` and call `client.requestStatus(id)` when the
server advertises `request.status`. Check the session before resending
anything. A browser draft can still correspond to work in progress.

A backup waits briefly for active conversation cleanup. If it still
reports busy, let cleanup finish before starting another backup.
