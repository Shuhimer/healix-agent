# 0027. Few assumptions about terminals

Status: accepted. Updated by [ADR 75](0075-drawing-again-at-a-new-width.md) for changes of the width.

## Situation

Windows consoles, tmux, SSH and serial lines behave differently.

## Decision

crossterm and ratatui; no mouse is needed; colours have a text equivalent and
`NO_COLOR` and ASCII modes exist; widths are computed for wide characters; the
terminal is restored on every exit, also after a panic. Text from outside loses
its control sequences before it is drawn.

## Consequences

Works at 40x10 and above. No pictures or special fonts.
