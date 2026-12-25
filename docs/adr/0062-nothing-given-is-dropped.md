# 0062. What a person gives is used or refused

Status: accepted

## Situation

`git diff | healix run "review this"` sent the prompt and dropped the diff.
`healix --permission read_only run …` ran with the usual permission. A glance at
the earlier prompts turned a visit that only watched into one with control, and
put a half-written prompt where the answer to a question goes. Each time
something that a person had given was lost, and nothing said so.

## Decision

**Standard input.** With a prompt, `run` adds what is piped in after it, in the
same marks as other text from outside: it is data and orders nothing. Whether a
pipe will ever have content cannot be known: cron, CI and other programs pass on
pipes that stay open and silent. So `run` waits three seconds for a first byte or
the end. After that it goes on without, and says so on standard error. Once
something came, it waits for the end, because half of a text is worse than a late
one. A `-` at the end waits for as long as it takes. An empty input changes
nothing. More than 4 MiB is refused instead of cut.

In `while read -r f; do healix run "explain $f"; done < list` standard input is the
list of the loop, and reading it would end the loop. A regular file that somebody
has begun to read is therefore left alone, without a word. A pipe does not tell
that, so a loop that is fed by one needs `< /dev/null` after the command.

**Options before a command** count for `run` and `session create` as if they stood
after it. Given twice, or to a command or a session that has no use for them, they
are an error with exit status 2. None is ignored: `--permission` may be what
somebody relies on.

**Looking aside.** One function, `chat::leave`, decides what of a visit the next one
gets. If the terminal still shows the same conversation, that goes on: watched as
before, nothing printed again, control not taken again. If not, texts wait in their
sessions, and each session is watched as it was the last time, for as long as the
program runs. `attach --readonly` holds for every session that is entered from there,
new ones and those of the dashboard too, until the person asks for control in it. A
request that was refused is not granted later. The dashboard uses the same function. A prompt and the answer to a
question that covers it are kept apart, the answer with the question it is for.

**Shift+Enter** is not asked for. The protocol for it changes what terminals send for
other keys as well, stays on if the program is killed, and could not be tried here
with a real terminal and a Korean input method. The guide says how a terminal can
be set up instead.

## Consequences

- A program that is silent for more than three seconds before its first byte needs `-`.
- A script that gave an option without effect fails now. That is the purpose.
- With `--json`, wrong use is an object on standard output, not text on standard error.
