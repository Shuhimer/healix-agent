-- When a person went back to a point before this. It stays stored but is not
-- part of the conversation any more.
ALTER TABLE messages ADD COLUMN rewound TEXT;
ALTER TABLE tasks ADD COLUMN rewound TEXT;
ALTER TABLE tool_executions ADD COLUMN rewound TEXT;

-- The latest message when a file was changed, to know what came after a point.
ALTER TABLE file_changes ADD COLUMN after_seq INTEGER NOT NULL DEFAULT 0;
UPDATE file_changes SET after_seq = coalesce((
  SELECT max(m.seq) FROM messages m
  WHERE m.session_id = file_changes.session_id AND m.created_at <= file_changes.at), 0);
-- Hash of what was there before a change, also if that was too large to keep.
ALTER TABLE file_changes ADD COLUMN before_hash TEXT;

-- The latest message for the latest change of a file that is not kept any more.
ALTER TABLE sessions ADD COLUMN changes_lost INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET changes_lost = coalesce((
  SELECT max(m.seq) FROM messages m
  WHERE m.session_id = sessions.id AND m.created_at <= (
    SELECT max(t.finished_at) FROM tool_executions t
    WHERE t.session_id = sessions.id AND t.tool IN ('write', 'edit') AND t.status = 'ok' AND t.finished_at < coalesce((
      SELECT min(c.at) FROM file_changes c WHERE c.session_id = sessions.id), '9'))), 0);

-- What the model saw before each compaction, to go back to a point before it.
CREATE TABLE compactions (
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  -- The latest message that the new summary knows, and the latest it replaced.
  seq INTEGER NOT NULL,
  cut INTEGER NOT NULL,
  -- As they were before. NULL if that is not known.
  summary TEXT,
  frame TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (session_id, seq)) WITHOUT ROWID;
INSERT INTO compactions(session_id, seq, cut)
  SELECT s.id, max(m.seq), coalesce(max(CASE WHEN m.active = 0 THEN m.seq END), 0)
  FROM sessions s JOIN messages m ON m.session_id = s.id GROUP BY s.id
  HAVING s.summary <> '' OR min(m.active) = 0;

-- Taking files back that has begun and not ended, to finish it after a crash.
CREATE TABLE undoing (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  -- undo, redo or rewind, and for the last the prompt.
  what TEXT NOT NULL,
  point INTEGER NOT NULL,
  conversation INTEGER NOT NULL,
  by TEXT NOT NULL,
  at TEXT NOT NULL) WITHOUT ROWID;
