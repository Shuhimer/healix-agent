# Decisions

Each file says why something is the way it is. Change a decision by adding a new
one that replaces it.

Write one when somebody will ask later why it is not done differently. Sections: Situation,
Decision, Not chosen, Consequences. Take the next free number in `main` and add it here.

| | Decision |
| --- | --- |
| 0001 | [One executable, several crates](docs/adr/0001-modular-monolith.md) |
| 0002 | [SQLite in one file](docs/adr/0002-sqlite-single-file.md) |
| 0003 | [The program decides what may run](docs/adr/0003-risk-classes-and-policy.md) |
| 0004 | [rustls with ring](docs/adr/0004-tls-backend.md) |
| 0005 | [Standalone and daemon are one runtime](docs/adr/0005-standalone-and-daemon.md) |
| 0006 | [Sessions are isolated by ownership, not by process](docs/adr/0006-session-isolation.md) |
| 0007 | [States of sessions and tasks are separate](docs/adr/0007-session-lifecycle.md) |
| 0008 | [Clients come and go, the daemon stays](docs/adr/0008-client-and-daemon-lifecycle.md) |
| 0009 | [JSON lines over a socket or named pipe](docs/adr/0009-local-ipc.md) |
| 0010 | [Events are rows, subscribers have cursors](docs/adr/0010-event-replay.md) |
| 0011 | [Prompts are durable tasks](docs/adr/0011-background-tasks.md) |
| 0012 | [Use the system's ssh](docs/adr/0012-ssh-transport.md) |
| 0013 | [Use kubectl exec](docs/adr/0013-kubernetes-transport.md) |
| 0014 | [Warn in shared directories, isolate with worktrees](docs/adr/0014-workspace-concurrency.md) |
| 0015 | [Limits for the whole daemon](docs/adr/0015-resource-management.md) |
| 0016 | [Repeat reads, ask about changes](docs/adr/0016-crash-recovery.md) |
| 0017 | [Rights only ever shrink](docs/adr/0017-permission-boundaries.md) |
| 0018 | [File monitors poll](docs/adr/0018-polling-files.md) |
| 0019 | [Figures never come from a model](docs/adr/0019-reports-without-model.md) |
| 0020 | [Chat in the terminal's own buffer, dashboard on the full screen](docs/adr/0020-unified-tui.md) |
| 0021 | [The dashboard combines, daemons own](docs/adr/0021-state-aggregation.md) |
| 0022 | [daemon identity + object id](docs/adr/0022-global-identity.md) |
| 0023 | [One connection per host](docs/adr/0023-connection-multiplexing.md) |
| 0024 | [A snapshot, then events](docs/adr/0024-incremental-sync.md) |
| 0025 | [Attaching is a visit](docs/adr/0025-attach-lifecycle.md) |
| 0026 | [Drafts and targets belong to a session](docs/adr/0026-remote-session-switching.md) |
| 0027 | [Few assumptions about terminals](docs/adr/0027-terminal-behaviour.md) |
| 0028 | [Bounded buffers at the edge](docs/adr/0028-event-buffers.md) |
| 0029 | [Remember where, not what](docs/adr/0029-offline-cache.md) |
| 0030 | [The daemon decides, the dashboard asks](docs/adr/0030-dashboard-authorization.md) |
| 0031 | [Evidence comes from the platform itself](docs/adr/0031-ci-is-the-evidence.md) |
| 0032 | [Three kinds of model provider](docs/adr/0032-three-kinds-of-provider.md) |
| 0033 | [npm packages carry the program](docs/adr/0033-npm-packages.md) |
| 0034 | [Settings in the format of Claude Code](docs/adr/0034-settings-of-claude-code.md) |
| 0035 | [Updates through npm](docs/adr/0035-updates-through-npm.md) |
| 0036 | [Text that arrives during work](docs/adr/0036-text-during-work.md) |
| 0037 | [Asking before an update](docs/adr/0037-asking-before-an-update.md) |
| 0038 | [Servers that a project proposes](docs/adr/0038-servers-that-a-project-proposes.md) |
| 0039 | [Agents elsewhere through A2A](docs/adr/0039-agents-elsewhere.md) |
| 0040 | [Undoing changes of files](docs/adr/0040-undoing-changes-of-files.md) |
| 0041 | [Settings of other agents](docs/adr/0041-settings-of-other-agents.md) |
| 0042 | [One directory, and keys in the settings](docs/adr/0042-one-directory-and-keys-in-the-settings.md) |
| 0043 | [Keys of a conversation](docs/adr/0043-keys-of-a-conversation.md) |
| 0044 | [Looks of a conversation](docs/adr/0044-looks-of-a-conversation.md) |
| 0045 | [Requests that a cache can reuse](docs/adr/0045-requests-that-a-cache-can-reuse.md) |
| 0046 | [Going back in a conversation](docs/adr/0046-going-back-in-a-conversation.md) |
| 0047 | [Images in a conversation](docs/adr/0047-images-in-a-conversation.md) |
| 0048 | [A service with launchd](docs/adr/0048-a-service-with-launchd.md) |
| 0049 | [Status line](docs/adr/0049-status-line.md) |
| 0050 | [Planning before changes](docs/adr/0050-planning.md) |
| 0051 | [The clipboard](docs/adr/0051-the-clipboard.md) |
| 0052 | [Steps of the current work](docs/adr/0052-steps-of-the-current-work.md) |
| 0053 | [Approval in advance](docs/adr/0053-approval-in-advance.md) |
| 0054 | [Instructions and subagents of a project](docs/adr/0054-instructions-and-subagents-of-a-project.md) |
| 0055 | [Hooks of a project, and for work without a person](docs/adr/0055-hooks-of-a-project-and-without-a-person.md) |
| 0056 | [Searching the web](docs/adr/0056-web-search.md) |
| 0057 | [Indexed JSON Lines for conversation bodies](docs/adr/0057-session-transcripts.md) |
| 0058 | [A sandbox of the operating system for commands](docs/adr/0058-a-sandbox-of-the-operating-system.md) |
| 0059 | [How commands are classed](docs/adr/0059-how-commands-are-classed.md) |
| 0060 | [When a turn ends, and what a file keeps](docs/adr/0060-when-a-turn-ends-and-what-a-file-keeps.md) |
| 0061 | [Working for weeks without anybody](docs/adr/0061-working-unattended.md) |
| 0062 | [What a person gives is used or refused](docs/adr/0062-nothing-given-is-dropped.md) |
| 0063 | [Discover MCP tools in the background and sign in for one session](docs/adr/0063-mcp-session-login.md) |
| 0064 | [Scoped instructions and estimates from measured usage](docs/adr/0064-rules-and-usage.md) |
| 0065 | [Continuing after a turn limit](docs/adr/0065-turn-limits.md) |
| 0066 | [Decide one proposal at a time](docs/adr/0066-approval-choices.md) |
| 0067 | [Starting near active sessions](docs/adr/0067-starting-near-active-sessions.md) |
| 0068 | [A Node client on the session protocol](docs/adr/0068-node-client.md) |
| 0069 | [An optional authenticated transport for the session protocol](docs/adr/0069-browser-transport.md) |
| 0070 | [One session server per browser](docs/adr/0070-local-browser-client.md) |
| 0071 | [Work that nobody watches](docs/adr/0071-work-that-nobody-watches.md) |
| 0072 | [Subagents that only read](docs/adr/0072-subagents-that-only-read.md) |
| 0073 | [Files that a session made](docs/adr/0073-files-that-a-session-made.md) |
| 0074 | [A check before the end of work that nobody follows](docs/adr/0074-a-check-before-the-end.md) |
| 0075 | [Drawing again at a new width](docs/adr/0075-drawing-again-at-a-new-width.md) |
| 0076 | [Retention of active work](docs/adr/0076-retention-of-active-work.md) |
| 0077 | [Saving a monitor notification with its event](docs/adr/0077-monitor-notifications.md) |
| 0078 | [Making and removing files on Windows](docs/adr/0078-making-and-removing-files-on-windows.md) |
| 0079 | [A new daemon after an update](docs/adr/0079-a-new-daemon-after-an-update.md) |
| 0080 | [What a service says that a request cost](docs/adr/0080-what-a-service-says-a-request-cost.md) |
| 0081 | [Recovering pending monitor events and scheduled runs](docs/adr/0081-unattended-recovery.md) |
| 0082 | [Find live sessions independently of recent history](docs/adr/0082-live-sessions.md) |
| 0083 | [Temporary approval in one attended session](docs/adr/0083-session-auto-approval.md) |
| 0084 | [Read a complete task result in pages](docs/adr/0084-task-result-pages.md) |
| 0086 | [A receipt for a slow task submission](docs/adr/0086-task-submission-receipts.md) |
| 0087 | [Read history in pages](docs/adr/0087-session-pages.md) |
| 0088 | [Recover a prompt after a missing receipt](docs/adr/0088-recovering-prompts.md) |
| 0089 | [Choose how to send a prompt during work](docs/adr/0089-choices-while-busy.md) |
| 0090 | [Review temporary approval without replaying consent](docs/adr/0090-auto-approval-history.md) |
| 0091 | [Bound input recall and make retention explicit](docs/adr/0091-input-history.md) |
| 0092 | [Show up to four sessions on one browser page](docs/adr/0092-web-workspace.md) |
| 0093 | [Show what the current attempt has reported](docs/adr/0093-observed-progress.md) |
| 0094 | [Check both local support and the workspace sandbox](docs/adr/0094-sandbox-readiness.md) |
| 0095 | [Select one-task auto-approval with the mode key](docs/adr/0095-mode-key.md) |
| 0096 | [Change one session setting from a browser pane](docs/adr/0096-session-pickers.md) |
| 0097 | [Lower reasoning effort only after a value rejection](docs/adr/0097-provider-effort.md) |
| 0098 | [Choose reasoning effort at a session or task boundary](docs/adr/0098-session-effort.md) |
| 0099 | [Keep optional work off the first response path](docs/adr/0099-interactive-delivery.md) |
| 0100 | [Inspect work through the session that owns it](docs/adr/0100-live-activity.md) |
| 0101 | [Prepare a one-use approval shortcut](docs/adr/0101-prepared-approval.md) |
| 0102 | [Keep live work under its original session](docs/adr/0102-live-owner.md) |
| 0103 | [Keep interactive work bounded across pauses and repeated requests](docs/adr/0103-bounded-interaction.md) |
| 0104 | [Keep session attachment responsive under write contention](docs/adr/0104-presence-under-contention.md) |
| 0105 | [Stop automatic replay after a failed final write](docs/adr/0105-pending-outcomes.md) |
| 0106 | [Keep unreadable conversations out of automatic recovery](docs/adr/0106-isolated-recovery.md) |
| 0107 | [Restore browser tabs after long outages](docs/adr/0107-browser-reconnection.md) |
| 0108 | [Bound browser replay and restore a layout without control](docs/adr/0108-browser-layout-and-replay.md) |
| 0109 | [Bound waiting before execution and distinguish uncertain outcomes](docs/adr/0109-request-admission.md) |
| 0110 | [Reserve writer capacity for leases and outcomes](docs/adr/0110-writer-priority.md) |
| 0111 | [Identify foreground commands after their owner dies](docs/adr/0111-interrupted-commands.md) |
| 0112 | [Keep the execution directory and count denied actions per scheduled run](docs/adr/0112-scheduled-prompt-outcomes.md) |
| 0113 | [Give each browser split its own divider](docs/adr/0113-browser-split-tree.md) |
