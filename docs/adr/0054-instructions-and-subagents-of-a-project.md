# 0054. Instructions and subagents of a project

Status: accepted

## Situation

People who use another coding agent have more in a project than one file of
instructions: files that take in others with `@path`, files in directories, notes
of their own in `CLAUDE.local.md`, and subagents described in `.claude/agents`.
Whoever can change the repository can change all of it. What an agent reads as an
instruction goes to a model service, so a file that names `~/.ssh/config` would
send it there. And everything at the beginning of a request that changes makes
the service read the whole conversation anew
([ADR 45](0045-requests-that-a-cache-can-reuse.md)).

## Decision

**Format.** That of Claude Code, so that nothing has to be written twice:
`AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md` and `CLAUDE.local.md`, `@path`
relative to the file, at most four files deep, not in code. If a directory has
several, all count, unless one says the same as another or only names it.

**The project** is the repository around the workspace, but never the home
directory or one above it, nor one that belongs to somebody else. Without a
repository it is the workspace.

**Files outside.** What a file of the project names outside of it, also through a
link, is not read before a person said yes. The answer is kept as for servers of
a project ([ADR 38](0038-servers-that-a-project-proposes.md)): for this project and
the real place of the file, so that a link that leads elsewhere is a new question. It
covers that file, not what it names in turn. The person's own `AGENTS.md` may name
anything. What the policy does not permit to read is never taken in, whoever names
it; nor what a rule would ask about, because nobody is asked here.

**Directories further down** are not read at the beginning. Their files are told at
the end of the conversation after a file there was read or changed with the file
tools. Which ones is worked out from the stored conversation, so a crash loses
nothing. The notice is stored before the frame says that it was told: twice is
better than never. Compacting takes them into the next beginning, except those
whose notice stays.

**Subagents.** The names and descriptions are part of the beginning, and the model
chooses one with `agent_spawn`. A definition can only take away. It gets the tools
that it names as far as the parent has them. `permissionMode` lowers the permission or
does nothing: `plan`, `dontAsk` and what is unknown mean read only, `default` means
asking, `acceptEdits`, `auto` and `bypassPermissions` have no effect. A tool that is given
in part, `Bash(git *)`, is not given, because a part cannot be expressed per
session and the whole would be more than was meant. If no tool is left, it does not
start. The result is stored as the settings of its session, so it holds after a
restart and for its own subagents. A model must be in the settings; otherwise that of
the session is used, and it is said once.

**Everything that is left out is said**, with the reason: to the model where it
matters, to the person in `/memory`, `/context` and `/agents`.

## Consequences

Files that a shell command, `grep` or `glob` reads do not bring in the
instructions of their directory.

An allowed file can change without a new question, as the program behind an approved
server can.

Both `AGENTS.md` and `CLAUDE.md` count here. Claude Code reads the first only if there is
no second.

Sizes are limited: 16,000 bytes of a file, 32,000 at the beginning, where files near the
workspace go first, 8,000 of a directory further down and 32,000 of all of those, 6,000 for
the list of subagents.
