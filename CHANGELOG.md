# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Manage browser sessions, recover unsent text after signing back into a
  restarted daemon, and recall the last prompt with Up. File approvals
  keep actions visible while reviewing changes. The browser also remembers
  appearance on refresh, recognizes plain HTTPS links and accepts early login input.

- Drag browser tabs to arrange up to four sessions and resize each split, the sidebar and the activity rail independently.

- Inspect a foreground command left by a killed daemon or standalone run
  with `healix task show ID` and request a stop after identity checks.

### Fixed

- Recognize live foreground and background commands after a shell replaces
  itself with another executable. Keep refusing stops without a verified
  process identity, including older foreground records.
- Use the local calling directory for new scheduled prompts and monitor
  investigations. Show the execution directory and denied action counts
  in schedule commands, including `schedule show NAME`. Restart older
  daemons before upgrading to database schema 17.
- Report empty model replies in the CLI, web and JSON. An unanswered
  `run` without tool work exits with code 1. Preserve completed tool work
  and warn when its final text is missing.

### Security

- Mask passphrases, names such as `DB_PASS` and `TOKEN_GITHUB`, Stripe and
  encryption keys, and likely secrets in other uppercase `*_KEY` assignments.
  Rotate affected credentials if they appeared in previous sessions.
- Mask assigned tokens, credentials and service keys in text and structured data.
  Earlier conversations, exports and backups may still contain exposed values.
  Rotate affected tokens and credentials. Existing records are unchanged.

## [0.1.9] - 2027-01-02

### Changed

- Let backups wait briefly for a transcript deletion before taking a snapshot.
- Keep a brief lease lookup from rejecting a current approval or refusal.
- Avoid a lock inversion between dashboard client lookup and new connections.
- Bound writer admission before interactive changes, expose request
  receipts and distinguish daemon startup from readiness during a lock.

- Keep reconnecting after extended browser outages. Prioritize visible
  sessions, confirm sign-out with pending input and show disk pressure,
  buffered outcomes and sessions needing recovery.

- Retry a failed browser tab without submitting a prompt. Keep the reading
  position on reconnect, page through older messages and search session
  history on the daemon. Show delayed submissions and storage contention.
- Show the workspace folder in chat titles, keep child timers advancing,
  and omit uncertain line counts. Render italics and visible link destinations
  in styled replies. Restore Ctrl+Z and fg for eligible npm launches.

- Group browser sessions by project, mark favorites, close finished tabs
  and optionally restore read-only panes on reload. Inspect code, patches,
  approvals and draft images full screen. Show elapsed time and task
  results. Deliver long chat histories in bounded groups when negotiated.

- Find loaded chat messages and pending session requests on the web.
  Review activity beside wide chats, opt into private alerts and preview
  an image before sending it from a phone or desktop.

### Fixed

- Reserve storage capacity for lease renewal and saving outcomes. Back up
  committed conversations on a separate reader, defer transcript cleanup
  during backup, and report writer delays and WAL progress in daemon
  status, doctor and the browser.
- Withdraw live approval prompts after a session loses its lease. Reject
  stale decisions before they can authorize a change or create a grant.

- Retry crash-history cleanup when a database writer spans the two-minute
  startup checkpoint. Keep the daemon available during contention.
- Isolate unreadable conversations during daemon recovery. Check and release
  restored sessions explicitly. Protect the first terminal write and report
  recovery holds, pending outcome age and disk pressure.

- Keep other web sessions accessible during database contention. Report
  pending task outcomes and block automatic replay after a failed final
  write when the local recovery marker survives.

- Keep sentences and pasted text at approval prompts as drafts. Open the
  denial reason immediately with R and keep it tied to the current request.

## [0.1.8] - 2026-12-31

### Added

- Add SDK session settings, task effort, local model discovery, branching,
  compaction and confirmed per-file restoration.
- Render Markdown in streaming and replayed web conversations. Keep commands, decisions and diffs literal.

- Search shared terminal and web command help, inspect session and approval
  status, bind function keys to views and review or restore one recorded
  file. Add more fenced code languages and browser session controls.

- Highlight common code fences and suspend a foreground Unix daemon
  client with Ctrl+Z. Reduce duplicate title requests and workspace
  observations. Optionally use temporary OpenRouter session affinity.

- Follow live child output, inspect optional OpenRouter public summaries
  and move supported commands to background jobs without restarting them.

- Prepare one Shift+Tab approval with `/permissions shortcut`. Select
  isolated checks or refuse other prompts in chat and the browser.
  Starting work invalidates unused approval previews.

- Inspect commands, child runs and public reasoning summaries from chat
  and the browser. Stop individual supported runs with current control.
- Choose a terminal theme, status title and optional focus alerts.
  The interface now follows the locale unless configured explicitly.
- See which child requested approval. Decline once, explain a refusal
  or decline and interrupt the current task when supported.

- Choose reasoning effort in the terminal or browser, or override it for one task.
- Use medium reasoning effort on supported models and try lower levels
  when a provider explicitly rejects the requested level.
- Choose a model and approval mode for an idle browser session from
  the composer, `/model` or `/permissions`. The server checks control and
  the settings you saw before applying a change.
- Cycle through asking, accepting edits, auto-approval and planning with
  Shift+Tab. The key activates the next-task file scope immediately.
  Use `/permissions` to review other options.

- Check recall across 2 to 100 turns in one session with the optional
  developer command `cargo xtask test-models --endurance-turns`.

- Check local sandbox support separately from the current workspace with
  `healix doctor --for sandbox`. It fails if commands would run unprotected.
- See active tools and the number of edited files in chat and the dashboard.
  Check the session cost with `/session`. The terminal shows provider retry
  delays and warns when a result has not reached the database.
