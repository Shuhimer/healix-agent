# Configuration

One file, `settings.json`; `healix config path` prints where. It has the format
of [Claude Code's settings](https://code.claude.com/docs/en/settings), so what
you have there can be used here. What only HEALIX knows is under one key,
`healix`. Everything has a default.

```json
{
  "model": "claude/your-model",
  "permissions": {
    "defaultMode": "default",
    "allow": ["Bash(npm run *)"],
    "deny": ["Read(./.env)"]
  },
  "healix": {
    "providers": {
      "claude": { "kind": "anthropic", "api_key": "sk-ant-your-key" }
    }
  }
}
```

A longer example is [examples/settings.json](../../examples/settings.json).

| Command | |
| --- | --- |
| `healix config import` | takes over settings of [other coding agents](#coming-from-another-coding-agent), and lists what it left out |
| `healix config validate` | finds mistakes, and names keys that have no effect |
| `healix config set KEY VALUE` | changes one value; `null` removes it. `policy.profile` is short for `healix.policy.profile` |
| `healix config show` | prints what is in effect |

`api_key` of a provider is the key itself. The file is readable only by you, the
key is hidden wherever settings, logs or output are shown, and the agent may not
read the file. If you share the file or keep it in a repository, write where the
key is instead: `env:NAME`, `file:/path` or `command:program args`. Other secrets
(tokens of MCP servers and notifications) are always written that way.

The daemon reads the file when it starts; use `healix daemon restart` after a
change. Running work continues.

## Keys shared with Claude Code

| Key | Meaning here |
| --- | --- |
| `model`, `fallbackModel` | `provider/model`, or only the model's name if there is one provider. Short names such as `opus` are not known. |
| `effortLevel` | Preferred reasoning effort for supported models. Defaults to `medium`. A provider-specific effort in `extra_body` takes precedence. |
| `apiKeyHelper` | a program that prints the key, for `anthropic` providers without `api_key`; run without a shell |
| `language` | language of the answers |
| `env` | variables for the programs that the agent starts. Names that look like credentials are ignored, see below. |
| `defaultShell` | shell for commands |
| `cleanupPeriodDays` | days to keep sessions |
| `permissions` | see below; also `additionalDirectories` with absolute paths |
| `hooks`, `disableAllHooks` | see below |
| `statusLine` | see [status line](#status-line) |
| `sandbox` | see [sandbox](#sandbox) |
| `minimumVersion`, `autoUpdatesChannel` | see [updates](../installation/README.md#updates) |

Other keys are accepted, have no effect and are named by `config validate` and
`doctor`.

### Permission modes

| `defaultMode` | HEALIX profile |
| --- | --- |
| `default` | `interactive`: asks before changes |
| `acceptEdits` | the same, but edits in the workspace do not ask |
| `plan` | new conversations begin with [planning](README.md): nothing is changed until you agree to a plan. After that `healix.policy.profile` applies, if `healix.policy.plan` is `true`; without that key it is `read_only`, so that a yes changes nothing. |
| `auto` | `autonomous`: bounded changes in the workspace run, more asks. It also removes files that it made itself and that nobody changed since; `/undo` brings them back. On Windows only [some forms](../adr/0078-making-and-removing-files-on-windows.md) of these commands do not ask. |
| `bypassPermissions` | like `auto`. What is risky still asks; nothing switches that off. |
| `dontAsk` | what would ask is refused |

For a session that never changes anything, set `healix.policy.profile` to `read_only`
and leave `defaultMode` out. Up to 0.1.3 `plan` meant that, whatever the profile was. A
file from then still permits no changes. To have plans carried out, say so:

```json
{"permissions": {"defaultMode": "plan"}, "healix": {"policy": {"plan": true}}}
```

`healix init --policy plan` and `healix config import` do that. `healix doctor` and
`healix config validate` say when the key is missing. HEALIX 0.1.3 does not know it and
refuses such a file with its name; remove the key before you go back to that version.

With `acceptEdits` the profile `interactive` edits without asking, so it permits more than
`supervised`.

### Permission rules

`deny` is looked at first, then `ask`, then `allow`.

| Rule | Covers |
| --- | --- |
| `Bash(git log *)` | commands, however they are started. `*` stands for any text. |
| `Read(./.env)`, `Edit(docs/**)` | files; `Edit` covers all tools that write. Patterns work as in `.gitignore`: `//etc/x` is absolute, `~/x` in the home directory, `/x` next to the settings file, `x` in the workspace. |
| `WebFetch(domain:example.com)` | web pages, after redirects too |
| `WebSearch` | searching the web. `WebSearch(domain:…)` means the host of the search service. What forbids `WebFetch` for that host forbids the search, too. |
| `mcp__server`, `mcp__server__tool` | tools of MCP servers. In `deny` and `ask`, `mcp__server` and `mcp__server__*` also cover reading its resources. |
| `mcp_read_resource(server)`, `mcp_list_resources(server)` | reading resources of an MCP server, and listing them |
| `Agent(role)`, `Skill(name)` | subagents and skills |
| `http_request` | any other tool by its own name |

Differences that make it stricter:

- `allow` ends at risk class R3. What destroys data or changes a system (R4)
  asks every time, and what is forbidden stays forbidden. Classify a command of
  your own in `healix.policy.commands` if you disagree.
- Every command of a script has to be allowed or only read. With `auto`, what that mode permits anyway needs
  no rule if it stands before the other commands. A script that
  cannot be taken apart, for example one with `$(...)` or a redirection into a
  file, asks.
- A rule that allows commands counts only in the workspace and in `write_paths`
  (`additionalDirectories`). Elsewhere, by `cwd` or after `cd`, the command asks. `deny` and `ask` count everywhere.
  A broad rule such as `Bash(npm *)` still permits options like `--prefix` that lead elsewhere.
- An `ask` rule asks every time.
- A command that reads a file whose name is not known beforehand (`cat $FILE`), or everything below a directory
  with closed files, asks in spite of a rule. For `xargs`, the rule has to end with `*`, because more words follow.

What only reads runs without a rule and without a question. Programs that can also write or start
something, such as `sort`, `find`, `sed`, `git` or `curl`, do so only with options that are known to
be harmless. All words have to be certain: write `"$HOME/x"` in quotes, and patterns for a program in quotes as well
(`find . -name '*.rs'`). A pattern such as `*.x` asks if a file has a name that begins with `-`: write `./*.x` then. If a command asks
although it only reads, allow it with a rule. `curl -L` asks, because a redirect can lead anywhere, and
`curl` does not check to which address a name belongs; `web_fetch` does both without a question. What a monitor of the agent runs or opens needs the same permission as the command or
address itself; a rule for `monitor_create` alone is not enough.

`deny` and `ask` also find commands inside others (`sudo`, `env`, `bash -c`),
and files that a command names. That catches mistakes, not intent: a program
can open what its account may open. Permissions of the operating system and the
[sandbox](#sandbox) are the real limit.

### Files in a project

From `.claude/settings.json`, `.claude/settings.local.json` and the same names
in `.healix/`, only `deny` and `ask` are used, hooks if you
allow them (see [below](#hooks-of-a-project)), and what makes the [sandbox](#sandbox) tighter. Anybody who can change a
repository could write them, so they can make things stricter, never looser.
New rules apply at once; removed ones after a restart. If such a file is not
valid JSON, nothing runs until it is repaired. The agent always asks before it
changes one.

### Sandbox

The operating system limits what commands of the agent can do, and everything that they start:

```json
{
  "sandbox": {
    "enabled": true,
    "filesystem": {
      "allowWrite": ["~/.cargo/registry", "~/.cargo/git", "~/.npm"],
      "denyRead": ["~/.npmrc", "~/.kube"]
    }
  },
  "healix": { "execution": { "sandbox_network": true } }
}
```

They can write in the workspace, in a temporary directory of the session (`$TMPDIR`), and in the
directories from `allowWrite` and `permissions.additionalDirectories`. They can read
everything but HEALIX's own files, known places of credentials and `denyRead`. They have no
network unless `healix.execution.sandbox_network` is `true`; then they have all of it, but
no Unix sockets, so `docker` and `ssh-agent` do not work. Neither does `sudo`.

The directories in `allowWrite` must exist: what is missing opens nothing. For the example, run
`mkdir -p ~/.cargo/registry ~/.cargo/git ~/.npm` once.

Open no directory from which programs are started, such as `~/.local/bin`: what a command puts there runs
outside later, when you or a hook use its name. That is why the example does not open all of `~/.cargo`, where
`bin` and `config.toml` are.

It needs Linux 6.2 or later with Landlock, or macOS. Nothing has to be installed. On Windows it is
not available. `healix doctor` and `healix workspace status` say whether it works, where
commands can write and what this system cannot do.

| Key | Meaning here |
| --- | --- |
| `enabled` | `false` unless you set it |
| `failIfUnavailable` | `true` unless you set it, other than in Claude Code: without a sandbox commands are refused. `false` runs them without it, and each result says so |
| `filesystem.allowWrite` | more directories that commands can change |
| `filesystem.denyWrite`, `filesystem.denyRead` | what they cannot change, or neither read nor change, also in the workspace. This wins over `allowWrite`; but a directory in `allowWrite` that is inside of one in `denyRead` is open |
| `credentials.preset` | `standard` closes `~/.ssh`, `~/.aws`, `~/.config/gcloud`, `~/.azure`, `~/.okta`, `~/.gnupg`, `~/.vault-token` and the logins of Terraform and Claude Code; `none` leaves them readable |
| `credentials.files`, `credentials.envVars` | `path` or `name` with `mode`: files that cannot be read, variables that commands do not get. `mask` does the same as `deny` |

Paths are absolute or begin with `~/`; `/**` at the end means the directory. Other wildcards do not work.

Not supported:

- `autoAllowBashIfSandboxed`, `excludedCommands`, `allowUnsandboxedCommands`, `filesystem.allowRead`,
  `filesystem.disabled`, all `allow…` and `enableWeaker…` keys and those for helper programs have no effect.
  The sandbox stays stricter than the file says, and `doctor` names them. No question is left out
  because of the sandbox, and no command can leave it.
- `filesystem.ask` and unknown keys are errors, because somebody would rely on them. So are `allowedDomains`,
  `deniedDomains` and other limits of the network if `sandbox_network` is on: it is open as a whole or not at all.
- Rules such as `Read(./.env)` in `permissions.deny` do not become limits of the sandbox. Add `denyRead`.

A project can switch it on, and add `denyRead`, `denyWrite` and `credentials`, with paths from its root.
It can neither switch it off nor open anything. While its settings cannot be read, nothing runs, not even the git with
which HEALIX looks at the workspace, if you have the sandbox on or commands there were in it before. What it has closed stays closed until HEALIX is restarted;
commands can change these files, so what you rely on belongs in your own settings. If the sandbox is on
and the project wants a protection that does not exist here, commands are refused until it is corrected.
Its keys for the network have no effect.

If something does not work inside:

- **A command fails.** Its result says what the sandbox permitted. It cannot say whether that was the
  reason. `allowWrite` for caches in the home directory and `sandbox_network` for downloads help most often.
- **"… leads over the link …".** The workspace or a directory from `allowWrite` or
  `additionalDirectories` is behind a link that lies where commands can write, so one of them could have
  made it. Nothing runs then, and for a link in `allowWrite` nothing runs in any workspace. Name the place where the link leads to, or remove the link. If you move a project
  and leave a link where it was, that works, unless the directory around it was open too.
- **"… more than HEALIX keeps in mind".** For this HEALIX notes where commands could ever write, at most 1000
  places. `healix data forget-places` shows and clears the list. Look through these places for links that you did not make first, and after
  work in them has ended: from then on they count as yours, and broken settings of a project there no longer stop anything.
- **On Linux nothing new can be made in a directory that directly contains something closed**, such as
  the home directory as workspace, or a workspace with `denyRead` for `.env`, whether that exists or not. Files in
  its other subdirectories are not affected. The result of a failed command, `healix workspace status` and `healix doctor` name
  these directories and the entry that is the reason. Keep secrets in a subdirectory of their own, such as `secrets/`, and
  close that: then the rest of the workspace stays usable.
- **Commits in a subdirectory of a repository** need `allowWrite` for its `.git`. Linked worktrees
  can commit.
- **Submodules, repositories with `--separate-git-dir` and bare ones** are not supported: HEALIX makes no worktree from
  them with the sandbox on, and commits need `allowWrite` for the directory in which git keeps their data.
- **Work for later.** What the agent leaves for later with the sandbox on (schedules, monitors that ask it, investigations of what its
  monitors found) or gives to another session runs only in a session of the same workspace. If there is no sandbox there any
  more, it does not run. The commands of its monitors stay in the sandbox after you have switched it off. Whoever changes
  such a monitor or schedule as a person (`monitor.update` and `schedule.update` of the protocol) makes what applies at that moment
  count from then on; so does removing it and making it yourself.
- **Owners and special permissions, on Linux.** `chown` to somebody else, `chmod u+s` or `g+s`, access lists and
  other attributes of files are refused, also for root. `cp -a`, `install`, git, cargo and npm work; `git init --shared`
  does not, nor does `cp -a` of directories with the setgid bit, as in shared projects. For files of
  others root needs `cp -r` instead of `cp -a`, and `tar --no-same-owner`.
- **Permissions and times of all files of your account stay changeable, on Linux**, also outside of the workspace. A
  command can lock you out of a file or open one to other accounts, but not change what is in it. At each start HEALIX
  takes its own directories, `settings.json` and database away from others again. Rights of a group stay, whether you or a command gave them: look at them if other people are in the group of your account.
- **Devices** other than `/dev/null` and the like, and shared memory in `/dev/shm`, are closed.

Commands that you type with `!` run inside too; use a terminal of your own for what needs more. Hooks,
MCP servers, the status line, remediation actions and monitors that you have set up run outside. [SECURITY.md](../../SECURITY.md#the-sandbox) says what the sandbox does not protect from.

### Subagents

Files in `.claude/agents` and `.healix/agents`, from the root of the repository down to the
workspace, and in `agents` beside your settings. Linked directories are not followed. Of the same name the one nearest
to the workspace counts, and one of the project before yours.

| Field | |
| --- | --- |
| `name`, `description` | needed; the text below them are its instructions |
| `tools` | the only tools it gets, by the names of Claude Code or of HEALIX, `mcp__SERVER` for a server; without it, those of the session. A part of a tool, such as `Bash(git *)`, cannot be given, so that tool is missing |
| `disallowedTools` | tools that it does not get, `*` for all. `Bash(git push *)` takes away all of Bash |
| `model` | `provider/model` or the name of a model in your settings, or `inherit`. Anything else is told once, and the model of the session is used |
| `permissionMode` | `default` asks before changes; `plan` and `dontAsk` permit none. `acceptEdits`, `auto` and `bypassPermissions` give nothing more |
| `maxTurns` | steps at most |
| `skills` | loaded from the beginning |

Other fields have no effect and are named in `/agents`. A subagent never has more
than the session that started it, whatever its file says. The rule
`Agent(reviewer)` permits or denies one by its name.

### Hooks

Programs and addresses that hear of certain points of the work, called as Claude
Code calls them: the event as JSON on standard input, exit status 2 or a JSON
answer to object. `/hooks` and `healix hooks` list them with their state.

| Event | Can |
| --- | --- |
| `SessionStart` | add context |
| `UserPromptSubmit` | refuse the prompt, add context |
| `PreToolUse` | refuse, ask, allow (like an `allow` rule), add context |
| `PostToolUse`, `PostToolUseFailure` | tell the model what is wrong, add context |
| `Stop`, `SubagentStop` | make the model go on, at most three times in a turn |
| `PermissionRequest` | answer instead of a person, as far as an `allow` rule could |
| `PermissionDenied` | hear that the policy refused a call, or that nobody decided in time |
| `Notification` | hear that something needs you or has ended, see below |
| `SubagentStart` | add context for the subagent |
| `PreCompact` | refuse to shorten the conversation, or say what matters |
| `PostCompact` | hear the summary |
| `StopFailure` | hear that the model could not answer, with the kind of `error` |
| `SessionEnd` | hear that a session was stopped, archived, deleted or left |

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit|Write",
        "hooks": [{ "type": "command", "command": "~/bin/check-edit", "timeout": 10 }]
      }
    ]
  }
}
```

`matcher`, `if`, `timeout`, `args` and `async` work; tools have Claude Code's names.
A `PreToolUse` hook that does not answer in time or cannot be started refuses
the call. So does a command that ends with any status but 0: 2 forbids, and everything
else, such as 1 or 127, is a guard that failed. Claude Code lets the call go on for other
codes than 2, so end such a hook with 0 if nothing is wrong. `config import` and `doctor`
remind you of it. Changing the call (`updatedInput`) is not supported and refuses it.
A hook with `"async": true` runs beside the work and decides nothing; what it adds
comes with a later request.

#### When nobody is there

`Notification` has these types, which `matcher` can choose:

| Type | When |
| --- | --- |
| `permission_prompt` | an approval waits |
| `agent_needs_input` | a question or a plan waits, or a task was interrupted |
| `agent_completed` | work that nobody follows has ended, well or not |
| `monitor`, `incident`, `schedule`, `report`, `message` | what the daemon would send to your [channels](#notifications), also if you have none |

Nothing waits for these hooks. Work of schedules and monitors fires all events too.
An approval can be answered by a program:

```json
{
  "hooks": {
    "Notification": [
      {
        "matcher": "permission_prompt|incident",
        "hooks": [{
          "type": "http",
          "url": "https://chat.example/hook",
          "headers": { "Authorization": "Bearer $CHAT_TOKEN" },
          "allowedEnvVars": ["CHAT_TOKEN"]
        }]
      }
    ],
    "PermissionRequest": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "~/bin/may-run" }] }
    ]
  }
}
```

`may-run` answers `{"hookSpecificOutput": {"hookEventName": "PermissionRequest",
"decision": {"behavior": "allow"}}}` or `"deny"` with a `message`. Everything else leaves
the decision to you. `deny` rules, `ask` rules, R4, planning and the emergency pause stay
as they are. `healix audit` names the hook that answered. What you approved in advance is
no question any more, so this hook does not run for it. What a `PreToolUse` hook wants to be
asked goes to you, also with an approval in advance.

A `Notification` about a request has its `approval_id`, `tool_name`, `risk` and `reason`; one about a
list to approve in advance has its `list_id` and the new `operations`. `Stop` and the end of a
work have `waiting_approvals`: how many calls wait for you while the work went on without them.
The end of a work also has `unfinished_steps`. `Stop` comes after the check that work without a
person gets before its end ([ADR 74](../adr/0074-a-check-before-the-end.md)), with the answer after it.

#### Over HTTP

`"type": "http"` sends the event as a POST to `url`. An empty answer means nothing to
object; otherwise it is the same JSON. `$NAME` in a header is filled in only if
`allowedEnvVars` names the variable. Redirects to other hosts are not followed. The
event contains the input of tools as it is, so choose the address with care. An address
with a user, a password or a backslash is refused; `/hooks` warns if a variable
would go to another computer without encryption.

#### Hooks of a project

Hooks in the settings files of a project run only after you have allowed them for
this directory:

```sh
healix hooks            # all that they run, and which files count
healix hooks allow      # or forbid; in a conversation /hooks allow
```

Your yes counts for exactly these hooks, for the files of the project that their
commands run and for everything in `.claude/hooks`, `.healix/hooks` and a directory for
hooks that a script is in. A hook that is new or has changed does not run until you decide
again; the others go on. A new file in a directory for hooks concerns every hook with a script there.
Not noticed is a change of files that a script loads from elsewhere, or that tools load by
themselves, such as `.npmrc`, `.yarnrc.yml` or `node_modules`; so read what runs.
The list warns if a command is more than simple calls of scripts by their path, such as
`sh "$CLAUDE_PROJECT_DIR"/check.sh`, because then not all that it runs may be compared. That
includes `npm run`, `make` and `cd`. You can always say no. The files may have 4 MiB together. The agent asks before it
writes to any of these places, also with edits accepted.

Hooks of a project can forbid, ask and add text, but never allow. As long as you have
never allowed them, work goes on without them, and you are told once in a session.
`healix doctor` tells it too. If you had allowed a `PreToolUse` hook and it has changed
since, the calls that it looked at ask you until you decide again; without a person they
wait as approvals, and are judged again once somebody has decided about the hooks. Variables that programs do not inherit (`scrub_env`) and keys of models
are not given to HTTP hooks of a project, and such a hook is not sent.
`disableAllHooks` in your own file switches them off as well.

### Status line

`/statusline` chooses what stands under the input, see
[`status_line`](#status_line). A program of yours can write more lines above it,
in the format of Claude Code:

```json
{
  "statusLine": { "type": "command", "command": "~/bin/status-line", "padding": 0, "refreshInterval": 60 }
}
```

It runs on the computer of the terminal, when something changed and every
`refreshInterval` seconds, and gets JSON on standard input. `COLUMNS` and `LINES`
have the size of the terminal. For example, with `jq`:

```sh
jq -r '"\(.model.display_name) in \(.workspace.current_dir) \(.context_window.used_percentage // 0)%"'
```

| Field | |
| --- | --- |
| `session_id`, `session_name`, `cwd`, `version`, `permission_mode` | |
| `model` | `id`, `display_name` |
| `workspace` | `current_dir`, `project_dir`, `added_dirs` |
| `context_window` | `used_percentage` and `remaining_percentage` (`null` before the first answer), `context_window_size`, `total_input_tokens`, `total_output_tokens` |
| `cost` | `total_duration_ms` and [`total_cost_usd`](#cost-estimates) when known; `healix.estimated_cost_usd` is the part of it from entered prices |
| `remote` | `name`, if the session is on another computer |
| `healix` | `permission`, `state`, `host`, `branch`, `queued`, `processes`, `clients`, `cached_tokens`, `context_tokens`; `steps` with `done`, `total` and `current`, if there are any |

Other fields of Claude Code are missing or `null`. Colors are kept, everything else that controls a
terminal is removed, links too. Up to five lines are shown. The program has five
seconds. If it fails, its lines disappear and the reason is said once. Only your
own file can name it, not one of a project, and `disableAllHooks` switches it off.

## Credentials

Keys and passwords are never values but **references**: `env:NAME`,
`file:/path` or `command:program args`. Values under `env` that look like
credentials (`*_KEY`, `*_TOKEN`, `*_SECRET`, `*_PASSWORD`) are ignored.

## Coming from another coding agent

`healix init` looks for other agents and offers what they have. Later
`healix config import` does the same:

```sh
healix config import                        # choose, look, say yes
healix config import --from opencode,pi     # without choosing
healix config import --from all --dry-run   # only look
healix config import FILE                   # one file in the format of Claude Code
```

For Codex, the active user profile can override the top-level model,
provider and `model_reasoning_effort`. Only low, medium, high and xhigh
are imported as the shared `effortLevel` preference. Existing settings win.
Profile permissions, environment and sandbox choices are not imported.
Preview with `healix config import --from codex --dry-run`.

| From | Files | Taken over |
| --- | --- | --- |
| `claude` | `~/.claude`, `~/.claude.json` | model, rules, hooks, variables, MCP servers, skills, commands, subagents, `CLAUDE.md` |
| `opencode` | `~/.config/opencode`, versions 1 and 2 | providers, models, rules, MCP servers, skills, commands, `AGENTS.md` |
| `pi` | `~/.pi/agent` | providers, models, MCP servers, skills, prompts, `AGENTS.md` |
| `codex` | `~/.codex` | providers, model, MCP servers, skills, prompts, `AGENTS.md` |

Those files are only read, and only yours: never those of a project. What
HEALIX already has stays, and a copy of its settings is kept. Everything that is
not taken over is listed with the reason.

- **Keys** are not copied. A reference says where they are, also inside a file of
  the other program: if you log out there, the key is missing here.
- **Logins** of a subscription (Claude, ChatGPT) belong to that program and are
  not used. You need an API key.
- **Rules that allow** something without a question, `acceptEdits`, additional
  directories and `allowWrite` of the sandbox need a separate yes, or `--allow-rules`. Rules that allow
  everything are left out.
- **MCP servers and hooks** start programs. They are shown, and none is started
  while importing.
- Rules of OpenCode are in order and the last one wins; here a prohibition
  always wins. Where that makes a difference the result is stricter, or the rule
  is left out and named.

## Coming from config.toml

Versions before used a TOML file. `healix config import` turns it into
`settings.json`; the old file stays. Until then HEALIX stops with a message,
because it would otherwise forget your policy.

## The key `healix`

Names with a dot are nested objects: `policy.profile` is
`{"healix": {"policy": {"profile": ...}}}`.

Notification channels are `notifications.channels.NAME` with a `type`:

| Type | Keys |
| --- | --- |
| `console`, `desktop` | |
| `webhook` | `url`, `headers` |
| `slack`, `teams` | `url` |
| `telegram` | `token`, `chat_id`, `api_base` |
| `email` | `host`, `port`, `from`, `to`, `username`, `password`, `security` (`starttls`, `tls`, `none`) |

and for each of them `min_severity` (`P0` to `P4`), `enabled` and `language`.
`url`, `token` and `password` are references.

If the same is set twice, for example the model here and at the top, the key at
the top wins.

### `language`

`en`, `ko`, or `auto` for the language of the conversation.

| Key | Default | Meaning |
| --- | --- | --- |
| `interface` | `"auto"` | Use the system locale or specify en or ko. |
| `conversation` | `"auto"` |  |
| `notification` | `"auto"` |  |
| `report` | `"auto"` |  |
| `fallback` | `"en"` |  |

### `model`

`tasks` keys: `investigate`, `summarize`, `report`, `subagent`; values are `provider/model`.

| Key | Default | Meaning |
| --- | --- | --- |
| `provider` |  |  |
| `name` |  |  |
| `fallback` |  | Tried in order when the selected model is unavailable. |
| `tasks` |  | Keys: `investigate`, `summarize`, `report`, `subagent`. Without `summarize` the model of the conversation shortens it, which can reuse the cache of its service. |

### `providers.NAME`

| Key | Default | Meaning |
| --- | --- | --- |
| `kind` | `"openai_compatible"` |  |
| `base_url` | `""` | Needed for `openai_compatible`; the others know their address. |
| `api_key` |  | The key, or where it is: `env:NAME`, `file:/path`, `command:prog args`. |
| `models` | `[]` |  |
| `headers` | `{}` |  |
| `context_window` | `128000` |  |
| `max_output_tokens` | `8192` |  |
| `temperature` |  |  |
| `supports_tools` | `true` |  |
| `supports_streaming` | `true` |  |
| `supports_effort` |  | Override model recognition for this provider. Set `true` for compatible aliases, `false` to omit effort. See [ADR 97](../adr/0097-provider-effort.md) for the three wire formats and retry limits. |
| `supports_images` |  | Whether the models take images. Unless set: yes for `openai` and `anthropic`, no for `openai_compatible`, where nobody can know. |
| `reports_cost_usd` |  | Whether `cost` in the usage of an answer is what the service charged, in US dollars. Unless set: only for `https://openrouter.ai`, as others may mean another currency or an estimate. Not for `anthropic`. |
| `max_tokens_field` | `"max_tokens"` | Name of the output limit field for `openai_compatible`; some servers want `max_completion_tokens`. |
| `extra_body` |  | Extra top-level request fields, merged verbatim. |
| `request_timeout_secs` | `600` | How long to wait for the beginning of an answer, for one that comes in one piece, and for a stream that sends only signs of life. A stream that delivers has no limit. |
| `idle_timeout_secs` | `120` | Longest silence tolerated in the middle of a stream. |
| `max_retries` | `10` | Times a request is repeated after a temporary failure (no connection, overload, rate limit), with growing pauses of up to a minute. If a model of `fallbackModel` follows, at most two times and without long pauses. If the service asks for a longer pause than a minute, the request is not repeated. |
| `script` |  | Script file for the kind `mock`. |
| `max_concurrency` | `4` | Simultaneous requests to this provider; a local inference server often needs a low value. |

### `agent`

Limits of one turn.

| Key | Default | Meaning |
| --- | --- | --- |
| `max_steps` | `200` | Answers of the model for one prompt. Afterwards write "continue" to go on. |
| `max_turn_tokens` | `2000000` | New tokens for one prompt: input that the service did not have in its cache, and output. If a service does not report its cache, all input counts. |
| `max_turn_secs` | `3600` | Time for one prompt. |
| `compact_at` | `0.75` | Fraction of the context window that triggers compaction. |
| `keep_recent` | `12` | Recent messages always kept verbatim by compaction. |
| `max_result_bytes` | `24000` | Largest tool result placed in model context; the rest goes to a file. |
| `max_parallel_tools` | `6` |  |
| `max_identical_calls` | `3` | Identical tool calls allowed in one turn without a change in between. At twice as many the turn ends. Calls that wait for something, such as `process_status`, may be made twenty times as often. |
| `max_subagents` | `4` | Running at once for one conversation, with those that they start themselves. |
| `max_subagents_total` | `16` | Running at once for all conversations of a process. |
| `auto_title` | `true` | Let the model write titles of sessions from their latest five prompts and answers. `model.tasks.title` can name a smaller model for it. |
| `instructions` | `""` | Extra instructions appended to the system prompt. |

### `execution`

`auto` uses a running daemon and otherwise works in this process. `standalone` never uses the daemon, `daemon` requires it.

| Key | Default | Meaning |
| --- | --- | --- |
| `default_mode` | `"auto"` | `auto`, `standalone` or `daemon`; see the user guide. |
| `auto_start_daemon` | `false` |  |
| `on_start` | `"ask"` | In an interactive terminal, offer active local daemon sessions in this directory. With `"new"`, always start a new session, even if `auto_resume_session` is true. Explicit startup options come first, followed by the configured startup dashboard. |
| `auto_resume_session` | `false` | Continue the latest session of the current directory instead of starting a new one. Not with an option for a new session, such as `-m`, `-C` or `--permission`. |
| `while_busy` | `"join"` | What Enter does while the agent works: `join` gives the text to the running task at its next step, `queue` runs it afterwards. |
| `shell` | `"auto"` | `auto`, or a shell name reported by `doctor`. |
| `encoding` | `"auto"` | `auto`, or an encoding label such as `euc-kr`. |
| `timeout_secs` | `120` |  |
| `max_timeout_secs` | `3600` |  |
| `max_output_bytes` | `8388608` | Bytes captured per stream; output beyond this is discarded. |
| `max_background` | `16` |  |
| `scrub_env` | `["*_API_KEY", "*_SECRET", "*_SECRET_*", "*_TOKEN", "*_PASSWORD"]` | Variables removed from child environments, in addition to those named by secret references. `*` matches any suffix or prefix. |
| `sandbox_network` | `false` | Whether commands in the [sandbox](#sandbox) have a network, as a whole. |

Leave `on_start` out to use the default with a shared settings file.
Version 0.1.5 rejects this key at startup. Remove it before switching back to
that version. An already running 0.1.5 daemon can serve the new terminal.

### `policy`

See [SECURITY.md](../../SECURITY.md).

| Key | Default | Meaning |
| --- | --- | --- |
| `profile` | `"interactive"` | Profile for interactive use. |
| `daemon_profile` | `"supervised"` | Profile for work the daemon starts by itself. |
| `allow_tools` | `[]` | If not empty, only these tools exist (glob patterns). |
| `deny_tools` | `[]` |  |
| `write_paths` | `[]` | Directories the file tools may write to, besides the workspace. |
| `deny_paths` | `["**/.ssh/**", "**/.gnupg/**", "**/.aws/credentials", "/etc/shadow*", "**/id_rsa*", "**/id_ed25519*"]  ` | Paths (globs) the agent may neither read nor write. |
| `restrict_reads` | `false` | Restrict file reads to the workspace, `write_paths` and artifacts. |
| `auto_accept_edits` | `false` | Do not prompt for file edits inside the workspace. |
| `plan` | `false` | New conversations begin with planning. |
| `commands` | `[]` | Commands an operator classifies explicitly. First match wins. |
| `allow_hosts` | `[]` | Hosts network tools may reach (globs); empty means any public host. |
| `allow_private_hosts` | `true` | Allow network tools to reach loopback and private addresses. |
| `approval_timeout_secs` | `900` | How long work waits for an answer. After that it goes on without it, and the request stays open for a week. |

### `policy.commands`

A list of objects.

| Key | Default | Meaning |
| --- | --- | --- |
| `program` |  | Program name without directory or `.exe`. |
| `args` |  | Glob per leading argument. A rule only matches when the command has exactly this many arguments, unless `any_args` is set. |
| `any_args` |  |  |
| `risk` |  | `R0` to `R5`. |

### `daemon`

| Key | Default | Meaning |
| --- | --- | --- |
| `operators` | `[]` | Local accounts besides the daemon's own that may control it (Unix). |
| `observers` | `[]` | Local accounts that may only watch (Unix). |
| `max_investigations` | `2` |  |
| `investigation_cooldown_secs` | `300` | Least time between two investigations of a monitor. For one incident the pauses grow from an hour to a day. |
| `memory_soft_mb` | `1024` | Resident memory above which new investigations are refused. |
| `memory_hard_mb` | `2048` | Resident memory above which the daemon exits for its supervisor to restart. |
| `stall_secs` | `120` |  |
| `shutdown_grace_secs` | `15` |  |
| `safe_mode_after` | `4` | Unclean starts within ten minutes that trigger safe mode, in which nothing is watched and people are told so. |

### `limits`

| Key | Default | Meaning |
| --- | --- | --- |
| `max_sessions` | `64` |  |
| `max_running_tasks` | `6` | A task that waits for an answer to a question or a plan does not count. After the answer it waits until there is room. |
| `reserved_tasks` | `2` | Slots only `critical` and `high` tasks may use. |
| `max_queued_tasks` | `500` |  |
| `max_llm_requests` | `8` | Simultaneous requests across all model providers. |
| `max_monitors` | `200` |  |
| `max_clients` | `64` |  |
| `event_batch` | `200` | Events sent to a client in one batch. |
| `max_delegation_depth` | `3` | How deep sessions and subagents may delegate work. |

### `storage`

| Key | Default | Meaning |
| --- | --- | --- |
| `event_retention_days` | `30` |  |
| `session_retention_days` | `180` | Also for the finished tasks in a session that is still used, except its last 20. |
| `audit_retention_days` | `365` |  |
| `artifact_quota_mb` | `512` |  |
| `log_files` | `14` |  |
| `log_level` | `"info"` |  |

### `notifications`

| Key | Default | Meaning |
| --- | --- | --- |
| `channels` | `{}` |  |
| `max_retries` | `4` | For P3 and P4. P0 to P2 are tried for a day, unless this is `0`. |
| `dedup_secs` | `300` |  |
| `escalate_after_secs` | `900` | Re-notify `escalation_channels` if a P0/P1 incident is not acknowledged. Repeated with pauses that double up to eight times this. |
| `escalation_channels` | `[]` |  |

### `remediation`

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` |  |
| `max_total_per_hour` | `10` | Limit across all actions, a brake on cascading restarts. |
| `actions` | `[]` |  |

### `remediation.actions`

A list of objects. `command` and `verify` are required.

| Key | Default | Meaning |
| --- | --- | --- |
| `name` |  |  |
| `description` |  |  |
| `command` |  | Program and arguments, run without a shell. |
| `resource` |  | Lock name; two actions on one resource never overlap. |
| `precondition` |  | Must exit 0 before the action runs. |
| `verify` |  | Must exit 0 for the action to count as a recovery. |
| `rollback` |  |  |
| `max_per_hour` |  |  |
| `cooldown_secs` |  |  |
| `timeout_secs` |  |  |
| `verify_attempts` |  |  |
| `verify_delay_secs` |  |  |
| `idempotent` |  | Safe to run again after an interruption. |

### `reports`

| Key | Default | Meaning |
| --- | --- | --- |
| `narrative` |  | Add a model-written interpretation when a provider is available. |

### `search`

A service with which the agent searches the web. Without `kind` it has no tool for it.

| Key | Default | Meaning |
| --- | --- | --- |
| `kind` |  | `searxng`, `brave` or `tavily`. |
| `base_url` | `""` | Needed for `searxng`; the others know their address. |
| `api_key` |  | The key, or where it is, as for a provider. `searxng` has none. |

```sh
healix config set search '{"kind": "searxng", "base_url": "http://localhost:8888"}'
healix config set search '{"kind": "brave", "api_key": "env:BRAVE_API_KEY"}'
```

A SearXNG server has to allow the format `json` under `search.formats` in its `settings.yml`.
The host of the service has to be in `policy.allow_hosts` if that is not empty. Its
redirects are followed only within the same scheme, host and port.

### `mcp.NAME`

A server with `command` or `url`.

| Key | Default | Meaning |
| --- | --- | --- |
| `command` | `[]` | Program and arguments of a stdio server. |
| `url` | `""` | Streamable HTTP endpoint; used when `command` is empty. |
| `env` | `{}` |  |
| `auth_token` |  | Secret reference sent as a bearer token to an HTTP server. |
| `headers` | `{}` | Sent with every request to an HTTP server; may be secret references. |
| `enabled` | `true` |  |
| `risk` | `"R3"` | Risk class of this server's tools unless overridden. |
| `tool_risk` | `{}` |  |
| `timeout_secs` | `60` |  |

`risk` also holds for reading and listing the resources of the server, which count at least as R1.
With the default the agent asks before it reads one; set `risk` to `R1` or allow
`mcp_read_resource(NAME)` if that is not wanted. `tool_risk` changes only the tools that it names.

`healix mcp add` writes these. Changes to `mcp` and `a2a` take effect with the
next prompt; everything else needs a restart of the daemon.

### `a2a.NAME`

An agent elsewhere that speaks the Agent2Agent protocol. `healix a2a add`
writes these.

| Key | Default | Meaning |
| --- | --- | --- |
| `url` | `""` | Address of the agent, or of its card. |
| `description` | `""` | When to use it, for the model. Empty: what the agent says of itself. |
| `auth_token` |  | Secret reference sent as a bearer token. |
| `headers` | `{}` | Sent with every request; may be secret references. |
| `enabled` | `true` |  |
| `risk` | `"R3"` | Risk class of a message to this agent. |
| `timeout_secs` | `60` | Limit for one request. Longer work is asked for again. |

### `profiles.NAME`

Defaults for new sessions of a kind. Extends a built-in profile of the same name.

| Key | Default | Meaning |
| --- | --- | --- |
| `instructions` |  |  |
| `tools` |  | Tool name patterns; empty means every tool. |
| `deny_tools` |  |  |
| `model` |  | `provider/model`. |
| `temperature` |  |  |
| `max_output_tokens` |  |  |
| `permission` |  | Requested permission profile; never exceeds what `policy` permits. |
| `skills` |  | Skills loaded from the start. |
| `memory` |  |  |
| `priority` |  |  |
| `max_steps` |  |  |
| `max_turn_secs` |  |  |
| `token_budget` |  | Total tokens the session may ever use, also those of failed attempts that the service [charged for](#cost-estimates). |
| `notify` |  | Notify through the configured channels when a background task ends. |

### `remotes.NAME`

`transport` is `ssh`, `kubernetes` or `command`. `healix remote add` writes these.

| Key | Default | Meaning |
| --- | --- | --- |
| `transport` |  |  |
| `description` |  |  |
| `environment` |  | `development`, `staging` or `production`; shown wherever the host is. |
| `disabled` |  | Leave the host out of the dashboard without deleting its profile. |
| `default_session` |  |  |
| `executable` |  | Remote program, if it is not found as the default name on the remote `PATH`. |
| `remote_home` |  | Value of the home variable for the remote bridge. |
| `start_daemon` |  | Start the remote daemon if it is not running. |
| `server_id` |  | Expected daemon identity, recorded on first use. |
| `connect_timeout_secs` |  |  |
| `host` |  |  |
| `user` |  |  |
| `port` |  |  |
| `identity_file` |  |  |
| `jump_host` |  |  |
| `platform` |  | `posix` (default) or `windows`: how the remote login shell parses commands. |
| `forward_agent` |  |  |
| `context` |  |  |
| `kubeconfig` |  |  |
| `namespace` |  |  |
| `pod` |  |  |
| `selector` |  | Label selector that must match exactly one running pod. |
| `container` |  |  |
| `command` |  |  |

### `dashboard`

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` |  |
| `default_view` | `"overview"` | `overview`, `hosts`, `sessions`, `tasks`, `monitors`, `incidents`, `approvals`, `events`, `resources` or `agents`. |
| `startup_dashboard` | `false` | Open the dashboard when the program is started without a command. Not with `--continue`, `--resume` or an option for a new session, such as `-m` or `-C`. |
| `auto_connect` | `true` |  |
| `remember_layout` | `true` |  |
| `remember_selection` | `true` |  |
| `show_local` | `true` |  |
| `show_offline_hosts` | `true` |  |
| `refresh_interval_seconds` | `5` | Interval of resource figures and consistency checks. Everything else arrives as events. |
| `max_connecting` | `6` | Hosts connecting at the same time. |
| `ascii` | `false` | Use only ASCII symbols and borders. |
| `local_environment` | `"local"` | Kind of environment the local host is; see `remotes.*.environment`. |
| `groups` | `[]` |  |
| `keys` | `{}` | Action name to keys, e.g. `"quit": ["q", "ctrl+q"]`. |

### `status_line`

| Key | Default | Meaning |
| --- | --- | --- |
| `items` | `["mode", "state", "model", "branch", "context", "work", "hints"]` | What the line under the input shows, in this order. Also `directory`, `tokens`, `cache`, `session`, `host` and `version`. |

In a narrow terminal the less important items are left out. The mode is shown in
any case while the agent asks less than usual. `context` is yellow from 70% and
red from 90%.

### `ui`

| Key | Default | Meaning |
| --- | --- | --- |
| `theme` | `"auto"` | auto, light, dark or mono |
| `title` | `true` | Use the terminal title for status only. |
| `notify_unfocused` | `false` | Bell on completion or approval after focus loss. |
| `ascii` | `false` | Use plain role markers. |
| `reduce_motion` | `false` | Replace the animated status marker. |
| `screen_reader` | `false` | Keep changing timers out of the status label. |
| `density` | `"normal"` | compact, normal or detailed |
| `on_resize` | `"redraw"` | When the width of the terminal changes: `redraw` clears it with its scrollback and draws the conversation at the new width, `keep` never clears the scrollback and leaves older output to the terminal. Version 0.1.5 does not know this key and refuses a file that has it. |

### `updates`

See [installation](../installation/README.md#updates).

| Key | Default | Meaning |
| --- | --- | --- |
| `mode` | `"ask"` | `ask`: say that there is a new version and ask whether to install it. `auto`: install it when the program ends. `notify`: only say that there is one. `off`: do not look. |
| `minimum_version` | `""` | Never install an older version than this. `minimumVersion` sets it too. |
| `replace_daemon` | `true` | Replace a daemon of an older version by the installed one when [nothing is in progress in it](../installation/README.md#the-daemon-after-an-update). Not with `mode` `off`, `DISABLE_AUTOUPDATER` or `DISABLE_UPDATES`. Version 0.1.6 does not know this key and refuses a file that has it. |


## Rules for files

Put Markdown files under `.claude/rules/` in a project or `~/.claude/rules/`
for all projects. An absolute `CLAUDE_CONFIG_DIR` replaces `~/.claude`.
Subfolders work. Linked directories are skipped. Project links to files outside
the project need the same approval as imported instructions. Policy and size
limits still apply. Instructions cannot grant permissions.

Without `paths` the rules are loaded with the directory's instructions. To
scope a rule, start its file with a list like this or a comma-separated string.

```markdown
---
paths:
  - 'src/**/*.{ts,tsx}'
  - '*.css'
---
Check keyboard navigation after changing the interface.
```

Project patterns start at the directory containing `.claude`. Personal patterns
start at the workspace. A basename matches anywhere, a leading slash anchors
it to the base. A successful read, write or edit with a file tool appends a
matching rule once. Compaction preserves it. Shell commands do not trigger it.
Check `/memory` or `/context` for active files.

## Cost estimates

OpenRouter says with each answer what it charged. HEALIX shows that amount in USD
without any setting ([ADR 80](../adr/0080-what-a-service-says-a-request-cost.md)).
For another service, such as a proxy in front of OpenRouter, set
`reports_cost_usd` of the [provider](#providersname) to `true` only if its `cost`
is what you pay and in US dollars. If you use a key of your own at the model's
maker through OpenRouter, its amount is only a fee and does not count.

For everything else enter prices, only for models you want to price. This example
uses invented numbers per million tokens. Use the exact provider and model from
`healix usage`.

```json
{
  "healix": {
    "prices": {
      "local/example": {
        "currency": "USD",
        "input": 1,
        "cache_read": 0.25,
        "cache_write": 1.5,
        "output": 3
      }
    }
  }
}
```

Restart the daemon after editing settings. Current rates also reprice historical
measurements, but never a request whose cost the service reported. Estimates
count fresh input, cache reads, cache writes and output separately. A service that
omits cache details has its input counted as fresh.
Pre-upgrade rows and answers without complete usage are marked unknown and
excluded. A missing price is shown explicitly. No prices are built in or fetched.

`healix usage` and `healix usage --json` show daily model rows. Host details in
the dashboard show recent rows. `/context` includes the session, its subagents,
summaries and titles. Currency totals stay separate. Amounts made from your
prices are marked `(estimate)`, and a sum with both kinds names its estimated
part. In `--json`, `cost.amounts` is the sum, `cost.reported` the number of
requests with an amount from the service and `cost.estimated` the part from your
prices. Only if every request has an amount in USD, `cost.total_cost_usd` is set.
Recorded requests count, so a service bill can differ, for example after a
request that was stopped or a failed connection.

## Local input history

To recall prompts only in their original session, omit prompts beginning
with a space or a chosen prefix, and keep at most 500 entries, set this in
your user settings.json.

```json
{"healix":{"execution":{"input_history":{
  "scope":"session","exclude_prefixes":[" ","private "],"retain_entries":500
}}}}
```

The default `shared` recalls text across sessions. Pictures stay in their
original session. `session` also hides older text with no session ID.
`off` or zero retention disables disk reads and writes without erasing the
file. Prefixes match literally and case-sensitively on save and recall.
These controls leave current editor memory and session transcripts alone.
The local file is plaintext. Older versions ignore the privacy setting.

Recall considers the latest 1,000 records within 4 MiB. Run `healix doctor`
to check for unreadable or damaged input. By default the file only grows.
Specifying positive retention replaces it on each saved prompt, keeping at
most the requested count across **all** sessions, capped at 1,000 records
and 4 MiB. Close older clients before enabling this.
