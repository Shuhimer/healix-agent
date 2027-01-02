# Session protocol

Version 1. JSON-RPC 2.0, one message per line, UTF-8, at most 16 MiB per line,
over any byte stream: a Unix socket, a named pipe, or the standard streams of
`healix bridge --stdio` started by `ssh` or `kubectl exec`. Definitions:
`crates/client/src/proto.rs`.

## Connecting

The first request must be `hello`:

```json
{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":1,"protocol_min":1,"role":"operator","name":"terminal"}}
```

The answer has the protocol both use, `server_id` (permanent identity of the
data), `instance_id` (changes at each start), `version`, `role` (never more
than the account may have), `capabilities`, host facts and `client_id`. A
client that expects another `server_id` must stop there. Clients look at
`capabilities`, not at `version`, before they use a newer feature.

With `session.require_model`, a caller may set `require_model: true` on
`session.create`. After checking for a previous receipt, the owner resolves the
selected profile's model and checks adapter availability before allocating
a workspace or session. The check makes no inference request. Omit the field
on older servers and for sessions that do not need inference.

## Requests

| Group | Methods |
| --- | --- |
| daemon | `info`, `health`, `snapshot`, `logs`, `stop`, `retire` |
| session | `list`, `get`, `create`, `update`, `attach`, `detach`, `control`, `release`, `pause`, `resume`, `stop`, `restart`, `interrupt`, `fork`, `handoff`, `compact`, `summary`, `summarize`, `context`, `history`, `export`, `archive`, `restore`, `delete`, `profiles`, `changes`, `file_changes`, `undo`, `undo_file`, `redo`, `points`, `rewind`, `shell` |
| command | `list`, `expand`: prompts that people wrote as commands |
| mcp | `list`, `test`, `decide` |
| hooks | `list`, `decide` |
| model | `list`, with `online` also what the services offer |
| task | `submit`, `list`, `get`, `logs`, `wait`, `pause`, `resume`, `cancel`, `retry`, `priority` |
| event | `subscribe`, `unsubscribe`, `query` |
| approval, question | `list`, `get`, `resolve`; `question.answer`, `plan.answer` |
| grant | `list`, `check`, `add`, `withdraw`, `answer`, `report` |
| agent, process, client, workspace, memory, learning, skill, tool, provider, resource, audit, policy | listing and what the command of the same name does |
| monitor, schedule, incident, remediation, notification, report | the same functions the agent's tools use |

### Scheduled prompts and investigations

In `schedule.create` the prompt action can include an absolute host `cwd`.
An explicit session uses its own workspace. The schedule response and
`schedule.list` include `cwd` and `last_denied_count`. Each `schedule.runs`
entry includes `denied_count`. Treat a missing or null count as unknown.
The count is independent of completion and does not change retries.

With capability `monitor.investigation_cwd`, an operator can set
`spec.investigation_cwd` for new automatic investigation sessions.
This field leaves the check's directory and maker limits unchanged.
Clients omit the field on older daemons.

### Dashboard task pages

With capability `live_sessions`, observers and operators can call
`session.list` with `{"live":true,"limit":100}`. The result is an object
with `rows` and `next_cursor`. Pass a non-null cursor as `cursor` with
`live:true` on the same instance until null. Pages hold 1–100 top-level
summaries in ascending ID order. They omit title, description, labels and
step, and add `agents`, the number of running descendants. They include
attached idle sessions. A live row can report `controlled_by_me`, a snapshot
of whether this client holds the lease. Missing means unknown. Use a fresh
negative result to disable stale controls. A positive result never grants
control. Merge by ID over recent history, preserving extra
fields. A new ID before the cursor appears on the next refresh. Discard
partial pages if the instance changes. Ordinary `session.list` still
returns an array. See [ADR 82](../adr/0082-live-sessions.md).

With capability `session_pages`, call `session.list` with `{"page":true}`
for history. Optional fields are `limit` (1–100 rows per reply, default 100),
`all` (include archived and subagent sessions), `running` (running or waiting
for input or approval), `cwd` (exact workspace path) and `search` (literal
substring in name, title or ID, ASCII case insensitive). Add
`search_workspace: true` to include the workspace path in this substring
match. Old daemons ignore this option. The reply contains
`rows` in descending update time and ID order. Pass the opaque `next_cursor`
string as `cursor` with the same filters until null. A short page can have a
successor. Deduplicate IDs and discard partial history on instance change.
Changes during paging can move sessions ahead of the cursor. Refresh to see
them. Use the live directory separately. See [ADR 87](../adr/0087-session-pages.md).

