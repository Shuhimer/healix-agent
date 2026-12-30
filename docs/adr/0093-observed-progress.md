# 93. Show what the current attempt has reported

A tool can finish while another is still running. A task result can arrive
before storage accepts it. Interpreting either event as proof that all work
has finished gives misleading advice, especially when resubmitting can repeat
an edit.

Keep active call IDs and a bounded set of edited paths in the runtime UI
for the attempt. Copy only counts and the last active tool into session
activity. The count includes forwarded file events from subagents. Commands
can change files without reporting an event. Counting paths avoids a Git
scan and works outside a repository. Stop retaining paths after 1,000.
Never persist this set. Clear the counters for the next attempt. After a
restart there is no edit count until work runs again.

Use existing session summaries and tool events. Display costs only when the
server supplies a total. Do not query usage while painting the dashboard or
add work to the database writer. Treat provider retries as explicit notices
with a delay and attempt numbers. Do not interpret silence as a network
problem or copy the provider's raw error into the notice.

Mark a result pending only while the server knows it in memory and could
not save it. A missing event log entry alone does not imply a missing
task result. This flag changes no task state, retry rule or permission.
Clients with older peers still have the ordinary state and tool events.
