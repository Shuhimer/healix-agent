# 0088. Keep a recoverable prompt until a receipt arrives

Status: proposed

## Problem

A controller can lose its link after the daemon accepts a prompt. Retrying
with a fresh identifier can run a change twice. The terminal also used to
empty the editor on a definite refusal, leaving the person to reconstruct
the prompt and decide which images belonged to it.

## Decision

Keep an in-memory copy in the originating session until the submission
finishes. Send a single task request. As in [ADR 86](0086-task-submission-receipts.md),
derive its task ID from the request ID. A joining submission has its own
task row before the running task can consume it. Check an uncertain reply
with a read of that exact task and require the expected session. A missing
row can race the writer. Never infer that another submission is safe.

In the terminal reuse the bounded read path of the CLI. Return a refused
line to a free prompt editor. When the editor is busy, another question is
open or the outcome is uncertain, put the line in input history instead.
Keep the image bytes with the original input while in flight, then use the
existing bounded picture cache. Restored text has no authority as hand-typed
input. Keep the original slash command rather than putting an expansion
that might start with a shell command into the editor.

In the browser keep the draft in its tab, read the receipt after reconnect
and clear only a matching, unchanged input. Require confirmation before
sending the same uncertain draft again. No outbox is saved to browser
storage or a new file. Existing terminal input history rules still apply.
Closing the application loses in-memory drafts. Newly entered prompts are
separate requests, even if a user explicitly repeats an earlier line.