- Pin browser tabs and view up to four sessions together. Review each
  session's file changes and request Git status for its working tree.
- Limit local prompt recall to a session, exclude prefixes or disable it.
  Doctor reports damaged entries without showing their contents.

- Review the current auto-approval scope and recent decisions with
  `/permissions` in chat or the web. Dashboard session details show the scope.

- Choose how to send a browser prompt during work. The default follows
  the session server's `execution.while_busy` setting.
- Search sessions by ID, name or title and filter by directory or activity with
  `session list`. The CLI and SDK can list sessions beyond the first 5,000.

- Check local readiness with `doctor --for coding|daemon|monitoring|web`.
  A new `run` no longer leaves an empty session when no model is configured.

### Changed

- Separate session control, event handling and tool execution into smaller
  modules. Browser timelines can now be tested without a connection or a DOM.

- Resume meaningful work with `healix continue`, run a prompt with `-p`,
  import Codex profile model preferences and share file search indexes.
  Improve command suggestions and Korean model setup errors.

### Fixed

- Keep Windows key input responsive when the activity inspector redraws after a resize.

- Keep the command exit status when a reader such as `head` closes a status report or run stream early.

- Show the first reply promptly, even between sparse fragments or while
  another terminal holds the recall lock. Keep the end of long shell output.
- Close interrupted approvals, preserve styles on wrapped lines and accept
  pasted provider addresses in setup.
- Keep opaque reasoning off disk for new turns and mask editable replay.
  Explicit shell invocations retain the higher risk of their command body.

- Explain numeric options, IP addresses, settings errors and model selection
  in Korean. Provider tests show the error below the table so the column
  width cannot hide its detail.
- Recover rejected terminal prompts with their pictures. Check missing task
  receipts in chat and web without automatically resending a prompt.
- Return the full answer from `run`, `task show`, `task wait` and the TypeScript SDK
  when a task result exceeds the 4,000-byte preview.
- Keep every line of `healix run --stream --json` valid JSON, including the final run summary.
- `run` avoids attaching to the session just to follow a new task. Both
  `run` and `task submit` show delayed receipts on standard error and check
  for the task after a lost reply without sending the prompt again.

## [0.1.7] - 2026-12-29

### Added

- Review temporary auto-approval for ordinary source edits and selected isolated
  Cargo or npm commands with `healix --auto-approve`, `/permissions auto-approve`
  or the web session controls. Defaults are unchanged.

- Find live sessions beyond recent history in the browser and dashboard. View without claiming control and reach the parent conversation of running agents.
- Open up to eight sessions in the browser, work in two resizable panes, find
  workspace files with `@` and use session and custom commands with `/`.
- `healix usage`, `/context`, the status line and the dashboard show what OpenRouter says a request cost, without entering
  prices. Other services: `reports_cost_usd` of the provider ([ADR 80](docs/adr/0080-what-a-service-says-a-request-cost.md)).
  Schema 16.
- Attempts that failed or were stopped after the service named its price are counted.
- After an update, a daemon of the older version is replaced by the installed one when nothing is in progress in it: at the
  end of `healix update`, or when a conversation or `healix run` starts in a terminal. One line says so.
  `updates.replace_daemon` turns it off. It stays if a variable, a proxy or a directory in `PATH` that it uses is missing or
  different in your terminal, and the hint says why. On Windows only a daemon run by the service is replaced by itself.
  Daemons up to 0.1.6 need `healix daemon restart` once more
  ([ADR 79](docs/adr/0079-a-new-daemon-after-an-update.md)).
- Session protocol: `daemon.retire`.
- For developers: `cargo xtask test-models` gives a real model small pieces of work and compares with an earlier release.

### Changed

- The column "Estimated cost" is called "Cost". Amounts from entered prices are marked as estimates, and a sum of both names
  its estimated part. `--json` has `cost.reported` and `cost.estimated`.
- Report texts written by a model count in `healix usage`.
- Failed attempts that the service charged for use up `token_budget`.
- On Windows, `autonomous` no longer asks before making a directory or an empty file in the workspace, or before removing
  a small file that the session itself made, for the forms of PowerShell, `cmd` and Git for Windows listed in
  [ADR 78](docs/adr/0078-making-and-removing-files-on-windows.md). `/undo` brings removed files back.
- On Windows, `mkdir` and `touch` run directly or in `bash` now ask when it is not certain which place a path means
  (`C:x`, `a:b`, `con`, a way over a junction), or when a directly run program is not the one of Git.

### Fixed

- Resume SDK event subscriptions through brief daemon outages, recover dashboard
  history after disconnects and keep browser drafts until submission is confirmed.
- A complete model stream no longer times out and repeats the request if the service leaves the HTTP body open.
- Cleanup checks approval, lock and task deadlines with the same clock used to set them.
- Retention keeps sessions with pending or resumable work and the records needed to recover them.
- An incident and its resolution timeline entry now commit together.
- Monitors save notification queues and event acknowledgements together. Failed writes leave
  events pending and allow later events to proceed.
- The daemon retries pending monitor events without a restart, including those beyond the first
  1,000. An unreadable schedule no longer stops other schedules from resuming. Scheduled work
  waits for its attempt number to be saved.
- `healix usage` no longer cuts the cost when the terminal is narrow.
- On Windows, a line for `cmd` is judged by the names as they were written, so files in directories whose names differ only
  in capitals or similar signs are found. `curl -K` and other options in capitals are no longer taken for their small
  counterparts.
- On Windows, a file tool that writes to a name with a colon (`.claude::$INDEX_ALLOCATION\...`, `file:stream`) asks each
  time, and denied paths, rules and protected files are recognised under such names.
