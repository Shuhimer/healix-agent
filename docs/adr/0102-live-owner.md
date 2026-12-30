# 102. Keep live work under its original session

Extend ADR 100 with optional command.background, process.stop_guarded
and agent.output. Keep the same server and session as owner. Switch the
waiter of an existing supervised execution to a session job. Preserve the
deadline, process tree, sandbox, drains and cancellation. A receipt identifies
an exact attempt, never an arbitrary PID. Keep 96 recent receipts in memory.
A moved job is running, not a successful tool result. Check status before
depending on its output. In doubt, do not infer ownership of changed files.

The operator must hold current control. Do not move a child run, a command
with explicit stdin or a temporary approval. Check tool access, policy and
pending decisions again. Reconnect by querying current state. Never resubmit
a command, movement or stop. A server restart cannot recover a live handle.

Only publish bounded, redacted child output to the owning session. Coalesce
snapshots, keep up to four tails of 2 KiB each per run and discard previews
on completion. Preserve ordinary history. New clients accept gaps and stale
clients can ignore the additions. There is no schema change.

The OpenRouter Chat adapter can optionally display typed public summaries
at its official endpoint. Do not use signed, encrypted or private reasoning.
See [OpenRouter reasoning types](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens).
No extra call is made. If reverting, stop offering transfers first and
allow jobs to end before replacing the server.
