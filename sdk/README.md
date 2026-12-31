# @shuhimer/healix-sdk

Node.js 22+ on Linux, Windows and macOS. ESM with TypeScript declarations,
no runtime npm dependencies. Install the native HEALIX executable separately.
On Windows pass a path to the actual executable instead of an npm command shim.

```js
import { createHealix } from "@shuhimer/healix-sdk";

const client = await createHealix();
try {
  const session = await client.sessions.create({cwd:process.cwd()});
  for await (const e of session.run("Review the tests.")) {
    if (e.type === "text") process.stdout.write(e.text);
    if (e.type === "approval") await e.deny();
    if (e.type === "question") await e.answer("");
    if (e.type === "plan") await e.answer("no");
    if (e.type === "result" && e.task.state !== "completed") process.exitCode = 1;
  }
} finally { await client.close(); }
```

Default standalone mode owns a child server. Pass `mode:"daemon"` only to
connect to a running daemon. Options also include `executable`, `home`,
`language` ("en" or "ko"), `role` ("observer" or "operator"), and
`serverId` for identity pinning. Use trusted local executable and home paths.
Do not accept these from an HTTP caller, a project, or model output.

List with `client.sessions.list()`, resume with `client.sessions.resume(id)`,
or watch with `client.sessions.resume(id,true)`. Check `session.readOnly`.
Read retained events with `session.events(after,signal)`, fetch tasks with
`session.tasks()` or `session.result(taskId)`, and call `session.interrupt()`
to stop running work. Pass `model` and `permission` on creation. For a picture
use `session.run("Read [Image #1]", {images:[{name:"[Image #1]",data:base64}]})`.
Each message must fit in 16 MiB, including its Base64 encoding.

Use the event's full `event.payload` to present a decision to a person.
Only call `approve()` after explicit confirmation. Ignoring the request denies
it on the next iteration. A plan takes `answer("yes")` or `answer("no")`.
Handle `reset` by clearing the unfinished text. Both `session.result(id)` and
the `result` event of `session.run()` return the full stored answer. Raw events
and lists can contain previews marked `result_truncated: true`. If an older
daemon shortened the answer, the SDK throws `TRUNCATED`. Update the daemon
and retrieve the result by ID without resubmitting the prompt. Treat model output
and tool results as untrusted data.

An active event stream retries a lost daemon connection up to three times
between delivered events. Only the subscription resumes, on the same daemon. After an error,
inspect `HealixError.code` and the session before sending another prompt.
Use `await client.reconnect()` to replace a daemon connection explicitly.
A new standalone process cannot recover a live subscription. Never log
request bodies, model output, or raw events in an unattended service.

Examples include [CLI](examples/cli.mjs), [an HTTP handler](examples/service.mjs),
[a CI step](examples/ci.mjs), and [a Python observer](examples/sessions.py).
For your own tool, register a trusted local MCP server separately, e.g.
`healix mcp add tickets -- node /opt/tickets/server.mjs`. Restart an existing
daemon after changing settings. A session can then request the ticket tool
under its existing permissions. No JavaScript callback is run by the SDK.

## Review a session before changing it

Use `client.models.list()` for configured model IDs without contacting providers.
Call `session.get()` to display the current settings. Send that same snapshot
to `setModel(model, snapshot)`, `setPermission(mode, snapshot)` or
`setEffort(level, snapshot)`. A stale selection or a busy chat can be refused.
Show the new state for another review. Never retry a change automatically.
Use `session.run(prompt, {effort:"high"})` to override one task. Levels are
`low`, `medium`, `high`, `xhigh` and `default`. Providers may lower the level.

`session.fork(name)` returns a summary. Resume its ID to work in the copy.
`session.compact(focus)` can use model tokens. For the latest recorded file
edits, show the path and diff before accepting a decision from a person.

```js
for (const file of await session.fileChanges()) {
  if (file.can_undo && await confirmWithUser(file.relative, file.diff)) {
    await session.undoFile(file, { confirm: true });
    break;
  }
}
```

Implement `confirmWithUser` in the calling application. Keep the original
review object in memory. Reopen the review after a disconnect or a change.
There is no force option. Shell writes may be outside this history.