- A directory whose name only looks like the workspace, such as one with the sign for kelvin in place of `k`, no longer
  counts as the workspace on Windows and macOS.
- Rules that deny or ask, and `deny_paths`, ignore the case of letters in every language on Windows and macOS, not only of
  English ones.

## [0.1.6] - 2026-12-28

### Added

- Use `mcp login NAME` and `mcp logout NAME` for a single session on a local daemon.
- MCP servers connect in the background. Check progress in `mcp list` or `/mcp`.
- Personal and project Markdown rules can apply to matching files.
- Optional model rates for cost estimates in usage, chat and the dashboard.
  Schema 15 distinguishes cache writes and incomplete measurements.
- Continue a task after a turn limit from chat, the dashboard or `task resume`.
  Schedules stop at the limit even if retries are enabled.
- A plain terminal offers active sessions in the current directory when
  connected to the local daemon. Enter starts a new session by default.
  Set `healix.execution.on_start` to `new` to skip the list.
- A TypeScript SDK for standalone sessions and existing daemons, with event replay, individual decisions and examples.
- Optional authenticated WebSocket transport for the session protocol.
  It stays off by default. Each browser tab signs in with a code of its own.
- An embedded browser client for the local server with live messages, tool
  details, changes, approvals and manual control transfer.
- The end of a task names unfinished steps and requests that still wait for approval: in `healix run`, `task show`,
  `task wait`, notifications, hooks and `--json` (`unfinished_steps`, `open_approvals`).
- The agent can start a subagent that only reads (`read_only` of `agent_spawn`). It and those below it cannot change files or
  systems, also after a restart, and nobody can raise their permission later. Subagents of older sessions that were created
  read-only count as such.
- `healix.ui.on_resize` with `keep` leaves the scrollback of the terminal alone when its width changes.

### Changed

- A conversation is drawn again as a whole when the width of the terminal changes: tables and paragraphs fit the new width.
  This clears the scrollback, also of what the shell showed before `healix` started. Ctrl+L does the same.
- Lists to choose from (`/resume`, `/model`, `/rewind`, the start, `healix init`) take the whole screen and leave nothing behind,
  also when the size of the terminal changes. What there is to know before a choice stands in the list.
- A table in an answer stays a table in a narrow terminal: text is wrapped inside
  the cells, and where a row has several lines, the next one is set apart. Only where
  the columns cannot be narrow enough is it shown as a list. The columns are
  aligned as the table says (`:--`, `:-:`, `--:`).
- Tables of commands wrap their column of text in a terminal where they cut it before. Names are not broken.
  Output into pipes and files is as it was.
- `mkdir` with `-p` and `-v` in the workspace is judged like writing a file, so `autonomous` does not wait for it. Links that
  lead outside, `.git`, variables and other options still ask.
- `touch` in the workspace, alone or with `-c`, is judged in the same way. With a time of its own (`-t`, `-d`, `-r`) it still asks.
- When three requests of the same work contain the same command and nobody has decided on them, no further ones are made of it.
  The model hears which command it is and that it should leave it out. It is also told to keep temporary files in the workspace.
- In `autonomous` the agent removes small files that it made itself in this session, and copies a file to a new name in the
  workspace, without waiting for approval. Files that were there before or that somebody changed since still ask, as do
  directories and patterns. `/undo` brings such a file back. Not on Windows.
- In `autonomous` a rule such as `Bash(python3:*)` is enough for a line that first does what this level permits anyway, such
  as `mkdir out && python3 build.py`.
- Work with noted steps that nobody follows (`healix run`, schedules, background tasks) is compared with its request before it
  ends, and goes on if something is left. This takes at least one more request to the model. A session that is open in a
  conversation is not affected ([ADR 74](docs/adr/0074-a-check-before-the-end.md)).
- `healix run` prints the answer before that check to standard error and only the last one to standard output.
- Files that the model has read stay known after a restart of the daemon. A file that changed must still be read again.
- `healix run` without a terminal tells the model that nobody can approve, instead of a refusal by the operator.

- Review individual advance approvals from the dashboard. Local chat can suggest an exact permission after repeated approvals. Simple checksum and fold commands ask less often.

- Retention commits in batches. Low disk space reduces background work and can defer schedules.

- Live text previews and task deadlines can progress during a database stall. A task stops if its session lease cannot be confirmed.

- A conversation sync releases the database writer. History requests now decode only the requested page.

- Session queries can read committed data while a database writer waits. Server information includes storage wait times and queue pressure.

### Fixed

- A daemon that starts right after another one was killed waits up to five seconds for its lock, instead of ending with
  `another daemon already uses …`. One that answers is still refused at once.
- Tokens per second in `healix usage` count the time in which a model thinks or writes a call, and not only the time after
  its first word. Before, models that think seemed many times faster than they are. Where a service does not say when it
  thinks, or sends an answer all at once, nothing is measured.
- Security: approval in advance shows everything that belongs to an operation: environment variables, input, another
  directory, contents of files, bodies and headers of requests. What is too long to show cannot be approved from a list, nor
  can items on lists from before the update. Some older approvals are asked about once more.
- Security: "similar" approvals hold only in the directory they were given for. Rules that allow commands count only in the
  workspace and in `write_paths`; with another `cwd`, or after `cd` out of there, the command asks.
- Security: "for this session" holds only in the workspace and in `write_paths`, for commands and for changes of files. Before,
  an answer for file edits also covered files elsewhere.
- Security: errors of MCP servers and the log no longer show the query, user or long path parts of a server's address, which
  can hold a key.
- Security: `deny` and `ask` rules for `mcp__SERVER` cover the resources of that server. Reading them has the risk class of the
  server, so it asks by default; the rule `mcp_read_resource(SERVER)` permits it.
