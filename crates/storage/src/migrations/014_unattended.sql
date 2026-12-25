-- What the daemon has to remember to work for a long time without anybody.

-- When it was said last that nobody has taken the incident, and how often.
-- `escalated` stays what clients show: that it was said at all, or that a
-- repair or an investigation has failed.
ALTER TABLE incidents ADD COLUMN escalated_at TEXT;
ALTER TABLE incidents ADD COLUMN escalations INTEGER NOT NULL DEFAULT 0;
UPDATE incidents SET escalated_at = updated_at, escalations = 1 WHERE escalated = 1;

-- Investigations that began by themselves.
ALTER TABLE incidents ADD COLUMN investigations INTEGER NOT NULL DEFAULT 0;
ALTER TABLE incidents ADD COLUMN investigated_at TEXT;
ALTER TABLE incidents ADD COLUMN investigated_severity TEXT;

-- It says that another channel is silent. Such a message is not passed on.
ALTER TABLE notifications ADD COLUMN relayed INTEGER NOT NULL DEFAULT 0;

-- How often its process died under a task, and how often it ended with an
-- error and was tried again. `attempt` counts every start, also after a pause
-- or an ordinary restart, which use up neither.
ALTER TABLE agent_tasks ADD COLUMN recoveries INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent_tasks ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
UPDATE agent_tasks SET failures = min(attempt, max_attempts - 1) WHERE state = 'retrying';

-- The highest number of a picture that the conversation has used, and the last
-- message that was looked at for it. NULL means not yet.
ALTER TABLE sessions ADD COLUMN pictures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN pictures_seq INTEGER;

-- What a file monitor saw last. It can be large, so it is not part of the
-- state that every look writes.
CREATE TABLE monitor_files (
  monitor_id TEXT PRIMARY KEY REFERENCES monitors(id) ON DELETE CASCADE,
  listing TEXT NOT NULL) WITHOUT ROWID;
