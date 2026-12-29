# 91. Bound input recall and make retention explicit

Reading history.txt in full when attaching made the cost of opening a chat
depend on all earlier prompts. A single invalid byte hid even good entries.
Defer loading until the editor needs navigation, submission or picture
numbering. Search and recovery take fresh snapshots. At most 1,000 complete
records from a 4 MiB suffix are candidates. Ignore individual damaged lines
and a torn end. Doctor reports a count without showing input.

Keep legacy JSON strings and picture records. Session-only records include
the session ID and a private flag so changing back to shared recall keeps
them scoped. This is a local recall preference. Older binaries ignore the
flag, and anyone with access to the file can still read the text. Neither
this setting nor prefix filtering edits transcripts or limits the current
editor's in-memory drafts. Use off to prevent local recall file access.

Avoid silently deleting old data by default. Explicit retention applies to
the whole history file on each accepted write. Writers retry for up to one second
so a burst of synchronous replacements can drain on slower disks. They
take a lock on a private sibling before opening history.txt. The lock survives file
replacement. Compact through a private temporary file in the same directory,
sync and replace. Readers never need to wait for that lock. A competing
writer that times out warns instead of preventing submission. Close older
clients before enabling retention because they do not take this lock.

A separate database would add a dependency on daemon availability for local
editing. No protocol or schema changes are needed.
