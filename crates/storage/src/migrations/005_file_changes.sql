-- What a file was before the agent changed it with its file tools, for undoing.
CREATE TABLE file_changes(
  id INTEGER PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  -- The changes of one prompt belong together.
  turn TEXT NOT NULL,
  prompt TEXT NOT NULL,
  path TEXT NOT NULL,
  -- NULL if the file did not exist, or if it was too large to keep.
  before BLOB,
  existed INTEGER NOT NULL,
  kept INTEGER NOT NULL,
  -- SHA-256 of what the agent wrote.
  hash TEXT NOT NULL,
  at TEXT NOT NULL,
  -- When it was undone, and what was there, for doing it again.
  undone TEXT,
  after BLOB
);
CREATE INDEX file_changes_session ON file_changes(session_id, id);
