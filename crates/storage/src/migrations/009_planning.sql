-- Whether a session plans, beside its profile, which stays the one from
-- before. 0: it does not. 1: it does. 2: it does, and edits of files were
-- accepted before.
ALTER TABLE sessions ADD COLUMN planning INTEGER NOT NULL DEFAULT 0;