With `page: true`, the optional `continuation: true` asks for a `has_work`
boolean in each row. It means at least one task or message is recorded,
including completed work. The server reads only the indexes. Older servers
can omit the field. Treat absence as unknown. This flag never hides history.

With capability `snapshot.task_pages`, request `daemon.snapshot` with
`{"tasks":5000,"task_summaries":true}`. The first page contains up to 1,000
task summaries, with live tasks first, then newest creation time and ID first.
Titles, origins and error previews are bounded. Fetch a selected task with
`task.get` for its prompt, result and details.

While `tasks_next` is present and non-null, pass it unchanged as `cursor` to
`task.page` with `limit` set to the remaining number wanted. Each reply has
`tasks` and an optional `tasks_next`. Keep the original snapshot's `seq` for
event replay, merge by task ID and restart the snapshot if the daemon restarts.
Both methods allow observers. Calls without `task_summaries` keep the existing
snapshot format. On older daemons the dashboard requests 500 ordinary tasks.

### Making room for a newer version

With capability `daemon.retire`, an operator of the account that the daemon runs as
may ask it to end if nothing is in progress ([ADR 79](../adr/0079-a-new-daemon-after-an-update.md)):

```json
{"version":"0.1.8","program":"/path/to/healix","data_dir":"/home/me/.healix/data","service":false,"request_id":"..."}
```

`program` and `data_dir` are resolved paths of the program that would run next and of the
directory it would work with. `service` says that a service manager runs the daemon. The answer is
`{"stopping":true,"pid":1}`, after which every new connection and change is refused with code
`-32004`, or `{"stopping":false,"because":["tasks"]}`, and nothing has changed. `because` is for
logs; new words may be added.

Without a service manager a first request that finds nothing in the way is answered with
`because` `environment` and `compare`: `{"key":"...","names":["OPENAI_API_KEY"]}`. The client
repeats the request on the same connection with `told`: `vars` has for each of these names, and for
each variable of its own that has to be the same, the mark of its value or null, and `places` has the
marks of the directories in its `PATH`. A client answers only a program of its own account, and gives null
for names that it does not know itself. A mark is the hexadecimal SHA-256 of `key`, a zero byte and the
hexadecimal SHA-256 of `key`, a zero byte, the name, a zero byte and the value
(`crates/core/src/surroundings.rs`). A key is good for one answer. If something would be lost, the
answer has the `names`, never a value.

The request is not repeated for the same `request_id`: each one is decided anew. Whoever sends it starts the
next daemon.

### Tasks and tools

With capability `task.result`, `task.get`, `task.wait`, `task.list` and task end
events mark a shortened `result` with `result_truncated: true`. Request
`task.result` with the full `id`, `attempt` and `offset` starting at zero.
Each reply has `text` (up to 1 MiB) and `total` (full byte length). Advance by
the UTF-8 byte length of `text` until reaching `total`. Reject empty intermediate
pages and changes in total. Observers may read. A stale attempt or an offset
inside a character fails. Older peers omit the flag and keep at most 4,000
bytes plus an omission marker. See [ADR 84](../adr/0084-task-result-pages.md).

With `tasks.limits`, a terminal `failed` task may have `limit_kind` (
`steps`, `tokens`, `time`, `loop` or `timeout`)
and `can_resume`. The task, page and event carry the same fields.
For a loop or task timeout, send `task.resume` with `id` and `reviewed_attempt` equal to the
attempt shown to the operator. A changed attempt invalidates that decision.
A daemon without these fields has no limit continuation controls.

A terminal task may include `empty_answer: true` in the task row and event.
A model that ended without answering or calling tools yields `failed`.
After tool calls the missing final answer is a warning on `completed`.
The result remains empty, so clients can show the warning separately
without treating it as a model reply. Older daemons omit this field.

A task that has ended has `unfinished_steps` and `open_approvals` in `task.get` and in the
event of its end: how many steps of the session are open, and how many requests of the task
nobody has decided. They are null if they could not be counted, and absent in lists and from
older daemons. The state says nothing about them.

`task.submit` with `join` gives the prompt to the task that runs in the session
(capability `tasks.join`). It is stored as a task of its own first. The running
task takes it over between two steps, in one transaction with the message; if it
ends earlier the prompt runs as an ordinary task. So it is neither lost nor used
twice.

