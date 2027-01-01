# 109. Bound waiting before execution and distinguish uncertain outcomes

A busy timeout starts after acquiring a connection. Four session creates
behind a 24-second external writer all waited about 24 seconds, including
two that failed. Killing a waiting CLI still allowed a later commit.
Increasing the SQLite timeout increases that ambiguity.

Keep one database, WAL and the existing request journal. Start a 1.4 s
admission budget when a frame arrives, before the connection semaphore.
A duplicate whose ID gate is busy reports pending. The server probes an
immediate transaction on a blocking worker and retries only contention
before entry. For non-repeatable changes it inserts the start record
in that transaction. Repeatable changes still use their existing IDs.
An exhausted queue or deadline before entry leaves no delayed callback.
No transaction spans a tool, a prompt or the network. Emergency stops
remain possible independently of admission. Login and live consent
continue to bypass the journal.

This is an admission budget, not a hard deadline on scheduling, execution
or acknowledgement. Another writer may win immediately after the probe.
A late commit, lost reply or missing record does not imply rejection.
Record the answer and audit entry atomically. If recording fails, return
the known answer and retain any earlier start marker. An operator can
read a limited receipt without seeing the original response. A receipt
describes the RPC, not completion of a task it submitted.

Under the exclusive daemon lock, probe an existing writer for at most
30 seconds with capped jittered backoff. Retry only a transient busy
BEGIN. Never loop over migrations, recovery or integrity failures.
Report starting separately from ready. This avoids accepting work before
recovery or allowing a second daemon to bypass the first.
