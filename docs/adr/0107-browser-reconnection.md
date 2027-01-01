# 107. Restore browser tabs after long outages

A WebSocket closing is ambiguous. The machine may have gone to sleep,
the network may have changed or the login may have ended. After a fixed
number of attempts the browser used to stop retrying while still saying
it was reconnecting. Getting a fresh code then required terminal access.

While this page holds its tab key, retry with jitter and a delay capped at
30 seconds. A network or visibility change can wake a waiting retry. Keep one
active transport and check that responses belong to the current connection.
Only an explicit authentication refusal, sign-out or incompatible server
ends recovery. The gateway still authenticates every new socket. Check the
protocol and server identity before attaching. Keep the tab drafts and images
in memory during transport failures. Signing out with unsent work asks first.
An expired login clears the workspace without waiting for a confirmation.

Reattach the focused and visible sessions first, using at most two restore
workers. Recheck control and pending requests from the owner. The transport
never retries a mutation. A missing receipt can still race a delayed write.
A browser storage outbox would expose sensitive text and could repeat an
action after the user has left.

Use selected optional fields from the existing daemon information response
for disk and recovery status. Unavailable values remain unknown. A page of
session names can be incomplete, so keep pagination in the recovery filter.
An authenticated read-only viewer can check status but cannot repair files.
