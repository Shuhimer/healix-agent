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
- The fingerprint covers the hooks of all settings files of the project and the content of
  the files of the project that their commands name, of what lies beside them in a
  directory for hooks, and of `package.json`, a `Makefile` or a `justfile` if the command
  uses one. It is computed again right before each run. If it differs, the hooks do not
  run until somebody decides again.
- There is one answer for a directory. A no replaces the yes from before.
- What such a script loads from elsewhere is not found. A script can do anything with the
  rights of the person; the permission says that they trust it, not that it is harmless.
- The agent is asked before it writes to a file that an allowed hook runs, also where
  edits are accepted. If it changes one in another way, the fingerprint differs.
- Hooks that are not allowed hold nothing up. The person hears of it once in a session,
  as a notice and in the audit log (`hooks.skipped`), and again if the reason changes.
- They forbid, ask and add text. A yes of theirs counts for nothing. Their reasons are
  quoted as words of the project, and what they add is marked as untrusted.
- They cannot name a variable that holds the key of a provider.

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

- Each event reads the settings files of the project and the files that hooks name. These are
  at most 1000 files of 4 MiB.
- A hook that changes files beside itself switches itself off, unless they are logs, locks
  or temporary files.
- Between the check and the start of a program there is a moment in which a file can change.
