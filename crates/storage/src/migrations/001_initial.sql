CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL) WITHOUT ROWID;

CREATE TABLE sessions (
  id TEXT PRIMARY KEY, parent_id TEXT, kind TEXT NOT NULL DEFAULT 'chat', title TEXT NOT NULL DEFAULT '',
  workspace TEXT NOT NULL DEFAULT '', profile TEXT NOT NULL DEFAULT 'interactive',
  status TEXT NOT NULL DEFAULT 'active', objective TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '',
  input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE INDEX sessions_updated ON sessions(updated_at);

CREATE TABLE messages (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  role TEXT NOT NULL, body TEXT NOT NULL, active INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL);
CREATE INDEX messages_session ON messages(session_id, active, seq);

CREATE TABLE checkpoints (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  phase TEXT NOT NULL, step INTEGER NOT NULL, state TEXT NOT NULL, updated_at TEXT NOT NULL);

CREATE TABLE tasks (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE, title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'pending', result TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE INDEX tasks_session ON tasks(session_id);

CREATE TABLE tool_executions (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL, call_id TEXT NOT NULL, tool TEXT NOT NULL, risk TEXT NOT NULL,
  mutates INTEGER NOT NULL DEFAULT 0, args TEXT NOT NULL, status TEXT NOT NULL, summary TEXT NOT NULL DEFAULT '',
  duration_ms INTEGER, started_at TEXT NOT NULL, finished_at TEXT);
CREATE INDEX tool_exec_session ON tool_executions(session_id, started_at);
CREATE INDEX tool_exec_started ON tool_executions(started_at);

CREATE TABLE approvals (
  id TEXT PRIMARY KEY, session_id TEXT, incident_id TEXT, tool TEXT NOT NULL, args TEXT NOT NULL, risk TEXT NOT NULL,
  fingerprint TEXT NOT NULL, reason TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'pending',
  requested_at TEXT NOT NULL, expires_at TEXT NOT NULL, decided_at TEXT, decided_by TEXT);
CREATE INDEX approvals_status ON approvals(status, requested_at);

CREATE TABLE monitors (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, enabled INTEGER NOT NULL DEFAULT 1, spec TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT '{}', revision INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);

CREATE TABLE events (
  id TEXT PRIMARY KEY, monitor_id TEXT, monitor TEXT NOT NULL, kind TEXT NOT NULL, severity TEXT NOT NULL,
  message TEXT NOT NULL, fingerprint TEXT NOT NULL, count INTEGER NOT NULL DEFAULT 1, handled TEXT NOT NULL DEFAULT 'pending',
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE INDEX events_created ON events(created_at);
CREATE INDEX events_monitor ON events(monitor, created_at);
CREATE INDEX events_pending ON events(handled) WHERE handled = 'pending';

CREATE TABLE samples (at TEXT PRIMARY KEY, cpu REAL NOT NULL, memory REAL NOT NULL, disk REAL NOT NULL, rss_mb REAL NOT NULL) WITHOUT ROWID;

CREATE TABLE schedules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, enabled INTEGER NOT NULL DEFAULT 1, spec TEXT NOT NULL,
  next_run TEXT, last_run TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE schedule_runs (
  id TEXT PRIMARY KEY, schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE, due_at TEXT NOT NULL,
  status TEXT NOT NULL, attempt INTEGER NOT NULL DEFAULT 1, detail TEXT NOT NULL DEFAULT '',
  started_at TEXT NOT NULL, finished_at TEXT, UNIQUE(schedule_id, due_at));

CREATE TABLE incidents (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, severity TEXT NOT NULL, status TEXT NOT NULL, service TEXT NOT NULL DEFAULT '',
  owner TEXT NOT NULL DEFAULT '', fingerprint TEXT NOT NULL, monitor TEXT, session_id TEXT, related_to TEXT,
  description TEXT NOT NULL DEFAULT '', hypotheses TEXT NOT NULL DEFAULT '[]', root_cause TEXT,
  plan TEXT NOT NULL DEFAULT '', resolution TEXT, occurrences INTEGER NOT NULL DEFAULT 1,
  false_positive INTEGER NOT NULL DEFAULT 0, human_involved INTEGER NOT NULL DEFAULT 0, escalated INTEGER NOT NULL DEFAULT 0,
  acknowledged_at TEXT, acknowledged_by TEXT, started_at TEXT NOT NULL, opened_at TEXT NOT NULL, resolved_at TEXT, updated_at TEXT NOT NULL);
CREATE INDEX incidents_status ON incidents(status, severity);
CREATE INDEX incidents_fingerprint ON incidents(fingerprint, opened_at);

CREATE TABLE incident_timeline (
  id INTEGER PRIMARY KEY AUTOINCREMENT, incident_id TEXT NOT NULL REFERENCES incidents(id), at TEXT NOT NULL,
  kind TEXT NOT NULL, actor TEXT NOT NULL, message TEXT NOT NULL, data TEXT NOT NULL DEFAULT 'null');
CREATE INDEX timeline_incident ON incident_timeline(incident_id, id);
CREATE TRIGGER timeline_no_update BEFORE UPDATE ON incident_timeline BEGIN SELECT RAISE(ABORT, 'incident timeline is immutable'); END;
CREATE TRIGGER timeline_no_delete BEFORE DELETE ON incident_timeline BEGIN SELECT RAISE(ABORT, 'incident timeline is immutable'); END;

CREATE TABLE remediation_runs (
  id TEXT PRIMARY KEY, action TEXT NOT NULL, resource TEXT NOT NULL, incident_id TEXT, state TEXT NOT NULL,
  detail TEXT NOT NULL DEFAULT '', started_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT);
CREATE INDEX remediation_started ON remediation_runs(started_at);
CREATE TABLE locks (resource TEXT PRIMARY KEY, owner TEXT NOT NULL, expires_at TEXT NOT NULL) WITHOUT ROWID;

CREATE TABLE memories (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, content TEXT NOT NULL, tags TEXT NOT NULL DEFAULT '',
  source TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);

CREATE TABLE notifications (
  id TEXT PRIMARY KEY, channel TEXT NOT NULL, severity TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL,
  dedup_key TEXT NOT NULL, incident_id TEXT, status TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0,
  last_error TEXT, next_attempt TEXT NOT NULL, created_at TEXT NOT NULL, delivered_at TEXT);
CREATE INDEX notifications_pending ON notifications(status, next_attempt);

CREATE TABLE reports (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, period_start TEXT NOT NULL, period_end TEXT NOT NULL,
  data TEXT NOT NULL, path TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL);

CREATE TABLE audit (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL,
  target TEXT NOT NULL, detail TEXT NOT NULL, prev_hash TEXT NOT NULL, hash TEXT NOT NULL);
CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit BEGIN SELECT RAISE(ABORT, 'audit log is append-only'); END;
CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit
  WHEN NOT EXISTS (SELECT 1 FROM kv WHERE key = 'retention_running')
  BEGIN SELECT RAISE(ABORT, 'audit log is append-only'); END;
