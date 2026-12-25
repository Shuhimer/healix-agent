# 0058. A sandbox of the operating system for commands

Status: accepted

## Situation

An approved command had all rights of the account. Since approvals can be given in advance
([ADR 53](0053-approval-in-advance.md)), commands run around the clock and nobody looks. The
analysis of a command says what it is meant to do, not what the program really does. SPEC.md
excluded "its own sandbox". A person decided on 2026-12-25 that one belongs in 0.1.5.

What was excluded stays excluded: HEALIX invents no isolation. It asks the operating system for
one that is there, and refuses when it is not.

## Decision

**It is switched on with the keys of Claude Code** (`sandbox.enabled`), off by default. Then
`exec`, `shell`, `process_start` and `terminal` run with this, and so does all that they start:

- Writing only in the workspace, a temporary directory of the session (`TMPDIR`),
  `permissions.additionalDirectories` and `sandbox.filesystem.allowWrite`.
- HEALIX's own files (settings, database, logs, sockets, files that `file:` references name) can be
  neither read nor changed (on Linux but for their permissions and times, see below), except the skills, which are readable. Of the worktrees only
  that of the session is open.
- The usual places of credentials (`~/.ssh`, `~/.aws` …) are closed, as in Claude Code, unless
  `credentials.preset` is `none`. Everything else is readable.
- No network, or with `healix.execution.sandbox_network` all of it. Never Unix sockets: a
  container service, the service manager or the daemon behind one would do things outside for
  the command.

**Fail closed.** If it is wanted and not available, commands are denied, before anybody is asked.
`failIfUnavailable: false` in the person's own file runs them without it, and each result says
so. This default is the opposite of Claude Code's: an old file must not mean less than it says.

**It decides nothing.** The policy, grants and hooks come first and do not know whether there is
a sandbox. No question is left out because of it.

**A project can only tighten:** `enabled: true`, `denyRead`, `denyWrite` and `credentials`. As
with deny rules, what it has closed stays closed until the program is restarted.

### Linux: Landlock and seccomp

Both are parts of the kernel for processes that limit themselves. They need no rights, no
installed program and no user namespaces, and nothing can take them off again. A thread of its own limits
itself, starts the program and ends. So the rest of HEALIX is not limited, no code runs between
`fork` and `exec`, and it works for terminals, whose library starts programs itself.

- Landlock knows only what is allowed, always with everything below. To leave something out,
  everything beside it is allowed instead. The price: in a directory that directly contains
  something closed, nothing new can be made, and what is made beside it later cannot be read by
  programs that run already. HEALIX names these directories.
- Version 3 (Linux 6.2) is the least: before it, files elsewhere could be emptied. Whether it is
  there is tried in a thread, not read from the version of the kernel. Version 5 (6.10) adds commands to
  devices, version 6 (6.12) signals to programs outside. What is missing is told.
- seccomp refuses sockets, `io_uring` (which opens some past it), typing into a terminal
  (`TIOCSTI`), limits of other programs (`prlimit`, which can end them), the keys that the kernel
  keeps, and calls that change the kernel; on x86_64 also by their x32 numbers. Programs for
  32 bit are ended.
- Landlock does not see what changes a file without opening it for writing. seccomp refuses another owner, the
  setuid and setgid bits, attributes, flags such as "immutable", and subvolumes of btrfs. `openat2` hides its
  arguments from a filter, so it seems to be missing, as before Linux 5.6.
- **Permissions and times stay changeable, for every file of the account.** A filter sees the address of a path and not
  the path, and `cp`, `tar`, `git`, `cargo` and every installer call `chmod`. So a command can lock a person out of a
  file elsewhere or open it to other accounts. It cannot read or change what is in it. At each start HEALIX takes
  the rights of others to its own directories, `settings.json` and database away. Only those: a command could have given them, and
  nobody can tell whether it was the person. Rights of a group stay, because people let services in that way; a command
  can give them just as well, which matters where accounts share a group. Files of another account were not opened by a command.