`tasks.busy_actions` adds `while_busy` (`join` or `queue`) and `running_task`
(ID or null) to `session.attach`. With that capability only, a controller
can include `expected_task` in `session.interrupt` or `session.fork`. The
server rejects a changed task or lost control. A targeted interrupt leaves
other shells alone. Omit the argument for the existing session-wide actions.
See [ADR 89](../adr/0089-choices-while-busy.md).

`task.submit` takes `images` (capability `images`): a list of `name`, the word that
stands for the picture in the prompt, and `data`, the file in Base64. The server
checks them before it stores the task, and keeps the bytes with the session. A
request has at most 16 MB.

`mcp.decide` carries the `fingerprint` of the entry that the person saw, and
fails if the file has changed. `session.shell` is a command that a person typed:
it is not asked about, but what the policy forbids stays forbidden. Its output
comes as the event `shell.completed`. These need the capabilities `mcp`,
`shell`, `undo` and `commands`.

The optional capability `mcp.oauth` advertises three operator methods.
`mcp.oauth.login` takes `name`, `session`, optional `client_id` and returns
`address`. `mcp.oauth.complete` takes the same name and session and a one-use
`callback`. `mcp.oauth.logout` takes the name. Use a request ID and a single
connection. These requests are ephemeral and never replayed. No token crosses
the link. `mcp.list` also reports `connecting` and `login_required`.

`hooks.list` gives the `hooks` for a directory, each with its `source` and `state`
(`active`, `unapproved`, `changed`, `refused`, `off`, `invalid`), and under `project` the
`fingerprint` of those that the project proposes and the files that count for it.
`hooks.decide` carries that fingerprint and `allow` (capability `hooks`). An event `notice`
with the `code` `hooks` tells that they do not run. `state` counts for each hook: with a yes,
`project` can be `changed` while hooks that are the same as before are `active`. `allow: false` needs
no `fingerprint`. A decision ends approvals that waited because of a changed hook
(`approval.resolved` with the status `expired` and `withdrawn` in its `context`; that is no refusal). `guard` in the notice and under `project`
says that calls ask because an allowed hook before calls has changed. For hooks of a project
`runs` is the whole command as it stands; clients have to show it in full and make
characters visible that are not seen. `warnings` has `masked`, `clear` (a variable goes over
plain http), `unseen` (not all that it runs is compared) and `kept_back` (a variable that it
does not get, so it is not sent).

`instruction.list` names the files with instructions for a session or a directory:
`path`, `scope` (`person`, `project`, `below`), `from`, `state` (`read`, `cut`, `left`), `why` it was left
(`more` stands for `bytes` others),
and for a file outside the project its `target` and `fingerprint`, with which
`instruction.decide` allows or refuses it. `session.context` has the same list as
`instructions`. `agent.definitions` gives `agents`, each with `notes` about what does not
work as written, and `left`, the files that are not used. These need the capability
`instructions` ([ADR 54](../adr/0054-instructions-and-subagents-of-a-project.md)).

`session.points` lists the prompts to which a conversation can go back, newest
first, and the newest message (`last`). `session.rewind` takes the `point` of one,
that `last`, and `conversation`, `files` or both. It is refused if there is a
newer message by then; it leads to just before that prompt and is announced as
`context.rewound` (capability `rewind`).

`session.undo` and `session.rewind` fail with `data.reason` = `outside` if files
were changed outside the file tools of the agent; `data.files` names them. After a
person agreed, the request is sent again with `discard`: these names, or `true` for
any. `session.redo` brings back what was discarded. With `data.reason` =
`unsettled` an earlier going back was interrupted and the files cannot be put back
yet (`data.why`); no task starts in the session until then. `session.leave_files`
ends that and leaves the files as they are.

With capability `session.undo_file`, read `session.file_changes` with `session`
to review workspace files from the latest prompt with outstanding file
changes. Keep `session.changes` for the cumulative difference. Each eligible
entry includes `path`, `relative`, `state`, a redacted `diff`, `changed_since`,
`can_undo`, a numeric `file_id` and the newest message `last`. Only offer undo
for a true `can_undo`. After explicit confirmation, send `session.undo_file`
with `session`, `file_id`, `last` and a fresh `request_id`. Never retry by
falling back to `session.undo`. Only the identified file's changes within
that prompt can go back. The server checks control, the workspace, the
message cursor, the file record, and current bytes. Outside edits cannot be
discarded this way. Refresh the review after each action. `session.redo`
restores just the most recent undo batch.

