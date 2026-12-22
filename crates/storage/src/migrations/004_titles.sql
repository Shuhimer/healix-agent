-- Prompts of the session when its title was last written by a model; -1 if a
-- person chose the title.
ALTER TABLE sessions ADD COLUMN titled INTEGER NOT NULL DEFAULT 0;
