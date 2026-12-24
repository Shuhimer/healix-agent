-- What people approved in advance. `task_id` is the work it is limited to, ''
-- before that has begun. `covers` is 'exact' or 'similar'.
CREATE TABLE grants(
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  workspace TEXT NOT NULL,
  host TEXT NOT NULL,
  reach TEXT NOT NULL,
  task_id TEXT,
  tool TEXT NOT NULL,
  covers TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  operation TEXT NOT NULL,
  risk TEXT NOT NULL,
  summary TEXT NOT NULL,
  source TEXT NOT NULL,
  granted_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  expires_at TEXT,
  withdrawn_at TEXT,
  withdrawn_by TEXT,
  uses INTEGER NOT NULL DEFAULT 0,
  last_used TEXT
);
CREATE INDEX grants_of ON grants(workspace, withdrawn_at);

-- Operations that a person can decide on in advance, one open list a session.
CREATE TABLE grant_lists(
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  task_id TEXT,
  items TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'open',
  answer TEXT,
  created_at TEXT NOT NULL,
  answered_at TEXT,
  answered_by TEXT
);
CREATE UNIQUE INDEX one_open_list ON grant_lists(session_id) WHERE status='open';

ALTER TABLE tool_executions ADD COLUMN grant_id TEXT;

-- The work that an approval is for if it came when nobody waited for it any
-- more, '' before that has begun.
ALTER TABLE approvals ADD COLUMN task_id TEXT;
