-- Requests whose service said itself what they cost, and the sum in millionths of
-- a millionth of a US dollar. They are not in `metered` and its four counts, which
-- are what an estimate is made from. Nobody noted this before, so older rows
-- stay as they are.
ALTER TABLE usage_daily ADD COLUMN reported INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_daily ADD COLUMN reported_picousd INTEGER NOT NULL DEFAULT 0;
