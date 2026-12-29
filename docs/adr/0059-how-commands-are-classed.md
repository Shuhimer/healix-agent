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

**R0 and R1 are only for lines in which the value of every word is certain. Everything else asks.** This is the default,
not one more case: a form that nobody thought of is uncertain by itself. It took two reviews to turn it round; before,
the reader listed what is dangerous in a word.

### Reading a line

`command/words.rs` takes a line apart as a POSIX shell does, and says of each word what is
known: its text, whether an expansion could make another word or several words of it, whether it is a pattern.
Forms that are not known, those
that run or assign something, control flow and redirection into files are at least R3. Certain are:

- text, in quotes or not, and what braces make of it;
- `$HOME` and `$PWD` at the beginning of a word in double quotes. Without quotes the shell splits their value and
  compares it with files, so there only if the real value has no blank and no pattern character, and for `$PWD` only before any `cd`;
- a pattern as an operand of a program that takes files, if no name that it can find begins like an option: it begins with
  other text, stands behind `--`, or the files that are there show it. As the value of an option it is not
  certain, because only the first name would be the value;
- a pattern that finds no file, as the shell passes it on as it is.

`echo` alone may have any words, because it does nothing with them. The programs that are harmless with any argument take a pattern
also behind an option: which files it means is looked up, and no value makes them do something else.
A line that goes on in the middle of a word is R3 as well, because the reader would see two parts of what the shell sees
as one. In PowerShell and `cmd` everything that is not plain text or a simple quoted text is R3,
because no reader for them was written and tried. Since [ADR 78](0078-making-and-removing-files-on-windows.md) that holds but for
some forms that make directories and empty files or remove files of the session. What a rule is compared with comes from the same reading as the class; if that
fails, no rule that allows matches.

A test makes random lines out of quotes, expansions, options and redirections. No such line may make the program fail, and the words of each
harmless line for `sh` are compared with those that `bash` gives to the programs.

A line of more than 64 KiB, or with more than 16 commands in each other, is not certain and asks.

### Judging a program

1. Few programs are harmless with **any** argument, but for the few options with which they take names from a file. Only these are low without looking further, and
   only these (and `echo` and the like) may follow `xargs`, which adds words that nobody has seen.
   A program that shows contents is low after `xargs` only if the names come from a program that finds files,
   with options that leave the names as they are, and not from a file or the input of the call.
2. For the others there is a **list of options that are known to be harmless**
   (`command/programs.rs`). An option that is not on it, also a shortened one or one of a newer version, is
   R3. A list of dangerous options would be wrong with each new version of a program. What looks like an option of
   `git` counts as one also behind `--`, which can be the value of the option before it. Where a program has two ways to read its
   options (`ps`), both have to be harmless. Some systems end the options at the first other word, so an option after it
   asks where that word would then be a script or a file to write (`sed`, `uniq`).
3. Languages of programs (`sed`, `find`, `awk`) are low only in the forms that can be read here;
   `awk` is not read at all.
4. `git` is low for commands that show something, also with `-C DIR` and `--no-pager`, without
   options that start a program. Configuration of a repository can name programs, so *writing* it is what asks:
   everything inside `.git`, a `.git` file and the directories that it leads to, like the settings of an
   agent, and the files of the workspace that the settings of its repository name. A directory that `git` takes for a
   repository without being called `.git` asks too, because a clone can contain one.
5. `curl` is low for what the web tool would do: `http` or `https`, plain addresses that the policy allows,
   no writing, no files, no configuration. It does not follow redirects (`-L`) without a question, because nobody knows
   where they lead. An address that is closed is recognized as a number or a known name. The name of another
   host is not looked up, because asking the name server would already tell somebody something before the policy decided; so a name
   that stands for a closed address is not noticed. With restricted addresses `curl` asks in any case.
6. In PowerShell only cmdlets that are listed with their parameters are low (`command/cmdlets.rs`). A name with
   `Get-` says nothing: others ask, and so do drives that are no file system, such as `Env:`.
7. What shows the settings of services asks, because keys stand there as in the environment of a process: `systemctl cat` and `show`
   (but for properties that are known to be harmless), `docker inspect`, `kubectl describe`, `kubectl cluster-info dump`, a revision of `kubectl rollout history` and
   `kubectl get -o yaml` or `json`.
8. Classes that an operator wrote apply only to words that are certain.
9. `mkdir` and `touch` are R2, and the policy looks at where the directories and files are made
   ([ADR 71](0071-work-that-nobody-watches.md)). `rm` and `cp` of files that the session made are R2 as well
   ([ADR 73](0073-files-that-a-session-made.md)).

A rule that allows (`Bash(npm run *)`) counts only for a line that could be taken apart, and looks
through other commands (`timeout 5 …`) only with options that are known. One that forbids or asks finds its
command in every form that it may have. Where a line is worse than each of its commands, such as when one gives
another the names of files, no such rule is enough.

