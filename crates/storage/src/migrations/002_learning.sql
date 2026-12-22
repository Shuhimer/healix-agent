CREATE TABLE experiences (
  id TEXT PRIMARY KEY, incident_id TEXT NOT NULL UNIQUE, service TEXT NOT NULL, fingerprint TEXT NOT NULL,
  title TEXT NOT NULL, root_cause TEXT, actions TEXT NOT NULL, outcome TEXT NOT NULL, recovery_secs INTEGER, created_at TEXT NOT NULL);
CREATE INDEX experiences_fingerprint ON experiences(fingerprint);

CREATE TABLE skill_versions (
  name TEXT NOT NULL, version INTEGER NOT NULL, state TEXT NOT NULL, origin TEXT NOT NULL, content TEXT NOT NULL,
  checksum TEXT NOT NULL, evaluation TEXT NOT NULL DEFAULT 'null', approved_by TEXT, uses INTEGER NOT NULL DEFAULT 0,
  successes INTEGER NOT NULL DEFAULT 0, failures INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY (name, version));

CREATE TABLE proposals (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'candidate',
  dedup_key TEXT NOT NULL UNIQUE, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