- An administrator keeps four rights: to use files of others, where Landlock permits it, low ports,
  broadcasts and locked memory. Without the others he cannot read the memory of others, become
  another account, or change files that belong to one.

**Not bubblewrap.** It hides better, because what is closed does not exist inside. But it
has to be installed, and it needs user namespaces, which Ubuntu 24.04 and most containers
refuse. A network namespace needs them as well. The sandbox would be missing where a daemon runs.

### macOS: Seatbelt

`/usr/bin/sandbox-exec` with a profile that forbids by default. Apple calls the program deprecated, uses
the mechanism itself, and has nothing else for programs that are not an app. Other agents rely on it too.

Terminals are closed but for the one that `terminal` makes, so nothing can be read from or typed into that of the
person. `com.apple.SecurityServer` is closed with the network open as well, because it gives out what is in the
Keychain; certificates are judged by `trustd`, which is open. A path with control characters or one that is not
UTF-8 is refused, because a profile may read it in another way. What exists is closed under every
spelling, because the system knows the one on the disk; what does not exist yet, in small and capital letters.

### Windows: not available

AppContainer changes permissions of the person's files and breaks most development tools; job
objects and restricted tokens do not keep a program from writing where the account may. Neither
would keep the promise, so there it says "not available".

## Which programs are inside

| | |
| --- | --- |
| Commands of the agent and of subagents, and those that a person types with `!` | inside; it is the same tool |
| Commands of monitors that the agent has created | inside, without a workspace: only the temporary directory is writable. If there was a sandbox, the monitor keeps that and the workspace in which it was made, so what that project asks for applies |
| Prompts that the agent leaves for later (schedules, monitors that ask it), investigations of what its monitors or itself reported, and work that it gives to another session | with a sandbox only in a session of the workspace of the agent, whether it exists or is made for it, because its workspace is where its commands may write. Looked at when it is stored, and again when it runs. Without a sandbox there by then, it does not run |
| Work handed off to a new session, and subagents | they have the workspace and the permissions of the one that began them |
| git that HEALIX runs for the state of a workspace and for new worktrees | inside, and not at all where commands are refused. The settings of a repository name programs, and a command can write them |
| Hooks, status line, commands for secrets | outside: a person wrote or allowed them |
| MCP servers | outside: a person configured them, and they need their network and files |
| Remediation actions, monitors of a person | outside: they repair the system, which is what the sandbox prevents. The agent can choose an action, not what it does |
| Tools for files and the web | not programs; the policy judges each call |

A linked worktree can commit: of its repository `objects`, `refs`, `logs` and its own part are
writable, not `hooks` and `config`. The file that says where the repository is belongs to the
workspace, so it counts only if the repository names this workspace too.

## What one command leaves for the next

The limits of a command are found anew each time, and what an earlier one has done must not widen them.

- **Links.** What is open for writing has a name, and where commands can write, one of them could put a link in
  its place. So HEALIX remembers in the database where commands could ever write. A link on the way to a workspace or
  to a named directory that lies in such a place is refused, with commands and the tools for files, also
  after a restart. Only the real name goes to the operating system, and if it became a link meanwhile, it opens
  nothing. The same holds for the parts of a repository that worktrees share. A link in place of a directory that was open
  itself is the person's, who has moved it, unless what contains it was open too: no command can replace the directory that it was
  given. What lies in a place that is known is not noted, so a command cannot fill the list; at 1000 places nothing
  runs in a new one, and `healix data forget-places` clears it. Fixing the real name for good was the alternative; it would
  refuse links that a person changes on purpose, such as one to the current release.
- **What closes** may be a link. Then the link and what it leads to are closed, and nobody can take the link
  away. What does not exist yet cannot be made, or whoever made it could keep a way to what is written there later.