With capability `session.guarded_update`, a session picker sends `session.update`
with the full session ID and an `expected_mode` object. Copy `model`, `permission`,
`accept_edits` and `planning` from the displayed session summary. Include
`auto_approve` as a boolean indicating whether there is an active scope.
Change one setting per request. Send a nonempty `model`, `planning: true`,
or `permission` with a boolean `accept_edits` (true only for `interactive`).
The server requires an idle active chat, interactive attachment, current
control and matching values. Additional fields are rejected. The usual
policy checks still apply. Do not retry an uncertain edit or fall back to
an unguarded update with an older server. This option does not enable
automatic approval. See [ADR 96](../adr/0096-session-pickers.md).

When `session.update` or `session.auto_approve` publishes a `session.updated`
event, the reply may include its sequence as `session_seq`. Use positive values
to order session summaries across replies and events. Keep the event replay
cursor separate so that intervening events are still delivered. Older servers
omit this field and clients can follow the ordered event stream.

`session.update` with `planning` begins or ends planning (capability `plan`); a
`permission` ends it as well. Of a subagent `permission` is never more than that of the
session above it, and one that was started to only read (`read_only` in `agent.list`,
[ADR 72](../adr/0072-subagents-that-only-read.md)) refuses more with an error. `agent.get` and
`agent.cancel` take the whole `id` or the end of it that only one has. Meanwhile a session says `planning`, `permission` is
`read_only`, and `permission_after` is what applies afterwards. A plan is a question
with `plan`: its `text`, `fingerprint`, `permission_after`, `can_accept_edits`,
`asks_after` (whether edits are asked about after a yes, with the rules of the settings) and `limited_by` (the setting that
keeps a yes from having an effect). What permits more needs control of the session.
`plan.answer` repeats the `id` and `fingerprint` with `answer` = `yes`, `accept_edits` or
`no`, and `text` for what should be different. `question.answer` never agrees to a plan;
without a text it says that nobody is there. `input.resolved` tells the answer in `plan`,
or `left` and `closed` if there was none.

The methods `grant.` and all of the following need the capability `grants`
([ADR 53](../adr/0053-approval-in-advance.md)). `grant.check` tells for a `command`, or a
`tool` with `arguments`, in a `session` or `workspace` what the policy says: `risk`,
`reason`, `similar` (what similar operations are, or null) `loads` (it may read files
that are not compared, so not `withdrawn` as `until`) and a `fingerprint`. `grant.add`
repeats that with the `fingerprint`. The terms are `covers` (`exact`, `similar`), `reach`
(`session`, `subagents`, `workspace`), and `until` (`work`, `withdrawn` or a time) or
`for_secs`. `grant.withdraw` takes an `id`, or `all`. `approval.resolve` takes the same terms
as `grant` to approve more than this one time, if the `context` has `grantable` or `similar`.
`context.why` is what the agent says about a request that it made itself. A client names it as
such and never as the `reason`.
A client that refuses because it has no person adds `nobody: true`. The model then does not
take it for the decision of a person. With `approve` it is an error.

A list of operations that need approval comes as the event `grants.proposed`, as
`approval_list` in `session.attach`, and in `waiting` of `grant.list`: `id`, `fingerprint` and
`items` with `n`, `summary`, `risk`, `reason`, `why` (what the agent says), `similar`,
`grantable`, `least` (0 to 2: the least `reach` that covers who asked), and `approval` if a
request waits for it. `details` has what the summary does not say: `name` and `text` of each such
argument, and `left_out`, the characters that are missing at its end. It is null for an item of
an older version. If `whole` is false, something is missing, and the item can only be refused.
`grant.check` has both too. A client shows them; without `details` it says that they are missing. A session has one open list, which
grows. `grant.answer` repeats `id` and `fingerprint` with `chosen` (each `n` and `covers`)
and the terms, and with `refused` (each `n`) what is refused. Requests that are in neither stay
open on the same list, which gets a new fingerprint and comes as `grants.proposed` with `rest`.
A request that a grant covers gets the status `settled`. With `later` the list stays and the work
goes on. `grants.answered`, `grants.changed` and `grant.used` tell the rest. In a request
that nobody answered in time, `context.deferred` is true, and the work goes on without it.

