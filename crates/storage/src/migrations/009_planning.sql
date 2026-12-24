-- Whether a session plans, beside its profile, which stays the one from
-- before.
ALTER TABLE sessions ADD COLUMN planning INTEGER NOT NULL DEFAULT 0;
