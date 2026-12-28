# 0077. Saving a monitor notification with its event

Status: accepted. Extends [ADR 61](0061-working-unattended.md).

## Situation

A monitor first saves what it saw and where to resume reading. It later marks
each event as handled. A failure writing the notification queue could leave
an event marked `notified` with no message to deliver. Conversely, a crash
after saving the message could leave the event pending. The time window for
ignoring duplicates could end before the next start.

## Decision

For a monitor that only sends a notification, move the event from `pending`
to `notified` in the transaction that saves messages for all matching
channels. Only a pending event can make that transition. On a write failure
the event stays pending for recovery. Continue with the other events from
the same read.

For a monitor that cannot perform its check, save the error event with its
notification batch and the time of the reminder. If that fails, leave the
reminder due so the next failed check can try again.

Prepare the text before taking the write lock. Wake delivery, emit
`notification.sent` and tell hooks after commit. Keep the existing channel
selection and deduplication rules. An event can be handled even if no
channels qualify. Connected clients and hooks can still hear about it.

## Consequences

No new table or protocol field is needed. `notified` records that the daemon
processed the notification. Each channel records delivery separately.
A crash after commit can still interrupt a hook or a live client update.
The daemon resumes delivery from the queue. A channel can still receive
a duplicate if it accepts a message and the daemon dies before recording
the result.

This keeps the existing recovery pass at monitor engine startup. It checks
up to 1,000 pending events. There is no periodic replay in this change.
