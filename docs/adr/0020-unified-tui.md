# 0020. Chat in the terminal's own buffer, dashboard on the full screen

Status: accepted

## Situation

People want scrollback and copying in a conversation, and an overview of many
hosts.

## Decision

The conversation writes into the normal buffer. The dashboard uses the alternate
screen and is a state machine without I/O: keys and updates go in, drawing and
effects come out.

## Consequences

Both can be tested without a terminal. Attaching from the dashboard switches
buffers and returns to the same view.
