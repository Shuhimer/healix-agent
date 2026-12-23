-- When a person went back to a point before this. It stays stored but is not
-- part of the conversation any more.
ALTER TABLE messages ADD COLUMN rewound TEXT;
ALTER TABLE tasks ADD COLUMN rewound TEXT;
ALTER TABLE tool_executions ADD COLUMN rewound TEXT;

-- The latest message up to each time at which one was written, so that a long
-- conversation is read once and not for every change.
CREATE TEMP TABLE upto(session_id TEXT, at TEXT, seq INTEGER, PRIMARY KEY(session_id, at)) WITHOUT ROWID;
INSERT INTO upto
  SELECT session_id, created_at, max(max(seq)) OVER (PARTITION BY session_id ORDER BY created_at)
  FROM messages WHERE session_id IN (SELECT session_id FROM file_changes UNION SELECT session_id FROM tool_executions)
  GROUP BY session_id, created_at;

-- The latest message when a file was changed, to know what came after a point.
ALTER TABLE file_changes ADD COLUMN after_seq INTEGER NOT NULL DEFAULT 0;
UPDATE file_changes SET after_seq = coalesce((
  SELECT u.seq FROM upto u WHERE u.session_id = file_changes.session_id AND u.at <= file_changes.at
  ORDER BY u.at DESC LIMIT 1), 0);
-- Hash of what was there before a change, also if that was too large to keep.
ALTER TABLE file_changes ADD COLUMN before_hash TEXT;

-- The latest message for the latest change of a file that is not kept any more.
ALTER TABLE sessions ADD COLUMN changes_lost INTEGER NOT NULL DEFAULT 0;
CREATE TEMP TABLE lost(session_id TEXT PRIMARY KEY, at TEXT) WITHOUT ROWID;
INSERT INTO lost
  SELECT t.session_id, max(t.finished_at) FROM tool_executions t
  LEFT JOIN (SELECT session_id, min(at) AS first FROM file_changes GROUP BY session_id) c ON c.session_id = t.session_id
  WHERE t.tool IN ('write', 'edit') AND t.status = 'ok' AND t.finished_at < coalesce(c.first, '9')
  GROUP BY t.session_id;
UPDATE sessions SET changes_lost = coalesce((
  SELECT u.seq FROM lost l JOIN upto u ON u.session_id = l.session_id AND u.at <= l.at
  WHERE l.session_id = sessions.id ORDER BY u.at DESC LIMIT 1), 0)
  WHERE id IN (SELECT session_id FROM lost);
DROP TABLE lost;
DROP TABLE upto;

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

-- Taking files back that has begun and not ended. After a crash all of these
-- files become again what they were before it.
CREATE TABLE undoing (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  by TEXT NOT NULL,
  at TEXT NOT NULL,
  -- Why that was not possible yet, once the person has been told.
  told TEXT NOT NULL DEFAULT '') WITHOUT ROWID;
CREATE TABLE undoing_files (
  session_id TEXT NOT NULL REFERENCES undoing(session_id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  -- NULL if there is no file.
  old BLOB,
  new BLOB,
  PRIMARY KEY (session_id, path));
