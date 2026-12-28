# 0075. Drawing again at a new width

Status: accepted. Updates [ADR 27](0027-terminal-behaviour.md).

## Situation

A conversation writes finished output into the scrollback of the terminal and draws the input below it. When the
width changed, two things went wrong. Tables and paragraphs had been broken for the old width, and only that text was left, so
the terminal broke it again in the middle of cells. And the program had to find the rows of its old input to replace
them. Terminals break rows and move the cursor in different ways: xterm.js, which VS Code uses, puts it some rows lower than the
arithmetic says. Lines of the frame stayed behind, and each step of a drag added more.

## Decision

**What was shown is kept as its source.** `chat/transcript.rs` has the Markdown of each answer, what a tool result or
a table needs to be laid out, and plain text. The state that events change (`Printer`) is never run twice: an event is
taken once and leaves a source behind. Notes that an answer has for a second purpose, such as the fingerprints that a person
has seen, are made once and not when it is drawn again.

It belongs to the terminal and not to one conversation. A visit to a list, the dashboard or another session keeps it,
and a width that changed meanwhile counts on return. `/clear` empties it.

It is bounded to 2 MiB and 5,000 lines, and at most 5,000 rows are drawn. The oldest go first, of a long answer its
beginning, and a line says that the start is left out. It is in memory only and holds what the terminal was given: text that is redacted by the daemon
and cleaned when it is laid out.

**A new width draws everything again.** In one synchronized update the screen and the scrollback are cleared (`2J`, `3J`,
`H`), the sources are laid out at the new width and the input follows. The result is what a start at that width would show.
Ctrl+L does the same. If only the height changed, only the live area is drawn.

**Nothing is drawn while the size changes**, until 100 ms have passed without another change. Keys and events are
taken as always. A list that asks for a decision accepts no approval before it has been drawn for the usual moment, so nobody approves
what could not be seen. crossterm reads the terminal with its feature `use-dev-tty`: its usual way loses sight of a key that comes
together with the signal for a new size, until another key is pressed. The size is also compared before each draw, for terminals that do not tell of a change.

**`healix.ui.on_resize`** is `redraw`, or `keep` for people who need what their shell showed before. `keep` never clears the
scrollback. Older output is left to the terminal, and the old input is found by arithmetic as before.

**Lists beside the conversation are on the alternate screen**: `/resume`, `/model`, `/rewind`, `/copy`, `/statusline`,
earlier prompts, the start and the setup. It has no scrollback, so a list is drawn as a whole after a change of the size, also
with `keep`, and closing it brings back what was there. It covers what was printed before, so what a person has to know for the
choice stands in the list itself, above the question, and PgUp and PgDn page through it where there is no room. Approvals and
the menu belong to the conversation and stay in it.

## Not chosen

The whole conversation on the alternate screen, like the dashboard: scrolling, searching and copying would have to be
built again, and nothing would be left on the terminal at the end.

Better arithmetic only: tables would stay broken, and the terminals still differ.

Asking the terminal where the cursor is: the answer comes between the keys, some terminals give none, and it does not tell
where the old input begins.

Clearing also when a change is told but the width is the same: some terminals do so at the start, and it would cost the
output of the shell for nothing.

## Consequences

Output that was in the terminal before `healix` started is gone after the first change of the width or Ctrl+L. Somebody
who has scrolled up is taken to the end.

A terminal that knows no `3J` keeps its scrollback, so every new width adds the conversation to it once more. `keep` is
meant for such terminals. Which ones they are was not tried.

With `keep`, rows of the old input or empty rows can remain in terminals such as xterm.js.

What other programs print between two visits, for example an editor or a sign-in, is not kept.

Ages in tables, such as "3m ago", are those of the moment when they are drawn.

A line of text or a key that the setup asks for is still drawn on the normal screen with the arithmetic (`Screen::draw`).

`SIGTERM` during a list waits until the terminal is given back, at most a quarter of a second, and then ends the program
(`HoldEnd` in `crates/platform`). At a line of text or a key that the setup asks for it still leaves the terminal in raw mode.
