# 99. Keep optional work off the first response path

Input recall is local to the terminal. A single bounded worker loads previous
entries before processing writes in submission order. The editor retains its
own entries. A full queue or failed write produces a warning. Leaving chat
drains the worker. Task receipts, prompt delivery, transcript commits and
the interprocess history lock keep their existing guarantees.

A provider can pause indefinitely after a short fragment. Checking elapsed
time only when another fragment arrives can hide the first part of an answer.
Send it immediately, then schedule a 30 ms timer from the first pending
fragment. A generation change invalidates earlier timers. A single-session
remote subscription can request another 50 ms of batching after the first
fragment. This is a hint. An older daemon can ignore it. Only previews may
be dropped. The complete answer remains authoritative.

Shell output may stop reaching the live preview before the program exits.
Keep each pipe separate, render carriage returns within a line, and replace
the preview with a bounded final capture including both tails. Redact before
display. An output file, when present, is separate from this preview.

Provider replay has a different lifetime from conversation text. Retain
opaque and signed reasoning in the current live session only. Recalls from
disk keep the visible conversation and necessary editable tool-call context
after masking. Never mutate signed blocks or add them to public exports.
Restart, fork or eviction can lose provider-specific replay continuity and
cache hits. Mock HTTP tests verify the request shape. A service requiring a
previous signature may decline a resumed exchange. No previous transcript
or backup is rewritten by this change.
