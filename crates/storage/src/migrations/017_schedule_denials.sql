-- Earlier runs have no reliable count. Their sessions may have been
-- shared or deleted, and a direct policy refusal has no approval row.
ALTER TABLE schedule_runs ADD COLUMN denied_count INTEGER;
