# 100. Inspect work through the session that owns it

Keep the normal terminal scrollback. An alternate screen owns only navigation.
Continue consuming the same feed while it is open. Enter changes the view, and
Escape returns to the unchanged editor. Only the original approval surface
can grant a request. Its explanation takes priority over opening the inspector.

Use optional session events and capabilities, with no new database schema.
An old daemon can still supply task logs and ordinary tool results. Older
clients can ignore the new event kinds. The dashboard and browser use the
same server authority as chat. Choices based on a stale screen cannot
authorize a mutation.

## Boundaries

- A command attempt has its own cancellation token. Check host, session,
  task, attempt, call and current controller on the server. A child run
  additionally needs its run identity and a verified relationship to
  the controlling session. Never accept a PID from the screen.
- Preserve the existing meaning of denial. Offer a separate interruption
  and an optional explanation where the pending request supports them.
  The explanation gives no permission. Require the expected task.
- Limit interactive scrollback in the inspector to 96 items with bounded
  text. Output previews have separate pipe offsets. A snapshot may repair
  lost previews. A completed result wins over late snapshots. Reconnects
  fetch current state without resubmitting a prompt, decision or stop.
  Recover child outcomes from existing events. A missing live owner
  leaves an unfinished historical run unknown.
- Background jobs stay with their existing owner. Transferring a running
  command would also require transferring process reaping, its output,
  approvals and cancellation atomically. We do not restart it to simulate
  this. A selected background entry uses a session and instance scoped read.
- Show a thinking interval only when both endpoints can be observed.
  Private reasoning, signatures and encrypted content are never inspector
  inputs. The official OpenAI Responses endpoint can return a display
  summary with an existing explicit reasoning.summary option. Use only
  summary_text on a completed response. This opt-in may affect latency
  and billing. Never make an extra request for a missing summary.
  See [the provider guide](https://developers.openai.com/api/docs/guides/reasoning/#reasoning-summaries).

## Defaults and rollback

Fixed state labels alone made tabs for different repositories indistinguishable.
Append only a sanitized workspace basename to the translated state. Strip
controls and direction overrides, redact known secrets and limit the label
to 64 characters and 32 columns. Never include parent directories, session
names, prompts or commands. A basename can itself identify a project, so
retain the title opt-out and restore the previous title on exit.
An unfocused bell needs explicit opt-in and a terminal focus event.
The interface language follows the locale unless explicitly set.
Turn off titles or choose monochrome independently. Roll back the activity
client and its optional protocol additions together if needed. Remove any
new UI configuration keys before opening the settings with older versions
that reject unknown fields. The delivery and replay protections of ADR 99
are independent.
