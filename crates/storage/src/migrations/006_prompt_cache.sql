-- What the model saw at the start of the conversation, so that every request
-- begins with the same bytes and the service can reuse its cache.
ALTER TABLE sessions ADD COLUMN frame TEXT NOT NULL DEFAULT '';
-- Input tokens that the service reported as read from its cache.
ALTER TABLE sessions ADD COLUMN cached_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_daily ADD COLUMN cached INTEGER NOT NULL DEFAULT 0;
