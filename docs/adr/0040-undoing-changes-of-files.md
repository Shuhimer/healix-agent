# 0040. Undoing changes of files

Status: accepted

## Situation

People want to take back what a prompt did without knowing git, and in
directories without it. The program must not touch the state of git.

## Decision

`write` and `edit` keep the bytes of a file before they replace it, in the
database and with the prompt they belong to. Changes of subagents belong to the
prompt that started them. Undoing goes back one prompt; it is refused as a whole
if any of its files is not as the agent left it, because then it would destroy
the work of somebody. Only a person can undo, and the model is told.

[ADR 46](0046-going-back-in-a-conversation.md) lets that person say that such
changes go too; they are kept for `/redo`.

## Consequences

Changes made by programs are not known and stay. Files over 2 MiB are not kept,
and undoing a prompt that changed one is refused. About 300 changes are kept
per session, always whole prompts. Copies of files are in the database until the session is deleted; it
is readable by the owner only, as before.
