# 0043. Keys of a conversation

Status: accepted

## Situation

Approvals were answered by typing a letter, interrupting took Ctrl+C, and the
permission level a command. People who know other agents expect a list, Esc and
Shift+Tab. A list has a danger that a letter does not have: Enter at the end of a
sentence could approve what appeared a moment before.

## Decision

- Approvals are lists. The list takes keys only after half a second without any;
  earlier ones go back to the text that was being typed. Letters and numbers only
  move, Enter confirms. For R4, and for a class that is not known, it starts at no.
- Shift+Tab goes through asking, accepting edits, and planning ([ADR 50](0050-planning.md);
  read only until 0.1.3). `autonomous` is not
  among them, because a key can be hit by accident.
- Accepting edits is remembered by the daemon like an approval for the session: in
  memory, up to R2, not for subagents. The policy decides as before; this answers
  a question that it would have asked. The limit of the operator's policy stays.
- A changed level applies to the running task.
- `/login` writes the settings and tells the daemon to read them again
  (`provider.reload`). It takes only providers and models from them; rules and
  limits still need a restart. The key does not go through the connection. For the
  same reason it is refused for a remote host.
- The daemon attaches files named with `@`, by the rules for the `read` tool, and
  only for prompts of a person. A prompt from a monitor or another agent is text
  that could name any file.

## Consequences

An attached file is part of the conversation and of its export. What was changed
in the settings by hand is also used with the next `/login`, as far as providers
are concerned.
