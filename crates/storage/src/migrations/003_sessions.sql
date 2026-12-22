ALTER TABLE sessions ADD COLUMN name TEXT;
ALTER TABLE sessions ADD COLUMN description TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN labels TEXT NOT NULL DEFAULT '[]';
ALTER TABLE sessions ADD COLUMN preset TEXT NOT NULL DEFAULT 'coding';
ALTER TABLE sessions ADD COLUMN state TEXT NOT NULL DEFAULT 'idle';
ALTER TABLE sessions ADD COLUMN settings TEXT NOT NULL DEFAULT '{}';
ALTER TABLE sessions ADD COLUMN incident_id TEXT;
CREATE UNIQUE INDEX sessions_name ON sessions(name) WHERE name IS NOT NULL;

ALTER TABLE approvals ADD COLUMN remember INTEGER NOT NULL DEFAULT 0;
ALTER TABLE approvals ADD COLUMN context TEXT NOT NULL DEFAULT '{}';
ALTER TABLE memories ADD COLUMN scope TEXT NOT NULL DEFAULT 'shared';

CREATE TABLE session_events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, session_id TEXT NOT NULL DEFAULT '', task_id TEXT,
  kind TEXT NOT NULL, payload TEXT NOT NULL, v INTEGER NOT NULL DEFAULT 1);
CREATE INDEX session_events_session ON session_events(session_id, seq);
CREATE INDEX session_events_task ON session_events(task_id, seq) WHERE task_id IS NOT NULL;
CREATE INDEX session_events_at ON session_events(at);

CREATE TABLE agent_tasks (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE, parent_id TEXT,
  prompt TEXT NOT NULL, title TEXT NOT NULL, state TEXT NOT NULL, origin TEXT NOT NULL DEFAULT 'operator',
  background INTEGER NOT NULL DEFAULT 0, priority INTEGER NOT NULL DEFAULT 2, depth INTEGER NOT NULL DEFAULT 0,
  depends_on TEXT NOT NULL DEFAULT '[]', labels TEXT NOT NULL DEFAULT '[]', not_before TEXT, deadline TEXT,
  timeout_secs INTEGER, notify INTEGER NOT NULL DEFAULT 0, overrides TEXT NOT NULL DEFAULT '{}', attempt INTEGER NOT NULL DEFAULT 0, max_attempts INTEGER NOT NULL DEFAULT 1,
  started INTEGER NOT NULL DEFAULT 0, recovery TEXT, result TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
  steps INTEGER NOT NULL DEFAULT 0, input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, started_at TEXT, finished_at TEXT, updated_at TEXT NOT NULL);
CREATE INDEX agent_tasks_state ON agent_tasks(state, priority, created_at);
CREATE INDEX agent_tasks_session ON agent_tasks(session_id, created_at);

CREATE TABLE client_requests (request_id TEXT PRIMARY KEY, method TEXT NOT NULL, response TEXT NOT NULL, at TEXT NOT NULL) WITHOUT ROWID;

CREATE TABLE workspaces (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, path TEXT NOT NULL, policy TEXT NOT NULL DEFAULT 'coordinated',
  created_at TEXT NOT NULL);

CREATE TABLE background_processes (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL, command TEXT NOT NULL, pid INTEGER NOT NULL, identity TEXT NOT NULL,
  state TEXT NOT NULL, exit_code INTEGER, started_at TEXT NOT NULL, finished_at TEXT);

CREATE TABLE usage_daily (
  day TEXT NOT NULL, model TEXT NOT NULL, session_id TEXT NOT NULL, requests INTEGER NOT NULL, input INTEGER NOT NULL,
  output INTEGER NOT NULL, PRIMARY KEY (day, model, session_id)) WITHOUT ROWID;