- Security: a remote MCP server cannot send a login to private addresses or to this machine. Its errors and descriptions are
  marked as untrusted for the model. Logins and logouts are in the audit and end with their session.
- Security: in the dashboard a yes counts only after you have paged to the end. The judgement of the policy and the words of
  the agent are labelled, and requests of subagents and schedules can only be refused there. When the agent itself asks for
  an approval, its words are no longer shown as the reason.
- Security: the sandbox also closes the private key in `web.tls_key`.
- An MCP server that refused a token is tried again and says so, instead of staying off until its settings change.
- `/mcp deny` stops a server of a project that already runs.
- Changing the width of the terminal no longer leaves lines of the input frame, empty rows and broken tables behind.
- Nothing can be approved before the request has been drawn. Esc still denies it at once.
- On Unix a key pressed at the moment when the size of the terminal changes no longer waits for the next key.
- `healix` ends when its terminal is closed. The conversation, its lists and the dashboard went on without a terminal, used a
  whole processor and did not react to `SIGTERM` (seen on Linux). Work in a daemon goes on as before.
- The web server reads a small request to its end before it refuses it. Otherwise the answer could be lost on the way, as seen on macOS.
- A whole command line in `program` is refused with an explanation before anybody is asked about it.
  A JSON list there gets the right program and arguments as a hint, or none if it is no valid list.
- A rule such as `Bash(python3:*)` also counts for a program of more than 4 KiB as an argument. Where a command still
  asks for a second reason, it is shown.
- `cd` to a relative directory asks if `CDPATH` is set.
- Brief contention when recording model usage no longer discards a completed
  answer on the first SQLite busy timeout.
- `healix agent show` and `healix agent cancel` accept what `healix agent list` shows: the whole ID or a unique end of it.
- A model that asks the process tools about one of its subagents is told to use `agent_status`.
- Errors that a service such as OpenRouter only passes on show the reason behind them, shortened and without keys and
  known forms of account IDs.
- The record in the summary of a shortened conversation names equal changes and failures once, with their number.
  Interrupted ones stay apart.
- `healix usage` rounds latency and tokens per second in its table.

## [0.1.5] - 2026-12-26

### Added

- The keys of the dashboard and of lists work with a Korean two-set layout: `ㅂ` is `q`.
- `healix exec` is `healix run`, and a prompt without a command gets a hint.
- `echo "go on" | healix --continue`, or `--resume NAME`, gives the prompt to that session. Before,
  `--continue` was ignored there and a new session made.
