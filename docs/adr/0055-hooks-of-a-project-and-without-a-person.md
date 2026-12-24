# 0055. Hooks of a project, and for work without a person

Status: accepted

## Situation

Hooks of the person's own settings ran as programs for six events. HEALIX works around
the clock, often with nobody there: somebody has to hear that an approval waits or that
work has ended, and an approval may be a matter for a program. Projects already have
hooks in `.claude/settings.json`, which were ignored. But whoever can change a repository
can write them, and the agent itself works there.

What can go wrong, and has a test: the hooks or a script change between being shown,
allowed and run; an older yes comes back after a no; a project answers yes; a hook hangs,
fails, answers nonsense, too much or from another address; a hook of the end never lets it
end; planning or the emergency pause begins while a hook thinks; the program ends while
hooks run; nobody is there to be asked.

## Decision

### Whose hooks

- Hooks of a project are a proposal. An operator allows all of them for one directory, in
  the conversation or with `healix hooks allow`. The answer names the fingerprint of what
  was shown. A process of the agent is an observer and cannot answer.
- The fingerprint covers the hooks of all settings files of the project, the files that
  their commands run, all in `.claude/hooks`, `.healix/hooks` and a directory for hooks that a
  script is in, and `package.json`, a `Makefile` or a `justfile` if the command uses one.
  Real paths are compared, and the main repository of a linked worktree belongs to the
  project. Logs, locks and temporary files are left out only where a command does not name them.
- The answer is about all hooks that were shown, but it is kept for each: the hook, its event
  and matcher, and what it runs. This is computed again right before each run. What is
  unchanged goes on, and what is new or changed waits for an answer. After a pull that adds a hook
  without a new file in a directory for hooks, the guard from before still works.
- In such a directory every file counts for each hook that has a script there, and in
  `.claude/hooks` and `.healix/hooks` for all, also if another hook names it. A script can load what lies beside
  it: a new `json.py` there would run inside an allowed `guard.py`. So a new script in that directory stops
  the guard until somebody decides, which costs a question more.
- Only a file that a command runs counts: the program, the script of a known interpreter,
  and what `source` names. If all arguments counted, a formatter for `src/*.ts` would switch
  itself off with its first edit.
- A list of what a shell could do would never be complete. So it is the other way round: a
  hook has no warning only if its line consists of commands with `&&`, `;` or `|` between them,
  made of plain words and quoted strings. The only variables are `$CLAUDE_PROJECT_DIR` and
  `$HEALIX_PROJECT_DIR` at the beginning of a path, the only redirections `2>&1` and those to and from
  `/dev/null`. Each command is a file of the project by its path, a known interpreter with
  a script and no option, or one of a few programs that run nothing (`echo`, `jq`, `grep`). No argument
  names something else of the project. `cd`, `npm run`, `make` and all others have the warning.
  On Windows each hook of the type `command` has it, unless it has `args`.
- Apart from that, a second reader looks for what probably runs, however the line looks. What it
  finds counts, but it takes no warning away.
- Whoever decides sees all of each hook: the whole command on lines of its own, with
  matcher, condition, variables and headers. Nothing that a shell acts on is masked, and
  what nobody would see is made visible. If something is masked or not compared, it says so.
- An address is read by the parser that the request uses. One with a user, a password, a
  backslash or characters that do not belong there is refused.
- There is one answer for a directory. A no replaces the yes from before. It is always
  accepted, also if something has changed since or cannot be read.
- An answer that cannot be read from the database is not the same as none: every call asks.
- What such a script loads from elsewhere is not found, nor what tools read by themselves,
  such as `.npmrc`, `.yarnrc.yml` or `node_modules`. A script can do anything with the
  rights of the person; the permission says that they trust it, not that it is harmless.
- The agent has to ask before it writes to, moves or deletes anything that counts, also new files
  in such a directory, and also where edits are accepted or it works autonomously. Commands
  are looked at as far as they name paths. If it changes one in another way, the
  fingerprint differs.
- Hooks that were never allowed, or were refused, hold nothing up. The person hears of it once in a session,
  as a notice and in the audit log (`hooks.skipped`), and again if the reason changes.
- They forbid, ask and add text. A yes of theirs counts for nothing. Their reasons are
  quoted as words of the project, and what they add is marked as untrusted.
- They cannot name a variable that holds the key of a provider, or one that programs do
  not inherit (`scrub_env`). The event is then not sent, because a request without its key
  would only look like one that works.

