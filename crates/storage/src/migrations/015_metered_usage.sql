-- Older rows include neither cache creation nor evidence that usage was
-- returned. Preserve them for token reports, exclude them from cost estimates.
ALTER TABLE usage_daily ADD COLUMN metered INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_daily ADD COLUMN fresh INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_daily ADD COLUMN cache_read INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_daily ADD COLUMN cache_write INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_daily ADD COLUMN generated INTEGER NOT NULL DEFAULT 0;
CREATE INDEX usage_by_session ON usage_daily(session_id, model);
CREATE INDEX session_children ON sessions(parent_id) WHERE kind = 'subagent';