`task.submit` takes `typed`: the prompt with U+FFFC in place of everything that the person
did not type. The server ignores it if the rest is not the prompt. A command in it is not
asked about. A client that sends `typed`, even if it is only U+FFFC, says that it can show a
list; without it the work never waits for one.

Requests that change something carry `request_id`. The server stores its
answer; the same id returns the same answer and does nothing again. After a
lost connection a client repeats the request with the same id, so it need not
guess whether it arrived.

For a fresh `task.submit` without join, request `req_UUID` produces task
`tsk_UUID`. After a lost reply, a client may instead read `task.get` and
require the full ID to match. Absence cannot establish rejection while
the original write is pending. See [ADR 86](../adr/0086-task-submission-receipts.md).

If the daemon ended before it had stored the answer, the same id does one of two
things. A change that sets what the request says, or whose result has an id made
from the request (`session.create`, `task.submit`, also with `new_session`), is
simply done; what is there already is not made twice. Any other, such as
`session.shell`, was recorded when it began. It is not done again: the request
fails with -32000 and `data.reason` = `unknown_outcome`. A person looks first, and
a new request has a new id. If the beginning cannot be recorded, nothing is done.

### Size

No line is longer than 16 MiB. An answer that would be becomes the error -32000 with
`data.reason` = `too_large`, and the connection stays. Ask for less, with `limit` or
in pages. Of an event only `payload.left_out`, its size, is sent. `session.attach`
leaves out the oldest events and says how many in `events_left_out`.

With the capability `session.export_pages`, `session.export` takes `pages: true`.
Each answer then has a part of `messages` and `tool_executions`, and `next` unless
it is the last one. Pass `next` unchanged as `cursor` and append the lists. A page
has about 4 MiB. Without `pages` the answer is as before, or the error. What is
said meanwhile comes at the end. If somebody went back over something that an
earlier page has, the next one is the error `e.the_conversation_has_changed_meanwhile`:
begin again.

### Health

`daemon.health` has `database_state`: `ok`, `damaged`, or `unchecked` as long as the
first look at the database after a start is not done. `ok` is then `null`, neither
true nor false. In safe mode it is `false` in any case.

Either side writes long lines in parts, and what arrives shows that the other side
lives. A client gives up a request that has cost it several connections in a row,
and waits longer each time before it connects to a daemon that greets and hangs up.

Observers may only read. This is decided in one place for all methods
(`crates/server/src/rpc.rs`).

| Code | Meaning |
| --- | --- |
| -32700, -32600, -32601 | not JSON, not a request, unknown method |
| -32000 | failed; the message says why |
| -32001 | not permitted by role or policy |
| -32002 | another client controls the session |
| -32003 | incompatible protocol |
| -32004 | a limit is reached; try later |

## Errors

An error has `code`, `message` and sometimes `data`. The `message` is in English
and is what counts. When the server refuses something with a sentence of its
catalog, `data` also has `say`, the key of that sentence, and `args`, an object of
strings that were put into it. This is additive: a client that does not use them
shows the `message`.

A client may word such an error in the language of its user. It takes only keys of
the groups `e.` and `err.`, and only when the English sentence of the key, with
these `args`, is part of the `message`. An unknown key, missing `args` or another
wording show the `message` as it came, so a server cannot put other text in its
place. The `args` `state` and `reason` are codes and sentences that the client
words itself. Other fields of `data` (`controller`, `reason`, `why`, `files`) are
as before.

Lists of what is wrong carry the same beside the English text, as an object of
`say` and `args` or `null`: `problems_say`, in the order of `problems`, of
`command.list` and `skill.list`; `problem_say` under `project` of `hooks.list`;
`error_say` of an entry of `mcp.list`; `say` of an entry of `left` of
`agent.definitions`. A server or client that does not know them leaves the
English text.

## Events

`event.subscribe` takes a filter (`session`, `task`, `kinds`, `exclude`) and
`after`, the last number seen. Stored events follow first, then new ones,
without a gap and without repetition:

```json
{"jsonrpc":"2.0","method":"event","params":{"sub":"s1","event":{"seq":418,"at":"2026-01-01T00:00:00Z","kind":"message.assistant","session":"2da2bdb2","payload":{},"v":1}}}
```