A rule that allows counts only where the command runs in the workspace or in a directory of `write_paths`. The
words `cargo check` say nothing about whose project it is, and in a directory that was downloaded they start the code of somebody else.
`cwd` of the call and each `cd` before the command count alike; as a `cd` can fail, the directory before it counts as well.
This holds for every such rule, also for `Bash` without a pattern. Rules that forbid or ask count everywhere.
Only `cwd` and `cd` in the line itself are seen. A program that changes the directory by an option or inside (`npm --prefix`,
`env -C`, `sh -c 'cd …'`) is not, so a rule as broad as `Bash(npm *)` or `Bash` permits that too.

"For this session" has the same limit, for every tool that runs a command. A call that runs elsewhere does not offer it,
and an answer that was given in the workspace does not count for it. That is looked at with each call, so an earlier
answer cannot reach further either. Here every command counts, also one that only reads: it was asked about for a reason.
Where the directories of a script cannot be read from its words, the answer holds only when it is started in the workspace itself.

### Files that a command names

Words are resolved from where the command runs: `cwd`, each target of `cd`, and `git -C`. `cd` with more than one
directory or with options that are not known asks, because shells differ in what they make of it.
Patterns are expanded. A value can begin at any letter of an option such as `-xfFILE`, so each is tried.
A command that reads everything below a directory is compared with the files that are there: a closed one, a link to
one, or a name that `xargs` would take for two asks. Links are followed where the program does. One call looks at no more than 30,000 names
of files, where a path counts for 12; when that is used up it asks, so that no line keeps the
program busy. Only `rg` without options such as `--hidden`, `-u` or `-g` is not asked about for that reason, because it leaves out what `.gitignore` names.
Devices ask, but for those without content such as `/dev/null`. On Windows, files on other computers (`\\host\share`) ask before anything looks for them, because
that already sends the name of the user there; and programs that are started get
`NoDefaultCurrentDirectoryInExePath`, so that `cmd` does not prefer one from the workspace.
Paths through `/proc/self` and the directories and open files of a process ask, because they are something else for the
command than for HEALIX.
The environment and memory of processes (`/proc/*/environ`, `mem`) are closed, because variables with keys
that programs do not get can be read there.

### Commands and addresses by other ways

- A monitor that the agent makes is judged as if the agent called the tool that does the
  same (`exec`, `shell`, `http_request`, `read`). The stricter of the two answers counts, so
  allowing `monitor_create` does not allow its command. Its commands run in the
  workspace of the session, and its TCP and WebSocket connections go only to addresses that the policy allows,
  which are checked when it connects. It can name a remediation or an investigation only if the session has the tools for
  that (`remediate`, `incident_update`), and the investigation gets the limits of the session.
- Schedules and monitors of a session keep who made them (`maker` in the stored definition):
  permission, tools and workspace. The session that does the work has at most that. If one of that name
  has more, a new one is made; if it was named by the agent, the work is refused. A session
  that changes such a definition adds its limits. The check of a monitor that it does not change goes on in the directory where
  it ran, and what is judged is all that the monitor does then, not only the change. A person who changes it takes it over.
- Processes in the background belong to the session that started them; others ask.
- The variables with which the launcher of the npm package talks to its program
  are not passed on. The launcher installs only what is newer and goes on only in the ways that the
  program uses.

## Consequences

- Some ordinary commands ask that did not: words made of variables, patterns as values of options, `curl -L`, options that are not on a list. Mostly an
  `allow` rule, a class in `policy.commands` or approval in advance answers that; not where a file with
  secrets may be read.
- Others do not ask any more: `git -C`, `git grep`, `sed -n`, `tree`, `--version`.
- Who adds a program or an option has to show that nothing it does writes or runs something, and
  adds a line to the tables of tests in `command.rs`.
- Work left for later before this decision has no `maker`. It goes on as it did, because its
  rights are not known.
- What was looked up can change before the command runs: a file that a pattern finds, a link, a directory. Only the sandbox prevents that.
- That the words are right was compared with `bash` 5.2 and 3.2 only. The special forms of `zsh` were written from its manual, and nothing was compared with
  PowerShell or `cmd`.
- Not followed: files outside the repository that its settings name (they are outside the workspace and ask for that reason), and names
  from the history of `git`.
- It stays an analysis of text. A program that was approved, and what a build tool or a repository from
  elsewhere brings along, does what it wants; [the sandbox](0058-a-sandbox-of-the-operating-system.md) limits it.

Not chosen: running a real shell to take a line apart (it would run something to find out
whether it may run), and a parser for each shell as a dependency (it knows the grammar, but not which
word comes out).
