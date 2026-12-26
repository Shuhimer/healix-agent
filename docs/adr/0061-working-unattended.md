# 0061. Working for weeks without anybody

Status: accepted

## Situation

A review looked for what goes wrong when the daemon runs for weeks and nobody watches. Most
faults were not in what a part does but in what happens between two parts: the process ends
between the work and its record, a counter counts something else than it says, one error stops
what comes after it, or something repeats without an end. These states and orders of events were
named first, and each has a test:

| What happens | What must hold |
| --- | --- |
| The daemon dies after a request did its work and before its answer is stored | nothing is done twice |
| The answer cannot be stored (full disk) | the client still gets it |
| The daemon dies during a task; or it is restarted in order, or the task is paused | only the first counts as a crash |
| A process is held up longer than its lease (a computer sleeps), another takes the session | the first stops and writes nothing more |
| An answer is longer than a line may be; the line is slow; the daemon greets and hangs up | an error, patience, growing pauses |
| A channel is silent for hours, or all are; a message is sent but that cannot be stored | tried for a day, no circle, not sent again and again |
| A channel accepts and never answers, with many messages for it; one message is refused by a channel that works | the other channels and messages go on |
| Somebody goes back in a conversation, or the retention removes something, between two pages of its export | an error, or a whole conversation; never a mixture |
| Outages follow each other for weeks; a handler of a request panics; health is asked before the first check is done | each outage counts alone; an answer; "not known yet" |
| Nobody takes an incident; the daemon restarts meanwhile | told again, not twice at once |
| A problem lasts, gets worse, or its monitor is changed, disabled or removed | few investigations, no incident that hides the next |
| The daemon is in safe mode | people know that nothing is watched |
| One step of the daily upkeep fails | the others are done |

## Decision

**A change whose end is unknown is not repeated.** The daemon records the beginning of a change
before it does it. The same request afterwards gets "outcome unknown, look first". Only changes
that set a state, or whose result has an id derived from the request, are done again without a
record; the list is in `rpc.rs`, and what is not on it counts as not repeatable. This is
[ADR 16](0016-crash-recovery.md) for requests. Old clients show the error like any other.

**Crashes, errors and starts are counted apart.** `recoveries`, `failures` and `attempt`. A person
who resumes a task begins the first two anew.

**A lost lease ends the work at once.** The turn is dropped, not asked to stop: an answer that it
wrote now would stand beside the one that the other process has written.

**Limits are errors, not lost connections.** The server never sends a line above the limit. An export
comes in pages, behind a capability, so each side can be older. A client gives up a request after five
losses in a row (three if the request itself is long). A page begins after the last message that was
sent, not after a number of messages, and is refused if that message was gone back over since.

**Alarms.** P0 to P2 are tried for a day with pauses of at most 15 minutes. After that other channels
are told once; a message about a silent channel is never passed on itself. P0 and P1 are repeated until
acknowledged, first after `escalate_after_secs`, then with doubled pauses up to eight times that. When
it was last said is in the database, so a restart repeats nothing. Each channel sends one message at a
time. After a failure other messages wait and one of them, each time another, tries it after 1, 2, 4 and
at most 60 seconds; a new message may try at once. When the channel has failed for as long as a message
may be tried, that message is given up too, although it had few tries of its own. What is known of a
channel is only in memory: after a restart it is tried again.

**One investigation for one problem.** Again if the severity rises, or after 1, 4, 16 and 24 hours, at
most five. The incident itself is never left out.

**Safe mode still speaks.** It starts no work, but delivers messages, says by P1 at once and every six
hours that nothing is watched, and repeats open alarms. It does **not** end by itself: the daemon cannot
know whether the reason is gone, and trying means to risk the crashes that led there. What ends it is a
restart by a person.

**The health of the database is looked at rarely and apart**, on a connection of its own, because a full
look takes long and a probe that is late gets a healthy daemon killed. `daemon status --alive` asks for
an answer and nothing else. Before the first look is done, `ok` is `null` and `daemon status` says so but
ends with 0: with 1, every script that starts the daemon and asks would fail with a large database, and
a readiness probe would keep a working daemon out of service. A check that fails counts as a problem.

**Sessions that never end get shorter.** After the retention, finished tasks but the last 20 go, and
messages that a person went back over. Messages that were only compacted stay, because history and
export show them.

## Consequences

Sometimes a person has to look although nothing had happened, for example if the daemon died just after
it recorded the beginning.

The conversation of a schedule that runs for years still grows by its messages. Whoever wants less gives
it a new session now and then.

After an outage of more than a day a P0 is not sent any more by the message itself, only by the repeated
alarm, as long as the incident is not acknowledged.

An older client that exports a very large conversation gets an error now instead of asking for ever.