If `hello.capabilities` contains `event.batch`, a single-session subscription
may request `batch_events: true`. Keep accepting individual events. The
daemon may also send one notification with method `event.batch` and params
`{"sub":"s1","events":[...]}`. Each member of `events` is the same object
as `params.event` above, in delivery order. Apply the usual cursor and
deduplication rules to **each** member. These groups hold 2–32 adjacent
stored records of kinds `message.user`, `message.assistant`, `tool.output`
for one session, in at most 16 KiB including the envelope (excluding LF).
The daemon never waits for more records. Transient previews, requests,
task outcomes and larger individual events keep their normal framing.
There is no batching of client requests or RPC replies.

`steps.changed` carries the whole list of the steps that the agent noted for its
current work: `list` with `id`, `title` and `status`, `more` for how many of them
were left out, `done`, `total` and `current`. An empty `list` means that there is
none. `session.attach` has the same as `steps`, and a line of the session list has
the counts as `step`. These are not the tasks of `task.`
([ADR 52](../adr/0052-steps-of-the-current-work.md)).

`seq` grows over all sessions of a daemon. Kinds have a prefix (`session.`,
`task.`, `steps.`, `message.`, `tool.`, `agent.`, `process.`, `approval.`, `grant.`, `grants.`, `input.`,
`monitor.`, `schedule.`, `incident.`, `remediation.`, `report.`, `policy.`,
`client.`, `daemon.`, `workspace.`). Unknown kinds must be ignored. Text pieces
(`message.delta`) are live previews with sequence zero. They may be absent
after reconnect or lag. Replace any preview with the complete
`message.assistant` event. Never advance a replay cursor for a preview.

`session.attach` returns a snapshot and the number it corresponds to, so
subscribing from there shows everything that came later. With
`without_steps` its `events` leave out `steps.changed` and calls that changed
steps without an error, because `steps` says the result. An event with `seq` 0 is transient. it is sent once to whoever is subscribed, and is no place to read on from.
When the writer is busy, `client.control`, `client.attached` and
`client.detached` can also be transient. Read current control from the
attachment snapshot after reconnecting.
The end of a task may come again with a number, once it could be stored. One client controls a
session; others watch, and may take control only by asking for it explicitly.

## Compatibility

New fields, methods, kinds and capabilities may appear within a version.
Anything that changes a meaning raises the version; a server supports the
previous one for at least one minor release.

### Attempt progress

Session summaries may report `tools_running` and `changed_files`, the
number of distinct edited paths reported this attempt, capped at 1,000.
The last count stays until another attempt or a restart. Missing or null
means unknown. A tool event (`started`, `completed`, `failed`) can include
these counts, `activity` and `active_tool` for the remaining work. Its
`tool` still names the call that caused the event.

A `notice` with `code: "provider_retry"` includes `attempt`, `max` and
`delay_ms`. A task with `pending_save: true` has an outcome in memory that
could not be recorded. The stored update supersedes it. Neither condition
authorizes a client to resubmit the prompt.

### Costs

`session.context`, `session.get`, the session on attach and each row of
`daemon.snapshot.usage` may include `cost`. Its `amounts` maps currency codes
to numbers: what services reported and what was estimated from entered prices
together. `reported` counts the requests whose service named the amount, always in
USD. `estimated` maps currency codes to the estimated part of `amounts`. If
`estimated` is absent, the daemon is older than 0.1.7 and all of it is an
estimate. `unknown` counts responses missing complete metering
and `unpriced` counts metered responses missing a rate. Session totals include
subagents. Daily model rows count each answer once, and an attempt that
failed if the service named its price. They also have `reported` and `reported_picousd`,
a whole number of 10⁻¹² dollars; `metered` counts only requests without such
an amount. `step` in the event `usage` has `cost_picousd` if the service named
one. An absent `cost` means
that the daemon cannot provide costs. Active Markdown rules appear
in the existing instruction list.

### Individual advance approvals

A server with `grant_item` accepts `item_only: true` on `grant.answer` with
one item in either chosen or refused. Use the list id and fingerprint from
`grant.list`. Even proposals without waiting calls stay open if unselected.
The revision changes on every decision. Clients discard their dialog on a
grant change or disconnect. Existing clients keep the original list behavior.

A local interactive client may request a suggestion with
`suggest_rule: true` on a single affirmative `approval.resolve` without a
grant. The optional `suggestion` is only a prompt to the person. No RPC
can accept it or edit permissions.

## Standard streams for SDKs

Run the native executable directly with separate arguments. Use
`healix bridge --stdio` to reach an **existing** daemon, without
`--start-daemon`. Use `healix bridge --stdio --embedded` for one standalone
server inside the child process. There is no TCP listener. An older executable
that lacks the new flag must be upgraded for standalone use.

