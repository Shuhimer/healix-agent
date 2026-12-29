# Dashboard

`healix dashboard` shows the local daemon and all configured remotes. It needs
40x10 characters or more and no mouse.

After reconnecting, the dashboard fills gaps in recent event history. Each
host keeps up to 2,000 rows. The new snapshot supplies the current state.

Press `3` for sessions across directories or `0` for agents. Use `o` to
watch without taking control. For a nested agent this opens its top-level
conversation. On hosts supporting live sessions, even work outside the
5,000 most recent sessions can be reached. Older daemons keep their limit.

Session details show how many tools are active and the files edited this
attempt. The most recent session update may also carry a cost. A usage
event clears this figure until the next total arrives. For a fresh total,
open the session and use `/session`. A task with a pending save can have a
result even though the database has yet to accept it.

The dashboard loads up to 5,000 tasks per host in pages of summaries. Open a
task to see its details. Older daemons without paging return up to 500 tasks.

| Key | |
| --- | --- |
| `1`-`9`, `0` | overview, hosts, sessions, tasks, monitors, incidents, approvals, events, resources, agents |
| arrows, `j` `k` | move; Tab goes to the next panel |
| Enter | open; in a session's details, attach |
| Ctrl+B d | leave a session and return to where you were |
| Ctrl+S | switch to another session |
| `/` | filter: words, or `host:build status:running` |
| `f` `s` `t` | filters, sorting, tree by host |
| `n` `b` | new session, submit a task in the background |
| Ctrl+P or `:` | every action, by name |
| `?` | keys of this view |
| `q` | quit; nothing else stops |

With a Korean keyboard layout (two-set) the same keys work: `ㅂ` is `q`, `ㅓ` is `j`.
Text such as a filter stays as you type it. A question that such a letter opens takes
other keys than Esc only after half a second, because the input method may hand
over the letter together with the next key.

Actions act on the object that was selected when you started them, on that
daemon, even if the list moves meanwhile. Destructive ones ask, and for
production hosts you type the name. Approvals show the complete operation and
are answered one at a time.

**Approving**: Enter on an approval shows the exact operation. If it is longer than the screen,
page to its end (PgDn) before you approve it. "Approve for this work" also
covers the same operation later in the same work. Lists and everything else about
[approval in advance](README.md#approval-in-advance) are in the conversation.

**Lost hosts** stay in the list. Their data is marked as old with its age,
monitors become unknown, and the connection is retried. `R` retries now.

```sh
healix dashboard --readonly      # the daemons refuse changes
healix dashboard --offline       # contacts nobody; shows what was last seen
healix dashboard --view tasks
```

`healix.dashboard` in the [configuration](configuration.md) sets the first view,
groups of hosts, keys and ASCII mode. `NO_COLOR` is respected; every state is
also written as a word.
