# 0059. How commands are classed

Status: accepted

## Situation

[ADR 3](0003-risk-classes-and-policy.md) says that commands are matched against a list of what
is known to be harmless, and everything else needs approval. A program is seldom harmless
with every option, a shell has more ways to write a word than a simple reader knows, and a
command can come to run by other ways than the tools for commands: from a monitor, from a schedule, or
from a file that `git` reads. Each part had its own answer to that.

## Decision

**A command is never classed lower than what it does. What is not surely understood is R3.**
A question too many is a nuisance, one too few cannot be taken back.

### Reading a line

`command/words.rs` takes a line apart as a POSIX shell does, and says of each word what is
known: its text, whether an expansion could make another word or several words of it, whether it is a pattern.
Expansion that can only be a value (`$HOME`, `$PWD`) stays readable. Forms that are not known, those
that run or assign something, control flow and redirection into files are at least R3.
In PowerShell and `cmd` everything that is not plain text or a simple quoted text is R3,
because no reader for them was written and tried.

### Judging a program

1. Few programs are harmless with **any** argument. Only these are low without looking further, and
   only these (and `echo` and the like) may follow `xargs`, which adds words that nobody has seen.
   A program that shows contents is low after `xargs` only if the names come from a program that finds files.
2. For the others there is a **list of options that are known to be harmless**
   (`command/programs.rs`). An option that is not on it, also a shortened one or one of a newer version, is
   R3. A list of dangerous options would be wrong with each new version of a program.
3. Languages of programs (`sed`, `find`, `awk`) are low only in the forms that can be read here;
   `awk` is not read at all.
4. `git` is low for commands that show something, also with `-C DIR` and `--no-pager`, without
   options that start a program. Configuration of a repository can name programs, so *writing* it is what asks:
   everything inside `.git`, a `.git` file and the directories that it leads to, like the settings of an
   agent. A directory that looks like a bare repository without being the one of the workspace asks too.
5. `curl` is low for what the web tool would do: `http` or `https`, plain addresses that the policy allows,
   no writing, no files, no configuration.
6. Classes that an operator wrote apply only to words that are certain.

A rule that allows (`Bash(npm run *)`) counts only for a line that could be taken apart, and looks
through other commands (`timeout 5 …`) only with options that are known. One that forbids or asks finds its
command in every form that it may have.

### Files that a command names

Words are resolved from where the command runs: `cwd`, each target of `cd`, and `git -C`.
Patterns are expanded. A command that reads everything below a directory with closed files asks.
The environment and memory of processes (`/proc/*/environ`, `mem`) are closed, because variables with keys
that programs do not get can be read there.

### Commands and addresses by other ways

- A monitor that the agent makes is judged as if the agent called the tool that does the
  same (`exec`, `shell`, `http_request`, `read`). The stricter of the two answers counts, so
  allowing `monitor_create` does not allow its command. Its commands run in the
  workspace of the session, and its TCP and WebSocket connections go only to addresses that the policy allows,
  which are checked when it connects.
- Schedules and monitors of a session keep who made them (`maker` in the stored definition):
  permission, tools and workspace. The session that does the work has at most that. If one of that name
  has more, a new one is made; if it was named by the agent, the work is refused. A session
  that changes such a definition adds its limits. A person who changes it takes it over.
- Processes in the background belong to the session that started them; others ask.
- The variables with which the launcher of the npm package talks to its program
  are not passed on. The launcher installs only what is newer and goes on only in the ways that the
  program uses.

## Consequences

- Some ordinary commands ask that did not: patterns without `./` or `--` before them for programs whose
  options matter (`sort *.txt`), words made of variables, options that are not on a list. Mostly an
  `allow` rule, a class in `policy.commands` or approval in advance answers that; not where a file with
  secrets may be read.
- Others do not ask any more: `git -C`, `git grep`, `sed -n`, `tree`, `--version`.
- Who adds a program or an option has to show that nothing it does writes or runs something, and
  adds a line to the tables of tests in `command.rs`.
- Work left for later before this decision has no `maker`. It goes on as it did, because its
  rights are not known.
- It stays an analysis of text. A program that was approved, and what a build tool or a repository from
  elsewhere brings along, does what it wants; [the sandbox](0058-a-sandbox-of-the-operating-system.md) limits it.

Not chosen: running a real shell to take a line apart (it would run something to find out
whether it may run), and a parser for each shell as a dependency (it knows the grammar, but not which
word comes out).