Read one line before the first request. Success has `"healix-bridge"` with the
program version, plus `"embedded":true` in standalone mode. Reject a missing
marker, an `error`, or the wrong mode. Then exchange `hello` and check
`protocol`, `role`, `capabilities` and, on reconnect, the original `server_id`.
Send a random `client.id` in `hello` and retain it across reconnects. Never
resubmit a change because its reply was lost. Recreate subscriptions using
`{sub,filter:{session},after}`. Only persisted events can be replayed.
On a completed message, use `message.assistant` to reconcile a partial stream.
Closing stdin ends the bridge and requests shutdown of its embedded server.

See [a Python observer](../../sdk/examples/sessions.py) and
[the Node client](../../sdk/README.md).

## Temporary approval

Check the optional `session.auto_approve` capability before offering the
control. Session summaries carry optional `auto_approve`, null when off,
otherwise an object with boolean `cargo`, `node`, `reject`, numeric `minutes`,
`remaining_secs` and `uses`. Refresh after `session.updated`, control changes
and task completion. The server checks expiry independently of the display.

With capability `session.auto_history`, an observer or operator can request
`session.auto_history {session}`. It returns `auto_approve` (the current scope
or null) and `rows` (newest first). Active scopes add a boolean `bound` for
an assigned foreground task. Each row has UTC `at` (YYYY-MM-DD HH:MM:SS)
and a `reason`. Allowed reasons are `write`, `edit`, `cargo`, `npm` and `used`
(unspecified). Refusals are `outside_scope` or `scope_changed`. Do not infer
success or permissions from the report. At most 20 entries for this session
within the last 4,096 host audit sequence numbers are returned. Older clients
can continue reading session summaries.

Send `session.auto_approve` with a fresh request_id, session ID and action.
Only the live interactive operator can change it. Never retry automatically.

- `preview` returns name, workspace, commands, cargo, node and a one-use
  token valid for 120 seconds on this connection. Never log or persist it.
- `enable` requires that token, boolean cargo, node and reject, and minutes
  equal to 0 (next task), 30 or 60. Obtain explicit consent first. Only
  select available families. An active task prevents activation.
- `off` revokes immediately. Both changes return a session summary.

The optional `session.auto_shortcut` capability indicates that admission of
another task invalidates an unused preview. It is not a method. Only offer
deferred activation with this capability. The user must review and select
the options first, then explicitly activate once before the preview expires.
Do not refresh the token on their behalf.

A normal SDK prompt never opts in. After disconnect, inspect state again
and require a new confirmation. See [ADR 83](../adr/0083-session-auto-approval.md).

### Reasoning effort

Check for `session.effort` before sending `effort` on `session.create`,
`session.update` or `task.submit`. Values are `low`, `medium`, `high`,
`xhigh`. Use `default` to clear the session preference. On a task it
means no task override. A task override does not join a running turn.
Session summaries expose the preference as `effort` (null if unset)
and `effort_default` for the current model (null when unavailable).
The provider can negotiate a lower value on one request. Neither field
promises that the provider accepted a particular level.

### Foreground commands after recovery

Servers advertising `task.stop_command` can add `interrupted_commands` to
`task.get` for an interrupted task. Each row has a server command `id`,
`pid`, masked `command` and `state` (`running`, `gone` or `unknown`). These are
observations, never exit statuses. Older events may lack process metadata.
From a non-browser operator client of the owning account, send
`task.stop_command` with the task `id`, `command` set to the command ID and
a fresh `request_id`. The server checks session control and process identity
again. A reply with `requested: true` and the PID acknowledges only a signal
request. Never automatically retry it or replay the original command.

### Optional live activity

Check hello capabilities. With `command.stop`, read `command.active` with
`session`. The response has `items` and `background`. For a cancellable
item echo its host_id, session_id, task_id, attempt_id and call_id together
with session in `command.stop`. A successful request only acknowledges
the interruption request. Observe `command.finished` for the outcome.
Subscribe by session. Between `command.started` and `command.finished`,
`command.output` is a transient, lossy preview with raw offset and end
per pipe, stderr, bytes and partial. Do not advance the replay cursor
with a zero sequence. Use the final tool or shell preview on completion.
Read a background process with `process.output` including id, session
and instance_id. Treat the returned next cursor as opaque.

