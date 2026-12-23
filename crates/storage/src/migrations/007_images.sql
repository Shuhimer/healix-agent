-- Pictures of a conversation. Messages name them by hash, so that neither
-- they nor events carry the bytes.
CREATE TABLE images(
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  -- SHA-256 of `data`.
  hash TEXT NOT NULL,
  data BLOB NOT NULL,
  at TEXT NOT NULL,
  PRIMARY KEY(session_id, hash)
);