- New conversation bodies use private JSON Lines files by default. Existing
  conversations remain readable. Use [data transcripts](docs/operations/README.md#data)
  to move old bodies or return to SQLite. Data backups include the message bodies.

- A sandbox of the operating system for commands of the agent, off until you set
  `sandbox.enabled`. Then commands and all that they start write only in the
  workspace, a temporary directory and directories that you name. They can read
  neither the settings, database and keys of HEALIX nor `~/.ssh`, `~/.aws` and the like, and have no network
  unless you open it. It needs Linux 6.2 or later, or macOS, and no installation; Windows has
  none. Where it is wanted and missing, commands are refused. It takes over
  the keys of Claude Code as far as they exist here, and leaves out no question.
- `healix doctor` and `healix workspace status` say whether the sandbox works, where
  commands can write, and which entry keeps new files out of a directory.
- With the sandbox, what the agent leaves for later or gives to another session stays
  in its workspace, and the commands of its monitors stay in the sandbox. This also holds for investigations
  of what these monitors find.
- A link that a command could have made on the way to a workspace is refused in the sandbox.
  `healix data forget-places` clears the list of places that this needs.
- The agent can search the web when a service is configured in `healix.search`: a SearXNG
  server, Brave Search or Tavily. Without one, nothing changes. `healix doctor` says whether it
  is configured, and `doctor --online` tries it.
- `WebSearch` works in permission rules, in subagent definitions and when settings of OpenCode
  are taken over. A `deny` rule for `WebFetch` that covers the host of the search service also
  forbids searching.
- A [repeatable SQLite benchmark](docs/operations/performance.md#sqlite-sessions) measures
  upgrades from schema 7, reopening, appending messages and resuming long conversations.

- `healix daemon status --alive` asks only whether the daemon answers. Use it for liveness probes.
- P0 and P1 are repeated until somebody acknowledges, with growing pauses. If a channel takes no message
  for a day, the other channels are told once.
- `healix session export` and `/export` work for conversations of any size.

### Changed

- Edits keep the encoding, byte order mark, line ends and permissions of a file. What cannot
  be done without loss is refused.
- The mark for hidden values is never written into a file in place of a secret. Types, calls and
  references in source code are no longer hidden.
- Long files are read in parts that end at a line. A file that was seen only in part cannot be
  overwritten as a whole.
- Repeating a test after a change no longer counts as a loop.
- `agent.max_turn_tokens` counts only new tokens, `agent.max_steps` is 200, and a limit says how to go on.
- A fallback model is tried after two short repeats. `Retry-After` is respected on 503 and 529 too, and
  HEALIX does not wait longer than the cap.
- Streams that still deliver are not cut off by `request_timeout_secs`.
- Esc ends calls to MCP servers and connecting to them. Text written before Esc stays in the conversation.
- The agent hears the results of its subagents by itself. `agent.max_subagents` counts per conversation, and
  the new `agent.max_subagents_total` for the process.
- The model is told which tool call the output limit cut off.
- `healix mcp list` shows no secrets of command lines and addresses.
- These end with exit status 2 now. Most were accepted before and had no effect:
  - an option of a new session, `--continue`, `--resume` or `--dashboard` before a command that has no use for it,
    and the same option both before and after `run`;
  - `run --session` with a profile, permission, directory or worktree, which that session has already;
  - `--continue` or `--resume` with an option for a new session;
  - standard input over 4 MiB, which was cut without a word, or not in UTF-8 when it is the prompt;
  - `--resume` or `healix resume` without a name, and `--dashboard`, where there is no terminal.
- With `--json`, wrong use of the command line is `{"error": …, "code": 2}` on standard output.
- `auto_resume_session` and `startup_dashboard` do not apply when an option for a new session is given.
- `attach --readonly` holds for the sessions you go to from there, until `/control`.
- P0 to P2 notifications are tried for a day. Each channel works by itself, so one that never answers
  holds up no other, and the most severe message goes first.
- Safe mode delivers messages, and says at once and every six hours that nothing is watched.
- A lasting problem is investigated again if it gets worse or after growing pauses, at most five times.
- `healix daemon status` reads the whole database at most every six hours. Until the first look
  after a start is done it says that this is not known yet (`"healthy": null`) and ends with 0.
- After the retention, finished tasks and messages that were gone back over are also removed from sessions
  that are still in use.
- Database schema 14.

- Pull requests build and test the macOS ARM64 package on the same machine.
  CI can retry one cancelled macOS job without a recorded runner or steps.
- CI builds the tests once, takes no other machines for documents alone, and has one check, `gate`,
  that says whether a pull request can be merged.

- The session server and agent now use the same storage interface for conversation
  history, including shorter context, branches, pictures and rewinds.

- At each start, HEALIX takes away the rights of other accounts to its directories,
  `settings.json` and database, also if you gave them yourself. Rights of a group stay, and so does the
  way through `~/.healix` to a shared socket.
- If a project has `sandbox.enabled` in its `.claude/settings.json`, it applies here now. On
  Windows its commands are refused, unless your own settings say `"failIfUnavailable": false`.
- With the interface in Korean, `healix events` and the problems listed for skills, commands,
  subagents, MCP servers and hooks are in Korean too.

- A command runs without a question only if it is certain that it just reads: its words are read as the
  shell reads them, and each program is known with exactly these options. New questions are for words made of variables,
  options that are not known, patterns as the value of an option, `curl -L`, and `xargs` with names from a file. A rule in `permissions.allow` answers most of them.
  [Why](docs/adr/0059-how-commands-are-classed.md).
- Changing something in `.git`, or a file that the settings of the repository name, always asks. So do `git` commands in a directory that
  only looks like a repository.
- What the agent leaves for later has no more rights than its session: monitors, schedules, and the
  investigations and remediations that follow. The command or address of such a monitor needs the same permission as
  the command itself. What you set up yourself stays as it is.
- Processes in the background that another session started ask before they are stopped or read, and memories of other
  scopes are not changed.
- These ask as well: devices, `systemctl cat` and most of `systemctl show`, `docker inspect`, `kubectl describe` and `get -o yaml`,
  which can show keys; in PowerShell every cmdlet and parameter that is not listed; on Windows files on other computers.
- No tool reaches further names and spellings of addresses where cloud providers hand out keys.
- Fewer questions: `git -C`, `git grep`, `git branch -av`, `git cat-file`, `sed -n`, `tree`, `comm`, `--version` of many
  programs, and patterns such as `sort *.txt`.

### Fixed

- `… | healix run "prompt"` dropped what was piped in. It goes with the prompt now, as data. A pipe
  that is silent for 3 seconds is left out with a note; `-` at the end waits for it. The list of a loop that
  reads a file is left alone; one that reads a pipe needs `< /dev/null` after the command.
- `--continue` and the list for `--resume` did not see that a session is of this directory if one of the two names went
  over a link, such as `/var` or `/tmp` on macOS.
- Options before `run` and `session create`, such as `--permission read_only`, had no effect.
- A look at earlier prompts, at another session or at the dashboard, or an order that failed, turned
  watching into control, printed a conversation again, or put a half-written prompt where the answer to a
  question goes.
- `/clear` in a session opened from the dashboard lost its profile, permission and directory.
- ↑ and ↓ move by the rows on the screen. A draft is not lost by changing an older prompt, and Ctrl+C
  keeps the text it clears in the history.
- `@` and paths find files whose Korean names the disk holds in parts, as macOS makes them.
- After a crash, a `!command` or another change that must not be repeated is never run twice. The answer
  says that its outcome is unknown.
- An answer that is too large is an error and no longer an endless reconnect. Outages with good
  connections between them no longer add up until the client gives up.
- An error inside the program over one request is answered, and leaves nothing behind that blocks the next.
- Restarts and pauses no longer use up the recoveries and retries of a task. A process that has lost its
  session to another stops at once.
- Changing, disabling or removing a monitor leaves no incident behind that hides later alarms. A monitor that
  cannot check is reported with its own severity, and again.
- Monitors notice dead WebSocket connections, lose no log lines after a read error, and keep their interval
  after the computer slept.
- Programs that a monitor started end with it on Linux and macOS. The output of background processes is no
  longer cut inside a Korean character.

- A monitor of a log lost lines that it had read together with others if the daemon was killed
  just then. Lines and the place to go on from are now recorded in one step.
- A change of a monitor by the agent leaves its command in the directory where it ran, and the question is about
  the whole monitor.
- A command line that is very long or has very many commands in each other cannot stop the daemon.
- On Windows, commands do not start a program that lies in the directory where they run instead of the one in `PATH`.
- Denied paths hold from the directory in which a command runs, also after `cd`, through links and for what is
  found below a directory. The environment and memory of processes are closed.
- Programs that the agent starts do not get the variables of the npm launcher. The launcher installs only newer versions,
  and `healix update --restart` no longer leaves the daemon off when the update fails. Release candidates are
  ordered as npm does.
- Backups keep readable messages when a transcript is missing or damaged.
  They mark unreadable messages and warn with a count for each affected session.
- Direct commands request a daemon restart when its lock prevents a schema
  upgrade. Session forks sync the destination file once per batch. A file that
  cannot be removed stays queued without blocking other deletions.

- Automatic prompts use a session bound to the schedule and its workspace. A matching
  display name no longer joins unrelated conversations.
- After a restart, a change whose result never reached the conversation waits for
  verification. Schedules respect interrupted and cancelled tasks.
- The daemon saves a due time and its run together. A stale queue entry cannot start a
  disabled or edited schedule.
- Chat Completions discards tool calls from interrupted, filtered or truncated answers.
- Refusals and answers cut short after three continuations fail the task. Partial text stays
  available.
- Cancelling or pausing queued work prevents a stale dispatch decision from starting it.
- The dashboard loads task summaries in pages and fetches details separately, keeping long
  task results out of the initial snapshot.
- Asked what needs approval while you are away, the agent proposes the list to choose from,
  instead of only writing it down.
- `exec` called with a whole command line, as several models do, runs as `shell`. The
  policy, hooks and approvals see it as what it is.
- Git commands that only list, such as `git branch -a`, `git remote -v` or `git stash list`,
  are not asked about.
- `http_request` does not take custom headers along when a redirect leads to another port, or
  from https to http, on the same host.
- After an update the first line of a conversation and `healix status` show the new version, and
  name that of the daemon while it is still another one.
- A value in `.mcp.json` with a missing closing brace is not shown in the list of problems; it
  may hold a key.
- On a busy computer a key could be lost, or the screen stand still until the next key, when a
  list, a conversation or the dashboard took over from another.

## [0.1.4] - 2026-12-24

Work goes on while nobody is there: approval in advance, and hooks. The agent plans
before it works, uses what a project already has for other agents, and keeps
the cache of the service over long work.

Look at two things when you update: a `PreToolUse` hook that fails now forbids the
call, and requests that nobody answered stay open for a week (see Changed).

### Added

- With the interface in Korean, the help and errors of the command line, `doctor`, the
  refusals of the daemon and the rest of the conversation and dashboard are Korean too.
- The line under the input can be chosen with `/statusline`, and shows the git
  branch. The program of Claude Code's `statusLine` works here too and is taken
  over with the other settings. The context turns yellow at 70% and red at 90%.
- `/context` shows what takes the room of the model: instructions, tools, each MCP
  server, the conversation, results and pictures, and when it is shortened.
- `/context` tells how much of the last request came from the cache of the service.
- `{session}` in a header of a provider stands for the session, so that a router can
  send a conversation to the server that has it in its cache.
- `/copy` puts the latest answer in the clipboard as it was written, `/copy 2` the one
  before, or only a block of code. Over SSH the terminal is asked to do it.
- Ctrl+V or Alt+V attaches the picture that is in the clipboard, also in a session on
  another host. Enter pressed before the picture is there sends the prompt with it.
- The steps that the agent notes for longer work stand above the input and change
  while it works. Ctrl+T hides them, `/steps` shows all with their results. Open
  steps come back when a session is opened again, `/rewind` brings back their
  earlier state, and a copy of a conversation has steps of its own.
- Planning: with `/plan` or Shift+Tab nothing is changed until you agree to a plan. The
  agent looks around, shows the whole plan, and works after your yes with the
  permissions from before, or with edits accepted if you choose that.
  `permissions.defaultMode: "plan"` begins every conversation like that.
- Approval in advance: the agent proposes what will need approval, from the prompt or with a
  plan, and you choose what may run without a question and for how long. A command that you
  typed in the prompt as a plain order is not asked about again for that work. If a file that
  a command names changes, you are asked again. If nobody answers, the rest of
  the work goes on and the open requests are the next list. `/grants` and `healix grant` list,
  add and withdraw, and `healix grant report` tells what ran, what waits and what was not done.
- Hooks in the settings of a project run after you have allowed them for that directory:
  `/hooks` and `healix hooks` show them, `allow` and `forbid` decide. A change of the hooks
  or of a script that they run asks again for these, and the others go on. They can forbid and ask, never allow. If an
  allowed hook before calls has changed, the calls that it looked at ask you.
- Hooks for work without a person: `Notification`, `PermissionRequest`, `PermissionDenied`,
  `SubagentStart`, `SubagentStop`, `PreCompact`, `PostCompact`, `SessionEnd` and `StopFailure`.
  One of yours can answer an approval, as far as an `allow` rule could.
- Hooks can be an HTTP request (`type: "http"`) or run beside the work (`async`).
- Files with instructions take in others with `@path`, as in Claude Code. They are
  read from the root of the repository down to the workspace, and those of
  directories further down when a file there is first read or changed.
  `CLAUDE.local.md` is read too. A file outside the project that the project names is
  read only after you allowed it.
- Subagents that are described in `.claude/agents` or `.healix/agents` of a project, or in
  `agents` beside your settings, in the format of Claude Code. A definition can take
  permissions away but never give any. `config import` takes over your own.
- `/memory` lists the files with instructions and `/agents` the subagents, with what is not
  used and why; also `healix memory files` and `healix agent definitions`.
- The dashboard shows the current step of a session, and the program of the status
  line gets it as `healix.steps`.

### Changed

- A request that nobody answers stays open for a week. Before, it ended after 15 minutes. The
  work goes on without it as before, and later requests of the same work do not wait. Hooks
  hear of each request once, and at the end how many wait (`waiting_approvals`).
- A `PreToolUse` command that ends with anything but 0 forbids the call, as a guard that
  failed. Before, and in Claude Code, only 2 did. `config import` and `doctor` say so.
- The address of an HTTP hook is refused if it has a user, a password or a backslash.
- A settings file of a project has at most 1 MiB and is a regular file.
- `permissions.defaultMode: "plan"` still permits no changes by itself. To have plans
  carried out, set `healix.policy.plan` to `true`; `init --policy plan` and `config import`
  do that. 0.1.3 refuses a file with that key.
- Permitting a session more takes control of it. Any operator can still permit less.
- With `acceptEdits`, `interactive` counts as more than `supervised`: work that the daemon
  starts by itself cannot be raised to it.
- A task that waits for an answer takes no place from other tasks.
- Hooks and the program of the status line are told the mode `plan` only while planning,
  and `dontAsk` for a session that only reads.

### Fixed

- A subagent never does more than the session that started it may do at that moment, also
  after a restart of the session or of the daemon and for prompts sent to it directly.
  Other sessions cannot reach it.
- `session restart` also applies to a task that runs, and forgets what was allowed.
- Two questions in one answer of the agent are asked one after the other. The first was lost.
- Keys in an answer to a question are masked in the events.
- With the Korean interface, reasons of approvals, states, activities, results
  and notices of a conversation are in Korean. Logs and JSON stay English.
- Keys pressed while the input comes back after a list or the editor are not lost.
- The selected row of the dashboard is one even bar that can be read.
- Long work no longer ends with "does not fit the model's context window" where a
  service counts more tokens than were estimated. The estimate follows what the
  service counts, and a smaller window than the settings say is used if the service
  names it.
- What stood before a call of a tool, or was cut off, no longer counts as the
  summary of a conversation, and results that the model has not seen yet stay.
- A conversation is shortened less often, above all with models that have 16,000 to
  32,000 tokens, and the summary is made from what the service has in its cache.
- The context in the status line counts the whole request. The descriptions of the
  tools were missing.
- A backup of the database is one file that only its owner can read. No
  `.partial-shm` and `.partial-wal` stay beside the database, and those that
  0.1.3 left are removed.
- Two programs that open an old database at the same moment after an update do not
  replace the backup from before the update.
- `db backup` refuses the database itself as its target, and a `db restore` that
  fails leaves the database as it was.
- `db restore` also takes what a crash left in the `-wal` file of a backup.
- Settings that cannot be read, for example in another encoding, are not replaced
  by a command that changes one of them.
- A daemon that has just ended is not taken for a running one while another
  program is being started.
- `config import` works when the other agent has no MCP servers.
- Copying in the dashboard uses the clipboard of the system, works in tmux with its
  default settings, and no longer claims success where it cannot know.
- A long request on a slow line is no longer taken for a dead connection and sent
  again without end.
- The end of work is shown even if it cannot be stored, for example on a full disk.
  It is stored as soon as that works again, the work is not repeated while the
  daemon keeps running, and cancelling it still counts.
- A task that cannot be started does not block its session until the daemon
  restarts.
- After a long conversation was shortened, the agent still knows every open step.
- Secrets in steps are masked before they are stored, and in the whole document of
  a handoff.
- What `session_list` tells the agent about other sessions is marked as untrusted.
- A session that was paused while its last task ended stays paused.

## [0.1.3] - 2026-12-23

### Added

- A question when there is a new version: update now, later, or skip it. After
  "now" the same command starts again with the new version. A version found
  during a conversation is announced there, and `/update` installs it and comes
  back to the conversation.
- `healix mcp add`, `list`, `show`, `test`, `remove`, and `/mcp`. Changes take
  effect with the next prompt, without a restart. Servers with an address can
  have headers.
- `.mcp.json` of a project. A server in it is not started or contacted before
  you approve exactly that entry, and exists only for that directory.
- The first start leads through service, key and model with lists. Only the key is
  pasted; the models come from the service. `healix init` does the same.
- `/` and `@` open a list of commands and files that narrows while you type.
- The conversation looks like that of other agents: a framed input with a line of
  state below it, calls together with their results, changes with line numbers and
  colours, tables, and lines that break between words.
- An approval shows what would change instead of internal numbers. Ctrl+O shows
  every detail, and all of any result that was shortened.
- `?` lists the keys, Ctrl+R searches earlier prompts, Ctrl+G opens your editor,
  Esc twice clears the input. A long pasted text stands as one word.
  On Windows, pasted lines are no longer sent one by one.
- Images as input: `@shot.png` shows the model a PNG, JPEG, GIF or WebP image, and
  so does dropping one on the terminal. The agent can look at images with `read`.
  Set `supports_images` for an `openai_compatible` server whose model takes them.
  An image that a service refuses is left out, and the conversation goes on.
- Esc twice in an empty input, or `/rewind`, goes back to an earlier prompt: the
  conversation, the files, or both. The prompt comes back into the input. What
  commands did is not undone.
- `/clear` starts an empty conversation instead of only clearing the screen; the
  one before stays in `/resume`. Ctrl+L draws the screen again.
- Choosing a model, `/login` and editing no longer print the conversation again.
- Approvals and questions with options are lists: arrows and Enter choose. What
  you were typing when one appears is kept and never taken for the answer.
- Esc interrupts the work and keeps the text in the input.
- Shift+Tab switches between asking, accepting edits in the workspace and read
  only, also while a task runs. The mode is shown above the input.
- `/login` adds a model service or a new key in a conversation, without a restart.
- `@file` in a prompt gives its content to the model.
- `healix init` finds Claude Code, OpenCode, Pi and Codex on the computer and
  offers to take over providers, models, MCP servers, rules, hooks, skills,
  commands and instructions, after showing them. Later: `healix config import`,
  with `--from`, `--dry-run` and `--allow-rules`. No key is copied, only where it
  is; logins of subscriptions stay with their program.
- `/model` opens a list to choose from. Tab asks the services for all of theirs.
- `file:PATH#/a/b` refers to a value inside a JSON file.
- `AGENTS.md` next to the settings applies to every project.
- Agents elsewhere through the Agent2Agent protocol (A2A 1.0 and 0.3 over
  JSON-RPC): `healix a2a`, `/a2a`, and tools for the agent.
- `/undo`, `/redo` and `/diff` for what the agent did to files with its file
  tools, also as `healix session undo`, `redo` and `changes`. All files of a prompt
  change or none, also after an error or a crash. Files that a command or a person
  changed as well are named first, and that is only discarded if you agree
  (`--force` outside a conversation); `/redo` brings it back.
- `!command` in a conversation runs a command yourself; the agent sees the output.
- Commands of your own: Markdown files in `commands/` next to the settings, in
  `.healix/commands` and `.claude/commands`. Skills are commands too, and
  `/init` and `/review` are built in.
- `conversation_search`: the agent finds the original text of parts that were
  compacted.
- `/context`, `healix usage` and the dashboard show how many tokens came from the
  cache of the service, where it reports that.
- `/export` writes the conversation to a Markdown file.
- Tab in the list of sessions switches between this directory and everywhere.
- Skills in `.claude/skills`, also with front matter over several lines or
  without a name. `CLAUDE.md` is read where there is no `AGENTS.md`.
- `healix service` on macOS, with launchd: for your account, or with `--system` for
  the machine. It starts the daemon at login or with the machine, and again after a
  crash. Variables such as `PATH` or keys can stand in `~/.healix/environment`.

### Changed

- Requests begin byte for byte like the one before, so that services can reuse
  what they have read. Changes of date, mode, language, skills and `AGENTS.md`
  are told in the conversation instead of rewriting its instructions.
- Compacting continues the conversation instead of sending an extract, and what
  you wrote is kept word for word as far as there is room.
- Everything is in `~/.healix` instead of four places. The files of an earlier
  version are moved there at the first start.
- `api_key` of a provider may be the key itself. It is hidden wherever settings
  or output are shown.
- `healix init` asks neither for a language nor for a permission profile.
- New versions are no longer installed without asking. `updates.mode` `auto`
  does that as before.
- `healix service install --system` on Linux and macOS refuses a program that others
  than root can change, for example one from npm. Install it with
  `sudo sh install.sh --system` first. Installing a service again keeps `--home` and
  `--account`; it is refused while another daemon uses the same directory.

### Fixed

- `uninstall.sh --purge` and `uninstall.ps1 -Purge` delete `.healix` in the home
  directory, as documented, also if it is a link, and never the home directory or
  one around it. `uninstall.ps1 -System -Purge` deletes the directory of the service.
- `install.sh`, `install.ps1`, `healix update --restart` and `healix daemon restart`
  give a daemon back to the service that ran it. If a step of an installation
  fails, the program and what ran before are restored.
- `healix service install --system` on Linux without `--account` made a service
  that could not start.
- A key pressed at the moment a list opened, such as that of `/model`, or the
  question about a new version appeared, could be lost.
- On Windows a program that the agent started could act as you towards the daemon,
  for example answer its own approvals. On every system it could do that by leaving
  its connection to another program, or without the daemon by clearing a variable.
  Such programs can only watch now; for what remains see
  [Known limits](SECURITY.md#known-limits).
- The dashboard counted tokens of a turn several times until it was refreshed.
- `/model PROVIDER/NAME` and other commands with a slash in what follows
  were sent to the model as a prompt.
- 0.1.1 and 0.1.2 did not say that they had found a new version until the next
  start.

## [0.1.2] - 2026-12-23

The program is the same as in 0.1.1.

### Changed

- npm packages are published without a stored token: npm trusts the release
  workflow, which checks this for all packages before it publishes one.

## [0.1.1] - 2026-12-23

The first version that npm can install.

### Changed

- The npm package is `@shuhimer/healix-agent`. npm refused one of the names
  without a scope.

### Fixed

- `healix version` names the commit it was built from.

## [0.1.0] - 2026-12-23

Not installable with npm: one of its packages was refused.

### Added

- Coding agent with file, search, shell, process, terminal and web tools,
  subagents, skills, MCP servers and memory.
- Providers: OpenAI (Responses API), Claude (Messages API) and any server with
  the Chat Completions API, none of them preferred, with
  retries, fallback and per-task models.
- Risk classes, permission profiles, approvals bound to the reviewed
  operation, audit log and emergency pause.
- Daemon with isolated sessions, durable background tasks, attach and detach,
  crash recovery and safe mode.
- Remote daemons over SSH and `kubectl exec`.
- Dashboard over all hosts.
- Monitors, schedules, incidents, pre-approved remediation, notifications,
  reports and learning from incidents.
- English and Korean interface.
- `settings.json` in the format of Claude Code with its permission modes and
  rules, hooks and variables; `healix config import` takes over an existing one
  or an old `config.toml`, which is not read any more.
- An npm installation updates itself after the program ends; `healix update`
  does it at once.
- Text typed during work joins the running task; `/queue`, `/now`, `/branch`
  and `/side` send it elsewhere.
- `healix resume` and `/history`: continue, rename, copy, archive and delete
  earlier sessions. The model writes their titles.
- `/compact` takes what matters most; `/compact edit` and `/memory edit` open
  what the model remembers in an editor.
- Requests to models are repeated up to ten times with growing pauses.
- npm package `healix-agent` for Linux, macOS and Windows, x64 and arm64.
- Archives for macOS, and for Windows on ARM.
- Archives for Linux (x86_64, aarch64) and Windows (x86_64), deb, rpm, MSI,
  container and Kubernetes examples.