With `command.background`, a controller can move a live `movable` attempt
using the same command.stop fields plus `instance_id`. The reply carries
the existing process's job `id` and `instance_id`. A `command.moved` event
ends the foreground attempt in place of `command.finished`; this does
not signal a successful exit. Check `command.active` and `process.output`
for the actual result. Never resend after a lost reply. The server retains
the last 96 handoff receipts for exact duplicate requests. The original
deadline and sandbox still apply. Commands using temporary authorization
or stdin cannot be moved. For `process.stop_guarded`, echo the background
job's id, host_id, instance_id and session while controlling that session.
A stale target must not fall back to process.stop.

An attach snapshot may include agents. With `agent.list_scoped`, call
`agent.list` with session to refresh. With `agent.cancel_guarded`, pass
session, server_id, id and run_id to the method of the same name. Do not
fall back to an unguarded stop. Pending approvals can identify a child
via agent_id and agent_role. Only offer additional denial decisions when
advertised by the request. Include expected_task and, for deny_explain,
a single-line reason. Never replay decisions after transport loss.

With `agent.output`, subscribe with a specific root session, then read
`agent.list` with the same session. A live child's optional `preview` in
the list or attach response has the same shape as an `agent.output`
payload. These transient events have sequence zero. Match both `id` and
`run_id` to a running child, discard older or equal `revision` values
and replace the whole tail with `text`. Never append snapshots. The
`streams` array names each `attempt_id` and `stream` (assistant, stdout
or stderr) with its last observed byte position `end` before redaction.
Up to four streams and 2 KiB per stream are kept. `partial` indicates
known omissions. Delivery is best effort and coalesced. A terminal
`agent.updated` supersedes all previews. Never use a preview as approval
or as evidence that the job succeeded.

The optional thinking.started, thinking.summary and thinking.completed
events are transient. Missing elapsed_ms means duration is unknown.
A response with no streamed interval can send completion followed by
a display summary. A summary is optional even when requested. Do not
interpret arbitrary reasoning fields as display text. In addition to
OpenAI Responses summaries, the opt-in `openrouter_summaries` setting
reads the [OpenRouter Chat summary type](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)
at the official endpoint. This setting adds no request parameter.

### Writer diagnostics

Within `daemon.info.storage`, `waiting_writes` counts admitted turns waiting
for the shared writer. `oldest_write_wait_ms` measures the oldest such turn
and `active_write_ms` the active turn, including SQLite lock acquisition.
`last_write_ms` is the age of the last successful data change observed by
the writer. `write_failure_ms` measures time since the first storage failure
without an intervening successful change. An idle database can retain that
observation. These optional ages are null when no observation applies.
`wal_bytes`, `wal_frames`, `checkpointed_frames` and `wal_sample_ms` report
the latest maintenance sample and its age. Missing data is unknown.
All counters are local to one database handle and its clones.

A live request invalidated on lease loss may emit `approval.invalidated`
with the approval `id`. Dismiss the prompt without sending a decision.
`approval.get` can return `status: "expired"` and `lease_lost: true`
before storage recovery updates the underlying row. Refresh the pending
list after reconnecting. The server rechecks authorization on submission.

### Conversation recovery

With capability `session.recovery`, `session.check` reads a session's referenced
messages. `session.recover` requires operator control and rechecks the same data
before clearing a hold. Both take `session` and report `session`, `ok`, optional
`issue`, `isolated` and `released`. Neither resumes a task. Session summaries
may include `recovery_reason` (transcript_missing, transcript_invalid or
transcript_access), `last_task_state` and the latest task's `recovery`.
The storage object in `daemon.info` may include `oldest_pending_ms` (zero
when empty), `pressure` (unknown, normal, warn, conserve or critical) and
`recovery_required` (number of held conversations).

### Change receipts

When hello advertises `request.status`, an operator may call it with
`{"request_id":"…"}` on the original server. It returns only `outcome`.
`pending` means the handler is active, `succeeded` or `failed` describes
the recorded RPC reply, and `unknown_outcome` includes missing, expired
and incomplete records. A failed RPC can have partial effects. A live
storage refusal with `error.data.outcome = not_started` is different
from an absent receipt. The server may return a diagnostic `cause`
such as `queue_full`, `writer_mutex` or `sqlite_busy`. Keep the local
request ID. Only standard CLI IDs may be echoed. Older clients still
receive an RPC error with a message. Never infer permission to retry
from a missing receipt or a dropped connection.