- **Settings of a project** that cannot be read refuse commands, as they did before there was a sandbox. HEALIX's own git and
  monitors of the agent are refused only if there could have been a sandbox: the person has it on, commands were in it in
  this workspace before (that is what the list of places tells), or the monitor was made with one. Otherwise nobody
  ever wanted one, and a broken file changes nothing for them.
- **What a monitor or schedule keeps** is stored only with a sandbox, because earlier versions refuse definitions with fields
  that they do not know. An edit of the agent adds to it. An edit of a person renews it: what applies in that
  workspace now is what counts, also if that is no sandbox.

## Keys that exist elsewhere and not here

What would only loosen (`excludedCommands`, `allowRead`, `allowedDomains` without a network …) is
noted and has no effect. What would protect (`ask`, wildcards within a path, `deniedDomains` with
a network, keys that nobody knows yet) must be corrected before the file can be used, because
somebody would rely on it. In a file of a project this counts as soon as anybody has switched the sandbox on, but
for its keys for the network, which are only logged: the person has decided about that.

## What can go wrong

Each of these has a test in `crates/platform/tests/sandbox.rs`, beside the code, or in
`crates/{agent,server,ops}/tests`. A test that needs the sandbox fails where there is none.

| State or order | What happens |
| --- | --- |
| No Landlock, an old one, or gone since the program began | nothing starts |
| Accepted by an emulated kernel without effect | noticed when it is tried; refused |
| A link in the workspace leads out, or takes the place of a directory while a command starts | closed |
| A closed file is moved, linked, or its directory renamed, for the next command | refused |
| A directory that is open, a workspace inside another one, or a part of a repository is replaced by a link, also before a restart | refused, or opens nothing |
| The link that `denyRead` names is removed or replaced; a closed file is made before the person makes it | refused |
| `.git` of a directory in a repository is a link when a worktree is made | refused |
| The settings of the project are broken by a command while git has a program to run | git does not run |
| They are broken where nobody ever wanted a sandbox | as without one |
| The agent names a session of another project for later, or somebody makes one by that name before the time has come | refused; does not run |
| An agent without a sandbox changes a schedule that was made with one | it stays in its workspace |
| The incident was looked into by a session elsewhere before | another session, in the workspace of the monitor |
| A person moves a project and leaves a link | works |
| The list of places is full | nothing runs in a new place |
| The session of a monitor is gone, or its project has changed | the monitor stays inside |
| Owners, special permissions, flags and attributes of files outside; limits of programs outside; kernel keys | refused |
| Children, background, another session of processes, terminals | inside |
| The workspace contains HEALIX's files, or is a worktree in them | those stay closed, the worktree is open |
| The project switches it off, widens it, or takes back what it had closed | no effect |
| A forged link to a repository | opens nothing |
| A repository names a program for `git status`, or has a hook for checkouts | runs inside |
| A session is deleted | its temporary files are removed when the next one needs some |

## Not chosen

- `autoAllowBashIfSandboxed`: to ask less because of the sandbox. A command can still destroy the
  workspace. Grants say what need not be asked.
- A way out for one command. Commands that need more are for the person's own terminal, or for
  `allowWrite`.
- A network for some addresses. It needs a proxy that every program respects or that reads
  encrypted traffic.
- Saying that the sandbox was the reason of a failure. Programs report it like any other refusal, so
  the result says what applied and leaves the conclusion.

## Consequences

- `cargo`, `npm` and others cannot write their caches in the home directory or download, until a
  person allows both.
- `sudo`, `ssh-agent`, `docker`, and programs with a sandbox of their own do not work inside.
- A project that has `enabled: true` for Claude Code has it here too. On Windows its commands are
  refused, unless the person's own file says `failIfUnavailable: false`.
- What a command leaves in the workspace can still be run outside later, by a person or a hook.
- What only a project has asked for ends with a restart if a command has changed its file. Keeping it for good
  would keep a person from changing it too.
