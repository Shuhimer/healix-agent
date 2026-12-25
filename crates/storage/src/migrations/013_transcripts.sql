-- The absence of a row means inline storage. Each activation gets fresh filenames.
CREATE TABLE transcript_config (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    generation TEXT NOT NULL,
    live INTEGER NOT NULL CHECK(live IN (0,1))
);
CREATE TABLE transcript_cleanup (stream TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TRIGGER retire_transcript AFTER DELETE ON sessions BEGIN
    INSERT OR IGNORE INTO transcript_cleanup
        SELECT generation || '/' || OLD.id FROM transcript_config;
END;
INSERT INTO transcript_config VALUES(1,lower(hex(randomblob(16))),1);
CREATE TABLE transcript_ends (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    committed INTEGER NOT NULL CHECK(committed>0)
) WITHOUT ROWID;
