# Security

## What protects you, in order

1. **The operating system.** The agent can do what its account can do. Give a
   daemon an account with few rights. With `sandbox.enabled` the system also limits
   each command, see [below](#the-sandbox). The rest reduces mistakes and abuse.
2. **The policy engine** (`crates/agent/src/policy.rs`). It judges every tool
   call before it runs, from what the call would do. The model cannot
   influence the result, and text it reads is never an authorization.
3. **Approvals** by a person, bound to the exact operation that was shown. If
   the operation differs in any way, the approval does not apply. Nobody
   answering means no.

## Risk classes

| Class | Examples | read_only | interactive | supervised | autonomous |
| --- | --- | --- | --- | --- | --- |
| R0 observe | read files, status | runs | runs | runs | runs |
| R1 harmless | `git log`, a GET request, incident notes | runs | runs | runs | runs |
| R2 bounded | edit in the workspace, configured remediation | refused | asks | asks | runs |
| R3 significant | unknown commands, writes elsewhere | refused | asks | asks | asks |
| R4 dangerous | recursive deletion, service changes | refused | asks | asks | asks |
| R5 forbidden | bypassing the agent's own controls | refused | refused | refused | refused |

Commands are classified by an allowlist of programs and of their options: what is not known to be
harmless, or cannot be read with certainty, is R3 or higher ([ADR 59](docs/adr/0059-how-commands-are-classed.md)). `interactive` may accept edits inside the workspace with
`policy.auto_accept_edits`. Permission rules can allow single actions up to R3 beforehand; R4
always asks. `supervised` is meant for the daemon, where the
question waits for somebody to connect. Remediation actions that an operator
wrote into the configuration run by themselves within their limits.

The person at a session can accept edits inside the workspace for that session
(Shift+Tab), which is the same as approving the first edit for the whole session,
but never covers files elsewhere. It ends with the daemon and is not passed on to
subagents. Switching to read only or to planning applies to the running task and its
subagents at once. Permitting more takes control of the session; any operator can lower it.
Only a person's answer to the plan, or a changed mode, ends planning ([ADR 50](docs/adr/0050-planning.md)).

**Approval in advance** ([ADR 53](docs/adr/0053-approval-in-advance.md)) answers a question
before it is asked, nothing more. The policy decides first: R5, denied paths, `deny` rules,
the emergency pause, read only and planning refuse as before, and `ask` rules, hooks that
ask and settings of an agent still ask. Only an operator can give one, never the agent, a
hook, a project or a text. It is bound to the host, the directory and the session, reaches
subagents or schedules only if you choose that, covers nothing riskier than what you saw,
and is checked again when the call starts. R4 needs exactly the command that was shown, one
that is completely analyzed and without patterns such as `*`. If a file that a command names
has changed, you are asked again; what cannot be compared, such as `/proc/kmsg` or a very
large file, is not approved in advance. What a tool loads by itself (`terraform apply` its
directory, a playbook its roles, a build tool its build file, a script what it starts) is not
compared; for such commands of R4 a grant ends with the work or at a time. A late answer to a request is for one execution in the
current or next work of that session, within a day.

A command that you typed in the prompt counts for that work only as a plain order ("Run
`x`."). For high impact (R4), everything that you said for that work has to be such orders. Up
to R3, there may be sentences before it, and a list of words for prohibitions and doubts in
them that cannot be complete. Anything you say after it ends it, unless it is such an order
itself: another sentence, an addition, the next prompt, or an answer to a question. Your client
says what was typed and not pasted, and whoever can use your account can use such a client.
Terminals that do not mark what is pasted are recognised by the speed of eight characters or more.

A session may ask for less than the policy grants, never for more. Subagents
and sessions started by sessions have at most the rights of the one that
started them. So has the work that a session leaves for later: its schedules and monitors keep
its permission, tools and workspace, also when they name another session. The command or
address of such a monitor is judged by the same rules as if the agent used it now, and an investigation that
it starts has the same limits. What you
set up yourself is not limited by this, and neither is what sessions left before this rule.

## The agent and its own controls

File tools refuse the configuration, the data and log directories, the program
itself and its service definition; commands that name them, or that would
approve requests, resume a pause or stop the daemon, are R5. This check of
command text can be evaded by a determined program that has already been
approved, which is why the first line of defence is the account, and the sandbox if it
is on: in it these files cannot be opened. The environment and memory of
processes under `/proc` are refused in the same way. Reading a disk, the memory or another device asks, and so do
commands that show the settings of services, which can hold keys.

Writing inside `.git` with the file tools always asks, because `git` runs programs that its settings
and hooks name, also for commands that only show something. So does writing a file of the
workspace that these settings name. A repository that you copied or unpacked together with its `.git`
can bring such settings along. A clone has none of its own, but can contain a directory that `git` takes for a
repository; `git` commands in such a directory ask.

Settings files of agents in a project (`.claude`, `.healix`) are used only as
far as they forbid or ask, and changing them always asks. What is allowed comes
from the operator's own file alone. Hooks of a project run only after an operator
allowed exactly these, with the content of the scripts that they name, and they can
never allow anything ([ADR 55](docs/adr/0055-hooks-of-a-project-and-without-a-person.md)).
What a script loads from elsewhere is not compared. Writing to what such a hook runs
always asks. If an allowed hook before calls has changed, the calls that it looked at ask,
and one that fails forbids. Hooks run with the operator's
rights and see the input of tools unredacted, also those over HTTP.

Updates come from npm, only for finished versions newer than this one, and are
installed by the launcher after the program has ended. The agent cannot start
one, and no install script runs. Programs that the agent starts are not told how the program asks the launcher,
which accepts only newer versions and only the ways to go on that the program uses.

`healix policy pause` stops every action of every agent at once.
`healix policy remediation off` stops only automatic repairs. If the switch
cannot be read, it counts as pulled.

## The sandbox

Off unless you set `sandbox.enabled` ([configuration](docs/user-guide/configuration.md#sandbox),
[ADR 58](docs/adr/0058-a-sandbox-of-the-operating-system.md)). Then commands of the agent and all
that they start write only in the workspace, a temporary directory and directories that you name.
They can neither read HEALIX's settings, database and keys nor change what is in them (their permissions
are another matter, see below), and have no network unless you open it. If
the system cannot do that, commands are refused. It replaces no question and no rule.

It uses Landlock and seccomp on Linux 6.2 or later and Seatbelt on macOS. There is none on Windows.

It does not protect from:

- **What is left in the workspace and in directories that you open.** A command can change a `Makefile`, scripts,
  `.git/hooks` or `.git/config` there, or programs in `~/.cargo/bin` if you open `~/.cargo`, and you or an
  allowed hook may run them later, outside.
- **Reading.** What is not closed can be read: `~/.npmrc`, `~/.kube/config`, tokens in other places,
  variables that `scrub_env` does not name. Without a network a command cannot send it, but the model
  sees what a command prints, and reading a page and searching the web, which HEALIX does itself, can carry
  something out. Add `denyRead`. Names, sizes and times of closed files stay visible.
- **The network, once it is open.** Then a command can send what it can read to any address, also to
  services on this computer.
- **Everything outside of it:** hooks, MCP servers, the status line, remediation actions and monitors
  that a person has set up, and the tools for files, which the policy judges.
- **Using up** disk, memory or processor time.
- **Permissions and times of files, on Linux.** A command can change those of every file of its account,
  also outside of the workspace and also of HEALIX's files: Landlock does not know these calls, and
  hardly any program works without them. It could lock you out of a file, or open one to other
  accounts of the computer. It cannot change what is in it, who owns it, its flags or its attributes, and
  cannot give a program the rights of its owner. HEALIX makes its directories, `settings.json` and its
  database inaccessible to other accounts again whenever it starts; until then they stay as a command left them. Rights of a group stay also after a start, because
  they may be yours: if other people share the group of your account, look at `ls -l ~/.healix`.
- **Settings of a project that a command changes.** If only the project has switched the sandbox on or closed
  something, a command can edit that file. This has no effect while HEALIX runs, but after a restart. What you
  rely on belongs in your own settings.
- **Errors of the kernel.** It is the same kernel; for hostile programs use a virtual machine.
- **Other programs of the account.** On Linux before 6.12 a command can end them, also HEALIX;
  `healix doctor` says so. On every Linux it can make them slower, and reach shared memory (System V) that they
  have left open for the account.
- **Files that you create later**, for programs that run already. What `denyRead` names cannot be
  made by a command, and is closed for the commands that start after it exists.

## Text from outside

Output of commands, logs, web pages, MCP servers and incidents is marked as
data before a model sees it, and the marker cannot be closed from inside.
Control sequences are removed before anything is shown in a terminal. This
makes prompt injection harder, not impossible; the policy does not depend on it.

Reading a page and searching the web (only with a service in `healix.search`) are R1 and run
without a question. Both can carry something out: an address to any host, a query to the
search service. `allow_hosts`, or `ask` rules for `WebFetch` and `WebSearch`, limit that.
The key of the search service goes only to its own scheme, host and port.

## Secrets

The key of a model provider or of the search service may be in `settings.json`, which is
written with mode 600; the agent's file tools may not read that file. Every other secret, and that
key if you like, is a reference (`env:`, `file:`, `command:`) that is resolved when
used.
Known secret values and common key formats are replaced before anything is
stored, logged, listed, exported or sent. Variables named by references and by
`execution.scrub_env` are removed from child processes. The database itself is
not encrypted: conversations are stored as they were, after redaction, readable
only by the owner of the files. Use disk encryption if you need it.

## Who can connect

- **Local:** a Unix socket or a named pipe that only the daemon's account can
  open. `daemon.operators` and `daemon.observers` add accounts on Linux; the
  kernel says who is connecting. There is no TCP port by default.
- **Optional web transport.** Only the operator can enable it. Use a private
  data directory, require authentication even on loopback and use TLS on
  external interfaces. Keep private keys outside workspaces. Protect the
  terminal and the JSON output of login commands. They contain a short-lived
  code. Never forward that output to logs. The issuing command refuses agent
  children. Sandboxed tools cannot write the private verifier. An unrestricted
  process with the operator's account remains trusted. A browser sends a cookie
  to every port of a host, so another program on the machine can read it. The
  cookie alone opens nothing: the page holds a second secret for its own
  address and tab. A program that can read the browser's storage or memory
  has both. A dedicated host name with HTTPS keeps the cookie from the others
  too. A trusted
  proxy must overwrite forwarded headers. See [ADR 69](docs/adr/0069-browser-transport.md).
- **SSH:** the system's `ssh` with its configuration and host key check. HEALIX
  never turns that check off and forwards the agent only if you ask for it.
- **Kubernetes:** `kubectl exec` with your own rights. See
  [access-role.yaml](examples/kubernetes/access-role.yaml).

Restrictions are enforced by the daemon that owns the session. A dashboard
that hides a button is a convenience. Each daemon has a permanent identity;
if another one answers under a known name, the connection is refused until
`healix remote trust`. If a pod is replaced, you are told.

## Audit

Decisions, approvals, each use of an approval in advance, and changes are in an append-only log in which each entry
contains the hash of the one before it. `healix data check` verifies it. A
person with write access to the file could rebuild the whole chain, so export
it (`healix --json audit`) if you must prove something to others.

## Learning

HEALIX may propose runbooks from incidents. A proposal does nothing until an
operator has approved and activated it. It cannot change policy, configuration
or the program.

## Known limits

- Without the [sandbox](#the-sandbox), which is off by default and missing on Windows, an approved
  command runs with all rights of the account.
- Programs that the agent starts are recognized by a mark in their environment and
  by the processes they come from, and may only watch. A program that takes pains to
  hide where it comes from, for example through a task scheduler or by removing the
  mark and outliving those that started it, is not recognized. Without the sandbox it has
  all rights of the account anyway, also to the files of HEALIX; in it, it reaches no socket.
- On Windows, only the daemon's own account, SYSTEM and administrators can be
  let in; there is no list of operators.
- Release files have checksums and build provenance, but no Authenticode
  signature.
- `policy.allow_private_hosts` is on, because monitoring needs it. Turn it off
  where the agent must not reach internal services.

## Reporting

Please use GitHub's private vulnerability reporting for this repository and
not a public issue.