### A guard that was allowed and has changed

A `PreToolUse` hook that a person allowed is something they rely on. When it changes, is
taken away or is switched off by the project, it does not run. If the calls went on, a
change of one file would be a way around it, and the agent can cause such changes. So the
calls that it would have looked at ask, also where they would be allowed, until somebody
decides. The answer therefore keeps the matchers and conditions of these hooks. Without a
person such a call waits as an approval or is refused, as others are. Other calls and
events go on. The notice says that calls ask. A no ends it, and so does `disableAllHooks`
in the person's own file. When somebody decides about the hooks, such an approval is
withdrawn and the call is judged again, by the hooks that are allowed then. How this and
approval in advance go together is in [ADR 53](0053-approval-in-advance.md).

### Events

- `PermissionRequest`, `PermissionDenied`, `Notification`, `SubagentStart`,
  `SubagentStop`, `StopFailure`, `PreCompact`, `PostCompact` and `SessionEnd` have the names and
  fields of Claude Code. `Notification` has own types where it knows none: `monitor`,
  `incident`, `schedule`, `report` and `message`. These belong to no session, so only the
  hooks of the person hear of them.
- `PermissionRequest` goes through the same function of the policy as an `allow` of
  `PreToolUse`: a hook of the person can answer what an allow rule could. Rules that ask
  and R4 still want a person. After the answer the call is judged again, so planning,
  read-only and the pause win. The audit log names the hook (`approval.answered`). A hook that
  fails or wants another call has not answered.
- `agent_type` is the name of the description that a subagent was started with, or its role.
- `Stop` and `SubagentStop` keep the work going at most three times in a turn.
- `PreCompact` may forbid what is not urgent. If the service has refused the conversation
  as too long, it cannot. Its text stands at the end of the question for the summary, so the
  request still begins like the one before ([ADR 45](0045-requests-that-a-cache-can-reuse.md)).
- The end of a session is that a person stops, archives or deletes it, or leaves a
  conversation without a daemon. The end of a daemon is none: its sessions go on.

### How they run

- `type: "http"` sends the same JSON. Redirects stay on the host, an answer has at most
  1 MiB. `$NAME` in a header is filled in only if `allowedEnvVars` names it. The value is
  masked from then on. Lists and errors show the address without its query and without long
  parts, and never a header.
- A guard (`PreToolUse`) that gives no answer forbids, also over HTTP. In Claude Code an
  address that fails lets the call go on; here a guard that is down is no yes.
- The same holds for a command: 0 is fine, 2 forbids, and any other status or a signal is a
  guard that failed and forbids, too. Claude Code lets the call go on for other codes than
  2. A script that is not found (127) or not executable (126) would be no guard at all
  there, and nobody would notice at night. The reason names the hook, its status and what to
  change. `config import` and `doctor` mention the difference. Other events go on.
- What only tells (`Notification`, `PostCompact`, `StopFailure`, `SessionEnd`,
  `PermissionDenied`) runs beside the work: eight at a time, 256 waiting, more are
  dropped with a line in the log. `async` hooks have a queue of their own.
- When the program ends, hooks have two seconds to finish. Then they are ended with
  their children.

## Not chosen

- Allowing each hook by itself. Hooks of a project work together, and people would say
  yes several times without looking.
- Trusting a project as a whole. MCP servers, hooks and rules are different risks.
- Waiting for a person when hooks are not allowed. Work at night would stand still.
- `updatedInput`. The call that runs would not be the one that was judged.
- Hooks of the types `prompt` and `agent`. They cost requests, and a model that judges a
  model is no rule.

## Consequences

- Each event reads the settings files of the project, of at most 1 MiB each. The files that
  hooks name are read only if the hooks are allowed and one is for this event: at most 1000
  files with 4 MiB together, beyond that the hooks do not run. A hash is used again if size,
  times and inode are the same and the last change was more than two seconds before it was
  read. Windows does not tell the time of a change that programs cannot set, so there
  the files are read each time.
- Reading ends after eight seconds, also in its thread. If the disk does not answer, the work goes
  on after ten, calls for which a guard was allowed ask, and with two reads that hang no more are
  started ([ADR 54](0054-instructions-and-subagents-of-a-project.md)).
- An interruption while hooks are read or run does not let the call through.
- A hook that changes files beside itself switches itself off, unless they are logs, locks
  or temporary files.
- Between the check and the start of a program there is a moment in which a file can change.
